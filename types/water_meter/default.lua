-- 水表：累计水量是流量的积分；压力低时置泄漏告警。
function on_init(ctx)
  ctx.state.total = 0.0
end

function on_tick(ctx, dt)
  local flow = ctx:get("flow_m3h") or 0
  local pressure = 0.32 + 0.02 * math.sin((ctx:now() or 0) / 45)

  ctx.state.total = (ctx.state.total or 0) + flow / 3600 * dt
  ctx:set("total_m3", ctx.state.total)
  ctx:set("pressure_mpa", pressure)
  ctx:set("leak", pressure < 0.28)

  if pressure < 0.28 then
    ctx:set_quality("pressure_mpa", "uncertain", "low pressure")
  else
    ctx:set_quality("pressure_mpa", "good")
  end
end
