//! Per-node modifier lists (CAP-04 §6.2, §6.3, §6.6): a port of PoB2 `PassiveTree:ProcessStats`
//! (stat-line combining, `Tree:<id>` sources, the class-start `ConnectedTo` flag) and of the node
//! replacement order of `PassiveSpec:BuildAllDependsAndPaths` — switchable variant, then attribute
//! choice (`hashOverrides`), then timeless conquest (keystone replacement, abyss `+3 to Tribute` or
//! small Tribute swap; notables untouched with a registered warning).
//!
//! The [`NodeCatalog`] parses every tree node, option and legion node once per tree version and is
//! shared read-only by every allocation (C2); per-allocation replacements are small overlays.

use std::sync::Arc;

use pob2_data::Diagnostic;
use pob2_mods::{Mod, ModKind, ModParser, ModValue, ParseStatus};

use crate::graph::{NodeType, TreeGraph, CAP};
use crate::jewel::labelled;

/// Parse outcome of one stat line (`node.mods[i]`).
#[derive(Debug, Clone, PartialEq)]
pub struct LineParse {
    pub line: String,
    pub status: ParseStatus,
    /// Mods this line contributes to the node (empty for partial / unparsed / combined lines).
    pub mods: Vec<Mod>,
    /// Dummy entry for a line consumed by the line combining of an earlier line.
    pub combined: bool,
}

/// `ProcessStats` output for one node, option or legion node.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NodeStats {
    /// `node.sd` after `\n` splitting.
    pub lines: Vec<String>,
    pub parse: Vec<LineParse>,
    /// `node.modList`.
    pub mods: Vec<Mod>,
    /// `node.modKey ~= ""`: at least one fully parsed line produced a mod.
    pub has_mod_key: bool,
    /// `node.unknown`: a line no form matched.
    pub unknown: bool,
    /// `node.extra`: a line with an unparsed remainder.
    pub extra: bool,
}

/// `true` when PoB2 would use the parse (`list and not extra`).
fn full(status: &ParseStatus) -> bool {
    *status == ParseStatus::Parsed
}

/// `PassiveTree:ProcessStats(node)`: parse each line, retrying a line that does not parse fully
/// joined (with spaces) to one or more following lines; every mod of a fully parsed line is
/// sourced `source` (`Tree:<id>`, the wrapped inner mod included).
pub fn process_stats(parser: &ModParser, stats: &[String], source: &str) -> NodeStats {
    let mut lines: Vec<String> = Vec::with_capacity(stats.len());
    for s in stats {
        if s.contains('\n') {
            lines.extend(s.split('\n').filter(|l| !l.is_empty()).map(str::to_string));
        } else {
            lines.push(s.clone());
        }
    }
    let mut parse: Vec<Option<LineParse>> = vec![None; lines.len()];
    let mut out = NodeStats { lines: lines.clone(), ..NodeStats::default() };
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        let mut r = parser.parse(line);
        if !full(&r.status) {
            let mut end = i + 1;
            while end < lines.len() {
                let mut comb = line.clone();
                for l in &lines[i + 1..=end] {
                    comb.push(' ');
                    comb.push_str(l);
                }
                r = parser.parse(&comb);
                if full(&r.status) {
                    for slot in parse.iter_mut().take(end + 1).skip(i + 1) {
                        *slot = Some(LineParse { line: String::new(), status: ParseStatus::Parsed, mods: Vec::new(), combined: true });
                    }
                    break;
                }
                end += 1;
            }
        }
        let mods: Vec<Mod> = if full(&r.status) { r.mods.iter().cloned().map(|m| labelled(m, source)).collect() } else { Vec::new() };
        match r.status {
            ParseStatus::Parsed => out.has_mod_key |= !mods.is_empty(),
            ParseStatus::Partial | ParseStatus::KnownUnsupported => out.extra = true,
            _ if r.raw.is_some() => out.extra = true,
            _ => out.unknown = true,
        }
        parse[i] = Some(LineParse { line: line.clone(), status: r.status.clone(), mods, combined: false });
        i += 1;
        while i < lines.len() && parse[i].is_some() {
            i += 1;
        }
    }
    out.parse = parse
        .into_iter()
        .zip(lines)
        .map(|(p, l)| {
            let mut p = p.unwrap_or(LineParse { line: String::new(), status: ParseStatus::Parsed, mods: Vec::new(), combined: true });
            p.line = l;
            p
        })
        .collect();
    out.mods = out.parse.iter().flat_map(|p| p.mods.iter().cloned()).collect();
    out
}

/// `Condition:ConnectedTo<Class>Start` FLAG sourced `source`.
fn connected_flag(class: &str, source: &str) -> Mod {
    let mut m = Mod::flag(&format!("Condition:ConnectedTo{class}Start"));
    m.source_label = Some(source.to_string());
    m
}

/// PoB's `keystoneMod`: `createMod("Keystone", "LIST", dn, "Tree"..id)` (no colon, as in PoB).
pub fn keystone_mod(name: &str, id: &str) -> Mod {
    let mut m = Mod::new("Keystone", ModKind::List, ModValue::Str(name.to_string()));
    m.source_label = Some(format!("Tree{id}"));
    m
}

/// Immutable parsed stat blocks of one tree version.
#[derive(Debug)]
pub struct NodeCatalog {
    pub graph: Arc<TreeGraph>,
    /// Per node index: the tree node's `modList` (class-start `ConnectedTo` flag included).
    base: Vec<NodeStats>,
    /// Per node index, per `options` entry (switchable: `Tree:<option id>`; attribute: `Tree:<node id>`).
    options: Vec<Vec<NodeStats>>,
    /// Per legion node: `Tree:<legion id>`.
    legion: Vec<NodeStats>,
}

/// Apply verified PoE2 1.0.1 passive/ascendancy stat overrides onto `1_0` tree packs whose
/// underlying GGPK data still carries 1.0.0 text. Idempotent once a live 1.0.1 pack is built,
/// and never touches `0_5` trees.
fn apply_poe2_1_0_1_node_overrides(version: &str, hash: u32, stats: &[String]) -> Option<Vec<String>> {
    if !version.starts_with("1_") {
        return None;
    }
    match hash {
        // Oracle `Entwined Realities`: Medium -> Very Large radius around allocated Keystones.
        32905 if stats.iter().any(|s| s.contains("Medium Radius")) => {
            Some(stats.iter().map(|s| s.replace("Medium Radius", "Very Large Radius")).collect())
        }
        // `Potent Incantation`: 25% inc Spell Damage (was 30%), no -5% Cast Speed, +25% Mana Cost Efficiency on Low Mana.
        19125 if stats.iter().any(|s| s.contains("5% reduced Cast Speed")) => Some(vec![
            "25% increased Spell Damage".into(),
            "25% increased Mana Cost Efficiency of Spells while you are on Low Mana".into(),
        ]),
        // `Adaptive Skin`: +2% max res per elemental hit recently (was +1%).
        43250 if stats.iter().any(|s| s.contains("+1%")) => {
            Some(stats.iter().map(|s| s.replace("+1%", "+2%")).collect())
        }
        // `Burnout`: additionally +1 to Level of all Fire Skills.
        35324 if !stats.iter().any(|s| s.contains("Level of all Fire Skills")) => {
            let mut out = stats.to_vec();
            out.push("+1 to Level of all Fire Skills".into());
            Some(out)
        }
        // `Firestarter`: Enemies Ignited by you have -15% to Fire Resistance (was -5%).
        54911 if stats.iter().any(|s| s.contains("-5% to Fire")) => {
            Some(stats.iter().map(|s| s.replace("-5% to Fire", "-15% to Fire")).collect())
        }
        // `Flamewalker` / `Frostwalker` / `Stormwalker`: +5% reduced MS penalty using matching ele skills.
        62963 if !stats.iter().any(|s| s.contains("Movement Speed Penalty")) => {
            let mut out = stats.to_vec();
            out.push("5% reduced Movement Speed Penalty from using Fire Skills while moving".into());
            Some(out)
        }
        48699 if !stats.iter().any(|s| s.contains("Movement Speed Penalty")) => {
            let mut out = stats.to_vec();
            out.push("5% reduced Movement Speed Penalty from using Cold Skills while moving".into());
            Some(out)
        }
        13515 if !stats.iter().any(|s| s.contains("Movement Speed Penalty")) => {
            let mut out = stats.to_vec();
            out.push("5% reduced Movement Speed Penalty from using Lightning Skills while moving".into());
            Some(out)
        }
        // Stormweaver `Shaper of Storms`: merged with `Shaper of Winter` in 1.0.1.
        39640 if !stats.iter().any(|s| s.contains("Chill")) => {
            let mut out = stats.to_vec();
            out.push("All Damage from Hits Contributes to Chill Magnitude".into());
            Some(out)
        }
        _ => None,
    }
}

impl NodeCatalog {
    /// Parse every node, option and legion node of `graph`.
    pub fn new(graph: Arc<TreeGraph>, parser: &ModParser) -> NodeCatalog {
        let mut base = Vec::with_capacity(graph.len());
        let mut options = Vec::with_capacity(graph.len());
        for (i, n) in graph.nodes.iter().enumerate() {
            let src = format!("Tree:{}", n.hash);
            let patched = apply_poe2_1_0_1_node_overrides(&graph.version, n.hash, &n.stats);
            let node_stats = patched.as_deref().unwrap_or(&n.stats);
            let mut st = process_stats(parser, node_stats, &src);
            if n.ntype == NodeType::Normal {
                if let Some(classes) = graph.start_neighbours.get(&(i as u32)) {
                    for c in classes {
                        st.mods.push(connected_flag(c, &src));
                    }
                }
            }
            base.push(st);
            options.push(
                n.options
                    .iter()
                    .map(|o| {
                        let id = if n.is_attribute { n.hash } else { o.id };
                        process_stats(parser, &o.stats, &format!("Tree:{id}"))
                    })
                    .collect(),
            );
        }
        let legion = graph.legion.iter().map(|l| process_stats(parser, &l.stats, &format!("Tree:{}", l.id))).collect();
        NodeCatalog { graph, base, options, legion }
    }

    /// Tree node stat block.
    pub fn base(&self, idx: u32) -> &NodeStats {
        &self.base[idx as usize]
    }

    /// Option stat block.
    pub fn option(&self, idx: u32, opt: usize) -> &NodeStats {
        &self.options[idx as usize][opt]
    }

    /// Legion node stat block by index into `graph.legion`.
    pub fn legion(&self, i: usize) -> &NodeStats {
        &self.legion[i]
    }
}

/// Where a node's effective stats come from.
#[derive(Debug, Clone, PartialEq)]
pub enum Replacement {
    /// The tree node as is.
    Base,
    /// Switchable variant for the class / ascendancy (`options[name]`).
    Switch { option: usize },
    /// Attribute choice (`hashOverrides`).
    Attribute { option: usize },
    /// Explicit `<VariantOverride>` / GGG `skill_overrides` choice (campaign quest / multi-choice ascendancy node).
    Variant { option: usize },
    /// Timeless conquest by the jewel in `socket`.
    Conquered { socket: u32, conqueror: String, legion: Option<String> },
}

/// One node after replacement.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedNode {
    pub idx: u32,
    /// `node.dn`.
    pub name: String,
    pub stats: NodeStats,
    /// `node.keystoneMod` for keystones.
    pub keystone_mod: Option<Mod>,
    /// Replacements applied, in PoB order.
    pub replaced: Vec<Replacement>,
}

/// Timeless conquest of one node (`node.conqueredBy`).
#[derive(Debug, Clone, PartialEq)]
pub struct Conquest {
    pub socket: u32,
    /// `kalguur` / `abyss` / ...
    pub ctype: String,
    /// Conqueror id within its type.
    pub id: u32,
}

/// Inputs of node replacement for one allocation.
#[derive(Debug, Clone, Copy)]
pub struct ReplaceCtx<'a> {
    pub class: &'a str,
    pub ascendancy: Option<&'a str>,
}

/// Attribute names PoB checks before adding `+3 to Tribute` (`isValueInArray(attributes, node.dn)`).
const ATTRIBUTE_NAMES: [&str; 4] = ["Dexterity", "Intelligence", "Strength", "Attribute"];
/// `legionNodes[201]` of tree `0_5`.
const ABYSS_SMALL_TRIBUTE: &str = "abyss_small_tribute";

/// Resolve one node in PoB order: switchable → attribute choice → timeless conquest. Returns
/// `None` when nothing replaces the tree node; diagnostics collect the timeless-notable gap.
#[allow(clippy::too_many_arguments)]
pub fn resolve_node(
    cat: &NodeCatalog,
    parser: &ModParser,
    cx: ReplaceCtx<'_>,
    idx: u32,
    allocated: bool,
    attribute: Option<&str>,
    variant_override: Option<&str>,
    conquest: Option<&Conquest>,
    diags: &mut Vec<Diagnostic>,
) -> Option<ResolvedNode> {
    let g = &cat.graph;
    let n = g.node(idx);
    let mut r = ResolvedNode { idx, name: n.name.clone(), stats: cat.base(idx).clone(), keystone_mod: None, replaced: Vec::new() };
    let mut changed = false;
    if n.has(pob2_data::model::node_flags::SWITCHABLE) {
        let pick = n
            .options
            .iter()
            .position(|o| o.class_name.as_deref() == Some(cx.class))
            .or_else(|| cx.ascendancy.and_then(|a| n.options.iter().position(|o| o.class_name.as_deref() == Some(a))));
        if let Some(o) = pick {
            r.name = n.options[o].name.clone();
            r.stats = cat.option(idx, o).clone();
            if n.asc != 0 && allocated {
                // Allocated ascendancy nodes are re-processed with their own id on every rebuild.
                r.stats = process_stats(parser, &r.stats.lines, &format!("Tree:{}", n.hash));
            }
            r.replaced.push(Replacement::Switch { option: o });
            changed = true;
        }
    }
    if let (true, Some(a)) = (n.is_attribute, attribute) {
        if let Some(o) = n.options.iter().position(|o| o.class_name.is_none() && o.name == a) {
            r.name = n.options[o].name.clone();
            r.stats = cat.option(idx, o).clone();
            r.replaced.push(Replacement::Attribute { option: o });
            changed = true;
        }
    }
    if let Some(ov) = variant_override {
        if !n.options.is_empty() {
            let ov_trim = ov.trim();
            let ov_num = ov_trim.parse::<u32>().ok();
            let pick = ov_num
                .and_then(|id| n.options.iter().position(|o| o.id == id))
                .or_else(|| n.options.iter().position(|o| o.name.eq_ignore_ascii_case(ov_trim)))
                .or_else(|| {
                    n.options
                        .iter()
                        .position(|o| o.class_name.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(ov_trim)))
                });
            if let Some(o) = pick {
                r.name = n.options[o].name.clone();
                r.stats = cat.option(idx, o).clone();
                if (n.asc != 0 || n.has(pob2_data::model::node_flags::FREE_ALLOCATE)) && allocated {
                    r.stats = process_stats(parser, &r.stats.lines, &format!("Tree:{}", n.hash));
                }
                r.replaced.push(Replacement::Variant { option: o });
                changed = true;
            }
        }
    }
    if let Some(c) = conquest {
        if n.ntype != NodeType::Socket {
            let mut legion_id = None;
            match n.ntype {
                NodeType::Notable => diags.push(
                    Diagnostic::warning(
                        "tree.timeless_notable_unmodelled",
                        CAP,
                        n.hash.to_string(),
                        format!("timeless notable {} in radius of socket {} is not transformed (oracle seed LUT unmodelled)", n.name, g.hash(c.socket)),
                    )
                    .at(format!("passives.nodes.{}", n.hash)),
                ),
                NodeType::Keystone => {
                    let id = format!("{}_keystone_{}", c.ctype, c.id);
                    if let Some(li) = g.legion.iter().position(|l| l.id == id) {
                        replace_with_legion(cat, &mut r, li);
                        legion_id = Some(id);
                    }
                }
                NodeType::Normal if c.ctype == "abyss" => {
                    if ATTRIBUTE_NAMES.contains(&r.name.as_str()) {
                        let add = process_stats(parser, &[" \n+3 to Tribute".to_string()], &format!("Tree:{}", n.hash));
                        let mut st = NodeStats {
                            lines: r.stats.lines.iter().cloned().chain([" ".to_string(), "+3 to Tribute".to_string()]).collect(),
                            parse: r.stats.parse.iter().cloned().chain(add.parse.iter().cloned()).collect(),
                            mods: add.mods.iter().cloned().chain(r.stats.mods.iter().cloned()).collect(),
                            has_mod_key: r.stats.has_mod_key || add.has_mod_key,
                            unknown: r.stats.unknown || add.unknown,
                            extra: r.stats.extra || add.extra,
                        };
                        std::mem::swap(&mut r.stats, &mut st);
                    } else if let Some(li) = g.legion.iter().position(|l| l.id == ABYSS_SMALL_TRIBUTE) {
                        replace_with_legion(cat, &mut r, li);
                        legion_id = Some(ABYSS_SMALL_TRIBUTE.to_string());
                    }
                }
                _ => {}
            }
            // ReconnectNodeToClassStart (Pure Talent): flag sourced by the class start node.
            if n.ntype == NodeType::Normal {
                for &o in g.neighbours(idx) {
                    for cl in g.classes.iter().filter(|cl| cl.start == Some(o)) {
                        r.stats.mods.push(connected_flag(&cl.name, &format!("Tree:{}", g.hash(o))));
                    }
                }
            }
            r.replaced.push(Replacement::Conquered { socket: c.socket, conqueror: format!("{}_{}", c.ctype, c.id), legion: legion_id });
            changed = true;
        }
    }
    if n.ntype == NodeType::Keystone {
        let id = match r.replaced.last() {
            Some(Replacement::Conquered { legion: Some(l), .. }) => l.clone(),
            _ => n.hash.to_string(),
        };
        r.keystone_mod = Some(keystone_mod(&r.name, &id));
    }
    changed.then_some(r)
}

/// `ReplaceNode(node, legionNode)`: name, lines and mod list of the legion node.
fn replace_with_legion(cat: &NodeCatalog, r: &mut ResolvedNode, li: usize) {
    r.name = cat.graph.legion[li].name.clone();
    r.stats = cat.legion(li).clone();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystone_mod_uses_pob_source_without_colon() {
        let m = keystone_mod("Chaos Inoculation", "56349");
        assert_eq!(m.source_label.as_deref(), Some("Tree56349"));
        assert_eq!(m.value, ModValue::Str("Chaos Inoculation".into()));
        assert!(full(&ParseStatus::Parsed) && !full(&ParseStatus::Partial));
        let f = connected_flag("Witch", "Tree:1");
        assert_eq!(f.name, "Condition:ConnectedToWitchStart");
        assert_eq!(f.kind, ModKind::Flag);
    }
}
