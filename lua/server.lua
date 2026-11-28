-- pob2core JSON-lines RPC server. One request per line on stdin, one response per line on stdout.
--   request:  {"id": 1, "method": "summary", "params": {...}}
--   response: {"id": 1, "result": {...}, "ms": 9.8}  |  {"id": 1, "error": {"code": "...", "message": "..."}}
-- The engine boots once (~5 s); every later call reuses the warm state.
-- Run with cwd = <PoB2 checkout>/src and LUA_PATH covering ../runtime/lua and this lua/ dir.
local core = require("pob2core")
local json = nil

local stdout = io.stdout
local function send(t)
	stdout:write(json.encode(t), "\n")
	stdout:flush()
end

local methods = {
	ping = function() return { pong = true, version = core.version, boot_ms = core.boot_ms } end,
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
send({ id = 0, result = { ready = true, version = core.version, boot_ms = core.boot_ms } })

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
				local t0 = core.now_ms()
				local ok, res = xpcall(function() return fn(req.params or {}) end, function(e)
					if type(e) == "table" then return e end
					return { code = "engine", message = tostring(e), trace = debug.traceback("", 2) }
				end)
				if ok then
					send({ id = req.id, result = res, ms = core.now_ms() - t0 })
				else
					send({ id = req.id, error = res })
				end
			end
		end
	end
end
