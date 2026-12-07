//! Dump every spectre in a Data Pack as JSON (one record per line, inside one array).
//!
//! Usage: cargo run --release -p pob2-data --example dump_spectres -- [pack] [out.json]
//!   pack defaults to packs/poe2-0_5.pack; out defaults to stdout.
//!
//! Each record: id, name, category, tags, spirit (spectre reservation), companionSpirit,
//! life and damage multipliers, skills ([{id, name}], name empty for monster-only skills)
//! and stats (resists, armour/evasion/ES, attack time/range, crit, move speed, weapon
//! types, modList, spawnLocation). See crates/pob2-ggpk/src/build_pack/world.rs
//! (build_monsters_section) for where each field comes from in the client tables.

use pob2_data::Pack;
use serde_json::json;
use std::io::Write;

// @spec CAP-01#4, CAP-01#6
fn main() {
    let mut args = std::env::args().skip(1);
    let pack_path = args.next().unwrap_or_else(|| "packs/poe2-0_5.pack".into());
    let out_path = args.next();
    let p = Pack::open(&pack_path).unwrap_or_else(|e| panic!("open {pack_path}: {e:?}"));
    let lines: Vec<String> = p
        .monsters()
        .spectres
        .iter()
        .map(|m| {
            let skills: Vec<_> = m
                .skill_list
                .iter()
                .map(|s| {
                    let id = p.str(*s);
                    let name = p.skill(id).map(|k| p.str(k.name)).unwrap_or("");
                    json!({ "id": id, "name": name })
                })
                .collect();
            serde_json::to_string(&json!({
                "id": p.str(m.id),
                "name": p.str(m.name),
                "category": p.opt_str(m.monster_category),
                "tags": m.monster_tags.iter().map(|t| p.str(*t)).collect::<Vec<_>>(),
                "spirit": m.spectre_reservation,
                "companionSpirit": m.companion_reservation,
                "life": m.life,
                "damage": m.damage,
                "skills": skills,
                "stats": m.stats.to_json(p.symbols()),
            }))
            .expect("serialize")
        })
        .collect();
    let body = format!("[\n{}\n]\n", lines.join(",\n"));
    match &out_path {
        Some(o) => std::fs::write(o, body).unwrap_or_else(|e| panic!("write {o}: {e}")),
        None => std::io::stdout().write_all(body.as_bytes()).expect("stdout"),
    }
    eprintln!("{} spectres from {pack_path}", lines.len());
}
