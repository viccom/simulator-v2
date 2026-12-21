-- Unit 2: FC03 holding registers 0..3 (int16) + FC06 single-register write.
-- Writes arrive via client writes (on_write queues them) and are sent from
-- on_tick because ctx.io is intentionally refused inside on_write.
local mb = require("modbus")
local retry = require("retry")

local UNIT, FC, ADDR, QTY = 2, 3, 0, 4

local function mode(ctx)
  local framing = ctx:param("framing") or "tcp"
  if framing == "rtu" then
    return "rtu", nil
  end
  return "tcp", ctx:param("transport") or "tcp"
end

local function connect(ctx)
  local opts = { host = ctx:param("host"), port = ctx:param("port") }
  local framing, transport = mode(ctx)
  if framing == "rtu" then transport = "tcp" end
  local ok, err
  if transport == "udp" then
    ok, err = ctx.io.udp("u2", opts)
  else
    ok, err = ctx.io.tcp("u2", opts)
  end
  if not ok then ctx:log("warn", "u2 connect failed: " .. tostring(err)) end
  return ok
end

local function read_once(ctx)
  local tid = (ctx.state.tid + 1) % 65536
  ctx.state.tid = tid
  local framing = mode(ctx)
  local frame
  if framing == "rtu" then
    frame = mb.rtu_read_request(UNIT, FC, ADDR, QTY)
  else
    frame = mb.read_request(tid, UNIT, FC, ADDR, QTY)
  end
  local resp, err = ctx.io.request("u2", frame, 300, 20)
  if not resp then
    connect(ctx)
    return false, err or "no response"
  end
  if framing == "rtu" then
    local values, perr = mb.rtu_parse_read_response(resp, UNIT, FC, QTY)
    if not values then return false, perr end
    return true, values
  end
  local values, perr = mb.parse_read_response(resp, tid, UNIT, FC, QTY)
  if not values then return false, perr end
  return true, values
end

local function write_once(ctx, pending)
  local tid = (ctx.state.tid + 1) % 65536
  ctx.state.tid = tid
  local framing = mode(ctx)
  local frame
  if framing == "rtu" then
    frame = mb.rtu_write_single_request(UNIT, pending.addr, pending.value)
  else
    frame = mb.write_single_request(tid, UNIT, pending.addr, pending.value)
  end
  local resp, err = ctx.io.request("u2", frame, 300, 20)
  if not resp then
    connect(ctx)
    return false, err or "no response"
  end
  if framing == "rtu" then
    return mb.rtu_check_write_response(resp, UNIT, pending.addr, pending.value)
  end
  return mb.check_write_response(resp, tid, UNIT, pending.addr, pending.value)
end

local function flush_pending(ctx)
  local queue = ctx.state.pending
  if not queue or #queue == 0 then return end
  ctx.state.pending = {}
  for _, pending in ipairs(queue) do
    local ok, err = retry.retry(1, function() return write_once(ctx, pending) end)
    if ok then
      ctx:log("info", string.format("u2 FC06 addr=%d value=%d ok", pending.addr, pending.value))
      ctx.state.last_write = string.format("ok addr=%d value=%d", pending.addr, pending.value)
    else
      ctx:log("warn", string.format("u2 FC06 addr=%d value=%d failed: %s", pending.addr, pending.value, tostring(err)))
      ctx.state.last_write = "failed: " .. tostring(err)
    end
  end
end

function on_init(ctx)
  ctx.state.tid = 0
  ctx.state.pending = {}
  connect(ctx)
end

function on_tick(ctx, dt)
  flush_pending(ctx)
  local ok, values = retry.retry(1, function() return read_once(ctx) end)
  if not ok then
    ctx:log("warn", "u2 FC03 read failed: " .. tostring(values))
    for i = 0, QTY - 1 do ctx:set_quality("hr" .. i, "bad", "read failed") end
    return
  end
  for i = 0, QTY - 1 do
    ctx:set("hr" .. i, values[i + 1])
    ctx:set_quality("hr" .. i, "good")
  end
end

function on_write(ctx, tag, value)
  local index = tag:match("^hr(%d+)$")
  if not index then return false end
  local addr = tonumber(index)
  if addr == nil or addr < 0 or addr >= QTY then return false end
  if math.type(value) ~= "integer" or value < -32768 or value > 32767 then return false end
  table.insert(ctx.state.pending, { addr = addr, value = value })
  return true
end
