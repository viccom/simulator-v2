-- 储罐示例：进液来自内置正弦源，出液由阀门命令决定，液位是两者的积分。
-- 同一份脚本可被多台设备复用；差异放在 device.params（rated_flow/area_m2）。

function on_init(ctx)
  ctx.state.level = 5.0
  ctx:set("level", ctx.state.level)
end

function on_tick(ctx, dt)
  local rated = ctx:param("rated_flow") or 20
  local area = ctx:param("area_m2") or 1.0
  local inflow = ctx:get("inflow") or 0
  local cmd = ctx:get("valve_cmd") or 0

  local outflow = cmd / 100 * rated
  ctx.state.level = ctx.state.level + (inflow - outflow) / 3600 * dt / area

  if ctx.state.level < 0 then ctx.state.level = 0 end
  if ctx.state.level > 10 then ctx.state.level = 10 end

  ctx:set("outflow", outflow)
  ctx:set("level", ctx.state.level)

  if ctx.state.level >= 9.5 then
    ctx:set_quality("level", "uncertain", "high level")
  else
    ctx:set_quality("level", "good")
  end
end

function on_write(ctx, tag, value)
  if tag == "valve_cmd" then
    return value >= 0 and value <= 100
  end
  return false
end
