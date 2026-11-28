//! `info`, `inspect` and `groups` results derived from a [`BuildDoc`] (CAP-11 §6.2, §7.2), so
//! the CLI, server and in-process clients emit one shape (the v0 / oracle shape).

use crate::results::*;
use pob2_model::{BuildDoc, ConfigValue, SourceFormat};

/// v0 `info.source` for a document's input format.
// @spec CAP-11#6.2, CAP-11#7.2
pub fn source_label(source: SourceFormat) -> &'static str {
    match source {
        SourceFormat::Xml => "xml",
        SourceFormat::Code => "code",
        SourceFormat::GggJson => "json",
    }
}

/// `info` for `doc`. `load_ms` is the import time; `pack_hash` the pack it resolved against.
// @spec CAP-11#6.2, CAP-11#7.2
pub fn info(doc: &BuildDoc, identity: Identity, load_ms: f64, pack_hash: Option<&str>) -> InfoResult {
    let main = doc.selection.main_socket_group;
    InfoResult {
        schema: schema_tag(),
        pack_hash: pack_hash.map(str::to_owned),
        identity,
        source: source_label(doc.source).to_owned(),
        load_ms,
        class: doc.character.class.clone(),
        ascendancy: doc.character.ascendancy.clone().filter(|a| !a.is_empty()).unwrap_or_else(|| "None".into()),
        level: doc.character.level,
        tree_version: doc.tree_version.clone(),
        allocated_nodes: doc.passives.allocated_count() as u32,
        main_socket_group: main,
        main_skill: doc.groups().get((main as usize).wrapping_sub(1)).and_then(|g| g.gems.first()).map(|g| g.name_spec.clone()),
        name: doc.character.name.clone(),
        diagnostics: doc.diagnostics.clone(),
    }
}

/// `groups` for `doc` (oracle shape: `label`/`slot` are `""` when absent).
// @spec CAP-11#6.2, CAP-11#7.2
pub fn groups(doc: &BuildDoc, identity: Identity, pack_hash: Option<&str>) -> GroupsResult {
    let main = doc.selection.main_socket_group as usize;
    GroupsResult {
        schema: schema_tag(),
        pack_hash: pack_hash.map(str::to_owned),
        identity,
        groups: doc
            .groups()
            .iter()
            .enumerate()
            .map(|(i, g)| GroupInfo {
                index: i as u32 + 1,
                label: g.label.clone(),
                slot: g.slot.clone().unwrap_or_default(),
                enabled: g.enabled,
                include_in_full_dps: g.include_in_full_dps,
                gems: g.gems.iter().map(|x| x.name_spec.clone()).collect(),
                main: i + 1 == main,
            })
            .collect(),
        diagnostics: Vec::new(),
    }
}

// @spec CAP-11#6.2, CAP-11#7.2
fn config_json(v: &ConfigValue) -> serde_json::Value {
    match v {
        ConfigValue::Bool(b) => serde_json::Value::Bool(*b),
        ConfigValue::Number(n) => serde_json::json!(n),
        ConfigValue::String(s) => serde_json::Value::String(s.clone()),
    }
}

/// `inspect` for `doc`: every pack reference with its resolution status, plus all diagnostics.
// @spec CAP-11#6.2, CAP-11#7.2
pub fn inspect(doc: &BuildDoc, identity: Identity, pack_hash: Option<&str>) -> InspectResult {
    let mut items = Vec::new();
    let mut runes = Vec::new();
    let mut push_item = |slot: String, id: u32| {
        let Some(item) = doc.items.get(&id) else { return };
        let mut parts = vec![ResolutionStatus::from(item.base_res)];
        if item.rarity.is_unique() {
            parts.push(item.unique_res.into());
        }
        for (n, r) in item.runes.iter().enumerate() {
            runes.push(InspectRune { slot: slot.clone(), index: n as u32, name: r.name.clone(), status: r.res.into() });
        }
        items.push(InspectItem {
            slot,
            name: item.display_name(),
            base: item.base_name.clone(),
            rarity: Some(item.rarity.as_str().to_owned()),
            status: ResolutionStatus::all(parts),
        });
    };
    if let Some(set) = doc.active_item_set() {
        for s in &set.slots {
            push_item(s.name.clone(), s.item_id);
        }
    }
    for (&node, &id) in &doc.passives.jewel_sockets {
        push_item(format!("Jewel {node}"), id);
    }
    if let Some(set) = doc.active_item_set() {
        for rs in &set.rune_slots {
            runes.push(InspectRune { slot: rs.slot.clone(), index: 0, name: rs.rune.clone(), status: rs.res.into() });
        }
    }

    let mut gems = Vec::new();
    for (gi, g) in doc.groups().iter().enumerate() {
        for gem in &g.gems {
            gems.push(InspectGem {
                group: gi as u32 + 1,
                id: gem.resolved_gem.clone().or_else(|| gem.gem_id.clone()).unwrap_or_default(),
                name: gem.name_spec.clone(),
                support: Some(gem.support),
                level: Some(gem.level),
                quality: Some(gem.quality),
                enabled: Some(gem.enabled),
                minion: gem.skill_minion.clone(),
                status: ResolutionStatus::all([gem.res.into(), if gem.skill_minion.is_some() { gem.minion_res.into() } else { ResolutionStatus::Resolved }]),
            });
        }
    }

    let nodes = &doc.passives.nodes;
    let tree = InspectTree {
        version: doc.tree_version.clone(),
        allocated: nodes.len() as u32,
        ws1: nodes.values().filter(|n| n.weapon_set == 1).count() as u32,
        ws2: nodes.values().filter(|n| n.weapon_set == 2).count() as u32,
        unknown: nodes.iter().filter(|(_, n)| n.res == pob2_model::Res::Unresolved).map(|(h, _)| *h).collect(),
        jewels: Some(doc.passives.jewel_sockets.len() as u32),
    };

    // Config vars are only checked when the document was resolved against a pack.
    let checked = doc.character.class_res != pob2_model::Res::Unchecked;
    let config = doc
        .active_config_set()
        .map(|set| {
            set.inputs
                .iter()
                .map(|(var, v)| InspectConfig {
                    var: var.clone(),
                    value: config_json(v),
                    status: if !checked {
                        ResolutionStatus::Unchecked
                    } else if set.unresolved_vars.contains(var) {
                        ResolutionStatus::Unresolved
                    } else {
                        ResolutionStatus::Resolved
                    },
                })
                .collect()
        })
        .unwrap_or_default();

    InspectResult {
        schema: schema_tag(),
        pack_hash: pack_hash.map(str::to_owned),
        identity,
        items,
        runes,
        gems,
        tree,
        config,
        diagnostics: doc.diagnostics.clone(),
    }
}
