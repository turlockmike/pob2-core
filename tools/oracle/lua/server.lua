-- pob2core JSON-lines RPC server. One request per line on stdin, one response per line on stdout.
--   request:  {"id": 1, "method": "summary", "params": {...}}
--   response: {"id": 1, "result": {...}, "ms": 9.8}  |  {"id": 1, "error": {"code": "...", "message": "..."}}
-- The engine boots once (~5 s); every later call reuses the warm state.
-- Run with cwd = <PoB2 checkout>/src and LUA_PATH covering ../runtime/lua and this lua/ dir.
-- Float precision (CAP-12 §4): by default numbers are encoded with LuaJIT tostring (14 significant
-- digits, the v0 wire format). POB2_FLOAT_DIGITS=17 in the environment, or "precision": 17 in a
-- request envelope, encodes finite non-integer numbers with %.17g (round-trip exact binary64).
local core = require("pob2core")
local json = nil

local DEFAULT_DIGITS = tonumber(os.getenv("POB2_FLOAT_DIGITS") or "") == 17 and 17 or 14
local huge, floor, fmt = math.huge, math.floor, string.format

-- @spec CAP-12#4
local function num17(n)
	-- integers keep their exact integer spelling; everything else is %.17g (locale-proofed)
	if n == floor(n) and n > -2^53 and n < 2^53 and not (n == 0 and 1 / n < 0) then return fmt("%d", n) end
	return (fmt("%.17g", n):gsub(",", "."))
end
local Num17 = { __tojson = function(self) return num17(self[1]) end }

-- Copy a result tree, wrapping finite numbers so dkjson emits them at 17 digits.
-- Non-finite numbers stay raw so dkjson keeps its v0 behaviour ("null").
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
local function send(t, digits)
	if (digits or DEFAULT_DIGITS) == 17 then t = wrap17(t) end
	stdout:write(json.encode(t), "\n")
	stdout:flush()
end

local methods = {
	ping = function() return { pong = true, version = core.version, boot_ms = core.boot_ms, float_digits = DEFAULT_DIGITS } end,
	load = function(p) return core.load(p) end,
	info = function() return core.info() end,
	summary = function() return core.summary() end,
	groups = function() return core.groups() end,
	set_main = function(p) return { mainSocketGroup = core.set_main(p.group) } end,
	set_fulldps = function(p) core.set_fulldps(p.groups); return core.groups() end,
	set_config = function(p) core.set_config(p.config or p); return { ok = true } end,
	whatif = function(p) return core.whatif(p) end,
	nodepower = function(p) return core.nodepower(p) end,
	allocate = function(p) return core.allocate(p.ids) end,
	deallocate = function(p) return core.deallocate(p.ids) end,
	search = function(p) return core.search_nodes(p.query, p.limit) end,
	export = function() return { xml = core.export_xml() } end,
}

core.boot()
json = require("dkjson")
send({ id = 0, result = { ready = true, version = core.version, boot_ms = core.boot_ms, float_digits = DEFAULT_DIGITS } })

for line in io.stdin:lines() do
	if line:match("%S") then
		local req, _, err = json.decode(line)
		if not req then
			send({ id = json.null, error = { code = "parse", message = tostring(err) } })
		elseif req.method == "shutdown" then
			send({ id = req.id, result = { bye = true } })
			break
		else
			local digits = tonumber(req.precision) or DEFAULT_DIGITS
			local fn = methods[req.method]
			if digits ~= 14 and digits ~= 17 then
				send({ id = req.id, error = { code = "bad_args", message = "precision must be 14 or 17" } })
			elseif not fn then
				send({ id = req.id, error = { code = "no_method", message = "unknown method " .. tostring(req.method) } })
			else
				local t0 = core.now_ms()
				local ok, res = xpcall(function() return fn(req.params or {}) end, function(e)
					if type(e) == "table" then return e end
					return { code = "engine", message = tostring(e), trace = debug.traceback("", 2) }
				end)
				if ok then
					send({ id = req.id, result = res, ms = core.now_ms() - t0 }, digits)
				else
					send({ id = req.id, error = res }, digits)
				end
			end
		end
	end
end
