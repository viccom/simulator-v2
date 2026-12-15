-- 泵：转速命令驱动流量/电流/轴承温度；温度滞后并触发过温告警。
function on_init(ctx)
  ctx.state.temp = 25.0
end

function on_tick(ctx, dt)
  local rated = ctx:param("rated_flow") or 50
  local run = ctx:get("running") or false
  local speed = ctx:get("speed_cmd") or 0
  if not run then speed = 0 end
  local load = math.max(0, math.min(100, speed)) / 100

  local flow = load * rated
  local current = load * 28
  local target = 25 + load * 35
  ctx.state.temp = (ctx.state.temp or 25) + (target - ctx.state.temp) * math.min(1, dt / 30)

  ctx:set("flow_m3h", flow)
  ctx:set("current_a", current)
  ctx:set("bearing_temp_c", ctx.state.temp)
  ctx:set("alarm", ctx.state.temp > 70)

  if ctx.state.temp > 70 then
    ctx:set_quality("bearing_temp_c", "bad", "over temperature")
  else
    ctx:set_quality("bearing_temp_c", "good")
  end
end

function on_write(ctx, tag, value)
  if tag == "running" then
    return type(value) == "boolean"
  elseif tag == "speed_cmd" then
    return value >= 0 and value <= 100
  end
  return false
end
