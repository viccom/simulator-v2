local M = {}

function M.clamp(value, min_value, max_value)
  if value < min_value then return min_value end
  if value > max_value then return max_value end
  return value
end

function M.lerp(a, b, t)
  return a + (b - a) * t
end

function M.lag(current, target, tau, dt)
  if tau <= 0 then return target end
  local alpha = 1.0 - math.exp(-dt / tau)
  return current + (target - current) * alpha
end

function M.integrate(value, rate, dt)
  return value + rate * dt
end

function M.slew(current, target, max_delta)
  if target > current + max_delta then return current + max_delta end
  if target < current - max_delta then return current - max_delta end
  return target
end

function M.noise(amplitude)
  return (math.random() * 2.0 - 1.0) * amplitude
end

function M.pid(error, integral, derivative, kp, ki, kd, dt)
  local next_integral = integral + error * dt
  local output = kp * error + ki * next_integral + kd * derivative
  return output, next_integral
end

return M
