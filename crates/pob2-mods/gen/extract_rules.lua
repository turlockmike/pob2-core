#!/usr/bin/env luajit
-- pob2-mods rule extractor (CAP-03 §6.2, §6.3): boots PoB2 headless from the vendored fork,
-- loads a fresh (uncached) Modules/ModParser.lua and writes its rule tables as deterministic
-- JSON (packs/parser-rules.json). The Rust parser (crates/pob2-mods/src/parser.rs) runs
-- PoB2's own scan/parseMod algorithm over these tables, so no rule is hand-copied.
--
-- Lua-function rules (specialModList, modTagList, preFlagList) are compiled to templates by
-- probing: each function is called with chosen capture values, and its output is fitted to
--   * numeric leaves: exact affine forms over numeric captures ((c.x + b) / d, x * a + b, floor),
--   * string leaves: capture substrings under PoB's case transforms (firstToUpper, combineToUpper,
--     title case, space removal, upper),
--   * lookups: string captures used as keys into ModParser/data tables become a switch over the
--     table's keys (missed keys are observed through __index on the instrumented tables).
-- Every template is re-verified against held-out probe values and against the real captures of
-- every line in PoB2's own Data/ModCache.lua (plus optional corpus files, one line per line):
-- string-capture values seen in real data become switch cases, and a rule whose template still
-- disagrees with the Lua function on any real line is emitted as {"unported": reason} so the
-- Rust parser reports it (or src/native.rs handles it) instead of producing a silently different
-- mod. Real-data verification evaluates the serialized template exactly as template.rs does.
--
-- Usage (cwd = <fork>/src, LUA_PATH covering ../runtime/lua, LUA_CPATH with lua-utf8):
--   luajit <repo>/crates/pob2-mods/gen/extract_rules.lua <repo>/packs/parser-rules.json [corpus.txt ...]
-- The output is pack data (C1): it lives under packs/ and is not committed to the crate tree.

local outpath = assert(arg[1], "usage: extract_rules.lua <out.json> [corpus.txt ...]")
local stderr = io.stderr
_G.print = function() end
dofile("HeadlessWrapper.lua")

local s_format, t_concat, t_sort, t_insert = string.format, table.concat, table.sort, table.insert

-- ------------------------------------------------------------------ load ModParser tables
local src = assert(io.open("Modules/ModParser.lua")):read("*a")
local cut = assert(src:find("local cache = { }\nlocal unsupported", 1, true), "ModParser tail not found")
src = src:sub(1, cut - 1) .. [[
return { formList = formList, modNameList = modNameList, modFlagList = modFlagList, preFlagList = preFlagList,
	modTagList = modTagList, specialModList = specialModList, unsupportedModList = unsupportedModList,
	suffixTypes = suffixTypes, dmgTypes = dmgTypes, penTypes = penTypes, regenTypes = regenTypes,
	degenTypes = degenTypes, costTypes = costTypes, baseCostTypes = baseCostTypes, flagTypes = flagTypes,
	statusToEffectMap = statusToEffectMap, skillNameList = skillNameList, preSkillNameList = preSkillNameList,
	jewelFuncList = jewelFuncList, gemIdLookup = gemIdLookup, conquerorList = conquerorList,
	resourceTypes = resourceTypes }
]]
local T = assert(loadstring(src, "@Modules/ModParser.lua"))()
local srcLines = {}
for l in (io.open("Modules/ModParser.lua"):read("*a") .. "\n"):gmatch("(.-)\n") do srcLines[#srcLines + 1] = l end

-- ------------------------------------------------------------------ deterministic JSON
local function json_string(s)
	return '"' .. s:gsub('[%c"\\]', function(ch)
		local e = { ['"'] = '\\"', ['\\'] = '\\\\', ['\n'] = '\\n', ['\r'] = '\\r', ['\t'] = '\\t' }
		return e[ch] or s_format("\\u%04x", ch:byte())
	end) .. '"'
end
local function json_number(v)
	if v ~= v then return '{"$num":"nan"}' end
	if v == math.huge then return '{"$num":"inf"}' end
	if v == -math.huge then return '{"$num":"-inf"}' end
	if v == math.floor(v) and math.abs(v) < 2 ^ 53 then return s_format("%d", v) end
	return s_format("%.17g", v)
end
local encode
local function sorted_keys(t)
	local ks = {}
	for k in pairs(t) do ks[#ks + 1] = k end
	t_sort(ks, function(a, b)
		local ta, tb = type(a), type(b)
		if ta ~= tb then return ta < tb end
		return a < b
	end)
	return ks
end
encode = function(v, out)
	local tv = type(v)
	if tv == "nil" then out[#out + 1] = "null"
	elseif tv == "boolean" then out[#out + 1] = tostring(v)
	elseif tv == "number" then out[#out + 1] = json_number(v)
	elseif tv == "string" then out[#out + 1] = json_string(v)
	elseif tv == "function" then out[#out + 1] = '{"$fn":true}'
	elseif tv == "table" then
		local n, count = #v, 0
		for _ in pairs(v) do count = count + 1 end
		if count == 0 then out[#out + 1] = "[]"; return end
		if n == count then
			out[#out + 1] = "["
			for i = 1, n do
				if i > 1 then out[#out + 1] = "," end
				encode(v[i], out)
			end
			out[#out + 1] = "]"
			return
		end
		out[#out + 1] = "{"
		for i, k in ipairs(sorted_keys(v)) do
			if i > 1 then out[#out + 1] = "," end
			out[#out + 1] = json_string(type(k) == "number" and s_format("%d", k) or tostring(k))
			out[#out + 1] = ":"
			encode(v[k], out)
		end
		out[#out + 1] = "}"
	else
		error("cannot encode " .. tv)
	end
end
local function to_json(v)
	local out = {}
	encode(v, out)
	return t_concat(out)
end

-- ------------------------------------------------------------------ deep equality
local function deep_eq(a, b)
	if a == b then return true end
	if type(a) ~= "table" or type(b) ~= "table" then
		return a ~= a and b ~= b -- NaN
	end
	for k, v in pairs(a) do if not deep_eq(v, b[k]) then return false end end
	for k in pairs(b) do if a[k] == nil then return false end end
	return true
end

-- ------------------------------------------------------------------ captures of a Lua pattern
local function capture_bodies(p)
	local out, i, n, stack = {}, 1, #p, {}
	while i <= n do
		local c = p:sub(i, i)
		if c == "%" then
			i = i + 2
		elseif c == "[" then
			local j = i + 1
			if p:sub(j, j) == "^" then j = j + 1 end
			if p:sub(j, j) == "]" then j = j + 1 end
			while j <= n and p:sub(j, j) ~= "]" do
				if p:sub(j, j) == "%" then j = j + 1 end
				j = j + 1
			end
			i = j + 1
		elseif c == "(" then
			stack[#stack + 1] = { start = i + 1, idx = #out + 1 }
			out[#out + 1] = false
			i = i + 1
		elseif c == ")" then
			local top = table.remove(stack)
			out[top.idx] = p:sub(top.start, i - 1)
			i = i + 1
		else
			i = i + 1
		end
	end
	return out
end
local function is_numeric_body(body)
	if body == "" then return false end -- position capture
	local b = body:gsub("%%d", ""):gsub("%%%.", ""):gsub("%%%+", ""):gsub("%%%-", ""):gsub("%%%)", "")
		:gsub("[%[%]%+%*%-%?%.]", "")
	return b == "" and body:find("%%d") ~= nil
end

-- ------------------------------------------------------------------ lookup instrumentation
local misses = {}
local instrumented = {}
local function instrument(name, t)
	if type(t) ~= "table" or getmetatable(t) then return end
	instrumented[name] = t
	setmetatable(t, { __index = function(_, k)
		if misses.on then misses[#misses + 1] = { table = name, key = k } end
		return nil
	end })
end
for _, name in ipairs({ "dmgTypes", "penTypes", "flagTypes", "statusToEffectMap", "gemIdLookup", "conquerorList",
	"resourceTypes", "regenTypes", "degenTypes", "costTypes", "baseCostTypes" }) do
	instrument(name, T[name])
end
for _, name in ipairs({ "gems", "skills", "itemBases", "uniques", "minions", "spectres", "monsterVarietyLookup" }) do
	if type(data[name]) == "table" then instrument("data." .. name, data[name]) end
end
instrument("SkillType", SkillType)

-- ------------------------------------------------------------------ probing
local NUM_PROBES = {
	{ 37, 53, 71, 89, 97 },
	{ 47, 63, 81, 99, 107 }, -- each cap is varied individually from set 1 using this set
	{ 13, 29, 41, 61, 83 }, -- verification
	{ 22, 9, 16, 31, 44 }, -- verification
}
-- String probes are distinct per probe set k AND per capture index i, so a template can tell
-- which capture produced a piece of output text.
local PROBE_BASE = { "qz", "kx", "wv", "jh" }
local PROBE_A = { "a", "e", "i", "o", "u", "y" }
local PROBE_B = { "b", "f", "j", "p", "v", "w" }
-- @spec CAP-03#6.2
local function str_probe(k, i, word)
	local w1 = PROBE_BASE[k] .. PROBE_A[i] .. PROBE_A[i]
	local w2 = PROBE_BASE[k] .. PROBE_B[i] .. PROBE_B[i]
	return word and (w1 .. w2) or (w1 .. " " .. w2)
end

local function first_upper(s) return (s:gsub("^%l", string.upper)) end
local TRANSFORMS = {
	{ "id", function(s) return s end },
	{ "upper", function(s) return s:upper() end },
	{ "first", first_upper },
	{ "title", function(s) return (s:gsub("^%l", string.upper):gsub(" %l", string.upper)) end },
	{ "camel", function(s)
		local o = ""
		for w in s:gmatch("%S+") do o = o .. first_upper(w) end
		return o
	end },
	{ "nospace", function(s) return (s:gsub(" ", "")) end },
	{ "firstnospace", function(s) return (first_upper(s):gsub(" ", "")) end },
}

-- conv: how parseMod calls the function with captures caps[1..n] (strings).
local function call_rule(conv, f, caps)
	local c1, c2, c3, c4, c5 = caps[1], caps[2], caps[3], caps[4], caps[5]
	if conv == "special" then
		return f(tonumber(c1), c1, c2, c3, c4, c5)
	elseif conv == "tag" then
		if c1 and c1:match("%d+") then return f(tonumber(c1), c1, c2, c3, c4, c5) end
		return f(c1, c1, c2, c3, c4, c5)
	else -- preflag
		return f(c1, c2, c3, c4, c5)
	end
end

local function run(conv, f, caps)
	misses.on = true
	for i = #misses, 1, -1 do misses[i] = nil end
	local ok, r1, r2 = pcall(call_rule, conv, f, caps)
	misses.on = false
	local ms = {}
	for i, m in ipairs(misses) do ms[i] = m end
	if not ok then return { err = tostring(r1), misses = ms } end
	return { val = r1, extra = r2, misses = ms }
end

-- Build a capture vector for probe set k with optional fixed values.
local function caps_for(spec, k, fixed, vary)
	local caps = {}
	for i, s in ipairs(spec) do
		if fixed[i] then
			caps[i] = fixed[i]
		elseif s.kind == "num" then
			local varied = vary == i or (type(vary) == "table" and (vary[1] == i or vary[2] == i))
			local set = varied and NUM_PROBES[2] or NUM_PROBES[k]
			caps[i] = tostring(set[i])
		elseif s.kind == "str" then
			caps[i] = str_probe(k, i, s.word)
		else
			caps[i] = ""
		end
	end
	return caps
end

-- numeric fitting ---------------------------------------------------------------
local DENOMS = { 1, 2, 3, 4, 5, 6, 8, 10, 12, 15, 20, 25, 30, 40, 50, 60, 100, 120, 200, 250, 500, 1000, 10000, 100000, 1000000 }
local function near_int(x) return math.abs(x - math.floor(x + 0.5)) < 1e-7 end
-- Numeric templates: (Σ cᵢ·xᵢ + Σ cᵢⱼ·xᵢ·xⱼ + b) / d [/ x_div], optionally floored/ceiled, or the
-- non-rational "mul" form b + Σ xᵢ·cᵢ. Terms are accumulated in sorted capture order (the Rust
-- evaluator uses the same order, so results are bit-identical).
-- @spec CAP-03#6.2
local function sorted_idx(c)
	local ks = {}
	for k in pairs(c) do ks[#ks + 1] = k end
	t_sort(ks)
	return ks
end
-- @spec CAP-03#6.2
local function eval_num(t, xs)
	if t.op == "mul" then
		local v = t.b
		for _, i in ipairs(sorted_idx(t.c)) do v = xs[i] * t.c[i] + v end
		return v
	end
	local s = 0
	for _, i in ipairs(sorted_idx(t.c)) do s = s + t.c[i] * xs[i] end
	if t.c2 then
		for _, q in ipairs(t.c2) do s = s + q[3] * (xs[q[1]] * xs[q[2]]) end
	end
	s = s + t.b
	local v = s / t.d
	if t.div then v = v / xs[t.div] end
	if t.op == "floor" then v = math.floor(v) elseif t.op == "ceil" then v = math.ceil(v) end
	return v
end
-- samples: { {xs = {..}, y = number, vary = nil | capIndex | {i, j} | "k2"}, ... }
-- @spec CAP-03#6.2
local function fit_num(samples, numIdx)
	local function get(vary)
		for _, s in ipairs(samples) do
			local v = s.vary
			if vary == nil and v == nil then return s end
			if type(vary) == "number" and v == vary then return s end
			if type(vary) == "table" and type(v) == "table" and v[1] == vary[1] and v[2] == vary[2] then return s end
		end
	end
	local function check(t)
		for _, s in ipairs(samples) do
			if eval_num(t, s.xs) ~= s.y then return false end
		end
		return true
	end
	local base = get(nil)
	if not base then return nil end
	local x0 = base.xs
	local divs = { false }
	for _, ci in ipairs(numIdx) do divs[#divs + 1] = ci end
	for _, div in ipairs(divs) do
		local function z(s) return div and s.y * s.xs[div] or s.y end
		local z0 = z(base)
		local pairsC = {}
		for a = 1, #numIdx do
			for b2 = a + 1, #numIdx do
				local i, j = numIdx[a], numIdx[b2]
				local si, sj, sij = get(i), get(j), get({ i, j })
				if si and sj and sij then
					local pij = (z(sij) - z(si) - z(sj) + z0) / ((si.xs[i] - x0[i]) * (sj.xs[j] - x0[j]))
					if math.abs(pij) > 1e-9 then pairsC[#pairsC + 1] = { i, j, pij } end
				end
			end
		end
		local slopes, ok = {}, true
		for _, i in ipairs(numIdx) do
			local si = get(i)
			if not si then ok = false; break end
			local a = (z(si) - z0) / (si.xs[i] - x0[i])
			for _, q in ipairs(pairsC) do
				if q[1] == i then a = a - q[3] * x0[q[2]] elseif q[2] == i then a = a - q[3] * x0[q[1]] end
			end
			slopes[i] = a
		end
		if ok then
			local b = z0
			for i, a in pairs(slopes) do b = b - a * x0[i] end
			for _, q in ipairs(pairsC) do b = b - q[3] * x0[q[1]] * x0[q[2]] end
			local function ints(d)
				local c, c2, good = {}, nil, near_int(b * d)
				for ci, a in pairs(slopes) do
					if not near_int(a * d) then good = false end
					local ic = math.floor(a * d + 0.5)
					if ic ~= 0 then c[ci] = ic end
				end
				for _, q in ipairs(pairsC) do
					if not near_int(q[3] * d) then good = false end
					local ic = math.floor(q[3] * d + 0.5)
					if ic ~= 0 then
						c2 = c2 or {}
						c2[#c2 + 1] = { q[1], q[2], ic }
					end
				end
				return c, c2, math.floor(b * d + 0.5), good
			end
			local cands = {}
			for _, d in ipairs(DENOMS) do
				local c, c2, bi, good = ints(d)
				if good then
					cands[#cands + 1] = { op = "rat", c = c, c2 = c2, b = bi, d = d, div = div or nil }
					break
				end
			end
			if not div and #pairsC == 0 then
				-- "mul" (b + Σ xᵢ·cᵢ, e.g. `0.01 * num`): coefficients snapped to short decimals
				-- first (the slope of two samples is rarely the source literal bit-for-bit).
				for _, digits in ipairs({ 6, 10, 15, false }) do
					-- @spec CAP-03#6.2
					local function snap(v)
						if digits and math.abs(v) < 1e-9 then return 0 end
						return digits and tonumber(s_format("%." .. digits .. "g", v)) or v
					end
					local c = {}
					for ci, a in pairs(slopes) do if snap(a) ~= 0 then c[ci] = snap(a) end end
					cands[#cands + 1] = { op = "mul", c = c, b = snap(b) }
				end
			end
			for _, op in ipairs({ "floor", "ceil" }) do
				for _, d in ipairs(DENOMS) do
					if d > 1 then
						local c, c2, bi = ints(d)
						cands[#cands + 1] = { op = op, c = c, c2 = c2, b = bi, d = d, div = div or nil }
					end
				end
			end
			for _, t in ipairs(cands) do
				if check(t) then return t end
			end
		end
	end
	return nil
end

-- string fitting ----------------------------------------------------------------
local function fit_str(samples, spec)
	-- Try to express sample 1's string as literal parts + capture transforms, then check all samples.
	local s0, caps0 = samples[1].y, samples[1].caps
	local cands = {}
	for i, sp in ipairs(spec) do
		local c = caps0[i]
		if c and #c >= 2 then
			for _, tr in ipairs(TRANSFORMS) do
				if sp.kind == "str" or tr[1] == "id" then
					cands[#cands + 1] = { cap = i, tr = tr[1], text = tr[2](c), fn = tr[2] }
				end
			end
		end
	end
	t_sort(cands, function(a, b)
		if #a.text ~= #b.text then return #a.text > #b.text end
		if a.cap ~= b.cap then return a.cap < b.cap end
		return a.tr < b.tr
	end)
	local parts, pos, lit = {}, 1, ""
	while pos <= #s0 do
		local hit
		for _, c in ipairs(cands) do
			if s0:sub(pos, pos + #c.text - 1) == c.text then hit = c; break end
		end
		if hit then
			if lit ~= "" then parts[#parts + 1] = lit; lit = "" end
			parts[#parts + 1] = { cap = hit.cap, tr = hit.tr, fn = hit.fn }
			pos = pos + #hit.text
		else
			lit = lit .. s0:sub(pos, pos)
			pos = pos + 1
		end
	end
	if lit ~= "" then parts[#parts + 1] = lit end
	local function inst(caps)
		local o = {}
		for _, p in ipairs(parts) do
			if type(p) == "string" then o[#o + 1] = p else o[#o + 1] = p.fn(caps[p.cap]) end
		end
		return t_concat(o)
	end
	for _, s in ipairs(samples) do
		if inst(s.caps) ~= s.y then return nil end
	end
	local out = {}
	for i, p in ipairs(parts) do
		out[i] = type(p) == "string" and p or { cap = p.cap, tr = p.tr }
	end
	return out
end

-- template inference ------------------------------------------------------------
-- samples: { {caps = {...}, xs = {...}, val = <output>} }
local fit
fit = function(samples, spec, numIdx)
	local v0 = samples[1].val
	local all_eq = true
	for k = 2, #samples do if not deep_eq(samples[k].val, v0) then all_eq = false; break end end
	if all_eq then return { lit = v0 } end
	local tv = type(v0)
	for k = 2, #samples do if type(samples[k].val) ~= tv then return nil, "type varies" end end
	if tv == "number" then
		local ss = {}
		for k, s in ipairs(samples) do ss[k] = { xs = s.xs, y = s.val, vary = s.vary } end
		local t = fit_num(ss, numIdx)
		if not t then return nil, "numeric form not affine" end
		return { num = t }
	elseif tv == "string" then
		local ss = {}
		for k, s in ipairs(samples) do ss[k] = { caps = s.caps, y = s.val } end
		local parts = fit_str(ss, spec)
		if not parts then return nil, "string form not a capture transform" end
		return { str = parts }
	elseif tv == "table" then
		local keys = {}
		for k in pairs(v0) do keys[k] = true end
		for kk = 2, #samples do
			for k in pairs(samples[kk].val) do if not keys[k] then return nil, "table keys vary" end end
			for k in pairs(keys) do if samples[kk].val[k] == nil then return nil, "table keys vary" end end
		end
		local fields = {}
		for k in pairs(keys) do
			local sub = {}
			for kk, s in ipairs(samples) do sub[kk] = { caps = s.caps, xs = s.xs, val = s.val[k], vary = s.vary } end
			local t, why = fit(sub, spec, numIdx)
			if not t then return nil, why end
			fields[k] = t
		end
		return { tbl = fields }
	end
	return nil, "unsupported varying type " .. tv
end

-- instantiate a template (for verification)
local function instantiate(t, caps, xs)
	if t.lit ~= nil or (t.lit == nil and t.num == nil and t.str == nil and t.tbl == nil and t.switch == nil) then
		if type(t.lit) == "table" then
			local c = {}
			for k, v in pairs(t.lit) do c[k] = v end
			return copyTable(t.lit)
		end
		return t.lit
	elseif t.num then
		return eval_num(t.num, xs)
	elseif t.str then
		local o = {}
		for _, p in ipairs(t.str) do
			if type(p) == "string" then o[#o + 1] = p
			else
				for _, tr in ipairs(TRANSFORMS) do if tr[1] == p.tr then o[#o + 1] = tr[2](caps[p.cap]) end end
			end
		end
		return t_concat(o)
	elseif t.tbl then
		local o = {}
		for k, sub in pairs(t.tbl) do o[k] = instantiate(sub, caps, xs) end
		return o
	end
end

-- Compile one function rule (with some caps possibly fixed) into a template.
-- @spec CAP-03#6.2
local function compile_plain(conv, f, spec, fixed)
	local numIdx = {}
	for i, s in ipairs(spec) do if s.kind == "num" and not fixed[i] then numIdx[#numIdx + 1] = i end end
	local function sample(k, vary, tag)
		local caps = caps_for(spec, k, fixed, vary)
		local xs = {}
		for i = 1, #spec do xs[i] = tonumber(caps[i]) end
		local r = run(conv, f, caps)
		return { caps = caps, xs = xs, r = r, vary = tag or vary }
	end
	local base = sample(1)
	if base.r.err then return nil, "error: " .. base.r.err, base end
	local samples = { base }
	for _, ci in ipairs(numIdx) do samples[#samples + 1] = sample(1, ci) end
	for a = 1, #numIdx do
		for b = a + 1, #numIdx do samples[#samples + 1] = sample(1, { numIdx[a], numIdx[b] }) end
	end
	local hasStr = false
	for i, s in ipairs(spec) do if s.kind == "str" and not fixed[i] then hasStr = true end end
	if hasStr then samples[#samples + 1] = sample(2, nil, "k2") end
	local verify = { sample(3, nil, "k3"), sample(4, nil, "k4") }
	for _, s in ipairs(samples) do if s.r.err then return nil, "error: " .. s.r.err, base end end
	for _, s in ipairs(verify) do if s.r.err then return nil, "error(verify): " .. s.r.err, base end end
	for _, s in ipairs(samples) do if s.r.extra ~= nil then return nil, "returns extra", base end end
	-- held-out samples join the candidate check (never the derivation): two points per capture
	-- fit any one-variable function with a line, so `1000 / num` must be told apart from it.
	local fs = {}
	for k, s in ipairs(samples) do fs[k] = { caps = s.caps, xs = s.xs, val = s.r.val, vary = s.vary } end
	for _, s in ipairs(verify) do fs[#fs + 1] = { caps = s.caps, xs = s.xs, val = s.r.val, vary = s.vary } end
	local t, why = fit(fs, spec, numIdx)
	if not t then return nil, why, base end
	for _, s in ipairs(verify) do
		local got = instantiate(t, s.caps, s.xs)
		if not deep_eq(got, s.r.val) then return nil, "verification mismatch", base end
	end
	return t, nil, base
end

-- source literals of a function and of the helper functions it closes over (candidate switch
-- keys for string captures, e.g. explodeFunc's "tenth" / "quarter")
-- @spec CAP-03#6.2
local function fn_literals(f, lits, depth)
	lits, depth = lits or {}, depth or 0
	local info = debug.getinfo(f, "S")
	if info.source == "@Modules/ModParser.lua" and info.linedefined > 0 then
		for ln = info.linedefined, info.lastlinedefined do
			local l = srcLines[ln] or ""
			for s in l:gmatch('"([^"]*)"') do lits[s] = true end
		end
	end
	if depth < 2 then
		local i = 1
		while true do
			local name, uv = debug.getupvalue(f, i)
			if not name then break end
			if type(uv) == "function" then fn_literals(uv, lits, depth + 1) end
			i = i + 1
		end
	end
	return lits
end

local function lower_keys(t)
	local out = {}
	for k in pairs(t) do if type(k) == "string" then out[#out + 1] = k end end
	t_sort(out)
	return out
end

local stats = { ported = 0, unported = 0 }
local reasons = {}

local compile_fn
-- forceIdx: the string capture to switch on (default: the first unfixed one).
-- @spec CAP-03#6.2
compile_fn = function(conv, f, spec, fixed, depth, reals, forceIdx)
	local t, why, base = compile_plain(conv, f, spec, fixed)
	-- string captures that are used as lookup keys / compared against literals -> switch
	local strIdx = forceIdx
	for i, s in ipairs(spec) do
		if strIdx then break end
		if s.kind == "str" and not fixed[i] then strIdx = i end
	end
	if not strIdx or depth >= 1 then return t, why end
	local keys = {}
	local function add(k) if type(k) == "string" and k ~= "" and not keys[k] then keys[k] = true end end
	local marker = str_probe(1, strIdx, spec[strIdx].word)
	for _, rs in ipairs(reals or {}) do
		if type(rs.caps[strIdx]) == "string" then add(rs.caps[strIdx]) end
	end
	for _, m in ipairs(base and base.r.misses or {}) do
		if type(m.key) == "string" and m.key:lower():find(marker:gsub(" ", ""):sub(1, 3), 1, true) then
			local tbl = instrumented[m.table]
			if tbl then
				local n = 0
				for _, k in ipairs(lower_keys(tbl)) do n = n + 1; add(k:lower()) end
			end
		end
	end
	for lit in pairs(fn_literals(f)) do
		if lit:match("^[%l%s%-']+$") then add(lit) end
	end
	local body = spec[strIdx].body
	local cases, ncase = {}, 0
	local sortedKeys = lower_keys(keys)
	for _, k in ipairs(sortedKeys) do
		-- only values the capture can actually take
		if (" " .. k .. " "):find(" " .. k .. " ", 1, true) and k:match("^" .. body .. "$") then
			local fx = {}
			for i, v in pairs(fixed) do fx[i] = v end
			fx[strIdx] = k
			local ct = compile_fn(conv, f, spec, fx, depth + 1)
			if ct then
				local differs = true
				if t then
					local caps = caps_for(spec, 3, fx)
					local xs = {}
					for i = 1, #spec do xs[i] = tonumber(caps[i]) end
					local r = run(conv, f, caps)
					if not r.err and deep_eq(instantiate(t, caps, xs), r.val) then differs = false end
				end
				if differs then cases[k] = ct; ncase = ncase + 1 end
			end
		end
	end
	if ncase == 0 then return t, why end
	return { switch = { cap = strIdx, cases = cases, default = t or false } }
end

-- Serialize a template to plain JSON-able Lua tables ({"$tpl": ...} markers).
-- Shared key->value tables (deduplicated by content) keep switch templates small: cases with the
-- same shape are merged into one body whose varying scalar leaves are {"$tpl":"map"} lookups.
local sharedTables, sharedIndex, sharedCount = {}, {}, 0
local function share(t)
	local key = to_json(t)
	local id = sharedIndex[key]
	if not id then
		sharedCount = sharedCount + 1
		id = "t" .. sharedCount
		sharedIndex[key] = id
		sharedTables[id] = t
	end
	return id
end

local tpl_out
local function is_scalar_lit(t)
	return t.num == nil and t.str == nil and t.tbl == nil and t.switch == nil and type(t.lit) ~= "table"
end
local function shape(t)
	if is_scalar_lit(t) then return "*" end
	if t.tbl then
		local parts = {}
		for _, k in ipairs(sorted_keys(t.tbl)) do parts[#parts + 1] = tostring(k) .. "=" .. shape(t.tbl[k]) end
		return "{" .. t_concat(parts, ",") .. "}"
	end
	return to_json(tpl_out(t))
end
-- Merge same-shape case templates: identical subtrees stay, differing scalar leaves become maps.
local function merge(cases, keys)
	local first = cases[keys[1]]
	local all_same = true
	for i = 2, #keys do
		if not deep_eq(tpl_out(cases[keys[i]]), tpl_out(first)) then all_same = false; break end
	end
	if all_same then return tpl_out(first) end
	if is_scalar_lit(first) then
		local m = {}
		for _, k in ipairs(keys) do
			local v = cases[k].lit
			m[k] = v == nil and "$nil" or v
		end
		return { ["$tpl"] = "map", table = share(m) }
	end
	local fields = {}
	for fk in pairs(first.tbl) do
		local sub = {}
		for _, k in ipairs(keys) do sub[k] = cases[k].tbl[fk] end
		fields[fk] = merge(sub, keys)
	end
	return { ["$tpl"] = "tbl", fields = fields }
end

-- @spec CAP-03#6.2
tpl_out = function(t)
	if t == false or t == nil then return { ["$tpl"] = "fail" } end
	if t.switch then
		local groups, order = {}, {}
		for _, k in ipairs(lower_keys(t.switch.cases)) do
			local sh = shape(t.switch.cases[k])
			if not groups[sh] then groups[sh] = {}; order[#order + 1] = sh end
			t_insert(groups[sh], k)
		end
		local best
		for _, sh in ipairs(order) do
			if not best or #groups[sh] > #groups[best] then best = sh end
		end
		local out = { ["$tpl"] = "switch", cap = t.switch.cap, default = tpl_out(t.switch.default) }
		local cases = {}
		for _, sh in ipairs(order) do
			if sh ~= best or #groups[sh] < 4 then
				for _, k in ipairs(groups[sh]) do cases[k] = tpl_out(t.switch.cases[k]) end
			end
		end
		out.cases = cases
		if best and #groups[best] >= 4 then
			local keyset = {}
			for _, k in ipairs(groups[best]) do keyset[k] = true end
			out.group = { keys = share(keyset), body = merge(t.switch.cases, groups[best]) }
		end
		return out
	elseif t.num then
		local c = {}
		for i, v in pairs(t.num.c) do c[tostring(i)] = v end
		return { ["$tpl"] = "num", op = t.num.op, c = c, c2 = t.num.c2, b = t.num.b, d = t.num.d, div = t.num.div }
	elseif t.str then
		return { ["$tpl"] = "str", parts = t.str }
	elseif t.tbl then
		local o = {}
		for k, v in pairs(t.tbl) do o[k] = tpl_out(v) end
		return { ["$tpl"] = "tbl", fields = o }
	else
		return { ["$tpl"] = "lit", v = t.lit == nil and "$nil" or t.lit }
	end
end

local function cap_spec(pattern)
	local spec = {}
	for i, body in ipairs(capture_bodies(pattern)) do
		if body == "" then spec[i] = { kind = "pos", body = body }
		elseif is_numeric_body(body) then spec[i] = { kind = "num", body = body }
		else spec[i] = { kind = "str", body = body, word = (body == "%a+" or body == "%w+") } end
	end
	return spec
end

-- ------------------------------------------------------------------ real lines
-- Every line of PoB2's own Data/ModCache.lua plus the optional corpus files (one line per line),
-- lower-cased like parseMod's scan. Their captures become switch keys and verification inputs.
local realLines = {}
do
	local seen = {}
	local function add(l)
		l = l:lower():gsub("\r$", "")
		if l ~= "" and not seen[l] then seen[l] = true; realLines[#realLines + 1] = l end
	end
	for line in pairs(dofile("Data/ModCache.lua")) do add(line) end
	for i = 2, #arg do
		for l in io.lines(arg[i]) do add(l) end
	end
	t_sort(realLines)
end

-- Distinct capture vectors `pattern` produces on the real lines.
-- @spec CAP-03#6.2, CAP-03#11.1
local function real_caps(pattern)
	local out, seen = {}, {}
	for _, l in ipairs(realLines) do
		local r = { pcall(string.find, l, pattern) }
		if r[1] and r[2] then
			local caps, parts = {}, {}
			for i = 4, math.min(#r, 8) do
				caps[#caps + 1] = r[i]
				parts[#parts + 1] = type(r[i]) .. ":" .. tostring(r[i])
			end
			local key = t_concat(parts, "\0")
			if not seen[key] then
				seen[key] = true
				out[#out + 1] = { caps = caps, line = l }
			end
		end
	end
	return out
end

-- Evaluate a serialized template exactly like crates/pob2-mods/src/template.rs `eval` does
-- (same operand order, same capture coercions), so verification checks what Rust will run.
-- @spec CAP-03#6.2
local function cap_number(c)
	if type(c) == "number" then return c end
	if type(c) == "string" then return tonumber(c) end
	return nil
end
local eval_out
-- @spec CAP-03#6.2
eval_out = function(t, caps, key)
	local kind = t["$tpl"]
	if kind == "lit" then
		if t.v == "$nil" then return nil end
		return type(t.v) == "table" and copyTable(t.v) or t.v
	elseif kind == "num" then
		local function x(i)
			local v = cap_number(caps[i])
			if v == nil then error("arithmetic on capture " .. i) end
			return v
		end
		local idx = {}
		for k in pairs(t.c) do idx[#idx + 1] = tonumber(k) end
		t_sort(idx)
		if t.op == "mul" then
			local v = t.b
			for _, i in ipairs(idx) do v = x(i) * t.c[tostring(i)] + v end
			return v
		end
		local s = 0
		for _, i in ipairs(idx) do s = s + t.c[tostring(i)] * x(i) end
		for _, q in ipairs(t.c2 or {}) do s = s + q[3] * (x(q[1]) * x(q[2])) end
		s = s + t.b
		local v = s / t.d
		if t.div then v = v / x(t.div) end
		if t.op == "floor" then v = math.floor(v) elseif t.op == "ceil" then v = math.ceil(v) end
		return v
	elseif kind == "str" then
		local o = {}
		for _, p in ipairs(t.parts) do
			if type(p) == "string" then
				o[#o + 1] = p
			else
				local c = caps[p.cap]
				if type(c) ~= "string" and type(c) ~= "number" then error("missing capture " .. p.cap) end
				for _, tr in ipairs(TRANSFORMS) do if tr[1] == p.tr then o[#o + 1] = tr[2](tostring(c)) end end
			end
		end
		return t_concat(o)
	elseif kind == "tbl" then
		local o = {}
		for k, sub in pairs(t.fields) do o[k] = eval_out(sub, caps, key) end
		return o
	elseif kind == "switch" then
		local k = type(caps[t.cap]) == "string" and caps[t.cap] or nil
		if k then
			if t.cases[k] then return eval_out(t.cases[k], caps, k) end
			if t.group and sharedTables[t.group.keys][k] then return eval_out(t.group.body, caps, k) end
		end
		return eval_out(t.default, caps, k)
	elseif kind == "map" then
		if not key then error("map outside switch") end
		local v = sharedTables[t.table][key]
		if v == "$nil" then return nil end
		return type(v) == "table" and copyTable(v) or v
	end
	error("fail template")
end

-- First real capture vector on which the template and the Lua function disagree (nil = none).
-- @spec CAP-03#6.2, CAP-03#11.1
local function verify_real(conv, f, out, reals)
	for _, rs in ipairs(reals) do
		local r = run(conv, f, rs.caps)
		local ok, got = pcall(eval_out, out, rs.caps)
		local same
		if r.err then same = not ok else same = ok and r.extra == nil and deep_eq(got, r.val) end
		if not same then return rs.line end
	end
	return nil
end

-- @spec CAP-03#6.2, CAP-03#11.1
local function export_list(name, list, conv)
	stderr:write("[extract_rules] list ", name, "\n")
	local out = {}
	for _, pattern in ipairs(lower_keys(list)) do
		local v = list[pattern]
		local entry = { p = pattern }
		if type(v) == "function" then
			local spec = cap_spec(pattern)
			local reals = real_caps(pattern)
			local t, why = compile_fn(conv, v, spec, {}, 0, reals)
			local bad = t and verify_real(conv, v, tpl_out(t), reals)
			-- the lookup may hang off a later string capture ("(%a+) damage from (%a+) spells")
			for i, sp in ipairs(spec) do
				if not bad then break end
				if sp.kind == "str" then
					local t2 = compile_fn(conv, v, spec, {}, 0, reals, i)
					local bad2 = t2 and verify_real(conv, v, tpl_out(t2), reals)
					if t2 and not bad2 then t, bad = t2, nil end
				end
			end
			if t then
				if bad then
					t, why = nil, "real-data mismatch"
					stderr:write(s_format("[extract_rules]   %s: template disagrees with Lua on %q\n", pattern, bad))
				end
			end
			if t then
				entry.t = tpl_out(t)
				stats.ported = stats.ported + 1
			else
				entry.unported = why or "unknown"
				stats.unported = stats.unported + 1
				reasons[why or "unknown"] = (reasons[why or "unknown"] or 0) + 1
			end
		elseif type(v) == "table" and v.func and v.type then
			entry.v = { jewelFuncType = v.type }
		else
			entry.v = v
		end
		out[#out + 1] = entry
	end
	return out
end

local doc = {
	schema = "pob2-mods-rules/1",
	source = "vendor/PathOfBuilding-PoE2/src/Modules/ModParser.lua",
	lists = {},
}
for _, name in ipairs({ "formList", "modNameList", "modFlagList", "suffixTypes", "dmgTypes", "penTypes",
	"regenTypes", "degenTypes", "costTypes", "baseCostTypes", "flagTypes", "statusToEffectMap", "skillNameList",
	"preSkillNameList", "unsupportedModList", "jewelFuncList" }) do
	-- (instrumentation stays: encoding walks with pairs, which never reaches __index, and the
	-- function rules compiled below need the misses on dmgTypes & co. to find their switch keys)
	doc.lists[name] = export_list(name, T[name], "plain")
end
doc.lists.specialModList = export_list("specialModList", T.specialModList, "special")
doc.lists.modTagList = export_list("modTagList", T.modTagList, "tag")
doc.lists.preFlagList = export_list("preFlagList", T.preFlagList, "preflag")
doc.tables = sharedTables
-- Values native handlers (src/native.rs) and parseMod need beyond the rule tables.
doc.constants = { SkillTypeBanner = SkillType.Banner }
doc.gemIdLookup = lower_keys(T.gemIdLookup)
doc.highPrecisionMods = data.highPrecisionMods
doc.defaultHighPrecision = data.defaultHighPrecision
doc.stats = stats

stderr:write("[extract_rules] encoding\n")
local f = assert(io.open(outpath, "w"))
f:write(to_json(doc), "\n")
f:close()
stderr:write(s_format("[extract_rules] ported=%d unported=%d\n", stats.ported, stats.unported))
for _, r in ipairs(sorted_keys(reasons)) do stderr:write(s_format("  %5d  %s\n", reasons[r], r)) end
