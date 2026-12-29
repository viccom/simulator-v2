-- 增压泵站因果模型（移植自 physics-verticals.ts 的 vsd_model）。
-- 恒压母管 4.5 bar；2×VLT FC 302(37kW) + 2×ACS580(45kW)；P-02 每 540s 过流跳闸 120s。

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
local function ramp(cur, target, rate, dt)
  local d = target - cur
  local maxd = rate * dt
  if d > maxd then return cur + maxd end
  if d < -maxd then return cur - maxd end
  return target
end

local SQRT3_400 = math.sqrt(3) * 400
local VSD_SP = 4.5
local PUMPS = {
  { rated = 37, trip = 13 },
  { rated = 37, trip = 13 },
  { rated = 45, trip = 2310 },
  { rated = 45, trip = 2310 },
}

function on_init(ctx)
  local s = ctx.state
  s.t = 0
  s.hz = { 0, 0, 0, 0 }
  s.temp = { 40, 40, 40, 40 }
  s.lvl = 68
  s.pd = VSD_SP
  on_tick(ctx, 0)
end

function on_tick(ctx, dt)
  local s = ctx.state
  s.t = s.t + dt
  local t = s.t
  local v = {}
  local demand = 300 + 120 * math.sin(t / 240) + 30 * math.sin(t / 37) + nz(t, 61, 3)
  local c = t % 540
  local p2_trip = c >= 300 and c < 420
  local want = demand < 190 and 1 or (demand < 360 and 2 or 3)
  local avail = {}
  for i = 1, 4 do if not (i == 2 and p2_trip) then avail[#avail + 1] = i end end
  local duty = {}
  for i = 1, math.min(want, #avail) do duty[avail[i]] = true end
  local lag = 0
  for i = 1, 4 do if duty[i] and s.hz[i] < 28 then lag = lag + 1 end end
  local target_pd = VSD_SP - 0.45 * lag + 0.04 * math.sin(t / 23)
  s.pd = s.pd + (target_pd - s.pd) * 0.25 * dt + nz(t, 62, 0.006)
  local flow = math.max(0, demand * math.min(1, s.pd / VSD_SP))
  v.flow = flow
  local nduty = 0
  for i = 1, 4 do if duty[i] then nduty = nduty + 1 end end
  local qeach = flow / math.max(1, nduty)
  local total_kw = 0
  for i = 1, 4 do
    local p = PUMPS[i]
    local tripped = (i == 2 and p2_trip)
    local hz_target = duty[i] and clamp(33 + (15 * qeach) / 190, 30, 50) or 0
    if tripped then
      s.hz[i] = 0
    else
      s.hz[i] = math.max(0, ramp(s.hz[i], hz_target, 2.5, dt) + (hz_target > 0 and nz(t, 63 + i, 0.05) or 0))
    end
    local f = s.hz[i]
    local kw = f > 0.5 and (p.rated * 0.82 * (f / 50) ^ 3 + 1.2) or 0
    local kw_out = kw + (kw > 0 and nz(t, 67 + i, 0.1) or 0)
    s.temp[i] = s.temp[i] + (36 + 0.9 * kw - s.temp[i]) * 0.01 * dt
    v["p" .. i .. "_run"] = f > 0.5 and 1 or 0
    v["p" .. i .. "_fault"] = tripped and 1 or 0
    v["p" .. i .. "_hz"] = f
    v["p" .. i .. "_rpm"] = f * 29.6
    v["p" .. i .. "_amp"] = kw > 0 and ((kw * 1000) / (SQRT3_400 * 0.86 * 0.94) + 9) or 0
    v["p" .. i .. "_kw"] = kw_out
    v["p" .. i .. "_temp"] = s.temp[i]
    v["p" .. i .. "_dc"] = 561 - 0.15 * kw + nz(t, 71 + i, 0.8)
    v["p" .. i .. "_code"] = tripped and p.trip or 0
    total_kw = total_kw + kw_out
  end
  v.kw = total_kw
  v.sec = flow > 20 and (total_kw / flow) or 0
  v.ps = 0.35 + 0.006 * s.lvl - 0.0003 * flow + nz(t, 75, 0.004)
  local inflow = 300 + 40 * math.sin(t / 600)
  s.lvl = clamp(s.lvl + ((inflow - flow) / 2500) * dt * 0.3, 5, 99)
  v.lvl = s.lvl
  v.sp = VSD_SP
  v.pd = s.pd

  for tag, value in pairs(v) do
    ctx:set(tag, round(value, 3))
  end
end
