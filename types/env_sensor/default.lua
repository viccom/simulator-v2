-- 环境传感器：露点用简化公式，舒适度由温湿度组合判断。
function on_tick(ctx)
  local t = ctx:get("temperature_c") or 20
  local rh = ctx:get("humidity_pct") or 50
  local dew = t - (100 - rh) / 5
  local pressure = 1013 + 2 * math.sin((ctx:now() or 0) / 300)

  ctx:set("pressure_hpa", pressure)
  ctx:set("dew_point_c", dew)
  ctx:set("comfort", t >= 18 and t <= 26 and rh >= 35 and rh <= 70)
end
