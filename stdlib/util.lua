local M = {}

function M.clamp(value, min_value, max_value)
  if value < min_value then return min_value end
  if value > max_value then return max_value end
  return value
end

function M.round(value)
  return math.floor(value + 0.5)
end

return M
