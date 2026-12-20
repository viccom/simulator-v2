-- 光伏光储因果模型（单设备）：925 kWp + 8 台 115 kW 组串逆变器 + 61 kWh 储能。
--
-- 与 hmi-studio-v2 的 physics.ts Phase 2 同口径：
-- 板面辐照（06:00–18:00 钟形）→ 组件温度（环境 + 25×irr/1000，−0.35%/°C 修正）
-- → 8 台逆变器 DC→AC（97.5% 效率 + 115 kW 削顶）→ 交流汇总
-- → 厂用电 4 kW → 电池充放（12/10 kW、SOC 10–95%）→ 并网交换。
-- 今日发电/上网/PR 从 06:00 起积分，跨零点归零；SOC 跨零点保持。

local function clamp(value, low, high)
  if value < low then return low end
  if value > high then return high end
  return value
end

local function round(value, decimals)
  local factor = 10 ^ decimals
  return math.floor(value * factor + 0.5) / factor
end

local INVERTERS = 8
local CAPACITY_KWP = 925
local INVERTER_AC_KW = 115
local DC_PER_INV_KWP = CAPACITY_KWP / INVERTERS
local INVERTER_EFF = 0.975
local TEMP_COEFF = -0.0035
local IRR_CUTOFF = 50
local NOON_IRR = 1000
local AUX_KW = 4
local CHARGE_KW = 12
local DISCHARGE_KW = 10
local ESS_KWH = 61
local SOC_MIN = 10
local SOC_MAX = 95
local SOC_INIT = 60
local DAY_SEC = 86400
local NOON_SEC = 43200

local function bell_irradiance(day_sec)
  local cosine = math.cos(math.pi * (day_sec - NOON_SEC) / NOON_SEC)
  return cosine > 0 and NOON_IRR * cosine or 0
end

local function ambient_at(day_sec)
  return 18 + 8 * math.cos(2 * math.pi * (day_sec - NOON_SEC) / DAY_SEC)
end

local function grid_voltage(day_sec)
  return 400 + 1.6 * math.sin(2 * math.pi * day_sec / 600)
    + 0.7 * math.sin(2 * math.pi * day_sec / 37)
end

local function grid_frequency(day_sec)
  return 50 + 0.02 * math.sin(2 * math.pi * day_sec / 90)
end

local function seed_today(day_sec)
  local sunrise = NOON_SEC - 21600
  local sunset = NOON_SEC + 21600
  local stop = math.min(math.max(day_sec, sunrise), sunset)
  local energy, export_mwh, poa = 0, 0, 0
  local t = sunrise
  while t < stop do
    local dt = math.min(60, stop - t)
    local irr = bell_irradiance(t + dt / 2)
    local cell = ambient_at(t + dt / 2) + 25 * (irr / NOON_IRR)
    local factor = math.max(0, 1 + TEMP_COEFF * (cell - 25))
    local active = irr >= IRR_CUTOFF
    local dc = active and DC_PER_INV_KWP * (irr / NOON_IRR) * factor or 0
    local ac = math.min(INVERTER_AC_KW, math.max(0, dc * INVERTER_EFF)) * INVERTERS
    energy = energy + ac * dt / 3600
    poa = poa + irr * dt / 3600 / 1000
    local surplus = math.max(0, ac - AUX_KW)
    local charge = math.min(surplus, CHARGE_KW)
    export_mwh = export_mwh + (surplus - charge) * dt / 3600 / 1000
    t = t + dt
  end
  return energy, export_mwh, poa
end

-- 昼夜时钟：on_init 读取运行机器本地时间的当日秒数（ctx:local_day_sec()，
-- 时区取机器时区），之后由仿真时钟按 time_scale 推进；沙箱禁用 os，所以
-- 不直接读墙钟。取不到本地时间时回退 12:00，保证脚本仍能启动。
-- plant.yaml 的 simulation.epoch_ms 只影响时间戳，不参与本脚本起点。
local FALLBACK_LOCAL_SEC = 12 * 3600

local function read_local_day_sec(ctx)
  if type(ctx.local_day_sec) ~= "function" then return nil end
  return ctx:local_day_sec()
end

function on_init(ctx)
  ctx.state.day_sec = read_local_day_sec(ctx) or FALLBACK_LOCAL_SEC
  ctx.state.soc = SOC_INIT
  local energy, export_mwh, poa = seed_today(ctx.state.day_sec)
  ctx.state.energy_kwh = energy
  ctx.state.export_mwh = export_mwh
  ctx.state.poa_kwh_m2 = poa
  ctx.state.inv_energy = {}
  for i = 1, INVERTERS do ctx.state.inv_energy[i] = energy / INVERTERS end
  tick(ctx, 0)
end

function tick(ctx, dt)
  if dt < 0 then return end
  local step = math.min(dt, 30)
  local previous_day_sec = ctx.state.day_sec
  local clock_day_sec = read_local_day_sec(ctx)
  if clock_day_sec ~= nil then
    ctx.state.day_sec = clock_day_sec
  elseif step > 0 then
    ctx.state.day_sec = (ctx.state.day_sec + step) % DAY_SEC
  end
  if ctx.state.day_sec < previous_day_sec then
    ctx.state.energy_kwh = 0
    ctx.state.export_mwh = 0
    ctx.state.poa_kwh_m2 = 0
    for i = 1, INVERTERS do ctx.state.inv_energy[i] = 0 end
  end

  local day_sec = ctx.state.day_sec
  local irr = bell_irradiance(day_sec)
  local ambient = ambient_at(day_sec)
  local cell_temp = ambient + 25 * (irr / NOON_IRR)
  local factor = math.max(0, 1 + TEMP_COEFF * (cell_temp - 25))
  local active = irr >= IRR_CUTOFF
  local dc_per_inv = active and DC_PER_INV_KWP * (irr / NOON_IRR) * factor or 0
  local ac_per_inv = math.min(INVERTER_AC_KW, math.max(0, dc_per_inv * INVERTER_EFF))

  local surplus = ac_per_inv * INVERTERS - AUX_KW
  local safe_dt = math.max(step, 1)
  local battery_kw = 0
  if surplus > 0.01 and ctx.state.soc < SOC_MAX then
    local room_kwh = ((SOC_MAX - ctx.state.soc) / 100) * ESS_KWH
    battery_kw = math.min(surplus, CHARGE_KW, room_kwh / (safe_dt / 3600))
  elseif surplus < -0.01 and ctx.state.soc > SOC_MIN then
    local available_kwh = ((ctx.state.soc - SOC_MIN) / 100) * ESS_KWH
    battery_kw = -math.min(-surplus, DISCHARGE_KW, available_kwh / (safe_dt / 3600))
  end
  local net = surplus - battery_kw
  local grid_kw = math.max(0, net)
  local grid_import_kw = math.max(0, -net)

  if step > 0 then
    ctx.state.soc = clamp(
      ctx.state.soc + ((battery_kw / ESS_KWH) * 100 * step) / 3600, SOC_MIN, SOC_MAX)
    ctx.state.energy_kwh = ctx.state.energy_kwh + (ac_per_inv * INVERTERS * step) / 3600
    ctx.state.export_mwh = ctx.state.export_mwh + (grid_kw * step) / 3600 / 1000
    ctx.state.poa_kwh_m2 = ctx.state.poa_kwh_m2 + (irr * step) / 3600 / 1000
    for i = 1, INVERTERS do
      ctx.state.inv_energy[i] = (ctx.state.inv_energy[i] or 0) + (ac_per_inv * step) / 3600
    end
  end

  local grid_v = grid_voltage(day_sec)
  local grid_hz = grid_frequency(day_sec)
  local on = ac_per_inv > 0.5
  local vdc = on and 620 + 100 * math.sqrt(irr / NOON_IRR) or 0
  local idc = vdc > 0 and (dc_per_inv * 1000) / vdc or 0
  local inv_temp = ambient + (on and 3 + 20 * (ac_per_inv / INVERTER_AC_KW) or 0)
  local battery_w = battery_kw * 1000
  local bat_v = 48 + 0.12 * ctx.state.soc
  local bat_i = bat_v > 0 and battery_w / bat_v or 0
  local bat_state = battery_w > 10 and 1 or (battery_w < -10 and 2 or 0)
  local out_p = battery_kw < -0.01 and (-battery_kw * 1000) / 3 or 0

  ctx:set("irradiance", round(irr, 0))
  ctx:set("ambient", round(ambient, 1))
  ctx:set("cell_temp", round(cell_temp, 1))
  ctx:set("dc_total_kw", round(dc_per_inv * INVERTERS, 1))
  ctx:set("ac_total_kw", round(ac_per_inv * INVERTERS, 1))
  ctx:set("station_kw", round(math.max(0, surplus), 1))
  ctx:set("pv_total_kw", round(math.max(0, surplus), 1))
  ctx:set("grid_kw", round(grid_kw, 1))
  ctx:set("grid_import_kw", round(grid_import_kw, 1))
  ctx:set("aux_kw", AUX_KW)
  ctx:set("energy_today", round(ctx.state.energy_kwh, 2))
  ctx:set("energy_export", round(ctx.state.export_mwh, 2))
  ctx:set("pr", ctx.state.poa_kwh_m2 > 0
    and round((ctx.state.export_mwh * 1000) / (ctx.state.poa_kwh_m2 * CAPACITY_KWP) * 100, 1)
    or 0)
  ctx:set("grid_v", round(grid_v, 0))
  ctx:set("grid_hz", round(grid_hz, 2))

  for i = 1, INVERTERS do
    local n = tostring(i)
    ctx:set("inv" .. n .. "_kw", round(ac_per_inv, 1))
    ctx:set("inv" .. n .. "_dc_kw", round(dc_per_inv, 1))
    ctx:set("inv" .. n .. "_energy_today", round(ctx.state.inv_energy[i] or 0, 2))
    ctx:set("inv" .. n .. "_vdc", round(vdc, 0))
    ctx:set("inv" .. n .. "_idc", round(idc, 1))
    ctx:set("inv" .. n .. "_vac", round(grid_v, 0))
    ctx:set("inv" .. n .. "_temp", round(inv_temp, 1))
    ctx:set("inv" .. n .. "_load_status", on and 1 or 0)
    ctx:set("inv" .. n .. "_fault", 0)
  end

  ctx:set("soc", round(ctx.state.soc, 2))
  ctx:set("battery_power_w", round(battery_w, 0))
  ctx:set("battery_v", round(bat_v, 2))
  ctx:set("battery_i", round(bat_i, 1))
  ctx:set("bms_temp", round(ambient + 3 + (math.abs(battery_w) / 12000) * 6, 1))
  ctx:set("soh", 98)
  ctx:set("bat_state", bat_state)
  ctx:set("out_p1", round(out_p, 0))
  ctx:set("out_p2", round(out_p, 0))
  ctx:set("out_p3", round(out_p, 0))
  ctx:set("vebus_state", bat_state == 2 and 9
    or (bat_state == 1 and (ctx.state.soc < 80 and 3 or (ctx.state.soc < 92 and 4 or 5))
      or (surplus > 0.01 and ctx.state.soc >= SOC_MAX and 5 or 0)))
  ctx:set("active_in", 0)
  ctx:set("ess_online", 1)
end

function on_tick(ctx, dt)
  tick(ctx, dt)
end

function on_write(ctx, tag, value)
  return false
end
