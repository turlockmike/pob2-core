# pob2-core

Path of Building 2's calc engine as a small library plus a JSON CLI, built for AI agents. There is no GUI: the agent asks questions and builds whatever UI it needs.

All game math comes from PoB2 itself. `vendor/PathOfBuilding-PoE2` is a git submodule pinned to `turlockmike/PathOfBuilding-PoE2@il-full`, which is upstream `dev` plus Infernal Legion. This repo only drives PoB's own objects: the headless boot, the build importers, `calcsTab`'s misc calculator (the override path PoB's tooltips and Node Power use) and the passive spec.

## Layout

```
lua/pob2core/init.lua   library: boot, load, summary, groups, set_main/fulldps/config,
                        whatif, nodepower (shardable), allocate/deallocate, search, export
lua/server.lua          JSON-lines RPC loop (one warm engine per process)
python/pob2core/        Engine (one warm worker), Pool (N workers, sharded sweeps)
bin/pob2                CLI: one-shot commands, `serve` (stdio or Unix socket), `call`
scripts/sync-upstream   bump the submodule to the fork's latest il-full, run the tests, commit
scripts/bench           timing harness
tests/                  parity + contract tests on Mike's lvl 97 moonlaif (GGG JSON snapshot)
```

## Setup

```
git clone --recurse-submodules <repo> && cd pob2-core
# needs LuaJIT (2.1 with PoB's syntax backports; $POB2_LUAJIT or `luajit` on PATH)
# and lua-zlib + lua-utf8 on LUA_CPATH (~/.local/lib/lua/5.1 is searched)
bin/pob2 --selftest
```

## CLI

`BUILD` can be a PoB XML export, a GGG character-API JSON, a PoB build code, or `-` for stdin.

```
pob2 summary   BUILD [--main G] [--fulldps 4,8|all] [--config enemyIsBoss=Pinnacle]
pob2 groups    BUILD
pob2 whatif    BUILD --add 1234,5678 [--remove 42] [--stat CombinedDPS --stat IL] [--no-fulldps]
pob2 nodepower BUILD [--stat AllDPS] [--limit 25] [--workers 4] [--max-depth 3] [--allocated]
pob2 search    BUILD "minion life"
pob2 serve [--socket /run/user/$UID/pob2.sock]
pob2 --socket S <command> . ...      reuse the daemon's warm, already-loaded build
pob2 call METHOD '{"json":"params"}' --socket S
```

Stat names are any PoB output key (`CombinedDPS`, `FullDPS`, `TotalEHP`, `Life`, ...), `Minion.<key>`, `IL` (Infernal Legion ignite from the Full DPS pass) or `AllDPS` (player plus minion CombinedDPS). With no `--stat`, `nodepower` ranks by PoB's own offence/defence pair.

## RPC (stdio or socket)

One JSON object per line in each direction:

```
-> {"id":1,"method":"load","params":{"json":"<GGG character JSON>"}}
<- {"id":1,"result":{"class":"Witch","ascendancy":"Lich","level":97,...},"ms":1640}
-> {"id":2,"method":"whatif","params":{"add":[12345],"stats":["AllDPS","IL"]}}
<- {"id":2,"result":{"delta":{"AllDPS":{"before":..,"after":..,"delta":..,"pct":..}},"ms":19.8}}
```

Methods: `ping load info summary groups set_main set_fulldps set_config whatif nodepower allocate deallocate search export shutdown`. Errors come back as `{"error":{"code":"not_found|no_build|no_method|engine","message":...}}`.

## Library

```python
from pob2core import Engine, Pool
with Engine() as e:
    e.load(path="moonlaif.json")
    e.call("set_main", group=8); e.call("set_fulldps", groups=[8])
    e.summary()["infernalLegionIgniteDPS"]
    e.whatif(add=[12345], stats=["AllDPS"])
with Pool(4) as p:
    p.each("load", json=open("moonlaif.json").read())
    p.nodepower(stat="AllDPS", limit=25)
```

`Pool.nodepower` shards the sweep by unique mod set, so travel nodes that share a modKey are only evaluated once across all workers.

## Infernal Legion

PoB adds IL's ignite only in the Full DPS pass, as its own actor, so it never shows up in a minion's CombinedDPS. To read it, put the spectre's group in Full DPS (`--fulldps G`); `summary` then returns `infernalLegionIgniteDPS`. The tests pin both of moonlaif's IL spectres to the PoB2 baseline.

## Upstream sync

`scripts/sync-upstream` fetches the fork's `il-full`, runs the parity tests and commits the submodule bump. Keep the fork itself in step with PoB2 upstream `dev`; this repo never patches PoB source.

## Timings

Measured on Mike's lvl 97 moonlaif (128 allocated nodes; 3,270 sweep candidates, 1,439 unique mod sets), on a 4-core Intel N150 under WSL2:

| Operation | Time |
|---|---|
| Engine boot (once per process) | 3.8–5.7 s |
| Load build (GGG JSON) | 1.6–2.1 s |
| `summary` on the warm daemon | 0.6 ms in the engine, ~2 ms CLI round trip |
| `whatif`, one node, light main skill | 9–13 ms |
| `whatif`, IL spectre as main skill with Full DPS | 20–30 ms |
| Node Power sweep, 1 worker, IL + Full DPS | 35–40 s |
| Node Power sweep, 4 warm workers | 8.5 s (light main skill) to 17–20 s (IL + Full DPS) |

To reproduce: `scripts/bench [BUILD]`.
