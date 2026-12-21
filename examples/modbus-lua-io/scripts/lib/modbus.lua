-- Modbus TCP (MBAP) and Modbus RTU framing for simulator-v2 `ctx.io` scripts.
-- MBAP layout adapted from rs-iot examples/lua-scripts/modbus-like/main.lua;
-- RTU uses rs-iot stdlib_seed/algo/crc16.lua.
local M = {}

local function mbap(tid, unit, pdu)
  return string.pack(">I2I2I2", tid, 0, #pdu + 1) .. string.pack(">B", unit) .. pdu
end

function M.read_request(tid, unit, fc, addr, qty)
  return mbap(tid, unit, string.pack(">BHH", fc, addr, qty))
end

function M.write_single_request(tid, unit, addr, value)
  return mbap(tid, unit, string.pack(">BHh", 6, addr, value))
end

local function check_header(resp, tid, unit)
  local rtid, pid, len, runit, rfc = string.unpack(">I2I2I2BB", resp)
  if rtid ~= tid then return nil, "tid mismatch" end
  if pid ~= 0 then return nil, "protocol id " .. pid end
  if runit ~= unit then return nil, "unit mismatch" end
  return len, rfc
end

local function exception_error(resp, fc)
  if #resp >= 9 then
    local code = string.unpack(">B", resp, 9)
    return string.format("modbus exception fc=%d code=0x%02x", fc, code)
  end
  return string.format("modbus exception fc=%d", fc)
end

-- Returns an array of signed int16 values or nil, err.
function M.parse_read_response(resp, tid, unit, fc, qty)
  if not resp then return nil, "no response" end
  if #resp < 9 then return nil, "short response (" .. #resp .. " bytes)" end
  local len, rfc = check_header(resp, tid, unit)
  if not len then return nil, rfc end
  if rfc == fc + 128 then return nil, exception_error(resp, fc) end
  if rfc ~= fc then return nil, string.format("fc mismatch %d", rfc) end
  local bc = string.unpack(">B", resp, 9)
  if bc ~= qty * 2 then
    return nil, string.format("byte count %d (expected %d)", bc, qty * 2)
  end
  if len ~= 3 + bc then
    return nil, string.format("mbap length %d (expected %d)", len, 3 + bc)
  end
  if #resp < 9 + bc then return nil, "short data" end
  local values = {}
  for i = 0, qty - 1 do
    values[i + 1] = string.unpack(">h", resp, 10 + i * 2)
  end
  return values
end

-- FC06 response echoes (addr, value); returns true or false, err.
function M.check_write_response(resp, tid, unit, addr, value)
  if not resp then return false, "no response" end
  if #resp < 8 then return false, "short response (" .. #resp .. " bytes)" end
  local len, rfc = check_header(resp, tid, unit)
  if not len then return false, rfc end
  if rfc == 0x86 then return false, exception_error(resp, 6) end
  if rfc ~= 6 then return false, string.format("fc mismatch %d", rfc) end
  if len ~= 6 then return false, string.format("mbap length %d (expected 6)", len) end
  if #resp < 12 then return false, "short write response" end
  local raddr, rvalue = string.unpack(">Hh", resp, 9)
  if raddr ~= addr then return false, string.format("addr echo %d", raddr) end
  if rvalue ~= value then return false, string.format("value echo %d", rvalue) end
  return true
end

-- Modbus RTU ADU = unit + PDU + CRC16 (little-endian), used for RTU over TCP.
local crc16 = require("crc16")

local function rtu_frame(unit, pdu)
  local body = string.pack(">B", unit) .. pdu
  return body .. crc16.crc16(body)
end

function M.rtu_read_request(unit, fc, addr, qty)
  return rtu_frame(unit, string.pack(">BHH", fc, addr, qty))
end

function M.rtu_write_single_request(unit, addr, value)
  return rtu_frame(unit, string.pack(">BHh", 6, addr, value))
end

local function rtu_check(resp)
  if not resp then return nil, "no response" end
  if #resp < 4 then return nil, "short response (" .. #resp .. " bytes)" end
  local body = resp:sub(1, #resp - 2)
  if crc16.crc16(body) ~= resp:sub(#resp - 1) then
    return nil, "crc mismatch"
  end
  return body
end

-- Returns an array of signed int16 values or nil, err.
function M.rtu_parse_read_response(resp, unit, fc, qty)
  local body, err = rtu_check(resp)
  if not body then return nil, err end
  local runit, rfc = string.unpack(">BB", body)
  if runit ~= unit then return nil, "unit mismatch" end
  if rfc == fc + 128 then
    local code = #body >= 3 and string.unpack(">B", body, 3) or 0
    return nil, string.format("modbus exception fc=%d code=0x%02x", fc, code)
  end
  if rfc ~= fc then return nil, string.format("fc mismatch %d", rfc) end
  if #body < 3 then return nil, "short response" end
  local bc = string.unpack(">B", body, 3)
  if bc ~= qty * 2 then
    return nil, string.format("byte count %d (expected %d)", bc, qty * 2)
  end
  if #body ~= 3 + bc then
    return nil, string.format("rtu length %d (expected %d)", #body, 3 + bc)
  end
  local values = {}
  for i = 0, qty - 1 do
    values[i + 1] = string.unpack(">h", body, 4 + i * 2)
  end
  return values
end

-- FC06 response echoes (addr, value); returns true or false, err.
function M.rtu_check_write_response(resp, unit, addr, value)
  local body, err = rtu_check(resp)
  if not body then return false, err end
  local runit, rfc = string.unpack(">BB", body)
  if runit ~= unit then return false, "unit mismatch" end
  if rfc == 0x86 then
    local code = #body >= 3 and string.unpack(">B", body, 3) or 0
    return false, string.format("modbus exception fc=6 code=0x%02x", code)
  end
  if rfc ~= 6 then return false, string.format("fc mismatch %d", rfc) end
  if #body ~= 6 then return false, string.format("rtu length %d (expected 6)", #body) end
  local raddr, rvalue = string.unpack(">Hh", body, 3)
  if raddr ~= addr then return false, string.format("addr echo %d", raddr) end
  if rvalue ~= value then return false, string.format("value echo %d", rvalue) end
  return true
end

return M
