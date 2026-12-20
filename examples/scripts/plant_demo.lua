-- 净水工艺因果模型（单设备承载整条工艺链）：
-- TK-101 原水池 → P-101 进水泵 → FIL-101 滤池 → TK-102 清水池 → P-102 供水泵
-- DOS-101 计量泵从下方接入清水池。
--
-- 与 hmi-studio-v2 的 physics.ts Phase 1/3 同口径：
-- - 泵流量一阶惯性（tau 3 s），水箱按净流量积分；
-- - 滤池压差随过水量累积（演示加速 60x）、水头损失压低出水；反洗时出水归零、压差回落；
-- - 清水池按（滤池出水 − 供水）积分；余氯 = CSTR 一阶滞后 + 停留时间衰减；
--   加药泵在滤池无水流时联锁停投；
-- - 供水泵 auto 模式 PI 恒压，手动写 speed 直通；清水池见底时干转保护。

local function clamp(value, low, high)
  if value < low then return low end
  if value > high then return high end
  return value
end

local function approach(current, target, dt, tau)
  return current + (target - current) * (1 - math.exp(-dt / tau))
end

local function round(value, decimals)
  local factor = 10 ^ decimals
  return math.floor(value * factor + 0.5) / factor
end

local MAX_FLOW = 120
local DRAIN = 40
local FLOW_TAU = 3
local L_PER_PERCENT = 8
local KP = 0.2
local KI = 0.01
local PWM_PERIOD = 10

local DEMO_TIME_SCALE = 60
local DP_CLEAN = 15
local DP_MAX = 120
local DP_RATE_PER_LPM = 0.25 / (DRAIN * DEMO_TIME_SCALE)
local DP_BACKWASH_RATE = 2.0
local HEAD_LOSS_SPAN = 200
local HEAD_LOSS_FLOOR = 0.6
local DEFAULT_BACKWASH_SECONDS = 20

local CLEAR_L_PER_PCT = 25
local TAU_C = 30
local CHLORINE_DECAY_PER_SEC = (math.log(2) / (2 * 3600)) * DEMO_TIME_SCALE
local DOSE_MG_PER_MIN = 40
local DOSE_FLOW_LPM = 0.5
local DOSE_MIN_FLOW = 1
local CLEAR_DRY_LEVEL = 0.5

local DEMAND_BASE = 32
local DEMAND_SWING = 0.25
local DEMAND_PEAK_SEC = 21600
local DAY_SEC = 86400
-- 与 pv_model 共用同一仿真时钟：起点取运行机器本地时间的当日秒数，
-- 之后由仿真时钟推进；取不到时回退 12:00。
local FALLBACK_LOCAL_SEC = 12 * 3600
local SUPPLY_CAP = 100
local SUPPLY_SPEED_MIN = 20
local SUPPLY_SPEED_MAX = 100
local SUPPLY_BIAS = 80
local SUPPLY_KP = 8
local SUPPLY_KI = 0.5
local SUPPLY_INTEGRAL_LIMIT = 200
local SUPPLY_PRESS_PER_SPEED = 4.0
local SUPPLY_DEFICIT_DROP = 0.012
local SUPPLY_POWER_KW = 5.5
local PUMP_POWER_KW = 2.2

local function read_local_day_sec(ctx)
  if type(ctx.local_day_sec) ~= "function" then return nil end
  return ctx:local_day_sec()
end

function on_init(ctx)
  ctx.state.day_sec = read_local_day_sec(ctx) or FALLBACK_LOCAL_SEC
  ctx.state.tank_level = 50
  ctx.state.tank_setpoint = 50
  ctx.state.pump_on = false
  ctx.state.pump_flow = 0
  ctx.state.pump_integral = 0
  ctx.state.pwm_phase = 0
  ctx.state.pump_manual = false
  ctx.state.manual_pump = 0
  ctx.state.pump_energy = 0

  ctx.state.filter_dp = DP_CLEAN
  ctx.state.filter_flow = DRAIN
  ctx.state.filter_throughput = 0
  ctx.state.backwash = 0
  ctx.state.backwash_remaining = 0
  ctx.state.backwash_last_duration = 0

  ctx.state.clear_level = 50
  ctx.state.chlorine = 0.4
  ctx.state.dose_speed = 50

  ctx.state.supply_speed = 80
  ctx.state.supply_setpoint = 3.5
  ctx.state.supply_manual = false
  ctx.state.supply_integral = 0
  ctx.state.supply_pressure = SUPPLY_PRESS_PER_SPEED * 0.8
  ctx.state.supply_flow = DRAIN
  ctx.state.supply_demand = DRAIN
  ctx.state.supply_energy = 0
  publish(ctx)
end

local function is_on(value)
  return value == true or (type(value) == "number" and value > 0.5)
end

function on_tick(ctx, dt)
  if dt <= 0 then return end
  local step = math.min(dt, 30)
  local previous_day_sec = ctx.state.day_sec
  local clock_day_sec = read_local_day_sec(ctx)
  if clock_day_sec ~= nil then
    ctx.state.day_sec = clock_day_sec
  else
    ctx.state.day_sec = (previous_day_sec + step) % DAY_SEC
  end
  if ctx.state.day_sec < previous_day_sec then
    ctx.state.pump_energy = 0
    ctx.state.supply_energy = 0
  end

  local setpoint = ctx:get("tank_setpoint")
  if type(setpoint) == "number" then
    if math.abs(setpoint - (ctx.state.tank_setpoint or 50)) > 1e-6 then
      ctx.state.pump_manual = false
      ctx.state.pump_integral = 0
    end
    ctx.state.tank_setpoint = clamp(setpoint, 0, 100)
  end

  local pump_on
  if ctx.state.pump_manual then
    pump_on = ctx.state.manual_pump == 1
  else
    local err = ctx.state.tank_setpoint - ctx.state.tank_level
    local raw = KP * err + KI * ctx.state.pump_integral
    local frozen = (raw > 1 and err > 0) or (raw < 0 and err < 0)
    if not frozen then
      ctx.state.pump_integral = clamp(ctx.state.pump_integral + err * step, -120, 120)
    end
    ctx.state.pwm_phase = (ctx.state.pwm_phase + step) % PWM_PERIOD
    local duty = clamp(KP * err + KI * ctx.state.pump_integral, 0, 1)
    pump_on = ctx.state.pwm_phase < duty * PWM_PERIOD
  end
  ctx.state.pump_on = pump_on

  local target_flow = pump_on and MAX_FLOW or 0
  ctx.state.pump_flow = approach(ctx.state.pump_flow, target_flow, step, FLOW_TAU)
  ctx.state.tank_level = clamp(
    ctx.state.tank_level + ((ctx.state.pump_flow - DRAIN) / 60 / L_PER_PERCENT) * step, 0, 100)
  ctx.state.pump_energy = ctx.state.pump_energy + (pump_on and PUMP_POWER_KW or 0) * step / 3600

  -- backwash is script-owned; on_write latches the operator command here.
  -- The latch self-clears after `backwash_seconds` so a single write cannot
  -- leave the filter stuck at zero flow forever.
  ctx.state.backwash = ctx.state.backwash or 0
  ctx.state.backwash_remaining = ctx.state.backwash_remaining or 0
  ctx.state.backwash_last_duration = ctx.state.backwash_last_duration or 0
  if ctx.state.backwash == 1 then
    local duration = ctx:param("backwash_seconds")
    if type(duration) ~= "number" or duration <= 0 then
      duration = DEFAULT_BACKWASH_SECONDS
    end
    if ctx.state.backwash_remaining <= 0 then
      ctx.state.backwash_remaining = duration
    end
    ctx.state.backwash_remaining = math.max(0, ctx.state.backwash_remaining - step)
    if ctx.state.backwash_remaining <= 0 then
      -- Timer expired: clear the latch and fall through to normal filtration
      -- on this same tick so flow recovers immediately.
      ctx.state.backwash = 0
      ctx.state.backwash_last_duration = duration
    else
      ctx.state.filter_flow = 0
      ctx.state.filter_dp = math.max(DP_CLEAN, ctx.state.filter_dp - DP_BACKWASH_RATE * step)
    end
  end
  if ctx.state.backwash ~= 1 then
    ctx.state.backwash_remaining = 0
    ctx.state.filter_dp = math.min(
      DP_MAX, ctx.state.filter_dp + DRAIN * DP_RATE_PER_LPM * step * DEMO_TIME_SCALE)
    local loss = clamp(1 - (ctx.state.filter_dp - DP_CLEAN) / HEAD_LOSS_SPAN, HEAD_LOSS_FLOOR, 1)
    ctx.state.filter_flow = DRAIN * loss
    ctx.state.filter_throughput = ctx.state.filter_throughput + DRAIN * step / 60 / 1000
  end

  local demand = DEMAND_BASE * (1 + DEMAND_SWING
    * math.sin(2 * math.pi * (ctx.state.day_sec - DEMAND_PEAK_SEC) / DAY_SEC))
  ctx.state.supply_demand = demand
  if not ctx.state.supply_manual then
    local err = ctx.state.supply_setpoint - ctx.state.supply_pressure
    local raw = SUPPLY_BIAS + SUPPLY_KP * err + ctx.state.supply_integral
    local frozen = (raw > SUPPLY_SPEED_MAX and err > 0)
      or (raw < SUPPLY_SPEED_MIN and err < 0)
    if not frozen then
      ctx.state.supply_integral = clamp(
        ctx.state.supply_integral + SUPPLY_KI * err * step,
        -SUPPLY_INTEGRAL_LIMIT, SUPPLY_INTEGRAL_LIMIT)
    end
    ctx.state.supply_speed = clamp(
      SUPPLY_BIAS + SUPPLY_KP * err + ctx.state.supply_integral,
      SUPPLY_SPEED_MIN, SUPPLY_SPEED_MAX)
  end
  local capacity = SUPPLY_CAP * ctx.state.supply_speed / 100
  local dry_run = ctx.state.clear_level <= CLEAR_DRY_LEVEL
  ctx.state.supply_flow = dry_run and 0 or math.min(demand, capacity)
  ctx.state.supply_pressure = dry_run and 0 or clamp(
    SUPPLY_PRESS_PER_SPEED * (ctx.state.supply_speed / 100)
      - SUPPLY_DEFICIT_DROP * math.max(0, demand - capacity), 0, 6)
  local supply_power = SUPPLY_POWER_KW * (ctx.state.supply_speed / 100) ^ 3
  ctx.state.supply_energy = ctx.state.supply_energy + supply_power * step / 3600

  ctx.state.clear_level = clamp(
    ctx.state.clear_level
      + ((ctx.state.filter_flow - ctx.state.supply_flow) / 60 / CLEAR_L_PER_PCT) * step, 0, 100)
  local dose_speed = ctx:get("dose_speed")
  if type(dose_speed) == "number" then
    ctx.state.dose_speed = clamp(dose_speed, 0, 100)
  end
  -- 加药联锁：滤池无水流（反洗/停水）时加药泵停投，但清水池里的余氯不会瞬间消失——
  -- 它只是不再有新药补充，按停留时间继续衰减。这样反洗期间读数不会假性归零。
  local dosing = ctx.state.filter_flow >= DOSE_MIN_FLOW and ctx.state.dose_speed > 0
  local chlorine = ctx.state.chlorine or 0.4
  if dosing then
    local c_in = (DOSE_MG_PER_MIN * (ctx.state.dose_speed / 100)) / ctx.state.filter_flow
    chlorine = chlorine + (c_in - chlorine) * (1 - math.exp(-step / TAU_C))
  end
  chlorine = chlorine * math.exp(-CHLORINE_DECAY_PER_SEC * step)
  ctx.state.chlorine = math.max(0, chlorine)

  publish(ctx)
end

function publish(ctx)
  ctx:set("tank_level", round(ctx.state.tank_level, 1))
  ctx:set("pump_flow", round(ctx.state.pump_flow, 1))
  ctx:set("pump_run", ctx.state.pump_on and 1 or 0)
  ctx:set("pump_mode", ctx.state.pump_manual and 1 or 0)
  ctx:set("pump_power_kw", round(ctx.state.pump_on and PUMP_POWER_KW or 0, 2))
  ctx:set("pump_energy_kwh", round(ctx.state.pump_energy, 2))

  ctx:set("filter_dp", round(ctx.state.filter_dp, 1))
  ctx:set("filter_flow", round(ctx.state.filter_flow, 1))
  ctx:set("filter_throughput_kl", round(ctx.state.filter_throughput, 3))
  ctx:set("filter_backwashing", ctx.state.backwash)
  ctx:set("filter_backwash_remaining", round(ctx.state.backwash_remaining, 1))
  ctx:set("filter_backwash_last_duration", round(ctx.state.backwash_last_duration, 1))

  ctx:set("clear_level", round(ctx.state.clear_level, 1))
  ctx:set("clear_chlorine", round(ctx.state.chlorine, 2))

  ctx:set("dose_flow", round(DOSE_FLOW_LPM * ctx.state.dose_speed / 100, 2))

  ctx:set("supply_speed", round(ctx.state.supply_speed, 0))
  ctx:set("supply_mode", ctx.state.supply_manual and 1 or 0)
  ctx:set("supply_pressure", round(ctx.state.supply_pressure, 2))
  ctx:set("supply_flow", round(ctx.state.supply_flow, 1))
  ctx:set("supply_demand", round(ctx.state.supply_demand, 1))
  ctx:set("supply_power_kw", round(SUPPLY_POWER_KW * (ctx.state.supply_speed / 100) ^ 3, 2))
  ctx:set("supply_energy_kwh", round(ctx.state.supply_energy, 2))
end

function on_write(ctx, tag, value)
  if tag == "pump_run" then
    local accepted = value == true or value == false
      or (type(value) == "number" and (value == 0 or value == 1))
    if accepted then
      ctx.state.pump_manual = true
      ctx.state.manual_pump = is_on(value) and 1 or 0
    end
    return accepted
  end
  if tag == "filter_backwash" then
    local accepted = value == true or value == false
      or (type(value) == "number" and (value == 0 or value == 1))
    if accepted then ctx.state.backwash = is_on(value) and 1 or 0 end
    return accepted
  end
  if tag == "tank_setpoint" then
    local accepted = type(value) == "number" and value >= 0 and value <= 100
    if accepted then
      ctx.state.pump_manual = false
      ctx.state.pump_integral = 0
      ctx.state.tank_setpoint = clamp(value, 0, 100)
    end
    return accepted
  end
  if tag == "dose_speed" then
    local accepted = type(value) == "number" and value >= 0 and value <= 100
    if accepted then ctx.state.dose_speed = clamp(value, 0, 100) end
    return accepted
  end
  if tag == "supply_speed" then
    local accepted = type(value) == "number" and value >= 0 and value <= 100
    if accepted then
      ctx.state.supply_manual = true
      ctx.state.supply_speed = clamp(value, 0, 100)
    end
    return accepted
  end
  if tag == "supply_setpoint" then
    local accepted = type(value) == "number" and value >= 0 and value <= 6
    if accepted then
      ctx.state.supply_manual = false
      ctx.state.supply_integral = 0
      ctx.state.supply_setpoint = clamp(value, 0, 6)
    end
    return accepted
  end
  return false
end
