-- 包装线 Line 2 因果模型（移植自 physics-verticals.ts 的 packaging_model）。
-- M1 灌装/M2 封盖/M3 贴标/M4 装箱 + G120 输送；缓冲缺料/堵塞；OEE 按班次累计。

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
  return amp * (0.5 * math.sin(t * 1.618 + seed * 1.3) + 0.3 * math.sin(t * 3.732 + seed * 2.9) + 0.2 * math.sin(t * 7.113 + seed * 0.7))
end
local function posmod(x, m) return ((x % m) + m) % m end

local MACHINES = {
  { k = "m1", rated = 300, rej = 0.003, a0 = 0.91, p0 = 0.94, period = 660, dur = 35, off = 300, code = 31 },
  { k = "m2", rated = 330, rej = 0.005, a0 = 0.93, p0 = 0.92, period = 480, dur = 40, off = 120, code = 32 },
  { k = "m3", rated = 330, rej = 0.008, a0 = 0.88, p0 = 0.93, period = 360, dur = 55, off = 200, code = 32 },
  { k = "m4", rated = 336, rej = 0.002, a0 = 0.90, p0 = 0.92, period = 540, dur = 45, off = 420, code = 31 },
}
local BUFFER = { 150, 150, 300 }
local BOTTLES_PER_CASE = 24
local SHIFT_PLAN = 8 * 60 * 300 * 0.85
local SHIFT_SEC = 8 * 3600
local SHIFT_ELAPSED0 = 2400

function on_init(ctx)
  local s = ctx.state
  s.t = 0
  s.elapsed = 0
  s.buf = { BUFFER[1] * 0.5, BUFFER[2] * 0.5, BUFFER[3] * 0.5 }
  s.acc = {}
  s.code_min = { dt_jam = 0, dt_material = 0, dt_flow = 0, dt_other = 0 }
  s.m1_bowl = 62
  s.m3_stock = 71
  s.g120_hz = 0
  -- 回填班次累计器（像线已跑过 SHIFT_ELAPSED0 秒）
  local el = SHIFT_ELAPSED0
  s.elapsed = el
  local down = 0
  for i = 1, 4 do
    local m = MACHINES[i]
    local per = (m.k == "m4") and BOTTLES_PER_CASE or 1
    local run = el * m.a0
    local total = ((run * m.rated) / 60) * m.p0 / per
    s.acc[i] = { runS = run, total = total, rej = total * m.rej, downS = el - run }
    down = down + s.acc[i].downS
  end
  down = down / 60
  s.code_min = { dt_jam = down * 0.31, dt_material = down * 0.38, dt_flow = down * 0.24, dt_other = down * 0.07 }
  on_tick(ctx, 0)
end

local function per_of(m) return (m.k == "m4") and BOTTLES_PER_CASE or 1 end

local function machine_outputs(m, a, state, speed, elapsed)
  local p = per_of(m)
  local planned = math.max(1, elapsed)
  local avail = math.min(1, a.runS / planned)
  local perf = math.min(1, ((a.total * p * 60) / m.rated) / math.max(1, a.runS))
  local qual = 1 - a.rej / math.max(1, a.total)
  local speed_out = speed / p
  local v = {}
  v[m.k .. "_run"] = state == 0 and 1 or 0
  v[m.k .. "_fault"] = (state == 31 or state == 32 or state == 41) and 1 or 0
  v[m.k .. "_code"] = state
  v[m.k .. "_speed"] = speed_out
  v[m.k .. "_cycle"] = speed > 1 and ((m.k == "m4") and 60 / speed_out or 60000 / speed) or 0
  v[m.k .. "_good"] = math.floor(a.total - a.rej)
  v[m.k .. "_rej"] = math.floor(a.rej)
  v[m.k .. "_avail"] = avail * 100
  v[m.k .. "_perf"] = perf * 100
  v[m.k .. "_qual"] = qual * 100
  v[m.k .. "_oee"] = avail * perf * qual * 100
  v[m.k .. "_down"] = a.downS / 60
  return v
end

function on_tick(ctx, dt)
  local s = ctx.state
  s.t = s.t + dt
  local t = s.t
  local v = {}
  local new_elapsed = (SHIFT_ELAPSED0 + t) % SHIFT_SEC
  if new_elapsed < s.elapsed - 60 then
    -- 班次回绕：重新回填为 0 起点（简化：只清 acc）
    s.elapsed = 0
    for i = 1, 4 do s.acc[i] = { runS = 0, total = 0, rej = 0, downS = 0 } end
    s.code_min = { dt_jam = 0, dt_material = 0, dt_flow = 0, dt_other = 0 }
  end
  s.elapsed = new_elapsed
  local elapsed = s.elapsed
  local n = #MACHINES
  local flows = {}
  for i = 1, n do
    local m = MACHINES[i]
    local faulted = t > m.off and posmod(t - m.off, m.period) < m.dur
    local infeed = i > 1 and s.buf[i - 1] or math.huge
    local outfeed_full = i < n and s.buf[i] >= BUFFER[i] * 0.98
    local starved = infeed < 1
    local state = faulted and m.code or (starved and 10 or (outfeed_full and 20 or 0))
    local fill = i == 1 and 1 or s.buf[i - 1] / BUFFER[i - 1]
    local speed = state == 0 and (m.rated * m.p0 * (i == 1 and 1 or math.min(1, 0.35 + 1.3 * fill)) * (1 + nz(t, 80 + i, 0.004))) or 0
    local bottles = (speed / 60) * dt
    if i > 1 then bottles = math.min(bottles, s.buf[i - 1]); s.buf[i - 1] = s.buf[i - 1] - bottles end
    if i < n then s.buf[i] = s.buf[i] + bottles end
    flows[i] = bottles
    local a = s.acc[i]
    if state == 0 then
      a.runS = a.runS + dt
    else
      a.downS = a.downS + dt
      local bucket = (state == 31) and "dt_jam" or (state == 32) and "dt_material" or ((state == 10 or state == 20) and "dt_flow" or "dt_other")
      s.code_min[bucket] = s.code_min[bucket] + dt / 60
    end
    a.total = a.total + bottles / per_of(m)
    a.rej = a.rej + (bottles / per_of(m)) * m.rej
    local out = machine_outputs(m, a, state, speed, elapsed)
    for kk, vv in pairs(out) do v[kk] = vv end
  end

  local dump = (v.m1_run == 1 and (t % 97 < 1)) and (4 * math.min(1, dt)) or 0
  s.m1_bowl = clamp(s.m1_bowl + (62 - s.m1_bowl) * 0.05 * dt + nz(t, 90, 0.3) - dump, 20, 90)
  v.m1_bowl = s.m1_bowl
  v.m1_temp = 21.5 + 0.8 * math.sin(t / 400) + nz(t, 91, 0.03)
  local wear = posmod(t - 120, 480) / 480
  v.m2_torque = (v.m2_run == 1) and (180 + 55 * wear + nz(t, 92, 3)) or 0
  if v.m3_run == 1 then s.m3_stock = s.m3_stock - 0.012 * dt end
  if v.m3_code == 32 then s.m3_stock = 100 end
  s.m3_stock = math.max(0, s.m3_stock)
  v.m3_stock = s.m3_stock
  local conv = (v.m3_run == 1) or (v.m4_run == 1)
  local hz_target = conv and (32 + (14 * s.buf[3]) / BUFFER[3]) or 0
  s.g120_hz = s.g120_hz + (hz_target - s.g120_hz) * math.min(1, 0.8 * dt)
  local g_run = s.g120_hz > 1 and 1 or 0
  local load = 0.55 + (0.35 * s.buf[3]) / BUFFER[3]
  v.g120_run = g_run
  v.g120_fault = 0
  v.g120_hz = s.g120_hz
  v.g120_rpm = s.g120_hz * 28.8
  v.g120_torque = load * 100 * g_run + (nz(t, 93, 0.5) * g_run)
  v.g120_kw = (2.2 * load * s.g120_hz) / 50
  v.g120_amp = (2.1 + 4.3 * load) * g_run + (nz(t, 94, 0.02) * g_run)

  local line_out = v.m4_good * BOTTLES_PER_CASE
  v.line_output = line_out
  v.line_plan = SHIFT_PLAN
  v.line_rate = dt > 0 and (flows[n] / dt) * 60 or 0
  local ideal = (math.max(1, elapsed) * 300) / 60
  v.line_oee = math.min(100, (line_out / ideal) * 100)
  v.dt_jam = s.code_min.dt_jam
  v.dt_material = s.code_min.dt_material
  v.dt_flow = s.code_min.dt_flow
  v.dt_other = s.code_min.dt_other

  for tag, value in pairs(v) do
    ctx:set(tag, round(value, 3))
  end
end
