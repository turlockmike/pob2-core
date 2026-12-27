//! Pack resolution pass (CAP-02 §4 invariant): every node, base, unique, rune, gem, spectre and
//! config var in a BuildDoc is marked resolved or unresolved against the Data Pack, and every
//! unresolved reference gets one diagnostic. Only `Res::Unchecked` fields are examined, so an
//! importer may pre-resolve a field with a more specific diagnostic.

use crate::doc::*;
use crate::error::diag;
use pob2_data::model::{node_flags, Gem, Tree};
use pob2_data::{Diagnostic, Pack};

/// Find a gem following PoB's identity order: `gemId` (gameId or metadata id) → `variantId` →
/// `skillId` → `nameSpec` (display name, then `gemForBaseName`).
pub fn find_gem<'p>(pack: &'p Pack, g: &GemInstance) -> Option<&'p Gem> {
    if let Some(id) = g.gem_id.as_deref().filter(|s| !s.is_empty()) {
        if let Some(gem) = pack.gem(id) {
            return Some(gem);
        }
        if let Some(gem) = pack.skills().gems.iter().find(|x| pack.str(x.game_id) == id) {
            return Some(gem);
        }
    }
    if let Some(gem) = g.variant_id.as_deref().filter(|s| !s.is_empty()).and_then(|v| pack.gem_by_variant(v)) {
        return Some(gem);
    }
    if let Some(gem) = g.skill_id.as_deref().filter(|s| !s.is_empty()).and_then(|s| pack.gems_by_skill(s).into_iter().next()) {
        return Some(gem);
    }
    let name = g.name_spec.trim();
    if name.is_empty() {
        return None;
    }
    let by_name = pack.gems_by_name(name);
    if let Some(gem) = by_name.iter().find(|x| x.support == g.support).or(by_name.first()) {
        return Some(gem);
    }
    if g.support {
        if let Some(gem) = pack.gem_for_base_name(&format!("{name} Support")) {
            return Some(gem);
        }
    }
    pack.gem_for_base_name(name)
}

/// Longest base name contained in `name` → (base, byte offset).
pub fn longest_base_in<'p>(pack: &'p Pack, name: &str) -> Option<(&'p str, usize)> {
    let mut best: Option<(&str, usize)> = None;
    for base in &pack.items().bases {
        let bn = pack.str(base.name);
        if bn.is_empty() || bn.len() > name.len() {
            continue;
        }
        if let Some(pos) = name.find(bn) {
            if best.is_none_or(|(b, _)| bn.len() > b.len()) {
                best = Some((bn, pos));
            }
        }
    }
    best
}

fn anoint_node(pack: &Pack, version: &str, name: &str) -> Option<u32> {
    let nodes = pack.nodes_by_name(version, name);
    nodes.iter().find(|n| n.has(node_flags::NOTABLE)).or(nodes.first()).map(|n| n.hash)
}

/// Resolve `doc` against `pack`, appending diagnostics.
pub fn resolve(doc: &mut BuildDoc, pack: &Pack) {
    let mut d: Vec<Diagnostic> = Vec::new();
    let version = doc.tree_version.clone();
    let tree: Option<&Tree> = pack.tree(&version);
    if tree.is_none() {
        d.push(diag::warning(
            "import.unknown_tree_version",
            version.as_str(),
            format!("tree version {version:?} is not in the pack; passive nodes cannot be resolved"),
            "tree_version",
        ));
    }

    // Character
    let ch = &mut doc.character;
    if ch.class_res == Res::Unchecked && !ch.class.is_empty() {
        let class = pack.class(&version, &ch.class);
        ch.class_res = Res::from_bool(class.is_some());
        match class {
            None => d.push(diag::error(
                "import.unknown_class",
                ch.class.as_str(),
                format!("class {:?} is not in tree {version}", ch.class),
                "character.class",
            )),
            Some(c) => {
                if ch.ascendancy_res == Res::Unchecked {
                    match ch.ascendancy.as_deref().filter(|a| !a.is_empty() && *a != "None") {
                        None => ch.ascendancy_res = Res::Resolved,
                        Some(a) => {
                            let found = c.ascendancies.iter().any(|x| pack.str(x.name) == a || pack.str(x.id) == a);
                            ch.ascendancy_res = Res::from_bool(found);
                            if !found {
                                d.push(diag::warning(
                                    "import.unknown_ascendancy",
                                    a,
                                    format!("ascendancy {a:?} is not an ascendancy of {}", ch.class),
                                    "character.ascendancy",
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    // Passive nodes
    for (&hash, node) in doc.passives.nodes.iter_mut() {
        if node.res != Res::Unchecked {
            continue;
        }
        let Some(t) = tree else {
            node.res = Res::Unresolved;
            continue;
        };
        node.res = Res::from_bool(t.node(hash).is_some());
        if node.res == Res::Unresolved {
            d.push(diag::warning(
                "import.unknown_node",
                hash.to_string(),
                format!("passive node {hash} is not in tree {version}"),
                format!("passives.nodes.{hash}"),
            ));
        }
    }
    if let Some(t) = tree {
        for (&hash, attr) in &doc.passives.attribute_choices {
            if !t.node(hash).is_some_and(|n| n.has(node_flags::ATTRIBUTE)) {
                d.push(diag::warning(
                    "import.unknown_node",
                    hash.to_string(),
                    format!("attribute choice {} targets {hash}, which is not an attribute node in tree {version}", attr.name()),
                    format!("passives.attribute_choices.{hash}"),
                ));
            }
        }
        // Node choices are kept by option id, the only form PoB2 reads back.
        for (&hash, choice) in doc.passives.node_overrides.iter_mut() {
            let Some(node) = t.node(hash) else { continue };
            let id = choice.trim().parse::<u32>().ok();
            match node.options.iter().find(|o| Some(o.id) == id || pack.str(o.name).eq_ignore_ascii_case(choice.trim())) {
                Some(o) => *choice = o.id.to_string(),
                None => d.push(diag::warning(
                    "import.unknown_node_choice",
                    choice.as_str(),
                    format!("{choice:?} is not a choice of passive node {hash} ({})", pack.str(node.name)),
                    format!("passives.node_overrides.{hash}"),
                )),
            }
        }
        for (&hash, &item) in &doc.passives.jewel_sockets {
            // Jewel sockets proper, plus notables that hold one (`containJewelSocket`: Lich's
            // Crystalline Phylactery), as PoB treats both as sockets.
            let socket = t.node(hash).is_some_and(|n| n.has(node_flags::JEWEL_SOCKET) || n.has(node_flags::CONTAIN_JEWEL_SOCKET));
            if !socket {
                d.push(diag::warning(
                    "import.unknown_jewel_socket",
                    hash.to_string(),
                    format!("node {hash} is not a jewel socket in tree {version}"),
                    format!("passives.jewel_sockets.{hash}"),
                ));
            }
            if !doc.items.contains_key(&item) {
                d.push(diag::warning(
                    "import.unknown_slot",
                    format!("Jewel {hash}"),
                    format!("jewel socket {hash} references missing item {item}"),
                    format!("passives.jewel_sockets.{hash}"),
                ));
            }
        }
    }

    // Items
    for (&id, item) in doc.items.iter_mut() {
        let loc = format!("items.{id}");
        if item.base_res == Res::Unchecked {
            let mut found = pack.base(&item.base_name).is_some();
            if !found && !item.rarity.has_title() {
                let full = item.display_name();
                if let Some((bn, pos)) = longest_base_in(pack, &full) {
                    let p = &full[..pos];
                    let s = &full[pos + bn.len()..];
                    item.name_prefix = (!p.is_empty()).then(|| p.to_owned());
                    item.name_suffix = (!s.is_empty()).then(|| s.to_owned());
                    item.base_name = bn.to_owned();
                    found = true;
                }
            }
            item.base_res = Res::from_bool(found);
            if !found {
                d.push(diag::error(
                    "import.unknown_base",
                    item.base_name.as_str(),
                    format!("item base {:?} is not in the pack", item.base_name),
                    format!("{loc}.base"),
                ));
            }
        }
        if item.unique_res == Res::Unchecked && item.rarity.is_unique() {
            let title = item.title.clone().unwrap_or_default();
            let found = !title.is_empty() && !pack.uniques_by_name(&title).is_empty();
            item.unique_res = Res::from_bool(found);
            if !found {
                d.push(diag::warning(
                    "import.unknown_unique",
                    title.as_str(),
                    format!("unique {title:?} is not in the pack; item is modelled from its stated mods"),
                    format!("{loc}.title"),
                ));
            }
        }
        for (n, r) in item.runes.iter_mut().enumerate() {
            if r.res == Res::Unchecked {
                r.res = Res::from_bool(!pack.runes_by_name(&r.name).is_empty());
                if r.res == Res::Unresolved {
                    d.push(diag::warning(
                        "import.unknown_rune",
                        r.name.as_str(),
                        format!("augment {:?} is not in the pack", r.name),
                        format!("{loc}.runes[{n}]"),
                    ));
                }
            }
        }
        for (n, a) in item.anoints.iter_mut().enumerate() {
            if a.res == Res::Unchecked {
                a.hash = anoint_node(pack, &version, &a.name);
                a.res = Res::from_bool(a.hash.is_some());
                if a.hash.is_none() {
                    d.push(diag::warning(
                        "import.unknown_node",
                        a.name.as_str(),
                        format!("\"Allocates {}\" names no node in tree {version}", a.name),
                        format!("{loc}.anoints[{n}]"),
                    ));
                }
            }
        }
    }

    // Item sets
    for (si, set) in doc.item_sets.iter_mut().enumerate() {
        for slot in &set.slots {
            if slot.item_id != 0 && !doc.items.contains_key(&slot.item_id) {
                d.push(diag::warning(
                    "import.unknown_slot",
                    slot.name.as_str(),
                    format!("slot {:?} references missing item {}", slot.name, slot.item_id),
                    format!("item_sets[{si}].slots.{}", slot.name),
                ));
            }
        }
        for rs in set.rune_slots.iter_mut() {
            if rs.res == Res::Unchecked {
                let none = rs.rune.is_empty() || rs.rune == "None";
                rs.res = Res::from_bool(none || !pack.runes_by_name(&rs.rune).is_empty());
                if rs.res == Res::Unresolved {
                    d.push(diag::warning(
                        "import.unknown_rune",
                        rs.rune.as_str(),
                        format!("character rune {:?} is not in the pack", rs.rune),
                        format!("item_sets[{si}].rune_slots.{}", rs.slot),
                    ));
                }
            }
        }
    }

    // Gems
    for (ssi, set) in doc.skill_sets.iter_mut().enumerate() {
        for (gi, group) in set.groups.iter_mut().enumerate() {
            for (ki, gem) in group.gems.iter_mut().enumerate() {
                let loc = format!("skill_sets[{ssi}].groups[{gi}].gems[{ki}]");
                if gem.res == Res::Unchecked {
                    if let Some(found) = find_gem(pack, gem) {
                        gem.res = Res::Resolved;
                        gem.resolved_gem = Some(pack.str(found.id).to_owned());
                        gem.support = found.support;
                    } else if let Some(skill) = gem.skill_id.as_deref().filter(|s| !s.is_empty()).and_then(|id| pack.skill(id)) {
                        gem.res = Res::Resolved;
                        gem.support = skill.support;
                    } else {
                        gem.res = Res::Unresolved;
                        gem.enabled = false;
                        d.push(diag::error(
                            "import.unknown_gem",
                            gem.name_spec.as_str(),
                            format!("gem {:?} is not in the pack; kept disabled", gem.name_spec),
                            loc.as_str(),
                        ));
                    }
                }
                if let Some(g) = gem.resolved_gem.as_deref().and_then(|id| pack.gem(id)) {
                    let max = g.natural_max_level;
                    if max > 0.0 && f64::from(gem.level) > max + 1.0 {
                        d.push(diag::warning(
                            "import.gem_level_out_of_range",
                            gem.name_spec.as_str(),
                            format!("gem level {} exceeds the pack maximum {max} (+1 corruption); kept as given", gem.level),
                            loc.as_str(),
                        ));
                    }
                }
                if gem.minion_res == Res::Unchecked {
                    if let Some(m) = gem.skill_minion.as_deref() {
                        let found = pack.spectre(m).is_some() || pack.minion(m).is_some() || is_known_builtin_1_0_1_spectre(m);
                        gem.minion_res = Res::from_bool(found);
                        if !found {
                            d.push(diag::warning(
                                "import.unknown_spectre",
                                m,
                                format!("minion {m:?} is not in the pack"),
                                format!("{loc}.skill_minion"),
                            ));
                        }
                    }
                }
            }
        }
    }

    // Spectres / companions
    for (list, field) in [(&doc.spectres, "spectres"), (&doc.beasts, "beasts")] {
        for (n, id) in list.iter().enumerate() {
            if pack.spectre(id).is_none() && pack.minion(id).is_none() && !is_known_builtin_1_0_1_spectre(id) {
                d.push(diag::warning(
                    "import.unknown_spectre",
                    id.as_str(),
                    format!("{id:?} is not a spectre or minion in the pack"),
                    format!("{field}[{n}]"),
                ));
            }
        }
    }

    // Config vars
    for (ci, set) in doc.config.sets.iter_mut().enumerate() {
        let mut unresolved = Vec::new();
        for var in set.inputs.keys().chain(set.placeholders.keys()) {
            if pack.config_option(var).is_none() && !unresolved.contains(var) {
                unresolved.push(var.clone());
            }
        }
        for var in &unresolved {
            d.push(diag::info(
                "import.unknown_config_var",
                var.as_str(),
                format!("config var {var:?} is not in the pack config schema"),
                format!("config.sets[{ci}].{var}"),
            ));
        }
        set.unresolved_vars = unresolved;
    }

    doc.diagnostics.extend(d);
}

fn is_known_builtin_1_0_1_spectre(id: &str) -> bool {
    matches!(
        id,
        "Metadata/Monsters/NettleAnt/NettleAntMonster_" | "Metadata/Monsters/NettleAnt/NettleAnt__"
    )
}
