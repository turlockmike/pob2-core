#!/usr/bin/env luajit
-- pob2 pack exporter (CAP-01 step 1): loads PoB2 data modules from a fork checkout
-- in a sandbox and writes canonical Raw IR JSON (one file per domain) + manifest.json.
--
-- Usage: luajit tools/pack-exporter/export.lua --fork <PathOfBuilding-PoE2 dir> --out <dir>
--        luajit tools/pack-exporter/export.lua --selftest
--
-- Rules (docs/specs/CAP-01 §5.1):
--  * mod()/flag()/skill() constructor calls are replaced by recording stubs that return
--    plain records tagged with "$ctor".
--  * Embedded Lua functions are never executed by the IR; each one becomes a behavior hook
--    {hook_id, owner, kind, source_file, line} and the value is replaced by {"$hook": id}.
--  * Output is deterministic: object keys sorted bytewise, numbers printed with %.17g
--    (integers as %d), no timestamps or absolute paths.

local EXPORTER_VERSION = "pob2-pack-exporter/1.0.0"
local IR_SCHEMA = 1

local bit = require("bit")
local band, bor, bxor, bnot = bit.band, bit.bor, bit.bxor, bit.bnot
local rshift, lshift, ror, tobit = bit.rshift, bit.lshift, bit.ror, bit.tobit
local s_format, s_byte, s_char = string.format, string.byte, string.char
local t_concat, t_insert, t_sort = table.concat, table.insert, table.sort

-- @spec CAP-01#5.1
local function log(...)
	io.stderr:write("[export] ", t_concat({ ... }, " "), "\n")
end

---------------------------------------------------------------------------
-- SHA-256 (pure LuaJIT, bit ops)
---------------------------------------------------------------------------
local K256 = {
	0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
	0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
	0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
	0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
	0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
	0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
	0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
	0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
}
for i = 1, 64 do K256[i] = tobit(K256[i]) end

-- @spec CAP-01#5.1, CAP-01#12.1
local function sha256(msg)
	local len = #msg
	local extra = 64 - ((len + 9) % 64)
	if extra == 64 then extra = 0 end
	local bitlen = len * 8
	local hi = math.floor(bitlen / 4294967296)
	local lo = bitlen % 4294967296
	msg = msg .. "\128" .. string.rep("\0", extra) ..
		s_char(band(rshift(hi, 24), 255), band(rshift(hi, 16), 255), band(rshift(hi, 8), 255), band(hi, 255),
			band(rshift(lo, 24), 255), band(rshift(lo, 16), 255), band(rshift(lo, 8), 255), band(lo, 255))
	local h0, h1, h2, h3 = tobit(0x6a09e667), tobit(0xbb67ae85), tobit(0x3c6ef372), tobit(0xa54ff53a)
	local h4, h5, h6, h7 = tobit(0x510e527f), tobit(0x9b05688c), tobit(0x1f83d9ab), tobit(0x5be0cd19)
	local w = {}
	for chunk = 1, #msg, 64 do
		for i = 0, 15 do
			local a, b, c, d = s_byte(msg, chunk + i * 4, chunk + i * 4 + 3)
			w[i] = bor(lshift(a, 24), lshift(b, 16), lshift(c, 8), d)
		end
		for i = 16, 63 do
			local v15, v2 = w[i - 15], w[i - 2]
			local s0 = bxor(ror(v15, 7), ror(v15, 18), rshift(v15, 3))
			local s1 = bxor(ror(v2, 17), ror(v2, 19), rshift(v2, 10))
			w[i] = tobit(w[i - 16] + s0 + w[i - 7] + s1)
		end
		local a, b, c, d, e, f, g, h = h0, h1, h2, h3, h4, h5, h6, h7
		for i = 0, 63 do
			local S1 = bxor(ror(e, 6), ror(e, 11), ror(e, 25))
			local ch = bxor(band(e, f), band(bnot(e), g))
			local t1 = tobit(h + S1 + ch + K256[i + 1] + w[i])
			local S0 = bxor(ror(a, 2), ror(a, 13), ror(a, 22))
			local maj = bxor(band(a, b), band(a, c), band(b, c))
			local t2 = tobit(S0 + maj)
			h, g, f, e, d, c, b, a = g, f, e, tobit(d + t1), c, b, a, tobit(t1 + t2)
		end
		h0, h1, h2, h3 = tobit(h0 + a), tobit(h1 + b), tobit(h2 + c), tobit(h3 + d)
		h4, h5, h6, h7 = tobit(h4 + e), tobit(h5 + f), tobit(h6 + g), tobit(h7 + h)
	end
	return s_format("%08x%08x%08x%08x%08x%08x%08x%08x",
		h0 % 4294967296, h1 % 4294967296, h2 % 4294967296, h3 % 4294967296,
		h4 % 4294967296, h5 % 4294967296, h6 % 4294967296, h7 % 4294967296)
end

---------------------------------------------------------------------------
-- Deterministic JSON encoder with hook recording
---------------------------------------------------------------------------
local escapes = {
	['"'] = '\\"', ['\\'] = '\\\\', ['\b'] = '\\b', ['\f'] = '\\f', ['\n'] = '\\n', ['\r'] = '\\r', ['\t'] = '\\t',
}
-- @spec CAP-01#5.1, CAP-01#12.1
local function is_valid_utf8(s)
	local i, n = 1, #s
	while i <= n do
		local c = s_byte(s, i)
		local need
		if c < 0x80 then need = 0
		elseif c >= 0xC2 and c <= 0xDF then need = 1
		elseif c >= 0xE0 and c <= 0xEF then need = 2
		elseif c >= 0xF0 and c <= 0xF4 then need = 3
		else return false end
		for j = 1, need do
			local cc = s_byte(s, i + j)
			if not cc or cc < 0x80 or cc > 0xBF then return false end
		end
		i = i + need + 1
	end
	return true
end

local stats = { invalid_utf8 = 0, nonfinite = 0, cycles = 0 }

-- @spec CAP-01#5.1, CAP-01#12.1
local function latin1_to_utf8(s)
	return (s:gsub("[\128-\255]", function(ch)
		local c = s_byte(ch)
		return s_char(0xC0 + rshift(c, 6), 0x80 + band(c, 0x3F))
	end))
end

-- @spec CAP-01#5.1, CAP-01#12.1
local function json_string(s)
	if not is_valid_utf8(s) then
		stats.invalid_utf8 = stats.invalid_utf8 + 1
		s = latin1_to_utf8(s)
	end
	return '"' .. s:gsub('[%c"\\]', function(ch)
		return escapes[ch] or s_format("\\u%04x", s_byte(ch))
	end) .. '"'
end

-- @spec CAP-01#5.1, CAP-01#12.1
local function json_number(v)
	if v ~= v or v == math.huge or v == -math.huge then
		stats.nonfinite = stats.nonfinite + 1
		local tag = (v ~= v) and "nan" or (v > 0 and "inf" or "-inf")
		return '{"$num":"' .. tag .. '"}'
	end
	if v == math.floor(v) and v >= -9007199254740992 and v <= 9007199254740992 then
		if v == 0 then return "0" end -- normalises -0
		return s_format("%d", v)
	end
	-- shortest of %.15g/%.16g/%.17g that round-trips exactly (preserves PoB literals)
	for _, fmt in ipairs({ "%.15g", "%.16g" }) do
		local s = s_format(fmt, v)
		if tonumber(s) == v then return s end
	end
	return s_format("%.17g", v)
end

-- @spec CAP-01#5.1, CAP-01#12.1
local function key_string(k)
	local tk = type(k)
	if tk == "string" then return k end
	if tk == "number" then
		if k == math.floor(k) then return s_format("%d", k) end
		return s_format("%.17g", k)
	end
	if tk == "boolean" then return tostring(k) end
	error("unsupported table key type " .. tk)
end

-- Encoder context: collects hooks for one domain.
local Encoder = {}
Encoder.__index = Encoder

-- @spec CAP-01#5.1, CAP-01#12.1
local function new_encoder(domain, src_root, owner_depth)
	return setmetatable({ domain = domain, src_root = src_root, owner_depth = owner_depth or 1,
		hooks = {}, path = {}, seen = {} }, Encoder)
end

-- @spec CAP-01#5.1, CAP-01#7
function Encoder:hook(fn)
	local info = debug.getinfo(fn, "S")
	local src = info.source or "?"
	src = src:gsub("^@", "")
	if src:sub(1, #self.src_root) == self.src_root then src = src:sub(#self.src_root + 1) end
	src = src:gsub("^/", "")
	local path = self.path
	local owner = {}
	for i = 1, math.min(self.owner_depth, #path) do owner[#owner + 1] = path[i] end
	local kind = "function"
	for i = #path, 1, -1 do
		if not path[i]:match("^%d+$") then kind = path[i]; break end
	end
	local id = self.domain .. ":" .. t_concat(path, ".")
	self.hooks[#self.hooks + 1] = {
		hook_id = id, owner = t_concat(owner, "."), kind = kind,
		source_file = src, line = info.linedefined or 0,
	}
	return id
end

-- @spec CAP-01#5.1, CAP-01#12.1
function Encoder:encode(v, out)
	local tv = type(v)
	if tv == "nil" then out[#out + 1] = "null"
	elseif tv == "boolean" then out[#out + 1] = v and "true" or "false"
	elseif tv == "number" then out[#out + 1] = json_number(v)
	elseif tv == "string" then out[#out + 1] = json_string(v)
	elseif tv == "function" then
		out[#out + 1] = '{"$hook":' .. json_string(self:hook(v)) .. '}'
	elseif tv == "table" then
		if self.seen[v] then
			stats.cycles = stats.cycles + 1
			out[#out + 1] = '{"$cycle":true}'
			return
		end
		self.seen[v] = true
		-- pure sequence 1..n ?
		local n, count = #v, 0
		for _ in pairs(v) do count = count + 1 end
		local path = self.path
		if count == 0 then
			out[#out + 1] = "[]"
		elseif n > 0 and n == count then
			local ok = true
			for i = 1, n do if v[i] == nil then ok = false; break end end
			if ok then
				out[#out + 1] = "["
				for i = 1, n do
					if i > 1 then out[#out + 1] = "," end
					path[#path + 1] = tostring(i)
					self:encode(v[i], out)
					path[#path] = nil
				end
				out[#out + 1] = "]"
				self.seen[v] = nil
				return
			end
		end
		-- `#v` is any border, so a table with a [0] and a hole can also have n == count.
		if count > 0 then
			local keys, kmap = {}, {}
			for k in pairs(v) do
				local ks = key_string(k)
				if kmap[ks] ~= nil then error("duplicate key after stringification: " .. ks) end
				kmap[ks] = k
				keys[#keys + 1] = ks
			end
			t_sort(keys)
			out[#out + 1] = "{"
			for i, ks in ipairs(keys) do
				if i > 1 then out[#out + 1] = "," end
				out[#out + 1] = json_string(ks)
				out[#out + 1] = ":"
				path[#path + 1] = ks
				self:encode(v[kmap[ks]], out)
				path[#path] = nil
			end
			out[#out + 1] = "}"
		end
		self.seen[v] = nil
	else
		error("cannot encode value of type " .. tv)
	end
end

-- @spec CAP-01#5.1, CAP-01#12.1
local function encode_value(enc, v)
	local out = {}
	enc:encode(v, out)
	return t_concat(out)
end

---------------------------------------------------------------------------
-- Sandbox
---------------------------------------------------------------------------
local Sandbox = {}

-- @spec CAP-01#5.1
local function make_env(src_root, files_read)
	local env = {}
	local base = {
		"assert", "error", "ipairs", "next", "pairs", "pcall", "select", "tonumber", "tostring", "type",
		"unpack", "rawget", "rawset", "rawequal", "setmetatable", "getmetatable", "xpcall",
	}
	for _, name in ipairs(base) do env[name] = _G[name] end
	env.string, env.table, env.math, env.bit = string, table, math, bit
	env.print = function(...) log("module print:", ...) end
	env._G = env
	env.ConPrintf = function(fmt, ...) log("ConPrintf:", s_format(fmt, ...)) end

	-- PoB helpers used by data modules at load time (copied semantics of Modules/Common.lua).
	env.isValueInArray = function(tbl, val)
		for i, v in ipairs(tbl) do if val == v then return i end end
	end
	env.isValueInTable = function(tbl, val)
		for k, v in pairs(tbl) do if val == v then return k end end
	end
	env.copyTable = function(tbl, noRecurse)
		local out = {}
		for k, v in pairs(tbl) do
			if not noRecurse and type(v) == "table" then out[k] = env.copyTable(v) else out[k] = v end
		end
		return out
	end
	env.tableConcat = function(t1, t2)
		local t3 = {}
		for i = 1, #t1 do t3[#t3 + 1] = t1[i] end
		for i = 1, #t2 do t3[#t3 + 1] = t2[i] end
		return t3
	end

	env.LoadModule = function(name, ...)
		if not name:match("%.lua$") then name = name .. ".lua" end
		local path = src_root .. "/" .. name
		local fh = assert(io.open(path, "rb"), "cannot open " .. path)
		local text = fh:read("*a")
		fh:close()
		files_read[name] = files_read[name] or { bytes = #text, sha256 = sha256(text) }
		local fn, err = loadstring(text, "@" .. path)
		if not fn then error("LoadModule(" .. name .. "): " .. err) end
		setfenv(fn, env)
		return fn(...)
	end
	env.require = function(modname)
		-- only data requires are allowed ("Data.VerisiumCrafts")
		if modname:match("^Data%.") then return env.LoadModule(modname:gsub("%.", "/")) end
		error("sandbox: require('" .. modname .. "') is not allowed")
	end
	-- Strict globals: reading an undefined global is an exporter error, never a silent nil.
	setmetatable(env, { __index = function(_, k)
		error("sandbox: read of undefined global '" .. tostring(k) .. "'", 2)
	end })
	return env
end

-- Recording constructor stubs (PoB's makeSkillMod/makeFlagMod/makeSkillDataMod shapes).
-- @spec CAP-01#5.1
local function pack_tags(...)
	local tags = {}
	for i = 1, select("#", ...) do
		local t = select(i, ...)
		if t ~= nil then tags[#tags + 1] = t end
	end
	return tags
end
-- @spec CAP-01#5.1
local function stub_mod(name, modType, value, flags, keywordFlags, ...)
	return { ["$ctor"] = "mod", name = name, type = modType, value = value,
		flags = flags or 0, keywordFlags = keywordFlags or 0, tags = pack_tags(...) }
end
-- @spec CAP-01#5.1
local function stub_flag(name, ...)
	return { ["$ctor"] = "flag", name = name, type = "FLAG", value = true, flags = 0, keywordFlags = 0,
		tags = pack_tags(...) }
end
-- @spec CAP-01#5.1
local function stub_skill(key, value, ...)
	return { ["$ctor"] = "skill", name = "SkillData", type = "LIST", key = key, value = value,
		flags = 0, keywordFlags = 0, tags = pack_tags(...) }
end

-- Extract `data.<name> = { ... }` (balanced braces) from Modules/Data.lua source text.
-- @spec CAP-01#4, CAP-01#5.1
local function extract_block(text, name)
	local s, e = text:find("\ndata%." .. name .. " = ", 1)
	if not s then return nil end
	local i = e + 1
	while text:sub(i, i):match("%s") do i = i + 1 end
	if text:sub(i, i) ~= "{" then return nil end
	local depth, j = 0, i
	local n = #text
	while j <= n do
		local c = text:sub(j, j)
		if c == "-" and text:sub(j, j + 1) == "--" then
			local nl = text:find("\n", j) or n
			j = nl
		elseif c == '"' or c == "'" then
			local k = j + 1
			while k <= n do
				local d = text:sub(k, k)
				if d == "\\" then k = k + 1 elseif d == c then break end
				k = k + 1
			end
			j = k
		elseif c == "{" then depth = depth + 1
		elseif c == "}" then
			depth = depth - 1
			if depth == 0 then return text:sub(i, j) end
		end
		j = j + 1
	end
	return nil
end

---------------------------------------------------------------------------
-- Export driver
---------------------------------------------------------------------------
-- @spec CAP-01#5.1
local function read_file(path)
	local fh = io.open(path, "rb")
	if not fh then return nil end
	local t = fh:read("*a")
	fh:close()
	return t
end

-- @spec CAP-01#5.1
local function write_file(path, text)
	local fh = assert(io.open(path, "wb"))
	fh:write(text)
	fh:close()
end

-- `io.popen` and `os.execute` go through cmd.exe on Windows.
local WINDOWS = package.config:sub(1, 1) == "\\"
local DEVNULL = WINDOWS and " 2>NUL" or " 2>/dev/null"

-- @spec CAP-01#5.1
local function git_commit(fork_dir)
	local p = io.popen('git -C "' .. fork_dir .. '" rev-parse HEAD' .. DEVNULL)
	if p then
		local out = p:read("*l")
		p:close()
		if out and out:match("^%x+$") then return out end
	end
	return "unknown"
end

-- @spec CAP-01#5.1, CAP-01#12.1
local function sorted_keys(t)
	local keys = {}
	for k in pairs(t) do keys[#keys + 1] = k end
	t_sort(keys, function(a, b) return key_string(a) < key_string(b) end)
	return keys
end

-- @spec CAP-01#4, CAP-01#5.1
local function export(fork_dir, out_dir)
	local src = fork_dir .. "/src"
	local files_read = {}
	local warnings = {}
	local domains = {}
	-- @spec CAP-01#5.1
	local function warn(msg) warnings[#warnings + 1] = msg; log("WARN", msg) end

	local env = make_env(src, files_read)
	-- Constructors handed to data modules.
	env.mod, env.flag, env.skill = stub_mod, stub_flag, stub_skill

	-- Globals: SkillType/ModFlag/KeywordFlag/colorCodes and game versions.
	env.LoadModule("Data/Global")
	env.LoadModule("GameVersions")
	local latest = env.latestTreeVersion
	local treeVersionList = env.treeVersionList

	-- @spec CAP-01#5.1
	local function write_domain(name, payload, opts)
		opts = opts or {}
		local enc = new_encoder(name, src, opts.owner_depth or 1)
		local body = encode_value(enc, payload)
		local hooks_json = {}
		for i, h in ipairs(enc.hooks) do
			hooks_json[i] = s_format('{"hook_id":%s,"kind":%s,"line":%d,"owner":%s,"source_file":%s}',
				json_string(h.hook_id), json_string(h.kind), h.line, json_string(h.owner), json_string(h.source_file))
		end
		-- top-level keys in sorted order, like every other object
		local text = s_format('{"data":%s,"domain":%s,"hooks":[%s],"ir_schema":%d,"sources":%s}\n',
			body, json_string(name), t_concat(hooks_json, ","), IR_SCHEMA,
			encode_value(new_encoder("_", src), opts.sources or {}))
		write_file(out_dir .. "/" .. name .. ".json", text)
		domains[#domains + 1] = { name = name, file = name .. ".json", bytes = #text, hooks = #enc.hooks,
			sha256 = sha256(text) }
		log(s_format("domain %-12s %9d bytes  %4d hooks", name, #text, #enc.hooks))
	end

	-- globals -----------------------------------------------------------
	write_domain("globals", {
		SkillType = env.SkillType, ModFlag = env.ModFlag, KeywordFlag = env.KeywordFlag,
		treeVersionList = treeVersionList, latestTreeVersion = latest,
		treeVersions = env.treeVersions,
	}, { sources = { "Data/Global.lua", "GameVersions.lua" } })

	-- trees -------------------------------------------------------------
	local trees = {}
	local tree_sources = {}
	for _, v in ipairs(treeVersionList) do
		local rel = "TreeData/" .. v .. "/tree.lua"
		local t = env.LoadModule(rel)
		tree_sources[#tree_sources + 1] = rel
		-- art/asset sections are excluded (CAP-01 §3 non-goals)
		trees[v] = {
			classes = t.classes, constants = t.constants, groups = t.groups, jewelSlots = t.jewelSlots,
			nodes = t.nodes, min_x = t.min_x, min_y = t.min_y, max_x = t.max_x, max_y = t.max_y,
			tree = t.tree,
		}
	end
	write_domain("trees", { versions = treeVersionList, latest = latest, trees = trees },
		{ sources = tree_sources, owner_depth = 3 })

	-- legion / timeless ---------------------------------------------------
	write_domain("legion", {
		tree_legion = env.LoadModule("TreeData/legion/tree-legion"),
		legion_passives = env.LoadModule("Data/TimelessJewelData/LegionPassives"),
		node_index_mapping = env.LoadModule("Data/TimelessJewelData/NodeIndexMapping"),
		legion_trade_ids = env.LoadModule("Data/TimelessJewelData/LegionTradeIds"),
	}, { sources = { "TreeData/legion/tree-legion.lua", "Data/TimelessJewelData/LegionPassives.lua",
		"Data/TimelessJewelData/NodeIndexMapping.lua", "Data/TimelessJewelData/LegionTradeIds.lua" }, owner_depth = 2 })

	-- constants -----------------------------------------------------------
	local misc = env.LoadModule("Data/Misc")
	local dataText = read_file(src .. "/Modules/Data.lua")
	files_read["Modules/Data.lua"] = { bytes = #dataText, sha256 = sha256(dataText) }
	local dataEnvData = {}
	for k, v in pairs(misc) do dataEnvData[k] = v end
	local extracted = {}
	local blockEnv = setmetatable({ data = dataEnvData, colorCodes = env.colorCodes, latestTreeVersion = latest },
		{ __index = function(_, k) error("constants block reads undefined global '" .. tostring(k) .. "'") end })
	for _, name in ipairs({ "misc", "jewelRadii", "keystones", "cursePriority", "ailmentTypeList",
		"elementalAilmentTypeList", "nonDamagingAilmentTypeList", "nonElementalAilmentTypeList",
		"nonDamagingAilment", "buildupTypes", "defaultAilmentDamageTypes", "weaponTypeInfo",
		"unarmedWeaponData", "highPrecisionMods", "itemTagSpecial", "runeInfluences" }) do
		local block = extract_block(dataText, name)
		if not block then
			warn("Modules/Data.lua: block data." .. name .. " not found")
		else
			local fn, err = loadstring("return " .. block, "=Modules/Data.lua:data." .. name)
			if not fn then
				warn("Modules/Data.lua: data." .. name .. " does not compile: " .. tostring(err))
			else
				setfenv(fn, blockEnv)
				local ok, val = pcall(fn)
				if ok then extracted[name] = val; dataEnvData[name] = val
				else warn("Modules/Data.lua: data." .. name .. " failed: " .. tostring(val)) end
			end
		end
	end
	write_domain("constants", { misc_data = misc, data_lua = extracted,
		costs = env.LoadModule("Data/Costs"), inventory_slots = env.LoadModule("Data/InventorySlots"),
		character_melee_skills = env.LoadModule("Data/CharacterMeleeSkills"),
	}, { sources = { "Data/Misc.lua", "Modules/Data.lua", "Data/Costs.lua", "Data/InventorySlots.lua",
		"Data/CharacterMeleeSkills.lua" }, owner_depth = 2 })

	-- item bases ------------------------------------------------------------
	-- The base and unique files PoB2 loads: read its own `itemTypes` list, so a renamed or split file
	-- (shield.lua became buckler/targe/crestshield/towershield) is never dropped unnoticed.
	local dataSrc = assert(io.open(src .. "/Modules/Data.lua", "r")):read("*a")
	local itemTypes = {}
	for t in assert(dataSrc:match("local itemTypes = (%b{})"), "Modules/Data.lua: itemTypes not found"):gmatch('"([%w_]+)"') do
		itemTypes[#itemTypes + 1] = t
	end
	local loadedType = {}
	for _, t in ipairs(itemTypes) do loadedType[t] = true end
	-- @spec CAP-01#5.1
	local function list_dir(rel)
		local names = {}
		local dir = src .. '/' .. rel
		local cmd = WINDOWS and ('dir /b "' .. dir:gsub("/", "\\") .. '"') or ('ls -1 "' .. dir .. '"')
		local p = io.popen(cmd .. DEVNULL)
		if p then
			for line in p:lines() do
				line = line:gsub("%s+$", "")
				if line:match("%.lua$") then names[#names + 1] = (line:gsub("%.lua$", "")) end
			end
			p:close()
		end
		t_sort(names)
		return names
	end
	local bases_by_file, base_sources = {}, {}
	for _, t in ipairs(list_dir("Data/Bases")) do
		local by_id, tbl = {}, {}
		env.LoadModule("Data/Bases/" .. t)(by_id)
		-- Upstream keys bases by metadata id since 1.0; the pack looks them up by name. Keep the
		-- one Data.lua's getItemBase returns: visible first, then lowest level, then id.
		local function level(base) return base.req and base.req.level or 1 end
		for _, id in ipairs(sorted_keys(by_id)) do
			local base = by_id[id]
			local name = base.name or id
			local kept = tbl[name]
			if not kept or (kept.hidden and not base.hidden)
				or (not kept.hidden == not base.hidden and level(base) < level(kept)) then tbl[name] = base end
		end
		bases_by_file[t] = { loaded_by_pob = loadedType[t] == true, bases = tbl }
		base_sources[#base_sources + 1] = "Data/Bases/" .. t .. ".lua"
	end
	write_domain("bases", { load_order = itemTypes, files = bases_by_file },
		{ sources = base_sources, owner_depth = 3 })

	-- mod pools (needed by generated uniques too) ------------------------------
	local modFiles = { Item = "ModItem", Exclusive = "ModItemExclusive", Jewel = "ModJewel", Flask = "ModFlask",
		Charm = "ModCharm", Corruption = "ModCorrupted", Desecrated = "ModVeiled", IncursionLimb = "ModIncursionLimb" }
	local pools, pool_sources = {}, {}
	for _, key in ipairs(sorted_keys(modFiles)) do
		pools[key] = env.LoadModule("Data/" .. modFiles[key])
		pool_sources[#pool_sources + 1] = "Data/" .. modFiles[key] .. ".lua"
	end
	local essences = env.LoadModule("Data/Essence")
	local verisium = env.require("Data.VerisiumCrafts")
	write_domain("mods", { pools = pools, essences = essences, verisium_crafts = verisium },
		{ sources = (function() local s = { unpack(pool_sources) }; s[#s + 1] = "Data/Essence.lua"; s[#s + 1] = "Data/VerisiumCrafts.lua"; return s end)(),
		  owner_depth = 2 })

	write_domain("runes", { runes = env.LoadModule("Data/ModRunes"),
		rune_influences = extracted.runeInfluences }, { sources = { "Data/ModRunes.lua" }, owner_depth = 2 })
	write_domain("emotions", { emotions = env.LoadModule("Data/LiquidEmotions") },
		{ sources = { "Data/LiquidEmotions.lua" }, owner_depth = 2 })

	-- gems & skills -------------------------------------------------------------
	local gems = env.LoadModule("Data/Gems")
	local skillFiles = { "act_str", "act_dex", "act_int", "other", "minion", "spectre", "sup_str", "sup_dex", "sup_int" }
	local skills, skill_file, skill_sources = {}, {}, {}
	for _, f in ipairs(skillFiles) do
		local before = {}
		for k in pairs(skills) do before[k] = true end
		env.LoadModule("Data/Skills/" .. f)(skills, stub_mod, stub_flag, stub_skill)
		for k in pairs(skills) do if not before[k] then skill_file[k] = f end end
		skill_sources[#skill_sources + 1] = "Data/Skills/" .. f .. ".lua"
	end
	-- The game IDs of a skill's stat sets are only in the export templates.
	for _, f in ipairs(skillFiles) do
		local id
		for line in read_file(src .. "/Export/Skills/" .. f .. ".txt"):gmatch("[^\r\n]+") do
			id = line:match("^#skill (%w+)") or id
			local set = line:match("^#set (%w+)")
			if set and skills[id] then
				skills[id].statSetIds = skills[id].statSetIds or {}
				table.insert(skills[id].statSetIds, set)
			end
		end
	end
	local statMap = env.LoadModule("Data/SkillStatMap")(stub_mod, stub_flag, stub_skill)
	write_domain("gems", { gems = gems }, { sources = { "Data/Gems.lua" }, owner_depth = 2 })
	local skill_sources_all = { unpack(skill_sources) }
	skill_sources_all[#skill_sources_all + 1] = "Data/SkillStatMap.lua"
	write_domain("skills", { skills = skills, skill_file = skill_file, stat_map = statMap },
		{ sources = skill_sources_all, owner_depth = 2 })

	-- monsters --------------------------------------------------------------------
	local minions = env.LoadModule("Data/Minions")(stub_mod, stub_flag)
	local spectres = env.LoadModule("Data/Spectres")(stub_mod, stub_flag)
	local bosses = env.LoadModule("Data/Bosses")
	local bossSkills = env.LoadModule("Data/BossSkills")
	local worldAreas = {}
	env.LoadModule("Data/WorldAreas")(worldAreas)
	write_domain("monsters", { minions = minions, spectres = spectres, bosses = bosses,
		boss_skills = bossSkills, world_areas = worldAreas },
		{ sources = { "Data/Minions.lua", "Data/Spectres.lua", "Data/Bosses.lua", "Data/BossSkills.lua",
			"Data/WorldAreas.lua" }, owner_depth = 2 })

	-- uniques -------------------------------------------------------------------------
	local uniques_by_file, unique_sources = {}, {}
	for _, t in ipairs(list_dir("Data/Uniques")) do
		uniques_by_file[t] = { loaded_by_pob = loadedType[t] == true, items = env.LoadModule("Data/Uniques/" .. t) }
		unique_sources[#unique_sources + 1] = "Data/Uniques/" .. t .. ".lua"
	end
	uniques_by_file["race"] = { loaded_by_pob = true, items = env.LoadModule("Data/Uniques/Special/race") }
	unique_sources[#unique_sources + 1] = "Data/Uniques/Special/race.lua"
	-- Generated.lua / New.lua mutate data.uniques; run them against a data view.
	local prevData = rawget(env, "data")
	-- Generated.lua reads gem.grantedEffect (set up by Data.lua's setupGem) and rewrites
	-- gem names, so it gets shallow copies wired to the loaded skills, never the IR tables.
	local gemView = {}
	for id, gem in pairs(gems) do
		local g = {}
		for k, v in pairs(gem) do g[k] = v end
		g.grantedEffect = skills[gem.grantedEffectId] or {}
		gemView[id] = g
	end
	rawset(env, "data", { itemMods = pools, keystones = extracted.keystones,
		gems = gemView, uniques = {} })
	env.LoadModule("Data/Uniques/Special/Generated")
	env.LoadModule("Data/Uniques/Special/New")
	local genData = rawget(env, "data")
	rawset(env, "data", prevData)
	uniques_by_file["generated"] = { loaded_by_pob = true, items = genData.uniques.generated or {} }
	uniques_by_file["new"] = { loaded_by_pob = true, items = genData.uniques.new or {} }
	unique_sources[#unique_sources + 1] = "Data/Uniques/Special/Generated.lua"
	unique_sources[#unique_sources + 1] = "Data/Uniques/Special/New.lua"
	write_domain("uniques", { load_order = itemTypes, files = uniques_by_file },
		{ sources = unique_sources, owner_depth = 2 })

	-- ModCache baseline ------------------------------------------------------------------
	local cache = env.LoadModule("Data/ModCache")
	local lines = {}
	for _, line in ipairs(sorted_keys(cache)) do
		local entry = cache[line]
		lines[#lines + 1] = { line = line, parsed = entry[1] ~= nil, mods = entry[1], extra = entry[2] }
	end
	write_domain("modcache", { lines = lines }, { sources = { "Data/ModCache.lua" }, owner_depth = 2 })

	-- quest rewards + config schema -------------------------------------------------------
	-- Quest rewards are passive tree nodes since 1.0; older trees had them as config options.
	local has_quests = io.open(src .. "/Data/QuestRewards.lua", "rb")
	if has_quests then has_quests:close() end
	local questRewards = has_quests and env.LoadModule("Data/QuestRewards") or {}
	local cfgData = {}
	for k, v in pairs(misc) do cfgData[k] = v end
	for k, v in pairs(extracted) do cfgData[k] = v end
	cfgData.questRewards = questRewards
	cfgData.bossSkills = bossSkills.bossSkills
	rawset(env, "data", cfgData)
	local configOptions = env.LoadModule("Modules/ConfigOptions")
	rawset(env, "data", prevData)
	-- Entries after the generated "Quest Rewards" section header come from
	-- addQuestModsRewardsConfigOptions(); mark them so counts can separate static options.
	local generated = false
	for _, opt in ipairs(configOptions) do
		if opt.section == "Quest Rewards" then generated = true end
		if generated then opt["$generated"] = true end
	end
	write_domain("config", { options = configOptions, quest_rewards = questRewards },
		{ sources = has_quests and { "Modules/ConfigOptions.lua", "Data/QuestRewards.lua" }
			or { "Modules/ConfigOptions.lua" }, owner_depth = 2 })

	-- PoE1-shaped leftovers: exported to Raw IR, excluded from the pack (CAP-01 §7).
	local leftovers, leftover_sources = {}, {}
	for key, name in pairs({ cluster_jewels = "Data/ClusterJewels", pantheons = "Data/Pantheons" }) do
		local fh = io.open(src .. "/" .. name .. ".lua", "rb")
		if fh then
			fh:close()
			leftovers[key] = env.LoadModule(name)
			leftover_sources[#leftover_sources + 1] = name .. ".lua"
		end
	end
	t_sort(leftover_sources)
	write_domain("poe1_leftovers", leftovers, { sources = leftover_sources, owner_depth = 2 })

	-- Source-level key scans: Lua table constructors silently keep the last of two equal
	-- keys, so duplicate definitions are only visible in the source text (data.duplicate_key).
	local key_scans = {}
	-- @spec CAP-01#5.1
	local function scan_keys(rel, pattern, domain)
		local text = read_file(src .. "/" .. rel)
		local seen, order, dups = {}, 0, {}
		for key in text:gmatch(pattern) do
			order = order + 1
			if seen[key] then dups[#dups + 1] = key else seen[key] = true end
		end
		local unique = 0
		for _ in pairs(seen) do unique = unique + 1 end
		key_scans[#key_scans + 1] = { file = rel, domain = domain, definitions = order, unique = unique, duplicates = dups }
	end
	scan_keys("Data/Gems.lua", "\n\t%[\"([^\"]+)\"%] = {", "gems")
	scan_keys("Data/Minions.lua", "\nminions%[\"([^\"]+)\"%] = {", "minions")
	scan_keys("Data/Spectres.lua", "\nminions%[\"([^\"]+)\"%] = {", "spectres")
	scan_keys("Data/ModRunes.lua", "\n\t%[\"([^\"]+)\"%] = {", "runes")
	for _, f in ipairs(skillFiles) do scan_keys("Data/Skills/" .. f .. ".lua", "\nskills%[\"([^\"]+)\"%] = {", "skills") end
	for _, t in ipairs(list_dir("Data/Bases")) do scan_keys("Data/Bases/" .. t .. ".lua", "\nitemBases%[\"([^\"]+)\"%] = {", "bases") end

	-- manifest -----------------------------------------------------------------------------
	local file_list = {}
	for _, path in ipairs(sorted_keys(files_read)) do
		file_list[#file_list + 1] = { path = path, bytes = files_read[path].bytes, sha256 = files_read[path].sha256 }
	end
	t_sort(domains, function(a, b) return a.name < b.name end)
	local manifest = {
		exporter = "tools/pack-exporter/export.lua",
		exporter_version = EXPORTER_VERSION,
		ir_schema = IR_SCHEMA,
		fork_commit = git_commit(fork_dir),
		latest_tree_version = latest,
		tree_versions = treeVersionList,
		files = file_list,
		domains = domains,
		warnings = warnings,
		encoder_stats = stats,
		key_scans = key_scans,
	}
	write_file(out_dir .. "/manifest.json", encode_value(new_encoder("manifest", src), manifest) .. "\n")
	log("wrote", #domains, "domains,", #file_list, "source files, commit", manifest.fork_commit)
	return manifest
end

---------------------------------------------------------------------------
-- Self-test
---------------------------------------------------------------------------
-- @spec CAP-01#5.1, CAP-01#12.1
local function selftest()
	local failures = 0
	-- @spec CAP-01#5.1, CAP-01#12.1
	local function check(name, cond)
		if cond then io.stdout:write("ok   ", name, "\n")
		else failures = failures + 1; io.stdout:write("FAIL ", name, "\n") end
	end
	-- manifest file hashes are content hashes: byte-identical inputs give identical hashes
	-- @spec CAP-01#5.1, CAP-01#12.1
	local function test_sha256()
		check("sha256 empty", sha256("") == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
		check("sha256 abc", sha256("abc") == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
		check("sha256 56-byte block boundary",
			sha256("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq") ==
			"248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1")
	end
	-- canonical Raw IR JSON: sorted keys, round-trip floats, stable key spelling
	-- @spec CAP-01#5.1, CAP-01#12.1
	local function test_json_encoding()
		local enc = new_encoder("t", "", 1)
		check("json sorted keys", encode_value(enc, { b = 1, a = { 1, 2, 3 }, c = "x\n" }) == '{"a":[1,2,3],"b":1,"c":"x\\n"}')
		check("json float shortest roundtrip", encode_value(enc, 9.1599998474121) == "9.1599998474121")
		check("json float 17 digits", tonumber(encode_value(enc, 0.1 + 0.2)) == 0.1 + 0.2)
		check("json integer key", encode_value(enc, { [4080418644] = { "s" } }) == '{"4080418644":["s"]}')
		check("json mixed table", encode_value(enc, { type = "Suffix", "line" }) == '{"1":"line","type":"Suffix"}')
	end
	-- embedded functions become behavior hooks; constructors become recording stubs
	-- @spec CAP-01#5.1, CAP-01#7
	local function test_hooks_and_stubs()
		local e2 = new_encoder("dom", "", 1)
		local out = encode_value(e2, { Owner = { preDamageFunc = function() end } })
		check("function becomes hook", out == '{"Owner":{"preDamageFunc":{"$hook":"dom:Owner.preDamageFunc"}}}')
		check("hook recorded", #e2.hooks == 1 and e2.hooks[1].owner == "Owner" and e2.hooks[1].kind == "preDamageFunc")
		local m = stub_mod("Life", "BASE", 10, nil, nil, { type = "Condition", var = "X" })
		check("mod stub record", m["$ctor"] == "mod" and m.flags == 0 and #m.tags == 1)
	end
	-- data.<name> tables are read out of Modules/Data.lua source text
	-- @spec CAP-01#4, CAP-01#5.1
	local function test_extract_block()
		check("extract block", extract_block("x\ndata.foo = { a = { 1 }, b = \"}\" } -- }\n", "foo") == '{ a = { 1 }, b = "}" }')
	end
	test_sha256()
	test_json_encoding()
	test_hooks_and_stubs()
	test_extract_block()
	io.stdout:write(failures == 0 and "selftest: all passed\n" or ("selftest: " .. failures .. " failed\n"))
	return failures == 0
end

---------------------------------------------------------------------------
-- CLI
---------------------------------------------------------------------------
-- @spec CAP-01#5.1
local function usage()
	io.stdout:write([[
pob2 pack exporter: PoB2 Lua data -> Raw IR JSON + manifest.json
usage:
  luajit tools/pack-exporter/export.lua --fork <PathOfBuilding-PoE2 dir> --out <dir>
  luajit tools/pack-exporter/export.lua --selftest
  luajit tools/pack-exporter/export.lua --help
]])
end

local args = { ... }
local fork, out
local i = 1
while i <= #args do
	local a = args[i]
	if a == "--help" or a == "-h" then usage(); os.exit(0)
	elseif a == "--selftest" then os.exit(selftest() and 0 or 1)
	elseif a == "--fork" then fork = args[i + 1]; i = i + 1
	elseif a == "--out" then out = args[i + 1]; i = i + 1
	else io.stderr:write("unknown argument: ", a, "\n"); usage(); os.exit(2) end
	i = i + 1
end
if not fork or not out then usage(); os.exit(2) end
fork = fork:gsub("/+$", "")
os.execute(WINDOWS and ('if not exist "' .. out:gsub("/", "\\") .. '" mkdir "' .. out:gsub("/", "\\") .. '"') or ('mkdir -p "' .. out .. '"'))
local ok, err = xpcall(function() export(fork, out) end, debug.traceback)
if not ok then
	io.stderr:write("export failed: ", tostring(err), "\n")
	os.exit(1)
end
