-- WTP 市政水厂因果模型（移植自 physics-wtp.ts，47 点，14 run/位置位 + cl2_dose_sp 可写）。
-- 流程：取水 → 混凝/澄清 → 3 座重力快滤池 → 清水池 → 3 台送水泵 → 加氯。

local function clamp(x, lo, hi)
  if x < lo then return lo end
  if x > hi then return hi end
  return x
end
local function round3(x)
  return math.floor(x * 1000 + 0.5) / 1000 + 0
end
local function nz(t, seed, amp)
  return amp * (0.5 * math.sin(t * 1.618 + seed * 1.3) + 0.3 * math.sin(t * 3.732 + seed * 2.9) + 0.2 * math.sin(t * 7.113 + seed * 0.7))
end
local function posmod(x, m) return ((x % m) + m) % m end

local TAGS = {
  "intake_flow","raw_tank_level","p101a_run","p101b_run","p101b_fault","xv101_open","raw_turbidity","raw_ph",
  "coag_dose","coag_pump_run","coag_tank_level","flash_mixer_run","floc_speed","clarifier_turbidity","sludge_pump_run",
  "filter1_headloss","filter2_headloss","filter3_headloss","filter1_turbidity","filter2_turbidity","filter3_turbidity",
  "filter1_backwash","filter2_backwash","filter3_backwash","backwash_pump_run","air_blower_run","filtered_flow","fcv201_pos",
  "cl2_dose","cl2_pump_run","clearwell_level","chlorine_residual","treated_ph","treated_turbidity",
  "p301a_run","p301b_run","p301c_run","p301a_speed","distribution_pressure","output_flow",
  "power_kw","energy_kwh","bus_voltage","power_factor","flash_mix_level","clarifier_rake_run","cl2_dose_sp",
}
local WRITABLE = {
  clarifier_rake_run = true, p101a_run = true, p101b_run = true, xv101_open = true, coag_pump_run = true,
  flash_mixer_run = true, sludge_pump_run = true, cl2_pump_run = true, p301a_run = true, p301b_run = true,
  p301c_run = true, air_blower_run = true, backwash_pump_run = true, fcv201_pos = true,
}
local FAULT_PERIOD = 300
local FAULT_LEN = 110
local DT_CAP = 30

local function initial()
  local v = {}
  for _, name in ipairs(TAGS) do v[name] = 0 end
  v.raw_tank_level = 58
  v.coag_tank_level = 71
  v.clearwell_level = 64
  v.xv101_open = 1
  v.filter1_headloss = 0.9
  v.filter2_headloss = 2.25
  v.filter3_headloss = 1.5
  v.energy_kwh = 184220
  v.fcv201_pos = 46
  v.p301a_speed = 48.5
  v.chlorine_residual = 1.15
  v.cl2_dose_sp = 1.7
  return v
end

function on_init(ctx)
  local s = ctx.state
  s.v = initial()
  s.manual = {}
  s.backwash_left = { 0, 0, 0 }
  s.t = 0
  on_tick(ctx, 0)
end

local function cmd(manual, name, auto)
  local m = manual[name]
  if m ~= nil then return m end
  return auto
end

function on_tick(ctx, dt)
  local s = ctx.state
  local step = math.min(dt, DT_CAP)
  s.t = s.t + step
  local t = s.t
  local v = s.v
  local manual = s.manual
  local bw = s.backwash_left

  v.raw_turbidity = 14 + 7 * math.sin(t / 260) + nz(t, 101, 0.3)
  v.raw_ph = 7.35 + 0.15 * math.sin(t / 400) + nz(t, 102, 0.01)

  local phase = posmod(t - 25, FAULT_PERIOD)
  local fault = (t > 25 and phase < FAULT_LEN) and 1 or 0
  v.p101b_fault = fault
  local valve = cmd(manual, "xv101_open", 1)
  v.xv101_open = valve
  v.p101a_run = cmd(manual, "p101a_run", 1)
  local lead_needs_help = (v.raw_tank_level < 45) or (v.p101b_run ~= 0 and v.raw_tank_level < 62)
  v.p101b_run = fault ~= 0 and 0 or cmd(manual, "p101b_run", lead_needs_help and 1 or 0)
  local pumps = v.p101a_run + v.p101b_run
  v.intake_flow = math.max(0, (1180 * pumps + nz(t, 103, 8)) * valve)

  local treat = math.max(0, 1500 + 45 * (v.raw_tank_level - 55))
  v.raw_tank_level = clamp(v.raw_tank_level + ((v.intake_flow - treat) / 2400) * step * 0.25, 3, 99)

  v.coag_pump_run = cmd(manual, "coag_pump_run", treat > 50 and 1 or 0)
  v.coag_dose = (16 + 0.65 * v.raw_turbidity + nz(t, 104, 0.2)) * v.coag_pump_run
  v.coag_tank_level = clamp(v.coag_tank_level - 0.004 * v.coag_pump_run * step, 8, 100)
  if v.coag_tank_level < 12 then v.coag_tank_level = 92 end
  v.flash_mixer_run = cmd(manual, "flash_mixer_run", 1)
  v.flash_mix_level = 78 + 0.004 * (treat - 1600) + 1.5 * math.sin(t / 40) + nz(t, 105, 0.2)
  v.clarifier_rake_run = cmd(manual, "clarifier_rake_run", 1)
  v.floc_speed = 4.2 + 0.4 * math.sin(t / 90) + nz(t, 106, 0.03)
  local dosed = (v.coag_pump_run ~= 0) and (v.flash_mixer_run ~= 0)
  v.clarifier_turbidity = math.max(0.2, v.raw_turbidity * (dosed and 0.11 or 0.55) + nz(t, 107, 0.08))
  v.sludge_pump_run = cmd(manual, "sludge_pump_run", (t % 180 < 50) and 1 or 0)

  local washing = false
  local seeds = { 111, 112, 113 }
  for i = 1, 3 do
    local hl = "filter" .. i .. "_headloss"
    local bwtag = "filter" .. i .. "_backwash"
    if bw[i] > 0 then
      bw[i] = bw[i] - step
      v[hl] = math.max(0.35, v[hl] - 0.03 * step)
      v[bwtag] = 1
      washing = true
    else
      v[bwtag] = 0
      v[hl] = v[hl] + 0.0042 * step * (1 + 0.25 * (i - 1))
      if v[hl] > 2.45 and not washing and bw[1] <= 0 and bw[2] <= 0 and bw[3] <= 0 then
        bw[i] = 75
      end
    end
    local turb = 0.06 + 0.07 * v[hl] + v.clarifier_turbidity * 0.02
    v["filter" .. i .. "_turbidity"] = v[bwtag] ~= 0 and 0 or math.max(0.02, turb + nz(t, seeds[i], 0.005))
  end
  local any_wash = bw[1] > 0 or bw[2] > 0 or bw[3] > 0
  v.backwash_pump_run = cmd(manual, "backwash_pump_run", washing and 1 or 0)
  local blower_auto = 0
  for i = 1, 3 do if bw[i] > 15 and bw[i] < 75 then blower_auto = 1 end end
  v.air_blower_run = cmd(manual, "air_blower_run", blower_auto)
  local off = 0
  for i = 1, 3 do if bw[i] > 0 then off = off + 1 end end
  local online = 3 - off
  v.filtered_flow = math.max(0, ((treat * online) / 3) * 0.985 + nz(t, 114, 6))
  v.fcv201_pos = clamp(cmd(manual, "fcv201_pos", 30 + 0.012 * v.filtered_flow), 0, 100)

  local demand = (1230 + 260 * math.sin(t / 220) + nz(t, 115, 10)) * (v.clearwell_level < 25 and 0.6 or 1)
  v.p301a_run = cmd(manual, "p301a_run", 1)
  v.p301b_run = cmd(manual, "p301b_run", (demand > 1150 or v.clearwell_level > 80) and 1 or 0)
  v.p301c_run = cmd(manual, "p301c_run", 0)
  local hl_pumps = v.p301a_run + v.p301b_run + v.p301c_run
  v.output_flow = hl_pumps > 0 and (math.min(demand, 1050 * hl_pumps) + nz(t, 116, 5)) or 0
  v.clearwell_level = clamp(v.clearwell_level + ((v.filtered_flow - v.output_flow) / 3000) * step * 0.2, 2, 99.5)
  v.p301a_speed = (44 + 4 * math.sin(t / 220) + nz(t, 117, 0.1)) * v.p301a_run
  if hl_pumps > 0 then
    v.distribution_pressure = math.max(0, 1.1 + 1.55 * hl_pumps - 0.00025 * v.output_flow + nz(t, 118, 0.03))
  else
    v.distribution_pressure = 0.4
  end

  v.cl2_pump_run = cmd(manual, "cl2_pump_run", 1)
  v.cl2_dose = (v.cl2_dose_sp + 0.1 * math.sin(t / 150) + nz(t, 119, 0.02)) * v.cl2_pump_run
  local target = (1.15 * v.cl2_dose) / 1.7
  v.chlorine_residual = v.chlorine_residual + (target - v.chlorine_residual) * 0.01 * step
  v.treated_ph = 7.6 + 0.08 * math.sin(t / 300) + nz(t, 120, 0.01)
  v.treated_turbidity = ((v.filter1_turbidity + v.filter2_turbidity + v.filter3_turbidity) / math.max(1, online)) * 0.8

  local kw = 75 * pumps + 110 * hl_pumps * (0.8 + (0.2 * v.p301a_speed) / 50) + 22 * v.backwash_pump_run
    + 30 * v.air_blower_run + 7.5 * v.flash_mixer_run + 4 * v.sludge_pump_run + 38
  v.power_kw = kw + nz(t, 121, 2)
  v.energy_kwh = v.energy_kwh + (v.power_kw * step) / 3600 * 60
  v.bus_voltage = 400 + 3 * math.sin(t / 50) + nz(t, 122, 0.4)
  v.power_factor = 0.93 + 0.02 * math.sin(t / 120) + nz(t, 123, 0.002)

  for _, name in ipairs(TAGS) do
    ctx:set(name, round3(v[name]))
  end
end

function on_write(ctx, tag, value)
  local s = ctx.state
  if tag == "cl2_dose_sp" then
    if type(value) ~= "number" then return false end
    s.v.cl2_dose_sp = clamp(value, 0, 5)
    return true
  end
  if WRITABLE[tag] then
    local num
    if value == true then num = 1 elseif value == false then num = 0 elseif type(value) == "number" then num = value else return false end
    s.manual[tag] = num
    s.v[tag] = num
    return true
  end
  return false
end
