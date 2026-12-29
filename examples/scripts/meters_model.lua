-- MDP-01 电能计量因果模型（移植自 hmi-studio-v2 physics-verticals.ts 的 meters_model）。
-- 只读因果量：进线 PM5560 + 5×PM5100 馈线 + 2×PX3 机柜 PDU → IT 负荷/PUE。
-- 与 TS 同口径：确定性伪噪声 nz（三路不可通约正弦叠加），无随机源。

local function clamp(x, lo, hi)
  if x < lo then return lo end
  if x > hi then return hi end
  return x
end

local function round(x, n)
  local f = 10 ^ n
  return math.floor(x * f + 0.5) / f
end

-- 确定性伪噪声：均值 0、幅度 ≈ ±amp，连续无周期重合（与 TS nz 同形）。
local function nz(t, seed, amp)
  return amp * (0.5 * math.sin(t * 1.618 + seed * 1.3)
    + 0.3 * math.sin(t * 3.732 + seed * 2.9)
    + 0.2 * math.sin(t * 7.113 + seed * 0.7))
end

local SQRT3_400 = math.sqrt(3) * 400
local ENERGY_ACCEL = 20
local DMD_WINDOW = 90
local FEEDER_INIT_KWH = { 1402118, 1377904, 1120655, 512380, 241906 }

local FEEDERS = {
  { k = "f1", base = 150, amp = 6, tau = 130, pf = 0.985, thdi = 4.2, nzamp = 0.6, seed = 31 },
  { k = "f2", base = 142, amp = 5, tau = 150, ph = 1, pf = 0.983, thdi = 4.6, nzamp = 0.6, seed = 32 },
  { k = "f3", base = 55, amp = 85, pf = 0.86, pfk = 0.04, thdi = 24, thdik = 10, nzamp = 1.5, seed = 33 },
  { k = "f4", base = 40, amp = 5, tau = 95, pf = 0.89, thdi = 11, nzamp = 0.6, seed = 34 },
  { k = "f5", base = 21, amp = 2, tau = 400, pf = 0.92, thdi = 17, nzamp = 0.3, seed = 35 },
}

function on_init(ctx)
  local s = ctx.state
  s.t = 0
  s.in_kwh = 4812330
  s.pdu1_kwh = 38214.6
  s.pdu2_kwh = 51087.3
  s.pdu1_temp = 23.2
  s.pdu2_temp = 23.6
  s.f_kwh = {}
  for i = 1, 5 do s.f_kwh[i] = FEEDER_INIT_KWH[i] end
  s.dmd = {}
  on_tick(ctx, 0)
end

function on_tick(ctx, dt)
  local s = ctx.state
  s.t = s.t + dt
  local t = s.t
  local v = {}
  local stage = 0.55 + 0.45 * (0.5 + 0.5 * math.sin(t / 210))
  local vln = {}
  local phases = { 0, 2.1, 4.2 }
  for i = 1, 3 do
    vln[i] = 230.5 + 1.2 * math.sin(t / 200 + phases[i]) + nz(t, 45 + i, 0.15)
  end

  local kw_sum, kvar_sum, thdi_sum = 0, 0, 0
  for i = 1, 5 do
    local f = FEEDERS[i]
    local kw
    if f.tau then
      kw = f.base + f.amp * math.sin(t / f.tau + (f.ph or 0)) + nz(t, f.seed, f.nzamp)
    else
      kw = f.base + f.amp * stage + nz(t, f.seed, f.nzamp)
    end
    local pf = clamp(f.pf + (f.pfk and f.pfk * stage or 0) + nz(t, f.seed + 5, 0.002), 0.5, 1)
    local thdi = f.thdi + (f.thdik and f.thdik * stage or 0)
    s.f_kwh[i] = s.f_kwh[i] + ((kw * dt) / 3600) * ENERGY_ACCEL
    v[f.k .. "_kw"] = kw
    v[f.k .. "_kwh"] = s.f_kwh[i]
    v[f.k .. "_pf"] = pf
    v[f.k .. "_i"] = (kw * 1000) / (SQRT3_400 * pf)
    v[f.k .. "_thdi"] = thdi + nz(t, f.seed + 10, 0.2)
    kw_sum = kw_sum + kw
    kvar_sum = kvar_sum + kw * math.tan(math.acos(pf))
    thdi_sum = thdi_sum + thdi * kw
  end

  local kw_in = kw_sum * 1.015
  local kvar_in = kvar_sum * 1.02
  local pf_in = kw_in / math.sqrt(kw_in * kw_in + kvar_in * kvar_in)
  local i_avg = (kw_in * 1000) / (SQRT3_400 * pf_in)
  local i_bias = { 0.03, -0.02, -0.01 }
  for ph = 1, 3 do
    v["in_v" .. ph] = vln[ph]
    v["in_i" .. ph] = i_avg * (1 + i_bias[ph]) + nz(t, 49 + ph, 1.5)
  end
  v.in_kw = kw_in
  v.in_kvar = kvar_in
  v.in_pf = pf_in
  v.in_hz = 50 + 0.03 * math.sin(t / 45) + nz(t, 52, 0.01)
  v.in_thdv = 2.4 + 1.6 * stage + nz(t, 53, 0.05)
  v.in_thdi = thdi_sum / kw_sum + nz(t, 54, 0.2)
  s.in_kwh = s.in_kwh + ((kw_in * dt) / 3600) * ENERGY_ACCEL
  v.in_kwh = s.in_kwh
  -- 滑窗需量（时间窗，非样本数）
  table.insert(s.dmd, { t = t, kw = kw_in })
  while #s.dmd > 0 and (t - s.dmd[1].t) > DMD_WINDOW do table.remove(s.dmd, 1) end
  local dsum = 0
  for _, x in ipairs(s.dmd) do dsum = dsum + x.kw end
  v.in_dmd = dsum / #s.dmd

  -- 机架 PDU
  local job = clamp(math.sin(t / 75) * 1.6 - 0.4, 0, 1)
  for r = 1, 2 do
    local base = r == 1 and 14.2 or 17.5
    local vin = vln[r] + nz(t, 55 + r, 0.1)
    local amps = base + (r == 2 and 9.5 * job or 0.8 * math.sin(t / 60)) + nz(t, 57 + r, 0.1)
    local kw = (vin * amps * 0.97) / 1000
    if r == 1 then
      s.pdu1_kwh = s.pdu1_kwh + ((kw * dt) / 3600) * ENERGY_ACCEL
    else
      s.pdu2_kwh = s.pdu2_kwh + ((kw * dt) / 3600) * ENERGY_ACCEL
    end
    local temp0 = r == 1 and s.pdu1_temp or s.pdu2_temp
    local target = 23.2 + (r == 2 and 2.6 * job or 0) + 0.3 * math.sin(t / 300)
    local temp = temp0 + (target - temp0) * 0.02 * dt
    if r == 1 then s.pdu1_temp = temp else s.pdu2_temp = temp end
    v["pdu" .. r .. "_v"] = vin
    v["pdu" .. r .. "_i"] = amps
    v["pdu" .. r .. "_kw"] = kw
    v["pdu" .. r .. "_kwh"] = r == 1 and s.pdu1_kwh or s.pdu2_kwh
    v["pdu" .. r .. "_temp"] = temp
    v["pdu" .. r .. "_rh"] = 52 + 3 * math.sin(t / 500 + r) + nz(t, 59 + r, 0.2)
  end
  v.it_kw = (v.f1_kw + v.f2_kw) * 0.955
  v.pue = kw_in / v.it_kw

  for tag, value in pairs(v) do
    ctx:set(tag, round(value, 3))
  end
end
