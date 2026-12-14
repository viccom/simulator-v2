local M = {}

function M.high(value, limit, hysteresis, active)
  if active then
    return value > (limit - hysteresis)
  end
  return value >= limit
end

function M.low(value, limit, hysteresis, active)
  if active then
    return value < (limit + hysteresis)
  end
  return value <= limit
end

return M
