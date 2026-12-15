-- 燃气表：阀门关闭时累计量冻结；温度随环境缓慢漂移。
function on_init(ctx)
  ctx.state.total = 0.0
end

function on_tick(ctx, dt)
  local flow = ctx:get("flow_m3h") or 0
  local open = ctx:get("valve_open")
  if open == nil then open = true end
  if open then
    ctx.state.total = (ctx.state.total or 0) + flow / 3600 * dt
  end
  ctx:set("total_m3", ctx.state.total)
  ctx:set("temperature_c", 15 + 2 * math.sin((ctx:now() or 0) / 120))
end

function on_write(ctx, tag, value)
  return tag == "valve_open" and type(value) == "boolean"
end
