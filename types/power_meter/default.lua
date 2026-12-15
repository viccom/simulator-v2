-- 电表：功率由电压/电流/功率因数计算，电能是功率的积分。
function on_init(ctx)
  ctx.state.energy = 0.0
end

function on_tick(ctx, dt)
  local u = ctx:get("voltage_v") or 0
  local i = ctx:get("current_a") or 0
  local pf = 0.92 + 0.03 * math.sin((ctx:now() or 0) / 90)
  pf = math.max(0.90, math.min(0.99, pf))
  local kw = u * i * pf / 1000

  ctx.state.energy = (ctx.state.energy or 0) + kw * dt / 3600
  ctx:set("power_factor", pf)
  ctx:set("power_kw", kw)
  ctx:set("energy_kwh", ctx.state.energy)
end
