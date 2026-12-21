-- Unit 1: FC04 input registers 0..5 (int16). Input registers are read-only;
-- with `write_probe: true` the script attempts FC06 on addr 0/1 once at init
-- to show the slave's illegal-function rejection without changing data.
local mb = require("modbus")
local retry = require("retry")

local UNIT, FC, ADDR, QTY = 1, 4, 0, 6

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
    ok, err = ctx.io.udp("u1", opts)
  else
    ok, err = ctx.io.tcp("u1", opts)
  end
  if not ok then ctx:log("warn", "u1 connect failed: " .. tostring(err)) end
  return ok
end

local function probe_write(ctx, addr, value)
  local tid = (ctx.state.tid + 1) % 65536
  ctx.state.tid = tid
  local framing = mode(ctx)
  local frame
  if framing == "rtu" then
    frame = mb.rtu_write_single_request(UNIT, addr, value)
  else
    frame = mb.write_single_request(tid, UNIT, addr, value)
  end
  local resp, err = ctx.io.request("u1", frame, 300, 20)
  if not resp then
    connect(ctx)
    return false, err or "no response"
  end
  if framing == "rtu" then
    return mb.rtu_check_write_response(resp, UNIT, addr, value)
  end
  return mb.check_write_response(resp, tid, UNIT, addr, value)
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
  local resp, err = ctx.io.request("u1", frame, 300, 20)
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

function on_init(ctx)
  ctx.state.tid = 0
  connect(ctx)
  if ctx:param("write_probe") then
    for addr, value in ipairs({ 0x1111, 0x2222 }) do
      local index = addr - 1
      local ok, err = probe_write(ctx, index, value)
      if ok then
        ctx:log("info", string.format("u1 FC06 addr=%d value=%d ok", index, value))
      else
        ctx:log(
          "warn",
          string.format("u1 FC06 addr=%d value=%d rejected: %s", index, value, tostring(err))
        )
      end
    end
  end
end

function on_tick(ctx, dt)
  local ok, values = retry.retry(1, function() return read_once(ctx) end)
  if not ok then
    ctx:log("warn", "u1 FC04 read failed: " .. tostring(values))
    for i = 0, QTY - 1 do ctx:set_quality("ir" .. i, "bad", "read failed") end
    return
  end
  for i = 0, QTY - 1 do
    ctx:set("ir" .. i, values[i + 1])
    ctx:set_quality("ir" .. i, "good")
  end
end
