//! Sidebar numbers, breakdowns, calculation pages and build summaries.

use super::*;

impl Engine {
    pub(super) fn m_version(&self) -> Value {
        let versions: Vec<String> = self.pack.tree_versions().map(str::to_string).collect();
        let latest = self.pack.header().latest_tree_version.clone();
        let builds_dir = self.cfg.user_dir.join("Path of Building (PoE2)").join("Builds");
        json!({
            "game": "poe2",
            "pobVersion": format!("pob2-core {} (zero-LuaJIT)", env!("CARGO_PKG_VERSION")),
            "treeVersions": versions,
            "latestTreeVersion": latest,
            "userPath": self.cfg.user_dir.to_string_lossy(),
            "buildPath": builds_dir.to_string_lossy(),
        })
    }

    pub(super) fn m_get_build(&self) -> Result<Value> {
        let (class_id, asc_id) = self.class_and_asc_ids();
        let pts = self.compute_point_counts();
        let asc_name = self.doc.character.ascendancy.clone();
        let title = match &asc_name {
            Some(a) if !a.is_empty() && a != "None" => {
                format!("Level {} {} - {}", self.doc.character.level, a, self.build_name)
            }
            _ => format!("Level {} {} - {}", self.doc.character.level, self.doc.character.class, self.build_name),
        };
        Ok(json!({
            "generation": self.generation,
            "name": self.build_name,
            "file": self.build_file,
            "level": self.doc.character.level,
            "levelAuto": self.doc.character.level_auto,
            "classId": class_id,
            "className": self.doc.character.class,
            "ascendClassId": asc_id,
            "ascendClassName": asc_name,
            "secondaryAscendClassId": 0,
            "secondaryAscendClassName": Value::Null,
            "mainSocketGroup": self.doc.selection.main_socket_group,
            "treeVersion": self.doc.tree_version,
            "rev": self.rev,
            "findingsRev": self.findings_rev,
            "unsaved": self.unsaved,
            "title": title,
            "targetVersion": self.doc.character.target_version.clone().unwrap_or_else(|| "0_1".into()),
            "characterLinked": self.linked_character_name.is_some(),
            "linkedCharacterName": self.linked_character_name,
            "fileModified": self.build_file.as_deref().and_then(file_mtime_secs),
            "points": {
                "used": pts.spent,
                "max": pts.max_pts,
                "ascUsed": pts.asc_used,
                "ascMax": 8,
                "weaponSet1Used": pts.ws1_used,
                "weaponSet2Used": pts.ws2_used,
                "weaponSetMax": 24,
                "socketsUsed": pts.sockets_used,
                "requiredLevelText": Value::Null,
                "act": Value::Null,
            },
        }))
    }

    pub(super) fn m_get_stats(&mut self, params: &Value) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let mut stats = Map::new();
        if let Some(fields) = params.get("fields").and_then(Value::as_array) {
            for f in fields {
                if let Some(k) = f.as_str() {
                    if let Some(v) = pl.and_then(|m| m.get(k)) {
                        stats.insert(k.to_string(), v.clone());
                    }
                }
            }
        } else if let Some(m) = pl {
            for (k, v) in m {
                stats.insert(k.clone(), v.clone());
            }
        }
        Ok(json!({ "stats": stats, "rev": self.rev }))
    }

    pub(super) fn m_list_stat_keys(&mut self) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let mut keys: Vec<String> = summary
            .get("player")
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        Ok(json!({ "keys": keys }))
    }

    pub(super) fn m_get_sidebar(&mut self) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let mn = summary.get("minion").and_then(Value::as_object);
        let mut rows: Vec<Value> = Vec::new();

        let main_skill = summary
            .get("mainSkill")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !main_skill.is_empty() {
            rows.push(sidebar_row(16, Some("Main Skill"), Some(main_skill), None, false, None));
        }

        // Player sidebar rows matching sidebar-groups.ts canonical keys
        let specs: &[(&str, &str, StatFmt)] = &[
            ("FullDPS", "Full DPS", StatFmt::Num1),
            ("FullDotDPS", "Full DoT DPS", StatFmt::Num1),
            ("CombinedDPS", "Combined DPS", StatFmt::Num1),
            ("TotalDPS", "Total DPS", StatFmt::Num1),
            ("TotalDotDPS", "Total DoT DPS", StatFmt::Num1),
            ("IgniteDPS", "Ignite DPS", StatFmt::Num1),
            ("BleedDPS", "Bleed DPS", StatFmt::Num1),
            ("PoisonDPS", "Poison DPS", StatFmt::Num1),
            ("AverageHit", "Average Hit", StatFmt::Num1),
            ("Speed", "Cast / Attack Rate", StatFmt::Num2),
            ("CritChance", "Crit Chance", StatFmt::Pct2),
            ("CritMultiplier", "Crit Bonus", StatFmt::MovePct),
            ("HitChance", "Hit Chance", StatFmt::Pct0),
            ("ManaCost", "Mana Cost", StatFmt::Int),
            ("Str", "Strength", StatFmt::Int),
            ("Dex", "Dexterity", StatFmt::Int),
            ("Int", "Intelligence", StatFmt::Int),
            ("Life", "Total Life", StatFmt::Int),
            ("EnergyShield", "Energy Shield", StatFmt::Int),
            ("Mana", "Total Mana", StatFmt::Int),
            ("Spirit", "Spirit", StatFmt::Int),
            ("SpiritUnreserved", "Unreserved Spirit", StatFmt::Int),
            ("Ward", "Runic Ward", StatFmt::Int),
            ("TotalEHP", "Effective Hit Pool", StatFmt::Int),
            ("PhysicalMaximumHitTaken", "Phys Max Hit", StatFmt::Int),
            ("FireMaximumHitTaken", "Fire Max Hit", StatFmt::Int),
            ("ColdMaximumHitTaken", "Cold Max Hit", StatFmt::Int),
            ("LightningMaximumHitTaken", "Lightning Max Hit", StatFmt::Int),
            ("ChaosMaximumHitTaken", "Chaos Max Hit", StatFmt::Int),
            ("Armour", "Armour", StatFmt::Int),
            ("PhysicalDamageReduction", "Phys. Damage Reduction", StatFmt::Pct0),
            ("Evasion", "Evasion Rating", StatFmt::Int),
            ("EvadeChance", "Evade Chance", StatFmt::Pct0),
            ("DeflectionRating", "Deflection Rating", StatFmt::Int),
            ("DeflectChance", "Deflect Chance", StatFmt::Pct0),
            ("EffectiveBlockChance", "Block Chance", StatFmt::Pct0),
            ("FireResist", "Fire Res.", StatFmt::Pct0),
            ("ColdResist", "Cold Res.", StatFmt::Pct0),
            ("LightningResist", "Lightning Res.", StatFmt::Pct0),
            ("ChaosResist", "Chaos Res.", StatFmt::Pct0),
            ("EffectiveMovementSpeedMod", "Movement Speed", StatFmt::MovePct),
        ];

        let player_has_hit_dps = pl
            .map(|m| {
                m.get("CombinedDPS").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                    || m.get("TotalDPS").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                    || m.get("TotalDotDPS").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
            })
            .unwrap_or(false);
        let hide_zero_player_offence = mn.is_some() && !player_has_hit_dps;

        if let Some(m) = pl {
            for &(key, label, fmt) in specs {
                if hide_zero_player_offence
                    && matches!(
                        key,
                        "CombinedDPS"
                            | "TotalDPS"
                            | "TotalDotDPS"
                            | "IgniteDPS"
                            | "BleedDPS"
                            | "PoisonDPS"
                            | "AverageHit"
                            | "Speed"
                            | "CritChance"
                            | "CritMultiplier"
                            | "HitChance"
                    )
                {
                    continue;
                }
                let Some(val) = m.get(key).and_then(Value::as_f64) else { continue };
                if matches!(
                    key,
                    "Ward"
                        | "DeflectionRating"
                        | "DeflectChance"
                        | "EffectiveBlockChance"
                        | "TotalDotDPS"
                        | "FullDotDPS"
                        | "IgniteDPS"
                        | "BleedDPS"
                        | "PoisonDPS"
                ) && val == 0.0
                {
                    continue;
                }
                let formatted = fmt.format(val);
                rows.push(sidebar_row(16, Some(label), Some(&formatted), Some(key), true, Some("player")));
                if key == "FullDPS" {
                    for (ail_name, ail_src, ail_dps) in best_ailment_rows(&summary) {
                        let short = ail_name.strip_prefix("Best ").unwrap_or(&ail_name);
                        let lbl = format!("{short} ({ail_src})");
                        let val_s = StatFmt::Num1.format(ail_dps);
                        rows.push(sidebar_row(16, Some(&lbl), Some(&val_s), Some("SkillDPS"), true, Some("player")));
                    }
                }
            }
        }

        if let Some(m) = mn {
            let m_specs: &[(&str, &str, StatFmt)] = &[
                ("CombinedDPS", "Minion Combined DPS", StatFmt::Num1),
                ("TotalDPS", "Minion Total DPS", StatFmt::Num1),
                ("TotalDotDPS", "Minion DoT DPS", StatFmt::Num1),
                ("IgniteDPS", "Minion Ignite DPS", StatFmt::Num1),
                ("BleedDPS", "Minion Bleed DPS", StatFmt::Num1),
                ("PoisonDPS", "Minion Poison DPS", StatFmt::Num1),
                ("Speed", "Minion Attack / Cast Rate", StatFmt::Num2),
                ("CritChance", "Minion Crit Chance", StatFmt::Pct2),
                ("CritMultiplier", "Minion Crit Bonus", StatFmt::MovePct),
                ("HitChance", "Minion Hit Chance", StatFmt::Pct0),
                ("Life", "Minion Life", StatFmt::Int),
                ("LifeRegenRecovery", "Minion Life Regen", StatFmt::Num1),
            ];
            for &(key, label, fmt) in m_specs {
                if let Some(val) = m.get(key).and_then(Value::as_f64) {
                    if val > 0.0 || key == "Life" {
                        let formatted = fmt.format(val);
                        rows.push(sidebar_row(16, Some(label), Some(&formatted), Some(key), true, Some("minion")));
                    }
                }
            }
            if let Some(il_dps) = summary.get("infernalLegionIgniteDPS").and_then(Value::as_f64) {
                if il_dps > 0.0 {
                    let formatted = StatFmt::Num1.format(il_dps);
                    rows.push(sidebar_row(
                        16,
                        Some("Infernal Legion Ignite"),
                        Some(&formatted),
                        Some("IL"),
                        true,
                        Some("minion"),
                    ));
                }
            }
        }

        let mut warning_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut warning_order: Vec<String> = Vec::new();
        let mut debug_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut debug_order: Vec<String> = Vec::new();
        let mut push_warning = |line: String| {
            let entry = warning_counts.entry(line.clone()).or_insert(0);
            if *entry == 0 {
                warning_order.push(line);
            }
            *entry += 1;
        };
        let mut push_debug = |line: String| {
            let entry = debug_counts.entry(line.clone()).or_insert(0);
            if *entry == 0 {
                debug_order.push(line);
            }
            *entry += 1;
        };

        // Actionable resource & passive point checks (matches classic PoB2 sidebar warnings).
        if let Some(m) = pl {
            let spirit_unres = m.get("SpiritUnreserved").and_then(Value::as_f64).unwrap_or(0.0);
            if spirit_unres < 0.0 {
                push_warning(format!("Spirit is over-reserved ({spirit_unres:.0} unreserved)"));
            }
            let mana = m.get("Mana").and_then(Value::as_f64).unwrap_or(0.0);
            let mana_unres = m.get("ManaUnreserved").and_then(Value::as_f64).unwrap_or(0.0);
            if mana > 0.0 && mana_unres < 0.0 {
                push_warning(format!("Mana is over-reserved ({mana_unres:.0} unreserved)"));
            }
        }
        let pts = self.compute_point_counts();
        if pts.spent > pts.max_pts {
            push_warning(format!(
                "You have {} passive points allocated (max {} at level {})",
                pts.spent, pts.max_pts, self.doc.character.level
            ));
        }

        // Route user-actionable diagnostics into `warnings`, and internal parser / oracle-parity notes into `devDebug`.
        if let Some(ds) = summary.get("diagnostics").and_then(Value::as_array) {
            for d in ds {
                let sev = d["severity"].as_str().unwrap_or("");
                if !matches!(sev, "warning" | "error") {
                    continue;
                }
                let code = d["code"].as_str().unwrap_or("");
                let msg = d["message"].as_str().unwrap_or("");
                if msg.is_empty() {
                    continue;
                }
                let is_internal_noise = code.starts_with("parse.")
                    || matches!(
                        code,
                        "skill.trigger_unmodelled"
                            | "calc.unsupported_hook"
                            | "skill.unsupported_hook"
                            | "item.unsupported_hook"
                            | "config.unsupported_option"
                            | "config.unknown_option"
                            | "config.quest_unmatched"
                            | "calc.output_unavailable"
                            | "skill.invalid_stat_set"
                            | "minion.level_table_exhausted"
                    )
                    || msg.contains("no modifier form matched")
                    || msg.contains("oracle parity:");
                let raw_subj = d["subject"].as_str().unwrap_or("");
                let subj: String = if let Some(id_str) = raw_subj.strip_prefix("item:") {
                    id_str
                        .parse::<u32>()
                        .ok()
                        .and_then(|id| self.doc.items.get(&id))
                        .map(|it| it.display_name())
                        .unwrap_or_else(|| raw_subj.to_string())
                } else if let Some(rest) = raw_subj.strip_prefix("group ") {
                    let mut parts = rest.splitn(2, ' ');
                    match (parts.next(), parts.next()) {
                        (Some(num), Some(eff_id)) => {
                            let label = self
                                .pack
                                .skill(eff_id)
                                .map(|sk| self.pack.str(sk.name))
                                .filter(|n| !n.is_empty());
                            match label {
                                Some(name) => format!("Group {num} ({name})"),
                                None => format!("Group {num} ({eff_id})"),
                            }
                        }
                        _ => raw_subj.to_string(),
                    }
                } else {
                    raw_subj.to_string()
                };
                let loc = d["location"].as_str().unwrap_or("");
                let line = match (!subj.is_empty(), !loc.is_empty()) {
                    (true, true) => format!("{subj}: {loc} ({msg})"),
                    (false, true) => format!("{loc} ({msg})"),
                    (true, false) => format!("{subj}: {msg}"),
                    (false, false) => msg.to_string(),
                };
                if is_internal_noise && sev != "error" {
                    push_debug(line);
                } else {
                    push_warning(line);
                }
            }
        }
        let warnings: Vec<String> = warning_order
            .into_iter()
            .map(|w| {
                let n = warning_counts.get(&w).copied().unwrap_or(1);
                if n > 1 { format!("{w} (×{n})") } else { w }
            })
            .collect();
        let dev_debug: Vec<String> = debug_order
            .into_iter()
            .map(|w| {
                let n = debug_counts.get(&w).copied().unwrap_or(1);
                if n > 1 { format!("{w} (×{n})") } else { w }
            })
            .collect();

        Ok(json!({ "rows": rows, "warnings": warnings, "devDebug": dev_debug, "rev": self.rev }))
    }

    pub(super) fn m_stat_breakdown(&mut self, params: &Value) -> Result<Value> {
        let stat = params.get("stat").and_then(Value::as_str).unwrap_or("Life");
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");

        if matches!(stat, "FullDPS" | "FullDotDPS" | "SkillDPS") {
            let summary = self.ensure_summary()?;
            if let Some(full_rows) = summary.get("fullDPS").and_then(Value::as_array) {
                if !full_rows.is_empty() {
                    let full_dps = summary
                        .get("player")
                        .and_then(|p| p.get("FullDPS"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let full_dot = summary
                        .get("player")
                        .and_then(|p| p.get("FullDotDPS"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let mut lines = vec![format!("^xD4AF37Full DPS^7 = {}", StatFmt::Num1.format(full_dps))];
                    if full_dot > 0.0 {
                        lines.push(format!("  Full DoT DPS: {}", StatFmt::Num1.format(full_dot)));
                    }
                    let mut table_rows = Vec::new();
                    for r in full_rows {
                        let dps = r.get("dps").and_then(Value::as_f64).unwrap_or(0.0);
                        if dps <= 0.0 {
                            continue;
                        }
                        let name = r.get("name").and_then(Value::as_str).unwrap_or("");
                        let src = r.get("source").and_then(Value::as_str).unwrap_or("");
                        let is_derived = r
                            .get("is_derived")
                            .or_else(|| r.get("isDerived"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let is_minion = r
                            .get("is_minion")
                            .or_else(|| r.get("isMinion"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let count = r.get("count").and_then(Value::as_f64).unwrap_or(1.0);
                        let kind = if is_derived {
                            "Ailment / DoT"
                        } else if is_minion {
                            "Minion"
                        } else {
                            "Skill"
                        };
                        let source_label = if !src.is_empty() {
                            src.to_string()
                        } else {
                            kind.to_string()
                        };
                        table_rows.push(json!({
                            "dps": StatFmt::Num1.format(dps),
                            "kind": kind,
                            "name": name,
                            "source": if count > 1.0 && !is_derived {
                                format!("{source_label} (x{count:.0})")
                            } else {
                                source_label
                            },
                        }));
                    }
                    let mut sections = vec![json!({ "type": "text", "size": 15, "lines": lines })];
                    if !table_rows.is_empty() {
                        sections.push(json!({
                            "type": "table",
                            "label": format!("Active DPS & Ailment Sources ({} rows)", table_rows.len()),
                            "footer": Value::Null,
                            "cols": [
                                { "label": "DPS", "key": "dps", "right": true },
                                { "label": "Kind", "key": "kind", "right": false },
                                { "label": "Skill / Ailment", "key": "name", "right": false },
                                { "label": "Source", "key": "source", "right": false },
                            ],
                            "rows": table_rows,
                        }));
                    }
                    return Ok(json!({ "sections": sections, "rev": self.rev }));
                }
            }
        }

        let bd = self
            .core
            .call("breakdown_tree", json!({ "build": self.build_id, "stat": stat, "actor": actor }))
            .map_err(|e| Error::Other(format!("breakdown_tree failed: {e:?}")))?;
        let val = bd.get("value").and_then(Value::as_f64).unwrap_or(0.0);
        let formula = bd.get("formula").and_then(Value::as_str).unwrap_or("output");
        let mut lines = vec![format!("^xD4AF37{stat}^7 = {val:.2}  ({formula})")];
        if let Some(inputs) = bd.get("inputs").and_then(Value::as_array) {
            for inp in inputs {
                let n = inp["name"].as_str().unwrap_or("");
                let v = &inp["value"];
                lines.push(format!("  {n}: {v}"));
            }
        }
        let mut sections = vec![json!({ "type": "text", "size": 15, "lines": lines })];

        // Render structured BASE / INC / MORE / OVERRIDE buckets from `breakdown_tree`
        let mut table_rows: Vec<Value> = Vec::new();
        fn collect_bd_rows(node: &Value, depth: usize, out: &mut Vec<Value>) {
            let prefix = "  ".repeat(depth);
            if let Some(buckets) = node.get("buckets").and_then(Value::as_array) {
                for b in buckets {
                    let kind = b["kind"].as_str().unwrap_or("");
                    let stat_name = b["stat"].as_str().unwrap_or(node["stat"].as_str().unwrap_or(""));
                    if let Some(rows) = b.get("rows").and_then(Value::as_array) {
                        for r in rows {
                            let val_str = r
                                .get("value")
                                .and_then(Value::as_f64)
                                .map(|v| format!("{v:+.2}"))
                                .unwrap_or_else(|| r["value"].to_string());
                            let src = r
                                .get("source")
                                .and_then(|s| s.get("label").and_then(Value::as_str).or_else(|| s.as_str()))
                                .unwrap_or("Built-in");
                            out.push(json!({
                                "value": val_str,
                                "kind": format!("{prefix}{kind}"),
                                "stat": stat_name,
                                "source": src,
                            }));
                        }
                    }
                }
            }
            if let Some(children) = node.get("children").and_then(Value::as_array) {
                for ch in children {
                    collect_bd_rows(ch, depth + 1, out);
                }
            }
        }
        collect_bd_rows(&bd, 0, &mut table_rows);
        if !table_rows.is_empty() {
            sections.push(json!({
                "type": "table",
                "label": format!("Modifier provenance ({} rows)", table_rows.len()),
                "footer": Value::Null,
                "cols": [
                    { "label": "Value", "key": "value", "right": true },
                    { "label": "Kind", "key": "kind", "right": false },
                    { "label": "Stat", "key": "stat", "right": false },
                    { "label": "Source", "key": "source", "right": false },
                ],
                "rows": table_rows,
            }));
        }
        Ok(json!({ "sections": sections, "rev": self.rev }))
    }

    pub(super) fn m_sidebar_breakdown(&mut self, params: &Value) -> Result<Value> {
        let row_index = params.get("rowIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let sb = self.m_get_sidebar()?;
        // Sidebar.svelte passes 1-based rowIndex (`rowIndex + 1`).
        let row = sb["rows"]
            .as_array()
            .and_then(|r| r.get(row_index.saturating_sub(1)));
        let stat = row.and_then(|r| r["stat"].as_str()).unwrap_or("Life");
        let actor = row.and_then(|r| r["actor"].as_str()).unwrap_or("player");
        let lhs = row.and_then(|r| r["lhs"].as_str()).unwrap_or("");
        if stat == "SkillDPS" && lhs.contains("Infernal Legion") {
            return self.m_stat_breakdown(&json!({ "stat": "IL", "actor": "il" }));
        }
        self.m_stat_breakdown(&json!({ "stat": stat, "actor": actor }))
    }

    pub(super) fn m_build_warnings(&mut self) -> Result<Value> {
        let sidebar = self.m_get_sidebar()?;
        let mut warnings: Vec<String> = sidebar
            .get("warnings")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let main_idx = self.doc.selection.main_socket_group.saturating_sub(1) as usize;
        let main_disabled = match self.doc.groups().get(main_idx) {
            Some(g) if !g.enabled => Some("Main socket group is disabled".to_string()),
            Some(g) if g.gems.iter().all(|x| !x.enabled) => Some("All gems in main socket group are disabled".to_string()),
            _ => None,
        };
        if let Some(ref reason) = main_disabled {
            if !warnings.iter().any(|w| w == reason) {
                warnings.push(reason.clone());
            }
        }
        Ok(json!({
            "warnings": warnings,
            "mainSkillDisabled": main_disabled,
        }))
    }

    pub(super) fn m_calc_report(&mut self, params: &Value) -> Result<Value> {
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");
        let sec_q = params
            .get("section")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let row_q = params
            .get("row")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let summary = self.ensure_summary()?;
        let src = if actor == "minion" {
            summary.get("minion").and_then(Value::as_object)
        } else {
            summary.get("player").and_then(Value::as_object)
        };

        if sec_q.is_none() {
            let mut list = Vec::new();
            for &(id, title, _, _, keys) in CALC_LAYOUT {
                let count = src
                    .map(|m| keys.iter().filter(|(k, _, _)| m.get(*k).and_then(Value::as_f64).is_some()).count())
                    .unwrap_or(0);
                if count > 0 {
                    list.push(json!({ "id": id, "label": title, "rows": count }));
                }
            }
            return Ok(json!({ "actor": actor, "sections": list }));
        }

        let needle = sec_q.unwrap();
        let mut matched = Vec::new();
        for &(id, title, _, _, keys) in CALC_LAYOUT {
            let matches_sec = id.to_ascii_lowercase().contains(&needle)
                || title.to_ascii_lowercase().contains(&needle);
            if !matches_sec {
                continue;
            }
            let mut rows = Vec::new();
            if let Some(m) = src {
                for &(key, label, _) in keys {
                    if let Some(v) = m.get(key).and_then(Value::as_f64) {
                        let mut row_obj = json!({
                            "stat": key,
                            "label": label,
                            "value": format!("{v:.2}"),
                        });
                        if let Some(ref rq) = row_q {
                            if label.to_ascii_lowercase().contains(rq) || key.to_ascii_lowercase().contains(rq) {
                                if let Ok(bd) = self.m_stat_breakdown(&json!({ "stat": key, "actor": actor })) {
                                    row_obj["breakdown"] = bd["sections"].clone();
                                }
                            }
                        }
                        rows.push(row_obj);
                    }
                }
            }
            matched.push(json!({
                "id": id,
                "label": title,
                "rows": rows,
            }));
        }
        Ok(json!({ "actor": actor, "sections": matched }))
    }

    pub(super) fn m_alloc_cost(&mut self, params: &Value) -> Result<Value> {
        let mut main = 0usize;
        let mut ascendancy = 0usize;
        let mut blocked: Option<String> = None;

        if let Some(ids) = params.get("ids").and_then(Value::as_array) {
            let tree = self.active_tree();
            for v in ids {
                let Some(nid) = v.as_u64().map(|x| x as u32) else {
                    continue;
                };
                if self.doc.passives.nodes.contains_key(&nid) {
                    continue;
                }
                if let Some(node) = tree.and_then(|t| t.node(nid)) {
                    if matches!(node.kind, NodeKind::ClassStart | NodeKind::AscendancyStart)
                        || node.has(node_flags::FREE_ALLOCATE)
                    {
                        continue;
                    }
                    if node.ascendancy.is_some() {
                        ascendancy += 1;
                    } else {
                        main += 1;
                    }
                } else {
                    main += 1;
                }
            }
        } else if let Some(id) = params.get("id").and_then(Value::as_u64).map(|x| x as u32) {
            if !self.doc.passives.nodes.contains_key(&id) {
                match self.m_node_hover(&json!({ "id": id })) {
                    Ok(hover) => {
                        if let Some(b) = hover.get("blocked").and_then(Value::as_str) {
                            blocked = Some(b.to_string());
                        }
                        let tree = self.active_tree();
                        if let Some(path) = hover.get("path").and_then(Value::as_array) {
                            for p in path {
                                let Some(nid) = p.as_u64().map(|x| x as u32) else {
                                    continue;
                                };
                                if self.doc.passives.nodes.contains_key(&nid) {
                                    continue;
                                }
                                if let Some(node) = tree.and_then(|t| t.node(nid)) {
                                    if matches!(node.kind, NodeKind::ClassStart | NodeKind::AscendancyStart)
                                        || node.has(node_flags::FREE_ALLOCATE)
                                    {
                                        continue;
                                    }
                                    if node.ascendancy.is_some() {
                                        ascendancy += 1;
                                    } else {
                                        main += 1;
                                    }
                                } else {
                                    main += 1;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        blocked = Some(e.to_string());
                    }
                }
            }
        }

        Ok(json!({
            "main": main,
            "ascendancy": ascendancy,
            "blocked": blocked,
        }))
    }

    pub(super) fn m_item_detail(&self, params: &Value) -> Result<Value> {
        let slot = req_str(params, "slot")?;
        let item_id = if let Some(rest) = slot.strip_prefix("Jewel ") {
            rest.trim()
                .parse::<u32>()
                .ok()
                .and_then(|nid| self.doc.passives.jewel_sockets.get(&nid).copied())
                .unwrap_or(0)
        } else {
            self.doc
                .active_item_set()
                .and_then(|s| s.slot(slot))
                .unwrap_or(0)
        };
        if item_id == 0 {
            return Ok(json!({ "slot": slot, "empty": true }));
        }
        let Some(item) = self.doc.items.get(&item_id) else {
            return Ok(json!({ "slot": slot, "empty": true }));
        };
        let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
        let item_type = self
            .pack
            .base(&item.base_name)
            .map(|b| self.pack.str(b.item_type).to_string());
        let implicits: Vec<&str> = item
            .mods
            .iter()
            .filter(|m| m.section == pob2_model::ModSection::Implicit)
            .map(|m| m.text.as_str())
            .collect();
        let explicits: Vec<&str> = item
            .mods
            .iter()
            .filter(|m| m.section != pob2_model::ModSection::Implicit)
            .map(|m| m.text.as_str())
            .collect();
        let runes: Vec<&str> = item.runes.iter().map(|r| r.name.as_str()).collect();
        Ok(json!({
            "slot": slot,
            "itemId": item.id,
            "name": item.display_name(),
            "title": item.title,
            "baseName": item.base_name,
            "type": item_type,
            "rarity": item.rarity.as_str(),
            "itemLevel": item.item_level,
            "quality": item.quality,
            "corrupted": item.flags.corrupted,
            "implicits": implicits,
            "explicits": explicits,
            "runes": runes,
            "raw": raw,
        }))
    }

    pub(super) fn m_preview_item(&mut self, params: &Value) -> Result<Value> {
        let raw = if let Some(text) = params.get("text").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            pob2_model::clipboard::to_pob(text)
        } else if let Some(name) = params.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            let u = self
                .pack
                .items()
                .uniques
                .iter()
                .find(|u| self.pack.str(u.name).eq_ignore_ascii_case(name))
                .ok_or_else(|| Error::Other(format!("unique item '{name}' not found")))?;
            format_unique_text(u, &self.pack)
        } else {
            return Err(Error::Other("preview_item requires 'text' or 'name'".into()));
        };

        let parsed = pob2_model::itemtext::parse(0, &raw);
        let slot = params
            .get("slot")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| detect_poe2_slot(&raw, &self.pack))
            .unwrap_or_else(|| "Weapon 1".into());
        let replaces = self
            .doc
            .active_item_set()
            .and_then(|s| s.slot(&slot))
            .and_then(|iid| self.doc.items.get(&iid))
            .map(|i| i.display_name());

        let res = self
            .core
            .call(
                "whatif",
                json!({
                    "build": self.build_id,
                    "edits": [{ "kind": "replace_item", "slot": slot, "item": raw }],
                    "stats": [
                        "FullDPS", "CombinedDPS", "AllDPS", "TotalEHP", "Life",
                        "EnergyShield", "Armour", "Evasion", "Spirit",
                        "FireResist", "ColdResist", "LightningResist", "ChaosResist"
                    ],
                    "fulldps": true,
                    "scorecard": true,
                }),
            )
            .map_err(|e| Error::Other(format!("preview_item whatif failed: {e:?}")))?;

        Ok(json!({
            "slot": slot,
            "item": parsed.display_name(),
            "baseName": parsed.base_name,
            "rarity": parsed.rarity.as_str(),
            "replaces": replaces,
            "delta": res.get("delta").cloned().unwrap_or_else(|| json!({})),
            "pct": res.get("pct").cloned().unwrap_or_else(|| json!({})),
            "scorecard": res.get("scorecard").cloned().unwrap_or(Value::Null),
            "redFlags": res.get("red_flags").cloned().unwrap_or_else(|| json!([])),
            "unparsed": [],
        }))
    }

    pub(super) fn m_checkpoint(&mut self, params: &Value) -> Result<Value> {
        let label = params
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("checkpoint-{}", self.checkpoints.len() + 1));
        let xml = self.export_current_xml()?;
        if let Some(existing) = self.checkpoints.iter_mut().find(|(l, _)| l == &label) {
            existing.1 = xml;
        } else {
            self.checkpoints.push((label.clone(), xml));
            if self.checkpoints.len() > 32 {
                self.checkpoints.remove(0);
            }
        }
        let labels: Vec<String> = self.checkpoints.iter().map(|(l, _)| l.clone()).collect();
        Ok(json!({ "label": label, "checkpoints": labels }))
    }

    pub(super) fn m_rollback(&mut self, params: &Value) -> Result<Value> {
        let req_label = params
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let entry = match req_label {
            Some(lbl) => self.checkpoints.iter().rev().find(|(l, _)| l == lbl).cloned(),
            None => self.checkpoints.last().cloned(),
        };
        let Some((restored, xml)) = entry else {
            return Err(Error::Other("no matching checkpoint to restore".into()));
        };
        self.push_undo()?;
        self.doc = pob2_model::import(&xml, Some(&self.pack), &ImportOptions::default())
            .map_err(|e| Error::Other(format!("rollback import failed: {e}")))?;
        self.sync_doc_to_core()?;
        let labels: Vec<String> = self.checkpoints.iter().map(|(l, _)| l.clone()).collect();
        Ok(json!({ "restored": restored, "checkpoints": labels }))
    }

    pub(super) fn m_linked_character(&self, params: &Value) -> Value {
        let Some(ref linked_name) = self.linked_character_name else {
            return json!({ "linked": false, "realm": Value::Null, "name": Value::Null });
        };
        let realm = self.linked_character_realm.as_deref().unwrap_or("pc");
        if let Some(names) = params.get("names").and_then(Value::as_array) {
            let matched = names
                .iter()
                .filter_map(Value::as_str)
                .find(|n| n.eq_ignore_ascii_case(linked_name))
                .map(str::to_string);
            return json!({ "linked": true, "realm": realm, "name": matched });
        }
        json!({ "linked": true, "realm": realm, "name": linked_name })
    }

    pub(super) fn m_calc_skill(&mut self, params: &Value) -> Result<Value> {
        let mut changed = false;
        if let Some(g) = params.get("group").and_then(Value::as_u64) {
            self.doc.selection.main_socket_group = g as u32;
            changed = true;
        }
        if let Some(act) = params.get("activeSkill").and_then(Value::as_u64) {
            let gi = self.doc.selection.main_socket_group.saturating_sub(1) as usize;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if let Some(grp) = ss.groups.get_mut(gi) {
                    grp.main_active_skill = act.max(1) as u32;
                    grp.main_active_skill_calcs = act.max(1) as u32;
                    changed = true;
                }
            }
        }
        if changed {
            self.sync_doc_to_core()?;
        }
        let summary = self.ensure_summary()?;
        let groups: Vec<Value> = self
            .doc
            .groups()
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let label = if !g.label.is_empty() {
                    g.label.clone()
                } else {
                    g.gems
                        .iter()
                        .find(|x| !x.support)
                        .or_else(|| g.gems.first())
                        .map(|x| x.name_spec.clone())
                        .unwrap_or_else(|| format!("Group {}", i + 1))
                };
                json!({ "index": i + 1, "label": label })
            })
            .collect();
        let active_group = self.doc.groups().get(self.doc.selection.main_socket_group.saturating_sub(1) as usize);
        let mut active_skills: Vec<Value> = active_group
            .map(|g| {
                g.gems
                    .iter()
                    .filter(|x| !x.support)
                    .enumerate()
                    .map(|(i, x)| json!({ "index": i + 1, "label": x.name_spec }))
                    .collect()
            })
            .unwrap_or_default();
        if active_skills.is_empty() {
            let fallback = summary.get("mainSkill").and_then(Value::as_str).unwrap_or("Default");
            active_skills.push(json!({ "index": 1, "label": fallback }));
        }
        let cur_active = active_group
            .map(|g| g.main_active_skill.max(1).min(active_skills.len() as u32))
            .unwrap_or(1);
        Ok(json!({
            "group": self.doc.selection.main_socket_group,
            "groups": groups,
            "activeSkill": cur_active,
            "activeSkills": active_skills,
            "hasMinion": summary.get("minion").map(|v| !v.is_null()).unwrap_or(false),
        }))
    }

    pub(super) fn m_calc_sections(&mut self, params: &Value) -> Result<Value> {
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");
        let summary = self.ensure_summary()?;
        let src = if actor == "minion" {
            summary.get("minion").and_then(Value::as_object)
        } else {
            summary.get("player").and_then(Value::as_object)
        };
        let mut sections = Vec::new();
        for (si, &(id, title, group, colour, keys)) in CALC_LAYOUT.iter().enumerate() {
            let mut rows = Vec::new();
            if id == "Ailments" {
                for (ri, (label, text, _, _)) in build_ailment_calc_rows(&summary, actor).into_iter().enumerate() {
                    rows.push(json!({
                        "index": ri + 1,
                        "label": label,
                        "textSize": Value::Null,
                        "cells": [{ "index": 1, "text": text, "hasBreakdown": true }],
                    }));
                }
            } else if let Some(m) = src {
                for (ri, &(key, label, fmt)) in keys.iter().enumerate() {
                    if let Some(v) = m.get(key).and_then(Value::as_f64) {
                        rows.push(json!({
                            "index": ri + 1,
                            "label": label,
                            "textSize": Value::Null,
                            "cells": [{ "index": 1, "text": fmt.format(v), "hasBreakdown": true }],
                        }));
                    }
                }
            }
            if !rows.is_empty() {
                sections.push(json!({
                    "index": si + 1,
                    "id": id,
                    "group": group,
                    "colour": colour,
                    "enabled": true,
                    "subSections": [{
                        "index": 1,
                        "label": title,
                        "extra": Value::Null,
                        "colWidth": Value::Null,
                        "rows": rows,
                    }],
                }));
            }
        }
        Ok(json!({ "sections": sections, "rev": self.rev }))
    }

    pub(super) fn m_calc_effects(&mut self, _params: &Value) -> Result<Value> {
        let mut effects: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::<String>::new();
        // Enabled persistent/aura/curse/buff skills in the build
        for g in self.doc.groups() {
            if !g.enabled {
                continue;
            }
            for gem in &g.gems {
                if !gem.enabled || gem.support {
                    continue;
                }
                let pack_gem = gem.resolved_gem.as_deref().and_then(|id| self.pack.gem(id));
                let tags = pack_gem
                    .and_then(|pg| self.pack.opt_str(pg.tag_string))
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let is_curse = tags.contains("curse") || tags.contains("mark");
                let is_buff = tags.contains("persistent") || tags.contains("aura") || tags.contains("buff") || tags.contains("herald");
                if is_curse || is_buff {
                    let name = gem.name_spec.clone();
                    if seen.insert(name.to_ascii_lowercase()) {
                        effects.push(json!({
                            "name": name,
                            "artName": gem.name_spec,
                            "kind": if is_curse { "debuff" } else { "buff" },
                            "count": if gem.count > 1 { json!(gem.count) } else { Value::Null },
                        }));
                    }
                }
            }
        }
        // Active flasks & charms
        if let Some(iset) = self.doc.active_item_set() {
            for sl in &iset.slots {
                if sl.item_id != 0
                    && (sl.name.starts_with("Flask") || sl.name.starts_with("Charm"))
                    && sl.xml_extra.get("active").is_some_and(|v| v == "true")
                {
                    if let Some(it) = self.doc.items.get(&sl.item_id) {
                        let name = it.display_name();
                        if seen.insert(name.to_ascii_lowercase()) {
                            effects.push(json!({
                                "name": name,
                                "artName": it.base_name,
                                "kind": "buff",
                                "count": Value::Null,
                            }));
                        }
                    }
                }
            }
        }
        // Active combat charges & conditions from config
        if let Some(cset) = self.doc.active_config_set() {
            for (var, label, kind) in [
                ("usePowerCharges", "Power Charge", "buff"),
                ("useFrenzyCharges", "Frenzy Charge", "buff"),
                ("useEnduranceCharges", "Endurance Charge", "buff"),
                ("buffOnslaught", "Onslaught", "buff"),
                ("buffUnholyMight", "Unholy Might", "buff"),
                ("conditionEnemyShocked", "Shock", "debuff"),
                ("conditionEnemyChilled", "Chill", "debuff"),
                ("conditionEnemyIgnited", "Ignite", "debuff"),
                ("conditionEnemyPoisoned", "Poison", "debuff"),
                ("conditionEnemyBleeding", "Bleed", "debuff"),
            ] {
                if matches!(cset.inputs.get(var), Some(ConfigValue::Bool(true)))
                    && seen.insert(label.to_ascii_lowercase())
                {
                    effects.push(json!({
                        "name": label,
                        "artName": label,
                        "kind": kind,
                        "count": Value::Null,
                    }));
                }
            }
        }
        Ok(json!({ "effects": effects, "rev": self.rev }))
    }

    pub(super) fn m_calc_cell_breakdown(&mut self, params: &Value) -> Result<Value> {
        let sec = params.get("section").and_then(Value::as_u64).unwrap_or(1) as usize;
        let row = params.get("row").and_then(Value::as_u64).unwrap_or(1) as usize;
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");
        if let Some(&(id, _, _, _, keys)) = CALC_LAYOUT.get(sec.saturating_sub(1)) {
            if id == "Ailments" {
                let summary = self.ensure_summary()?;
                let ailment_rows = build_ailment_calc_rows(&summary, actor);
                if let Some((_, _, stat, bd_actor)) = ailment_rows.get(row.saturating_sub(1)) {
                    return self.m_stat_breakdown(&json!({ "stat": stat, "actor": bd_actor }));
                }
            }
            let stat = keys
                .get(row.saturating_sub(1))
                .map(|(k, _, _)| *k)
                .unwrap_or("Life");
            return self.m_stat_breakdown(&json!({ "stat": stat, "actor": actor }));
        }
        self.m_stat_breakdown(&json!({ "stat": "Life", "actor": actor }))
    }

    pub(crate) fn m_import_game_build(&mut self, params: &Value) -> Result<Value> {
        let raw = req_str(params, "json")?;
        let name = params.get("name").and_then(Value::as_str);
        let info = self.load_raw_build(raw, Some(SourceFormat::GggBuild), name, None, true)?;
        let allocated = self.doc.passives.nodes.len();
        let mut missing_passives = Vec::new();
        let mut missing_skills = Vec::new();
        let mut warnings = Vec::new();
        for d in &self.doc.diagnostics {
            if d.code.contains("passive") || d.code.contains("node") {
                missing_passives.push(d.subject.clone());
            } else if d.code.contains("gem") || d.code.contains("skill") {
                missing_skills.push(d.subject.clone());
            } else {
                warnings.push(d.message.clone());
            }
        }
        let requested = allocated + missing_passives.len();
        Ok(json!({
            "info": info,
            "allocated": allocated,
            "requested": requested,
            "missingPassives": missing_passives,
            "skillGroups": self.doc.groups().len(),
            "missingSkills": missing_skills,
            "gearItems": self.doc.items.len(),
            "gearHints": 0,
            "warnings": warnings,
        }))
    }

    pub(super) fn m_export_game_build(&self, _params: &Value) -> Result<Value> {
        let json_text = pob2_model::export_ggg_build(&self.doc, &self.pack);
        Ok(json!({
            "files": [{
                "name": self.build_name,
                "json": json_text,
                "passives": self.doc.passives.nodes.len(),
                "skills": self.doc.groups().len(),
                "gear": self.doc.items.len(),
            }]
        }))
    }

    pub(super) fn m_build_summary(&mut self) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let get = |k: &str| pl.and_then(|m| m.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
        let pts = self.compute_point_counts();
        let mut persistent_skills = 0usize;
        let mut trigger_skills = 0usize;
        let mut meta_skills = 0usize;
        let mut active_skills = 0usize;
        let skills: Vec<Value> = self
            .doc
            .groups()
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let active = g.gems.iter().find(|x| !x.support).or_else(|| g.gems.first());
                let supports = g.gems.iter().filter(|x| x.support && x.enabled).count();
                let tags_low = active
                    .and_then(|a| a.resolved_gem.as_deref())
                    .and_then(|id| self.pack.gem(id))
                    .and_then(|pg| self.pack.opt_str(pg.tag_string))
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let press = if matches!(g.origin, pob2_model::GroupOrigin::Item { .. }) {
                    "granted"
                } else if tags_low.contains("meta") {
                    if g.enabled { meta_skills += 1; }
                    "meta"
                } else if tags_low.contains("trigger") {
                    if g.enabled { trigger_skills += 1; }
                    "trigger"
                } else if tags_low.contains("persistent") || tags_low.contains("aura") || tags_low.contains("buff") || tags_low.contains("herald") {
                    if g.enabled { persistent_skills += 1; }
                    "persistent"
                } else {
                    if g.enabled { active_skills += 1; }
                    "active"
                };
                json!({
                    "group": i + 1,
                    "skill": active.map(|x| x.name_spec.as_str()).unwrap_or(&g.label),
                    "press": press,
                    "supports": supports,
                    "enabled": g.enabled,
                    "main": (i + 1) as u32 == self.doc.selection.main_socket_group,
                })
            })
            .collect();
        let tree = self.active_tree();
        let keystones: Vec<String> = self
            .doc
            .passives
            .nodes
            .keys()
            .filter_map(|&nid| {
                let n = tree?.node(nid)?;
                (n.kind == NodeKind::Keystone).then(|| self.pack.str(n.name).to_string())
            })
            .collect();
        let (charms_equipped, charms_active) = self
            .doc
            .active_item_set()
            .map(|iset| {
                let mut eq = 0usize;
                let mut act = 0usize;
                for name in ["Charm 1", "Charm 2", "Charm 3"] {
                    if let Some(sl) = iset.slots.iter().find(|s| s.name == name && s.item_id != 0) {
                        eq += 1;
                        if sl.xml_extra.get("active").is_some_and(|v| v == "true") {
                            act += 1;
                        }
                    }
                }
                (eq, act)
            })
            .unwrap_or((0, 0));
        let charm_limit = 3usize;
        Ok(json!({
            "characterLevel": self.doc.character.level,
            "className": self.doc.character.class,
            "ascendancyName": self.doc.character.ascendancy,
            "mainSkill": summary.get("mainSkill").cloned().unwrap_or(Value::Null),
            "mainSkillGroup": self.doc.selection.main_socket_group,
            "mainSkillSupports": self.doc.groups().get(self.doc.selection.main_socket_group.saturating_sub(1) as usize)
                .map(|g| g.gems.iter().filter(|x| x.support && x.enabled).count())
                .unwrap_or(0),
            "activeSkills": active_skills,
            "persistentSkills": persistent_skills,
            "triggerSkills": trigger_skills,
            "metaSkills": meta_skills,
            "skills": skills,
            "pointsUsed": pts.used,
            "passivePointsSpent": pts.spent,
            "extraPoints": 0,
            "pointsAvailableMin": pts.lvl_pts,
            "pointsAvailableMax": pts.max_pts,
            "ascendancyPointsUsed": pts.asc_used,
            "jewelSocketsUsed": pts.sockets_used,
            "weaponSetPointsUsed": pts.ws1_used + pts.ws2_used,
            "life": get("Life"),
            "energyShield": get("EnergyShield"),
            "mana": get("Mana"),
            "spirit": get("Spirit"),
            "spiritReserved": get("SpiritReserved"),
            "spiritUnreserved": get("SpiritUnreserved"),
            "charmLimit": charm_limit,
            "emptyCharms": charm_limit.saturating_sub(charms_equipped),
            "charmsEquipped": charms_equipped,
            "charmsActive": charms_active,
            "fireResist": get("FireResist"),
            "coldResist": get("ColdResist"),
            "lightningResist": get("LightningResist"),
            "chaosResist": get("ChaosResist"),
            "str": get("Str"),
            "dex": get("Dex"),
            "int": get("Int"),
            "movementSpeedMod": get("EffectiveMovementSpeedMod"),
            "totalDPS": get("CombinedDPS").max(get("FullDPS")),
            "keystones": keystones,
            "keystoneRules": [],
        }))
    }

    pub(super) fn m_sanity_check(&mut self) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let get = |k: &str| pl.and_then(|m| m.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
        let pts = self.compute_point_counts();
        let mut findings: Vec<Value> = Vec::new();
        let mut high = 0usize;
        let mut medium = 0usize;
        let mut low = 0usize;
        let mut ignored_count = 0usize;
        let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let ignored_set = &self.ignored_findings;
        let mut push = |sev: &str, area: &str, message: String, fix: Option<&str>| {
            let mut id = format!("{area}:{sev}:{}", message.to_ascii_lowercase().chars().take(48).collect::<String>());
            if !seen_ids.insert(id.clone()) {
                id = format!("{id}:{}", seen_ids.len());
            }
            let ignored = ignored_set.contains(&id);
            if ignored {
                ignored_count += 1;
            } else {
                match sev {
                    "high" => high += 1,
                    "medium" => medium += 1,
                    _ => low += 1,
                }
            }
            findings.push(json!({
                "id": id,
                "severity": sev,
                "area": area,
                "message": message,
                "fix": fix,
                "ignored": ignored,
            }));
        };
        if self.doc.character.level >= 50 {
            for (k, label) in [
                ("FireResist", "Fire Resistance"),
                ("ColdResist", "Cold Resistance"),
                ("LightningResist", "Lightning Resistance"),
            ] {
                let r = get(k);
                if r < 75.0 {
                    push(
                        if r < 50.0 { "high" } else { "medium" },
                        "resistances",
                        format!("{label} is {r:.0}% (cap is 75%)"),
                        Some("Add resistances on gear, runes, or passive tree"),
                    );
                }
            }
            let chaos = get("ChaosResist");
            if chaos < 0.0 {
                push(
                    "low",
                    "resistances",
                    format!("Chaos Resistance is negative ({chaos:.0}%)"),
                    Some("Add Chaos Resistance on rings, belt, or jewels"),
                );
            }
        }
        let spirit_unres = get("SpiritUnreserved");
        if spirit_unres < 0.0 {
            push(
                "high",
                "spirit",
                format!("Spirit is over-reserved ({spirit_unres:.0} unreserved)"),
                Some("Disable a persistent buff/minion or gain more Spirit"),
            );
        }
        let mana_unres = get("ManaUnreserved");
        if get("Mana") > 0.0 && mana_unres < 0.0 {
            push(
                "high",
                "reservation",
                format!("Mana is over-reserved ({mana_unres:.0} unreserved)"),
                Some("Reduce Mana reservations"),
            );
        }
        if pts.spent > pts.max_pts {
            push(
                "high",
                "passive points",
                format!("Allocated {} passive points (max {} at level {})", pts.spent, pts.max_pts, self.doc.character.level),
                Some("Refund excess passive nodes or raise character level"),
            );
        }
        if let Some(diags) = summary.get("diagnostics").and_then(Value::as_array) {
            for d in diags {
                let code = d.get("code").and_then(Value::as_str).unwrap_or("");
                let msg = d.get("message").and_then(Value::as_str).unwrap_or("");
                if code.contains("requirement") || code.contains("unmet") {
                    push("high", "requirements", msg.to_string(), None);
                } else if d.get("severity").and_then(Value::as_str) == Some("error") && !msg.is_empty() {
                    push("medium", "gear", msg.to_string(), None);
                }
            }
        }
        Ok(json!({
            "findings": findings,
            "high": high,
            "medium": medium,
            "low": low,
            "ignored": ignored_count,
        }))
    }
}

type CalcSectionDef = (&'static str, &'static str, u32, &'static str, &'static [(&'static str, &'static str, StatFmt)]);

const CALC_LAYOUT: &[CalcSectionDef] = &[
    (
        "Offence",
        "Offence & DPS",
        1,
        "^xE0B860",
        &[
            ("FullDPS", "Full DPS", StatFmt::Num1),
            ("CombinedDPS", "Combined DPS", StatFmt::Num1),
            ("TotalDPS", "Hit DPS", StatFmt::Num1),
            ("TotalDotDPS", "DoT DPS", StatFmt::Num1),
            ("AverageHit", "Average Hit", StatFmt::Num1),
            ("Speed", "Attack / Cast Rate", StatFmt::Num2),
            ("CritChance", "Crit Chance", StatFmt::Pct2),
            ("CritMultiplier", "Crit Bonus", StatFmt::MovePct),
            ("HitChance", "Hit Chance", StatFmt::Pct0),
            ("ManaCost", "Mana Cost", StatFmt::Int),
        ],
    ),
    (
        "Ailments",
        "Ailments & Stun",
        1,
        "^xD9734E",
        &[
            ("IgniteDPS", "Ignite DPS", StatFmt::Num1),
            ("IgniteChance", "Ignite Chance", StatFmt::Pct0),
            ("BleedDPS", "Bleed DPS", StatFmt::Num1),
            ("BleedChance", "Bleed Chance", StatFmt::Pct0),
            ("PoisonDPS", "Poison DPS", StatFmt::Num1),
            ("PoisonChance", "Poison Chance", StatFmt::Pct0),
            ("ShockChance", "Shock Chance", StatFmt::Pct0),
            ("ShockEffect", "Shock Effect", StatFmt::Pct0),
            ("ChillEffect", "Chill Effect", StatFmt::Pct0),
            ("FreezeChance", "Freeze Chance", StatFmt::Pct0),
            ("FreezeBuildupAvg", "Freeze Buildup", StatFmt::Num1),
            ("HeavyStunBuildupAvg", "Heavy Stun Buildup", StatFmt::Num1),
        ],
    ),
    (
        "Defence",
        "Defence & EHP",
        3,
        "^x5FB3D4",
        &[
            ("TotalEHP", "Effective Hit Pool", StatFmt::Int),
            ("PhysicalMaximumHitTaken", "Physical Max Hit", StatFmt::Int),
            ("FireMaximumHitTaken", "Fire Max Hit", StatFmt::Int),
            ("ColdMaximumHitTaken", "Cold Max Hit", StatFmt::Int),
            ("LightningMaximumHitTaken", "Lightning Max Hit", StatFmt::Int),
            ("ChaosMaximumHitTaken", "Chaos Max Hit", StatFmt::Int),
            ("Armour", "Armour", StatFmt::Int),
            ("PhysicalDamageReduction", "Phys DR", StatFmt::Pct0),
            ("Evasion", "Evasion", StatFmt::Int),
            ("EvadeChance", "Evade Chance", StatFmt::Pct0),
            ("DeflectionRating", "Deflection Rating", StatFmt::Int),
            ("DeflectChance", "Deflect Chance", StatFmt::Pct0),
            ("EffectiveBlockChance", "Block Chance", StatFmt::Pct0),
        ],
    ),
    (
        "Pools",
        "Pools, Recovery & Spirit",
        3,
        "^x78C882",
        &[
            ("Life", "Maximum Life", StatFmt::Int),
            ("LifeRegenRecovery", "Life Regen / s", StatFmt::Num1),
            ("EnergyShield", "Energy Shield", StatFmt::Int),
            ("EnergyShieldRecharge", "ES Recharge / s", StatFmt::Num1),
            ("Mana", "Maximum Mana", StatFmt::Int),
            ("ManaRegenRecovery", "Mana Regen / s", StatFmt::Num1),
            ("Spirit", "Total Spirit", StatFmt::Int),
            ("SpiritReserved", "Spirit Reserved", StatFmt::Int),
            ("SpiritUnreserved", "Spirit Unreserved", StatFmt::Int),
            ("Ward", "Runic Ward", StatFmt::Int),
        ],
    ),
    (
        "Resists",
        "Resistances & Attributes",
        3,
        "^xC08BE0",
        &[
            ("FireResist", "Fire Resistance", StatFmt::Pct0),
            ("ColdResist", "Cold Resistance", StatFmt::Pct0),
            ("LightningResist", "Lightning Resistance", StatFmt::Pct0),
            ("ChaosResist", "Chaos Resistance", StatFmt::Pct0),
            ("Str", "Strength", StatFmt::Int),
            ("Dex", "Dexterity", StatFmt::Int),
            ("Int", "Intelligence", StatFmt::Int),
            ("EffectiveMovementSpeedMod", "Movement Speed", StatFmt::MovePct),
        ],
    ),
];

/// Extract winning non-stacking ailment rows (`Best Ignite DPS`, `Best Bleed DPS`, `Best Poison DPS`, ...)
/// with their winning source skill/minion from `summary.fullDPS`.
fn best_ailment_rows(summary: &Value) -> Vec<(String, String, f64)> {
    let mut out = Vec::new();
    let Some(rows) = summary.get("fullDPS").and_then(Value::as_array) else {
        return out;
    };
    for r in rows {
        let is_derived = r
            .get("is_derived")
            .or_else(|| r.get("isDerived"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_derived {
            continue;
        }
        let name = r.get("name").and_then(Value::as_str).unwrap_or("");
        if !name.starts_with("Best ") {
            continue;
        }
        let dps = r.get("dps").and_then(Value::as_f64).unwrap_or(0.0);
        if dps <= 0.0 {
            continue;
        }
        let source = r.get("source").and_then(Value::as_str).unwrap_or("").trim();
        if source.is_empty() {
            continue;
        }
        out.push((name.to_string(), source.to_string(), dps));
    }
    out
}

/// Build the dynamic rows for the Calcs "Ailments & Stun" card: only non-zero ailments for the
/// selected actor plus any active winning ailment source rows (e.g. `Best Ignite DPS (Infernal Legion)`)
/// and direct `Infernal Legion Ignite`. Returns `(label, formatted_value, breakdown_stat, breakdown_actor)`.
fn build_ailment_calc_rows(summary: &Value, actor: &str) -> Vec<(String, String, String, String)> {
    let mut out = Vec::new();
    let src = if actor == "minion" {
        summary.get("minion").and_then(Value::as_object)
    } else {
        summary.get("player").and_then(Value::as_object)
    };
    if let Some((_, _, _, _, keys)) = CALC_LAYOUT.iter().find(|(id, _, _, _, _)| *id == "Ailments") {
        if let Some(m) = src {
            for &(key, label, fmt) in *keys {
                if let Some(v) = m.get(key).and_then(Value::as_f64) {
                    if v > 0.0 {
                        out.push((label.to_string(), fmt.format(v), key.to_string(), actor.to_string()));
                    }
                }
            }
        }
    }
    let mut saw_il = false;
    for (ail_name, ail_src, ail_dps) in best_ailment_rows(summary) {
        let is_il = ail_src.contains("Infernal Legion");
        if is_il {
            saw_il = true;
        }
        let (bd_stat, bd_actor) = if is_il {
            ("IL".to_string(), "il".to_string())
        } else {
            ("FullDPS".to_string(), "player".to_string())
        };
        out.push((
            format!("{ail_name} ({ail_src})"),
            StatFmt::Num1.format(ail_dps),
            bd_stat,
            bd_actor,
        ));
    }
    if !saw_il {
        if let Some(il_dps) = summary.get("infernalLegionIgniteDPS").and_then(Value::as_f64) {
            if il_dps > 0.0 {
                out.push((
                    "Infernal Legion Ignite".to_string(),
                    StatFmt::Num1.format(il_dps),
                    "IL".to_string(),
                    "il".to_string(),
                ));
            }
        }
    }
    out
}

#[derive(Clone, Copy)]
enum StatFmt {
    Int,
    Num1,
    Num2,
    Pct0,
    Pct2,
    MovePct,
}

impl StatFmt {
    fn format(self, v: f64) -> String {
        match self {
            StatFmt::Int => format!("{:.0}", v.round()),
            StatFmt::Num1 => format!("{v:.1}"),
            StatFmt::Num2 => format!("{v:.2}"),
            StatFmt::Pct0 => format!("{:.0}%", v.round()),
            StatFmt::Pct2 => format!("{v:.2}%"),
            StatFmt::MovePct => format!("{:+.0}%", ((v - 1.0) * 100.0).round()),
        }
    }
}

fn sidebar_row(
    h: u32,
    lhs: Option<&str>,
    rhs: Option<&str>,
    stat: Option<&str>,
    has_breakdown: bool,
    actor: Option<&str>,
) -> Value {
    json!({
        "h": h,
        "lhs": lhs,
        "rhs": rhs,
        "breakdown": stat,
        "hasBreakdown": has_breakdown,
        "align": Value::Null,
        "stat": stat,
        "actor": actor,
    })
}
