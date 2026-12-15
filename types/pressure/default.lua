-- 压力变送器：温度随介质缓慢上升，零点漂移与压力偏差相关。
function on_tick(ctx)
  local p = ctx:get("pressure_mpa") or 0
  ctx:set("sensor_temp_c", 25 + 3 * math.sin((ctx:now() or 0) / 60))
  ctx:set("drift", (p - 0.6) * 10)
  ctx:set("high_alarm", p > 0.63)
  if p > 0.63 then
    ctx:set_quality("pressure_mpa", "uncertain", "high pressure")
  else
    ctx:set_quality("pressure_mpa", "good")
  end
end
