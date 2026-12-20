function on_init(ctx)
  ctx.state.level = 50
  ctx.state.chlorine = 0.4
  ctx.state.phase = 0
  ctx:set("level", 50)
  ctx:set("chlorine", 0.4)
end

function on_tick(ctx, dt)
  ctx.state.phase = (ctx.state.phase or 0) + dt
  local level = 50 + math.sin(ctx.state.phase / 14) * 1.5
  local chlorine = 0.55 + math.sin(ctx.state.phase / 11) * 0.08
  ctx.state.level = level
  ctx.state.chlorine = chlorine
  ctx:set("level", level)
  ctx:set("chlorine", chlorine)
end

function on_write(ctx, tag, value)
  return false
end
