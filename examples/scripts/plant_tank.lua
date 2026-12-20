function on_init(ctx)
  ctx.state.level = 50
  ctx.state.phase = 0
  ctx:set("level", 50)
end

function on_tick(ctx, dt)
  local setpoint = ctx:get("setpoint")
  if type(setpoint) ~= "number" then setpoint = 50 end
  local level = ctx.state.level or 50
  local alpha = math.min(1, math.max(0, dt / 20))
  level = level + (setpoint - level) * alpha
  ctx.state.phase = (ctx.state.phase or 0) + dt
  level = level + math.sin(ctx.state.phase / 9) * 0.03
  level = math.max(0, math.min(100, level))
  ctx.state.level = level
  ctx:set("level", level)
end

function on_write(ctx, tag, value)
  if tag == "setpoint" then
    return type(value) == "number" and value >= 0 and value <= 100
  end
  return false
end
