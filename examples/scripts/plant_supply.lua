function on_init(ctx)
  ctx.state.speed = 80
  ctx.state.manual = 0
  ctx.state.energy = 0
  ctx:set("mode", 0)
  ctx:set("speed", 80)
  ctx:set("pressure", 3.2)
  ctx:set("flow", 32)
  ctx:set("demand", 32)
  ctx:set("power_kw", 2.8)
  ctx:set("energy_kwh", 0)
end

function on_tick(ctx, dt)
  local step = math.min(dt, 30)
  local speed = ctx.state.speed or 80
  local pressure = 3.2
  local setpoint = ctx:get("setpoint")
  if type(setpoint) ~= "number" then setpoint = 3.5 end
  if (ctx.state.manual or 0) == 0 then
    local target = 80 + (setpoint - pressure) * 8
    speed = speed + (target - speed) * math.min(1, math.max(0, step / 2))
    speed = math.max(20, math.min(100, speed))
  end
  local demand = 32 + 8 * math.sin(ctx:now() / 10)
  local capacity = 100 * speed / 100
  local flow = math.min(demand, capacity)
  local deficit = math.max(0, demand - capacity)
  pressure = math.max(0, math.min(6, 4.0 * speed / 100 - 0.012 * deficit))
  local power = 5.5 * (speed / 100) ^ 3
  ctx.state.speed = speed
  ctx.state.energy = (ctx.state.energy or 0) + power * step / 3600
  ctx:set("speed", speed)
  ctx:set("mode", ctx.state.manual or 0)
  ctx:set("pressure", pressure)
  ctx:set("flow", flow)
  ctx:set("demand", demand)
  ctx:set("power_kw", power)
  ctx:set("energy_kwh", ctx.state.energy)
end

function on_write(ctx, tag, value)
  if tag == "speed" then
    if type(value) ~= "number" or value < 0 or value > 100 then return false end
    ctx.state.speed = value
    ctx.state.manual = 1
    return true
  end
  if tag == "setpoint" then
    if type(value) ~= "number" or value < 0 or value > 6 then return false end
    ctx.state.manual = 0
    return true
  end
  return false
end
