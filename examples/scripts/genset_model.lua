-- Genset House 因果模型（移植自 physics-verticals.ts 的 genset_model）。
-- A 区：PLN 市电 + DSE7320 AMF（GEN-01）；B 区：2×1000kVA 同步并联（GEN-02 常运，GEN-03 按负荷起停）。

local function clamp(x, lo, hi)
  if x < lo then return lo end
  if x > hi then return hi end
  return x
end

local function round(x, n)
  local f = 10 ^ n
  return math.floor(x * f + 0.5) / f
end

local function nz(t, seed, amp)
  return amp * (0.5 * math.sin(t * 1.618 + seed * 1.3)
    + 0.3 * math.sin(t * 3.732 + seed * 2.9)
    + 0.2 * math.sin(t * 7.113 + seed * 0.7))
end

-- 一阶趋近：rate = 每秒最大变化（ramp(cur, target, rate, dt)）
local function ramp(cur, target, rate, dt)
  local d = target - cur
  local maxd = rate * dt
  if d > maxd then return cur + maxd end
  if d < -maxd then return cur - maxd end
  return target
end

local function posmod(x, m)
  return ((x % m) + m) % m
end

function on_init(ctx)
  local s = ctx.state
  s.t = 0
  s.g1 = { rpm = 0, ct = 42, fuel = 64, hours = 1268.4 }
  s.g2 = { rpm = 1500, ct = 84, fuel = 78, hours = 12483.7 }
  s.g3 = { rpm = 0, ct = 40, fuel = 71, hours = 11906.2 }
  s.phase = "off"
  s.tmr = 0
  s.sync_angle = 140
  on_tick(ctx, 0)
end

function on_tick(ctx, dt)
  local s = ctx.state
  s.t = s.t + dt
  local t = s.t
  local v = {}

  -- A 区
  local c = t % 720
  local mains = not (c >= 480 and c < 630)
  v.m_ok = mains and 1 or 0
  v.m_v = mains and (400 + 4 * math.sin(t / 90) + nz(t, 1, 0.6)) or 0
  v.m_hz = mains and (50 + 0.03 * math.sin(t / 41) + nz(t, 2, 0.01)) or 0
  v.g1_auto = 1
  local since_fail = c - 480
  local g1_run = c >= 485 and c < 720
  local cranking = c >= 485 and c < 489
  local on_load = c >= 500 and c < 660
  v.qg1 = on_load and 1 or 0
  v.qm = (mains and not on_load) and 1 or 0
  local load_a = 245 + 35 * math.sin(t / 170) + nz(t, 3, 2)
  v.load_a_kw = (v.qm == 1 or v.qg1 == 1) and load_a or 0
  v.g1_run = (g1_run and not cranking) and 1 or 0
  local rpm_target = (g1_run and not cranking) and 1500 or (cranking and 220 or 0)
  s.g1.rpm = math.max(0, ramp(s.g1.rpm, rpm_target, 600, dt) + (g1_run and nz(t, 4, 3) or 0))
  local up = s.g1.rpm > 1400
  local dip = on_load and since_fail < 22
  v.g1_hz = s.g1.rpm / 30 + (up and nz(t, 5, 0.02) or 0) - (dip and 0.4 or 0)
  v.g1_v = up and (400 + nz(t, 6, 0.8) - (dip and 14 or 0)) or (s.g1.rpm / 1500) * 380
  v.g1_kw = on_load and load_a or 0
  v.g1_rpm = s.g1.rpm
  v.g1_oil = g1_run and (420 - 0.12 * s.g1.ct + nz(t, 7, 3)) * math.min(1, s.g1.rpm / 1500) or 0
  s.g1.ct = ramp(s.g1.ct, g1_run and (78 + 0.04 * v.g1_kw) or 42, g1_run and 0.6 or 0.08, dt)
  v.g1_ct = s.g1.ct
  v.g1_batt = cranking and (22.4 + nz(t, 8, 0.1)) or ((g1_run and 27.6 or 26.9) + nz(t, 9, 0.03))
  if g1_run then
    s.g1.fuel = s.g1.fuel - (0.012 + 0.00008 * v.g1_kw) * dt
    s.g1.hours = s.g1.hours + dt / 3600
  end
  if s.g1.fuel < 18 then s.g1.fuel = 92 end
  v.g1_fuel = s.g1.fuel
  v.g1_hours = s.g1.hours

  -- B 区
  local load_b = 700 + 230 * math.sin(t / 260) + 60 * math.sin(t / 47) + nz(t, 10, 6)
  v.load_b_kw = load_b
  s.tmr = s.tmr + dt
  local slip = math.max(0.04, 0.22 - 0.012 * s.tmr)
  local ph = s.phase
  if dt > 0 then
    if ph == "off" and load_b > 640 then
      s.phase = "start"; s.tmr = 0
    elseif ph == "start" and s.tmr > 12 then
      s.phase = "sync"; s.tmr = 0
      s.sync_angle = -170 + 340 * ((math.sin(7 * 12.9898) * 43758.5453) % 1)  -- 确定性初值
    elseif ph == "sync" then
      s.sync_angle = s.sync_angle + 360 * slip * dt
      if s.sync_angle > 180 then s.sync_angle = s.sync_angle - 360 end
      if s.sync_angle < -180 then s.sync_angle = s.sync_angle + 360 end
      if s.tmr > 8 and math.abs(s.sync_angle) < 8 then s.phase = "load"; s.tmr = 0 end
    elseif ph == "load" and s.tmr > 15 then
      s.phase = "run"; s.tmr = 0
    elseif ph == "run" and load_b < 520 and s.tmr > 60 then
      s.phase = "unload"; s.tmr = 0
    elseif ph == "unload" and s.tmr > 12 then
      s.phase = "cool"; s.tmr = 0
    elseif ph == "cool" and s.tmr > 45 then
      s.phase = "off"; s.tmr = 0
    end
    ph = s.phase
  end
  ph = s.phase
  local g3_brk = (ph == "load" or ph == "run" or ph == "unload")
  local share3 = 0
  if ph == "load" then share3 = (0.5 * s.tmr) / 15
  elseif ph == "run" then share3 = 0.5
  elseif ph == "unload" then share3 = 0.5 * (1 - s.tmr / 12) end
  local bus_hz = 50 + 0.05 * math.sin(t / 33) + nz(t, 11, 0.01)
  local bus_v = 400 + 2 * math.sin(t / 71) + nz(t, 12, 0.5)
  v.bus_hz = bus_hz
  v.bus_v = bus_v
  local gstates = { [2] = s.g2, [3] = s.g3 }
  for k = 2, 3 do
    local st = gstates[k]
    local brk = (k == 2) or g3_brk
    local share = (k == 2) and (1 - share3) or share3
    local running = (k == 2) or (ph ~= "off")
    v["g" .. k .. "_run"] = running and 1 or 0
    v["g" .. k .. "_brk"] = brk and 1 or 0
    st.rpm = math.max(0, ramp(st.rpm, running and 1500 or 0, 300, dt) + (running and nz(t, 13 + k, 2) or 0))
    local kw = brk and math.max(0, load_b * share + nz(t, 15 + k, 3)) or 0
    v["g" .. k .. "_rpm"] = st.rpm
    v["g" .. k .. "_kw"] = kw
    v["g" .. k .. "_share"] = (kw / 800) * 100
    if brk then
      v["g" .. k .. "_hz"] = bus_hz
      v["g" .. k .. "_v"] = bus_v + nz(t, 17 + k, 0.4)
    else
      v["g" .. k .. "_hz"] = st.rpm / 30 + (ph == "sync" and slip or 0)
      v["g" .. k .. "_v"] = math.min(1, st.rpm / 1500) * (ph == "sync" and 403 or 400) + (running and nz(t, 19 + k, 0.5) or 0)
    end
    v["g" .. k .. "_oil"] = running and (450 - 0.15 * st.ct + nz(t, 21 + k, 3)) * math.min(1, st.rpm / 1500) or 0
    st.ct = ramp(st.ct, running and (78 + (k == 2 and 0.02 or 0.042) * kw) or 40, running and 0.4 or 0.06, dt)
    v["g" .. k .. "_ct"] = st.ct
    v["g" .. k .. "_batt"] = (running and 27.5 or 26.8) + nz(t, 23 + k, 0.03)
    if running then
      st.fuel = st.fuel - (0.004 + 0.00002 * kw) * dt
      st.hours = st.hours + dt / 3600
    end
    if st.fuel < 22 then st.fuel = 95 end
    v["g" .. k .. "_fuel"] = st.fuel
    v["g" .. k .. "_hours"] = st.hours
  end
  local syncing = (ph == "sync")
  v.sync_slip = syncing and (slip + nz(t, 27, 0.004)) or 0
  v.sync_phase = syncing and s.sync_angle or 0
  v.sync_dv = syncing and math.abs(v.g3_v - bus_v) or 0

  for tag, value in pairs(v) do
    ctx:set(tag, round(value, 3))
  end
end
