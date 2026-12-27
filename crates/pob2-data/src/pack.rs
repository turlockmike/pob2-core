//! Loaded, immutable Data Pack with lookup indexes and deterministic search.
//! `Pack` is `Send + Sync`; lazily decoded sections use `OnceLock`, so concurrent readers
//! need no locking beyond the one-time initialisation (C2).

use crate::format::{self, PackError, PackHeader};
use crate::model::*;
use crate::sym::{Sym, SymbolTable};
use crate::text::fold_key;
use crate::value::Value;
use crate::writer::PackContents;
use serde::Serialize;
use std::path::Path;
use std::sync::OnceLock;

pub struct Pack {
    bytes: Vec<u8>,
    body_start: usize,
    header: PackHeader,
    hash_hex: String,
    symbols: SymbolTable,
    trees: TreesSection,
    items: ItemsSection,
    skills: SkillsSection,
    monsters: MonstersSection,
    config: ConfigSection,
    hooks: HooksSection,
    indexes: IndexesSection,
    items_extra: OnceLock<Result<ItemsExtraSection, PackError>>,
    skill_details: OnceLock<Result<SkillDetailsSection, PackError>>,
    world: OnceLock<Result<WorldSection, PackError>>,
    constants: OnceLock<Result<Value, PackError>>,
    modcache: OnceLock<Result<ModCacheSection, PackError>>,
    coverage: OnceLock<Result<String, PackError>>,
    /// Inflated embedded rule sections (schema 2), decoded on first use; `None` when absent.
    parser_rules: OnceLock<Result<Option<Vec<u8>>, PackError>>,
    config_rules: OnceLock<Result<Option<Vec<u8>>, PackError>>,
}

impl std::fmt::Debug for Pack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pack").field("pack_hash", &self.hash_hex).field("bytes", &self.bytes.len()).finish()
    }
}

/// Searchable entity domains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Domain {
    Nodes,
    Gems,
    Bases,
    Uniques,
    Runes,
    Spectres,
    Minions,
    Mods,
    Config,
}

impl Domain {
    pub const ALL: [Domain; 9] = [
        Domain::Nodes,
        Domain::Gems,
        Domain::Bases,
        Domain::Uniques,
        Domain::Runes,
        Domain::Spectres,
        Domain::Minions,
        Domain::Mods,
        Domain::Config,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Domain::Nodes => "nodes",
            Domain::Gems => "gems",
            Domain::Bases => "bases",
            Domain::Uniques => "uniques",
            Domain::Runes => "runes",
            Domain::Spectres => "spectres",
            Domain::Minions => "minions",
            Domain::Mods => "mods",
            Domain::Config => "config",
        }
    }
    pub fn parse(s: &str) -> Option<Domain> {
        Domain::ALL.into_iter().find(|d| d.as_str() == s)
    }
}

/// One search result. Ordering: `score`, then `name`, then `domain`, then `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchHit {
    pub domain: Domain,
    pub id: String,
    pub name: String,
    /// 0 exact name, 1 name prefix, 2 all terms in name, 3 all terms in text/stat lines.
    pub score: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

fn lookup<'a>(syms: &SymbolTable, idx: &'a NameIndex, key: &str) -> &'a [(Sym, u32)] {
    let lo = idx.partition_point(|e| syms.get(e.0) < key);
    let hi = idx.partition_point(|e| syms.get(e.0) <= key);
    &idx[lo..hi]
}

fn by_sym<'a, T>(syms: &SymbolTable, items: &'a [T], key: &str, f: impl Fn(&T) -> Sym) -> Option<&'a T> {
    items.binary_search_by(|x| syms.get(f(x)).cmp(key)).ok().map(|i| &items[i])
}

/// Oldest game version whose Data Pack the engine calculates with. Packs labelled 1.0.0 were
/// assembled from 0.5 data.
pub const MIN_GAME_VERSION: &str = "1.0.1";

fn game_version_supported(v: &str) -> bool {
    let parts = |s: &str| -> Vec<u32> { s.trim().split('.').map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0)).collect() };
    parts(v) >= parts(MIN_GAME_VERSION)
}

impl Pack {
    /// Read and open a pack file.
    pub fn open(path: impl AsRef<Path>) -> Result<Pack, PackError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|e| PackError::new("pack.not_found", format!("{}: {e}", path.display())))?;
        Pack::from_bytes(bytes)
    }

    /// Open a pack held in memory (also the WASM entry point: the host supplies the bytes).
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Pack, PackError> {
        let (header, body_start) = format::read_header(&bytes)?;
        let sec = |name: &str| format::section_bytes(&bytes, &header, body_start, name);
        let symbols = format::decode_symbols(sec("symbols")?)?;
        let trees: TreesSection = format::decode_section("trees", sec("trees")?)?;
        let items: ItemsSection = format::decode_section("items", sec("items")?)?;
        let skills: SkillsSection = format::decode_section("skills", sec("skills")?)?;
        let monsters: MonstersSection = format::decode_section("monsters", sec("monsters")?)?;
        let config: ConfigSection = format::decode_section("config", sec("config")?)?;
        let hooks: HooksSection = format::decode_section("hooks", sec("hooks")?)?;
        let indexes: IndexesSection = format::decode_section("indexes", sec("indexes")?)?;
        if indexes.trees.len() != trees.trees.len() {
            return Err(PackError::new("pack.corrupt", "tree index count does not match tree count"));
        }
        let hash_hex = format::hex(&header.content_hash);
        Ok(Pack {
            bytes,
            body_start,
            header,
            hash_hex,
            symbols,
            trees,
            items,
            skills,
            monsters,
            config,
            hooks,
            indexes,
            items_extra: OnceLock::new(),
            skill_details: OnceLock::new(),
            world: OnceLock::new(),
            constants: OnceLock::new(),
            modcache: OnceLock::new(),
            coverage: OnceLock::new(),
            parser_rules: OnceLock::new(),
            config_rules: OnceLock::new(),
        })
    }

    /// Full verification: re-hash every section body and decode every lazy section.
    pub fn verify(&self) -> Result<(), PackError> {
        format::verify_bodies(&self.bytes, &self.header, self.body_start)?;
        self.items_extra()?;
        self.skill_details()?;
        self.world()?;
        self.constants()?;
        self.modcache()?;
        self.coverage_json()?;
        self.embedded_parser_rules()?;
        self.embedded_config_rules()?;
        Ok(())
    }

    fn embedded<'a>(&self, cell: &'a OnceLock<Result<Option<Vec<u8>>, PackError>>, name: &str) -> Result<Option<&'a [u8]>, PackError> {
        cell.get_or_init(|| {
            if !format::has_section(&self.header, name) {
                return Ok(None);
            }
            format::section_bytes(&self.bytes, &self.header, self.body_start, name).and_then(|b| format::inflate(name, b)).map(Some)
        })
        .as_ref()
        .map(|o| o.as_deref())
        .map_err(Clone::clone)
    }

    /// Pack schema version of the loaded file (1 = required sections only, 2 = embedded rules).
    pub fn schema(&self) -> u32 {
        u32::from_le_bytes(self.bytes[8..12].try_into().unwrap_or([0; 4]))
    }
    /// Whether both rule files (`parser-rules.json`, `config-rules.json`) are embedded.
    pub fn has_embedded_rules(&self) -> bool {
        format::has_section(&self.header, "parser_rules") && format::has_section(&self.header, "config_rules")
    }
    /// Embedded `parser-rules.json` bytes (inflated once), or `None` for a pack without them.
    pub fn embedded_parser_rules(&self) -> Result<Option<&[u8]>, PackError> {
        self.embedded(&self.parser_rules, "parser_rules")
    }
    /// Embedded `config-rules.json` bytes (inflated once), or `None` for a pack without them.
    pub fn embedded_config_rules(&self) -> Result<Option<&[u8]>, PackError> {
        self.embedded(&self.config_rules, "config_rules")
    }

    fn lazy<'a, T: serde::de::DeserializeOwned>(&self, cell: &'a OnceLock<Result<T, PackError>>, name: &str) -> Result<&'a T, PackError> {
        cell.get_or_init(|| {
            format::section_bytes(&self.bytes, &self.header, self.body_start, name).and_then(|b| format::decode_section(name, b))
        })
        .as_ref()
        .map_err(Clone::clone)
    }

    // -- header ---------------------------------------------------------------
    pub fn header(&self) -> &PackHeader {
        &self.header
    }
    /// Refuse a pack built for a game version before [`MIN_GAME_VERSION`]: its data and its embedded
    /// rules do not match what the engine calculates.
    pub fn require_supported_game(&self) -> Result<(), PackError> {
        let v = &self.header.game_version;
        if game_version_supported(v) {
            return Ok(());
        }
        Err(PackError::new(
            "pack.unsupported_game",
            format!("this Data Pack is for Path of Exile 2 {v}, but pob2 needs {MIN_GAME_VERSION} or later; build a current one with `pob2-ggpk build-pack`"),
        ))
    }

    /// Hex SHA-256 content hash, embedded in every result as `pack_hash`.
    pub fn pack_hash(&self) -> &str {
        &self.hash_hex
    }
    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }
    pub fn symbols(&self) -> &SymbolTable {
        &self.symbols
    }
    pub fn str(&self, s: Sym) -> &str {
        self.symbols.get(s)
    }
    pub fn opt_str(&self, s: Option<Sym>) -> Option<&str> {
        s.map(|s| self.symbols.get(s))
    }
    /// Content-addressed layout hash for one tree version: f(pack hash, version).
    pub fn layout_hash(&self, version: &str) -> String {
        let mut buf = Vec::with_capacity(64);
        buf.extend_from_slice(b"pob2-layout/1\0");
        buf.extend_from_slice(&self.header.content_hash);
        buf.extend_from_slice(version.as_bytes());
        format::hex(&format::sha256(&buf))
    }

    // -- sections -------------------------------------------------------------
    pub fn trees(&self) -> &[Tree] {
        &self.trees.trees
    }
    pub fn items(&self) -> &ItemsSection {
        &self.items
    }
    pub fn skills(&self) -> &SkillsSection {
        &self.skills
    }
    pub fn monsters(&self) -> &MonstersSection {
        &self.monsters
    }
    pub fn config(&self) -> &ConfigSection {
        &self.config
    }
    pub fn hooks(&self) -> &[Hook] {
        &self.hooks.hooks
    }
    pub fn items_extra(&self) -> Result<&ItemsExtraSection, PackError> {
        self.lazy(&self.items_extra, "items_extra")
    }
    pub fn skill_details(&self) -> Result<&SkillDetailsSection, PackError> {
        self.lazy(&self.skill_details, "skill_details")
    }
    pub fn world(&self) -> Result<&WorldSection, PackError> {
        self.lazy(&self.world, "world")
    }
    pub fn constants(&self) -> Result<&Value, PackError> {
        self.lazy(&self.constants, "constants")
    }
    pub fn modcache(&self) -> Result<&ModCacheSection, PackError> {
        self.lazy(&self.modcache, "modcache")
    }
    /// Coverage report embedded at compile time (canonical JSON, without `pack_hash`).
    pub fn coverage_json(&self) -> Result<&str, PackError> {
        self.lazy(&self.coverage, "coverage").map(String::as_str)
    }

    // -- trees ----------------------------------------------------------------
    pub fn tree_versions(&self) -> impl Iterator<Item = &str> {
        self.trees.trees.iter().map(|t| self.symbols.get(t.version))
    }
    fn tree_pos(&self, version: &str) -> Option<usize> {
        self.trees.trees.iter().position(|t| self.symbols.get(t.version) == version)
    }
    pub fn tree(&self, version: &str) -> Option<&Tree> {
        self.tree_pos(version).map(|i| &self.trees.trees[i])
    }
    pub fn latest_tree(&self) -> Option<&Tree> {
        self.tree(&self.header.latest_tree_version)
    }
    pub fn node(&self, version: &str, hash: u32) -> Option<&Node> {
        self.tree(version)?.node(hash)
    }
    /// Nodes with this name (case-insensitive), ordered by hash.
    pub fn nodes_by_name(&self, version: &str, name: &str) -> Vec<&Node> {
        let Some(i) = self.tree_pos(version) else { return Vec::new() };
        let tree = &self.trees.trees[i];
        lookup(&self.symbols, &self.indexes.trees[i].node_by_name, &fold_key(name))
            .iter()
            .filter_map(|&(_, n)| tree.nodes.get(n as usize))
            .collect()
    }
    /// Find a class by name, or the ascendancy by `internalId` (`Witch3`) / id / name.
    pub fn class(&self, version: &str, name: &str) -> Option<&Class> {
        self.tree(version)?.classes.iter().find(|c| self.str(c.name) == name)
    }
    pub fn ascendancy(&self, version: &str, key: &str) -> Option<(&Class, &Ascendancy)> {
        let tree = self.tree(version)?;
        tree.classes.iter().find_map(|c| {
            c.ascendancies
                .iter()
                .find(|a| self.opt_str(a.internal_id) == Some(key) || self.str(a.id) == key || self.str(a.name) == key)
                .map(|a| (c, a))
        })
    }

    // -- gems & skills ----------------------------------------------------------
    pub fn gem(&self, id: &str) -> Option<&Gem> {
        by_sym(&self.symbols, &self.skills.gems, id, |g| g.id)
    }
    fn gems_at(&self, idx: &NameIndex, key: &str) -> Vec<&Gem> {
        lookup(&self.symbols, idx, key).iter().filter_map(|&(_, i)| self.skills.gems.get(i as usize)).collect()
    }
    /// Gems by display name (case-insensitive).
    pub fn gems_by_name(&self, name: &str) -> Vec<&Gem> {
        self.gems_at(&self.indexes.gem_by_name, &fold_key(name))
    }
    pub fn gem_by_variant(&self, variant_id: &str) -> Option<&Gem> {
        self.gems_at(&self.indexes.gem_by_variant, variant_id).into_iter().next()
    }
    /// Gems granting this effect id (`FrostBombPlayer`).
    pub fn gems_by_skill(&self, skill_id: &str) -> Vec<&Gem> {
        self.gems_at(&self.indexes.gem_by_skill, skill_id)
    }
    /// PoB `data.gemForBaseName[name:lower()]`; supports carry a ` Support` suffix.
    pub fn gem_for_base_name(&self, base_name: &str) -> Option<&Gem> {
        self.gems_at(&self.indexes.gem_by_base_name, &fold_key(base_name)).into_iter().next()
    }
    pub fn skill(&self, id: &str) -> Option<&Skill> {
        by_sym(&self.symbols, &self.skills.skills, id, |s| s.id)
    }
    pub fn skill_detail(&self, id: &str) -> Result<Option<&Value>, PackError> {
        let Ok(i) = self.skills.skills.binary_search_by(|s| self.str(s.id).cmp(id)) else { return Ok(None) };
        Ok(self.skill_details()?.details.get(i))
    }

    // -- items ------------------------------------------------------------------
    pub fn base(&self, name: &str) -> Option<&Base> {
        by_sym(&self.symbols, &self.items.bases, name, |b| b.name)
    }
    /// Whether `affix` can roll on an item with these (lower-case) base tags: the first spawn tag
    /// the item has decides, as in game. Mods without spawn tags are not restricted.
    pub fn affix_rolls_on(&self, affix: &Affix, tags: &std::collections::BTreeSet<String>) -> bool {
        if affix.weight_keys.is_empty() {
            return true;
        }
        affix
            .weight_keys
            .iter()
            .zip(&affix.weight_vals)
            .find(|(k, _)| tags.contains(&self.str(**k).to_ascii_lowercase()))
            .is_some_and(|(_, w)| *w > 0.0)
    }
    pub fn uniques_by_name(&self, name: &str) -> Vec<&Unique> {
        lookup(&self.symbols, &self.indexes.unique_by_name, &fold_key(name))
            .iter()
            .filter_map(|&(_, i)| self.items.uniques.get(i as usize))
            .collect()
    }
    /// All slot-category entries of one augment, ordered by slot category.
    pub fn runes_by_name(&self, name: &str) -> &[RuneEntry] {
        let r = &self.items.runes;
        let lo = r.partition_point(|e| self.str(e.name) < name);
        let hi = r.partition_point(|e| self.str(e.name) <= name);
        &r[lo..hi]
    }
    pub fn rune(&self, name: &str, slot: &str) -> Option<&RuneEntry> {
        self.runes_by_name(name).iter().find(|e| self.str(e.slot) == slot)
    }
    pub fn affixes(&self, id: &str) -> &[Affix] {
        let a = &self.items.affixes;
        let lo = a.partition_point(|e| self.str(e.id) < id);
        let hi = a.partition_point(|e| self.str(e.id) <= id);
        &a[lo..hi]
    }
    pub fn emotion_by_name(&self, name: &str) -> Option<&Emotion> {
        self.items.emotions.iter().find(|e| self.str(e.name) == name)
    }

    // -- monsters ---------------------------------------------------------------
    pub fn spectre(&self, id: &str) -> Option<&Monster> {
        by_sym(&self.symbols, &self.monsters.spectres, id, |m| m.id)
    }
    pub fn minion(&self, id: &str) -> Option<&Monster> {
        by_sym(&self.symbols, &self.monsters.minions, id, |m| m.id)
    }
    pub fn spectres_by_name(&self, name: &str) -> Vec<&Monster> {
        lookup(&self.symbols, &self.indexes.spectre_by_name, &fold_key(name))
            .iter()
            .filter_map(|&(_, i)| self.monsters.spectres.get(i as usize))
            .collect()
    }
    pub fn minions_by_name(&self, name: &str) -> Vec<&Monster> {
        lookup(&self.symbols, &self.indexes.minion_by_name, &fold_key(name))
            .iter()
            .filter_map(|&(_, i)| self.monsters.minions.get(i as usize))
            .collect()
    }

    // -- config -------------------------------------------------------------------
    pub fn config_option(&self, var: &str) -> Option<&ConfigOption> {
        lookup(&self.symbols, &self.indexes.config_by_var, var)
            .first()
            .and_then(|&(_, i)| self.config.options.get(i as usize))
    }

    // -- search -------------------------------------------------------------------
    /// Deterministic case-insensitive search. Every whitespace-separated term must occur in
    /// the name (scores 0..2) or, for nodes/mods/runes/uniques, in a text line (score 3).
    /// `tree_version` selects the tree for node search (default: latest).
    pub fn search(&self, query: &str, domains: &[Domain], tree_version: Option<&str>, limit: usize) -> Vec<SearchHit> {
        let q = fold_key(query.trim());
        let terms: Vec<&str> = q.split_whitespace().collect();
        if terms.is_empty() || limit == 0 {
            return Vec::new();
        }
        let domains: Vec<Domain> = if domains.is_empty() { Domain::ALL.to_vec() } else { domains.to_vec() };
        let score_name = |name: &str| -> Option<u32> {
            let n = fold_key(name);
            if n == q {
                Some(0)
            } else if n.starts_with(&q) {
                Some(1)
            } else if terms.iter().all(|t| n.contains(t)) {
                Some(2)
            } else {
                None
            }
        };
        let score_text = |lines: &mut dyn Iterator<Item = &str>| -> Option<u32> {
            let joined = fold_key(&lines.collect::<Vec<_>>().join("\n"));
            terms.iter().all(|t| joined.contains(t)).then_some(3)
        };
        let mut hits = Vec::new();
        let mut push = |domain, id: String, name: &str, score: Option<u32>, detail: Option<String>| {
            if let Some(score) = score {
                hits.push(SearchHit { domain, id, name: name.to_owned(), score, detail });
            }
        };
        for d in domains {
            match d {
                Domain::Nodes => {
                    let version = tree_version.unwrap_or(&self.header.latest_tree_version);
                    if let Some(tree) = self.tree(version) {
                        for n in &tree.nodes {
                            let name = self.str(n.name);
                            let s = score_name(name).or_else(|| score_text(&mut n.stats.iter().map(|&s| self.str(s))));
                            push(d, format!("{version}:{}", n.hash), name, s, Some(n.kind.as_str().to_owned()));
                        }
                    }
                }
                Domain::Gems => {
                    for g in &self.skills.gems {
                        let name = self.str(g.name);
                        push(d, self.str(g.id).to_owned(), name, score_name(name), self.opt_str(g.gem_type).map(str::to_owned));
                    }
                }
                Domain::Bases => {
                    for b in &self.items.bases {
                        let name = self.str(b.name);
                        push(d, name.to_owned(), name, score_name(name), Some(self.str(b.item_type).to_owned()));
                    }
                }
                Domain::Uniques => {
                    for u in &self.items.uniques {
                        let name = self.str(u.name);
                        let s = score_name(name).or_else(|| score_text(&mut u.lines.iter().map(|&s| self.str(s))));
                        push(d, format!("{}#{}:{}", name, self.str(u.file), u.ordinal), name, s, Some(self.str(u.base).to_owned()));
                    }
                }
                Domain::Runes => {
                    for r in &self.items.runes {
                        let name = self.str(r.name);
                        let s = score_name(name).or_else(|| score_text(&mut r.lines.iter().map(|&s| self.str(s))));
                        push(d, format!("{}@{}", name, self.str(r.slot)), name, s, Some(self.str(r.kind).to_owned()));
                    }
                }
                Domain::Spectres | Domain::Minions => {
                    let list = if d == Domain::Spectres { &self.monsters.spectres } else { &self.monsters.minions };
                    for m in list {
                        let name = self.str(m.name);
                        push(d, self.str(m.id).to_owned(), name, score_name(name), None);
                    }
                }
                Domain::Mods => {
                    for a in &self.items.affixes {
                        let id = self.str(a.id);
                        let s = score_name(id).or_else(|| score_text(&mut a.lines.iter().map(|&s| self.str(s))));
                        let name = a.lines.first().map(|&s| self.str(s)).unwrap_or(id);
                        push(d, format!("{}:{}", self.str(a.pool), id), name, s, self.opt_str(a.kind).map(str::to_owned));
                    }
                }
                Domain::Config => {
                    for o in &self.config.options {
                        let Some(var) = o.var else { continue };
                        let var = self.str(var);
                        let label = self.opt_str(o.label).unwrap_or(var);
                        let s = score_name(var).or_else(|| score_name(label));
                        push(d, var.to_owned(), label, s, self.opt_str(o.kind).map(str::to_owned));
                    }
                }
            }
        }
        hits.sort_by(|a, b| (a.score, &a.name, a.domain, &a.id).cmp(&(b.score, &b.name, b.domain, &b.id)));
        hits.truncate(limit);
        hits
    }

    /// Decode and clone all pack sections into an owned [`PackContents`] for patching or re-encoding.
    pub fn to_contents(&self) -> Result<PackContents, PackError> {
        Ok(PackContents {
            symbols: self.symbols.clone(),
            trees: self.trees.clone(),
            items: self.items.clone(),
            items_extra: self.items_extra()?.clone(),
            skills: self.skills.clone(),
            skill_details: self.skill_details()?.clone(),
            monsters: self.monsters.clone(),
            world: self.world()?.clone(),
            constants: self.constants()?.clone(),
            config: self.config.clone(),
            modcache: self.modcache()?.clone(),
            hooks: self.hooks.clone(),
            indexes: self.indexes.clone(),
            coverage_json: self.coverage_json()?.to_owned(),
        })
    }
}

#[cfg(test)]
mod game_version_tests {
    use super::game_version_supported;

    #[test]
    fn only_packs_from_1_0_1_on_are_supported() {
        for v in ["1.0.1", "1.0.1b", "1.0.10", "1.1.0", "2.0.0"] {
            assert!(game_version_supported(v), "{v}");
        }
        for v in ["0.5", "0.5.5h", "1.0.0", "", "unknown"] {
            assert!(!game_version_supported(v), "{v}");
        }
    }
}
