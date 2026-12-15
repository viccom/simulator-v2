-- 调节阀：实际开度以有限速率跟随命令；卡滞时置故障。
function on_init(ctx)
  ctx.state.position = 0.0
  ctx.state.stuck_s = 0.0
end

function on_tick(ctx, dt)
  local cmd = ctx:get("position_cmd") or 0
  local step = 20 * dt
  local pos = ctx.state.position or 0
  if math.abs(cmd - pos) <= step then
    pos = cmd
  else
    pos = pos + (cmd > pos and step or -step)
  end
  ctx.state.position = pos

  if math.abs(cmd - pos) > 1 then
    ctx.state.stuck_s = (ctx.state.stuck_s or 0) + dt
  else
    ctx.state.stuck_s = 0
  end

  local rated = ctx:param("rated_flow") or 60
  ctx:set("position_pct", pos)
  ctx:set("flow_m3h", pos / 100 * rated)
  ctx:set("fault", ctx.state.stuck_s > 10)
end

function on_write(ctx, tag, value)
  if tag == "position_cmd" then
    return value >= 0 and value <= 100
  end
  return false
end
