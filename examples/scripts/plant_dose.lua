function on_init(ctx)
  ctx.state.flow = 0.25
  ctx:set("dose_flow", 0.25)
end

function on_tick(ctx, dt)
  local speed = ctx:get("dose_speed")
  if type(speed) ~= "number" then speed = 50 end
  local target = 0.5 * math.max(0, math.min(100, speed)) / 100
  local flow = ctx.state.flow or 0
  flow = flow + (target - flow) * math.min(1, math.max(0, dt / 2))
  ctx.state.flow = flow
  ctx:set("dose_flow", flow)
end

function on_write(ctx, tag, value)
  if tag == "dose_speed" then
    return type(value) == "number" and value >= 0 and value <= 100
  end
  return false
end
