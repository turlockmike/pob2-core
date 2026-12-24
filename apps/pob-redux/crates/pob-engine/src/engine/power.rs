//! Node power: what each unallocated passive would add.

use super::*;

impl Engine {
    pub(super) fn m_power_stats(&self) -> Value {
        json!({
            "stats": [
                { "stat": Value::Null, "label": "Offence / Defence" },
                { "stat": "FullDPS", "label": "Full DPS" },
                { "stat": "CombinedDPS", "label": "Combined DPS" },
                { "stat": "TotalEHP", "label": "Effective Hit Pool" },
                { "stat": "Life", "label": "Total Life" },
                { "stat": "EnergyShield", "label": "Energy Shield" },
                { "stat": "Mana", "label": "Total Mana" },
                { "stat": "Spirit", "label": "Spirit" },
                { "stat": "Armour", "label": "Armour" },
                { "stat": "Evasion", "label": "Evasion" },
                { "stat": "Ward", "label": "Runic Ward" },
            ]
        })
    }

    pub(super) fn m_power_stat_values(&mut self, params: &Value) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let mut values = Map::new();
        if let Some(stats) = params.get("stats").and_then(Value::as_array) {
            for s in stats {
                if let Some(k) = s.as_str() {
                    let v = pl.and_then(|m| m.get(k)).cloned().unwrap_or(Value::Null);
                    values.insert(k.to_string(), v);
                }
            }
        }
        Ok(json!({ "values": values }))
    }

    pub(super) fn m_tree_power(&mut self, params: &Value) -> Result<Value> {
        let t0 = Instant::now();
        let stat = params.get("stat").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let max_depth = params
            .get("maxDepth")
            .and_then(Value::as_f64)
            .map(|d| d.max(1.0) as u32);
        let threads = params
            .get("threads")
            .and_then(Value::as_u64)
            .map(|t| t as usize)
            .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4));

        let mut req = json!({
            "build": self.build_id,
            "threads": threads,
            "path": true,
            "allocated": true,
            "limit": 5000,
        });
        if let Some(s) = stat {
            req["stat"] = json!(s);
            if s.eq_ignore_ascii_case("FullDPS")
                || s.eq_ignore_ascii_case("FullDotDPS")
                || s.eq_ignore_ascii_case("AllDPS")
            {
                req["fulldps"] = json!(true);
                if let Some(fd) = self.default_fulldps_param() {
                    req["fulldps_groups"] = fd;
                }
            }
        } else {
            // Default Offence / Defence mode: enable FullDPS so minion / multi-skill builds light up!
            req["fulldps"] = json!(true);
            if let Some(fd) = self.default_fulldps_param() {
                req["fulldps_groups"] = fd;
            }
        }
        if let Some(d) = max_depth {
            req["max_depth"] = json!(d);
        }

        // Base stat value for percentage formatting on single-stat Power Report rows.
        let base_stat = if let Some(s) = stat {
            self.ensure_summary()
                .ok()
                .and_then(|sum| {
                    sum["player"]
                        .get(s)
                        .and_then(Value::as_f64)
                        .or_else(|| sum["minion"].get(s).and_then(Value::as_f64))
                })
                .filter(|v| v.is_finite() && *v > 0.0)
        } else {
            None
        };

        // Native multi-threaded CAP-09 Power Report sweep in `pob2-core` (ZERO LuaJIT!)
        let res = self
            .core
            .call("nodepower", req)
            .map_err(|e| Error::Other(format!("pob2-core nodepower failed: {e:?}")))?;

        let mut nodes_map = Map::new();
        let mut report = Vec::new();
        let mut max_single = 0.0f64;
        let mut max_off = 0.0f64;
        let mut max_def = 0.0f64;
        let mut max_off_pp = 0.0f64;
        let mut max_def_pp = 0.0f64;

        let fmt_delta = |val: f64| -> String {
            if stat.is_none() {
                format!("{:+.2}%", val * 100.0)
            } else {
                let raw = if val.abs() >= 1000.0 || (val - val.round()).abs() < 0.05 {
                    format!("{val:+.0}")
                } else {
                    format!("{val:+.1}")
                };
                match base_stat {
                    Some(b) => format!("{raw} ({:+.1}%)", (val / b) * 100.0),
                    None => raw,
                }
            }
        };

        let rows = res.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
        for row in &rows {
            let id = row["id"].as_u64().unwrap_or(0);
            let name = row["name"].as_str().unwrap_or("").to_string();
            let dist = row
                .get("path_dist")
                .and_then(Value::as_u64)
                .or_else(|| row.get("dist").and_then(Value::as_u64));
            let allocated = row
                .get("alloc")
                .or_else(|| row.get("allocated"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let ty = row
                .get("type")
                .or_else(|| row.get("kind"))
                .and_then(Value::as_str)
                .map(str::to_string);

            let single = row.get("value").or_else(|| row.get("delta")).and_then(Value::as_f64);
            let off = row.get("offence").and_then(Value::as_f64).or(single);
            let def = row.get("defence").and_then(Value::as_f64);
            let path_total = row
                .get("pathValue")
                .or_else(|| row.get("path_value"))
                .and_then(Value::as_f64)
                .or(single)
                .unwrap_or(0.0);
            let path_power = match dist {
                Some(d) if d > 0 => path_total / d as f64,
                _ => path_total,
            };
            let power = single.or(off).or(def).unwrap_or(0.0);

            if !allocated {
                if let Some(s) = single {
                    max_single = max_single.max(s.max(0.0));
                }
                if let Some(o) = off {
                    max_off = max_off.max(o.max(0.0));
                    if let Some(d) = dist.filter(|&d| d > 0) {
                        max_off_pp = max_off_pp.max(o.max(0.0) / d as f64);
                    }
                }
                if let Some(d_val) = def {
                    max_def = max_def.max(d_val.max(0.0));
                    if let Some(d) = dist.filter(|&d| d > 0) {
                        max_def_pp = max_def_pp.max(d_val.max(0.0) / d as f64);
                    }
                }
            }

            nodes_map.insert(
                id.to_string(),
                json!({
                    "s": single,
                    "o": off,
                    "d": def,
                    "p": path_power,
                    "dist": dist,
                }),
            );

            report.push(json!({
                "id": id,
                "name": name,
                "power": power,
                "powerStr": fmt_delta(power),
                "pathPower": path_power,
                "pathPowerStr": fmt_delta(path_power),
                "allocated": allocated,
                "pathDist": dist,
                "type": ty,
            }));
        }

        let out = json!({
            "stat": stat,
            "label": stat.unwrap_or("Offence / Defence"),
            "nodes": nodes_map,
            "max": {
                "singleStat": max_single,
                "offence": max_off,
                "defence": max_def,
                "offencePerPoint": max_off_pp,
                "defencePerPoint": max_def_pp,
            },
            "report": report,
            "ms": t0.elapsed().as_secs_f64() * 1000.0,
            "rev": self.rev,
        });
        self.last_power = Some(out.clone());
        Ok(out)
    }
}
