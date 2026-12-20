function on_init(ctx)
  ctx.state.dp = 15
  ctx.state.flow = 40
  ctx.state.throughput = 0
  ctx:set("dp", 15)
  ctx:set("flow", 40)
  ctx:set("throughput_kl", 0)
end

function on_tick(ctx, dt)
  local value = ctx:get("backwash")
  local backwash = value == true or (type(value) == "number" and value > 0.5)
  local step = math.min(dt, 30)
  local dp = ctx.state.dp or 15
  local flow = ctx.state.flow or 40
  local throughput = ctx.state.throughput or 0
  if backwash then
    dp = math.max(15, dp - 2.0 * step)
    flow = 0
  else
    dp = math.min(120, dp + 0.25 * step)
    local loss = math.max(0.6, 1 - (dp - 15) / 200)
    flow = 40 * loss
    throughput = throughput + 40 * step / 60 / 1000
  end
  ctx.state.dp = dp
  ctx.state.flow = flow
  ctx.state.throughput = throughput
  ctx:set("dp", dp)
  ctx:set("flow", flow)
  ctx:set("throughput_kl", throughput)
end

function on_write(ctx, tag, value)
  if tag == "backwash" then
    return value == true or value == false or (type(value) == "number" and (value == 0 or value == 1))
  end
  return false
end
