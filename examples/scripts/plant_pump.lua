function on_init(ctx)
  ctx.state.flow = 0
  ctx.state.energy = 0
  ctx:set("flow", 0)
  ctx:set("mode", 0)
  ctx:set("power_kw", 0)
  ctx:set("energy_kwh", 0)
end

function on_tick(ctx, dt)
  local value = ctx:get("pump_run")
  local on = 0
  if value == true or (type(value) == "number" and value > 0.5) then on = 1 end
  local flow = ctx.state.flow or 0
  flow = flow + (on * 120 - flow) * math.min(1, math.max(0, dt / 3))
  ctx.state.flow = flow
  ctx.state.energy = (ctx.state.energy or 0) + on * 2.2 * dt / 3600
  ctx:set("flow", flow)
  ctx:set("mode", 0)
  ctx:set("power_kw", on * 2.2)
  ctx:set("energy_kwh", ctx.state.energy)
end

function on_write(ctx, tag, value)
  if tag == "pump_run" then
    return value == true or value == false or (type(value) == "number" and (value == 0 or value == 1))
  end
  return false
end
