-- Phase 5 oracle probe JSON-lines RPC server (sibling of server.lua and phase1..4_server.lua; those stay
-- byte-identical so the Phase 0-4 snapshots' server sha256 pins do not drift). Methods: Full DPS / defence EHP /
-- breakdown provenance evaluation (pob2core.phase5_probe) plus the shared load / preset / config / construct calls.
--   request:  {"id": 1, "method": "probe", "params": {...}}
--   response: {"id": 1, "result": {...}}  |  {"id": 1, "error": {"code": "...", "message": "..."}}
-- Every finite non-integer number is emitted with %.17g (round-trip exact binary64, CAP-12 §4).
-- Run with cwd = <PoB2 checkout>/src and LUA_PATH covering ../runtime/lua and this lua/ dir.
local core = require("pob2core")
local probe1 = require("pob2core.phase1_probe")
local probe2 = require("pob2core.phase2_probe")
local probe4 = require("pob2core.phase4_probe")
local probe = require("pob2core.phase5_probe")
local json = nil

local huge, floor, fmt = math.huge, math.floor, string.format

-- @spec CAP-12#4
local function num17(n)
	if n == floor(n) and n > -2^53 and n < 2^53 and not (n == 0 and 1 / n < 0) then return fmt("%d", n) end
	return (fmt("%.17g", n):gsub(",", "."))
end
local Num17 = { __tojson = function(self) return num17(self[1]) end }

-- @spec CAP-12#4
local function wrap17(v, seen)
	local tv = type(v)
	if tv == "number" then
		if v ~= v or v >= huge or -v >= huge then return v end
		return setmetatable({ v }, Num17)
	elseif tv ~= "table" or v == json.null or getmetatable(v) == Num17 then
		return v
	end
	seen = seen or {}
	if seen[v] then return seen[v] end
	local c = {}
	seen[v] = c
	for k, x in pairs(v) do c[k] = wrap17(x, seen) end
	local mt = getmetatable(v)
	if mt and mt.__jsontype then setmetatable(c, mt) end
	return c
end

local stdout = io.stdout
-- @spec CAP-12#4
local function send(t)
	stdout:write(json.encode(wrap17(t)), "\n")
	stdout:flush()
end

local methods = {
	ping = function() return { pong = true, version = core.version, probe_version = probe.version, float_digits = 17 } end,
	load = function(p) return core.load(p) end,
	info = function() return core.info() end,
	skills = function() return probe2.skills() end,
	evaluate = function(p) return probe.evaluate(p) end,
	labels = function() return probe2.group_labels() end,
	set_preset = function(p) return probe2.set_preset(p.preset) end,
	set_config = function(p) core.set_config(p.config or {}); return { ok = true } end,
	set_custom_mods = function(p) return probe1.set_custom_mods(p.text) end,
	custom_mods = function() return probe1.custom_mods() end,
	unparsed = function() return probe2.unparsed() end,
	player = function() return probe1.player() end,
	construct = function(p) return probe.construct(p.recipe) end,
	selftest = function()
		local ok2, msg2 = probe2.test_offence_key_list()
		local ok4, msg4 = probe4.test_phase4_key_list()
		local ok5, msg5 = probe.test_phase5_key_list()
		return { ok = ok2 and ok4 and ok5, message = msg2 or msg4 or msg5, defence_keys = #probe.DEFENCE_KEYS }
	end,
}

core.boot()
json = require("dkjson")
send({ id = 0, result = { ready = true, version = core.version, probe_version = probe.version, phase4_probe_version = probe4.version, phase2_probe_version = probe2.version, phase1_probe_version = probe1.version, float_digits = 17 } })

for line in io.stdin:lines() do
	if line:match("%S") then
		local req, _, err = json.decode(line)
		if not req then
			send({ id = json.null, error = { code = "parse", message = tostring(err) } })
		elseif req.method == "shutdown" then
			send({ id = req.id, result = { bye = true } })
			break
		else
			local fn = methods[req.method]
			if not fn then
				send({ id = req.id, error = { code = "no_method", message = "unknown method " .. tostring(req.method) } })
			else
				local ok, res = xpcall(function() return fn(req.params or {}) end, function(e)
					if type(e) == "table" then return e end
					return { code = "engine", message = tostring(e), trace = debug.traceback("", 2) }
				end)
				if ok then send({ id = req.id, result = res }) else send({ id = req.id, error = res }) end
			end
		end
	end
end
