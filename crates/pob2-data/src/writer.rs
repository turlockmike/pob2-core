//! Section assembly used by the pack compiler (`pob2-pack`) and by tests.

use crate::format::{self, HeaderMeta, PackError};
use crate::model::*;
use crate::sym::SymbolTable;
use crate::value::Value;

/// Everything that goes into one pack, already normalised and sorted.
#[derive(Debug, Clone, Default)]
pub struct PackContents {
    pub symbols: SymbolTable,
    pub trees: TreesSection,
    pub items: ItemsSection,
    pub items_extra: ItemsExtraSection,
    pub skills: SkillsSection,
    pub skill_details: SkillDetailsSection,
    pub monsters: MonstersSection,
    pub world: WorldSection,
    pub constants: Value,
    pub config: ConfigSection,
    pub modcache: ModCacheSection,
    pub hooks: HooksSection,
    pub indexes: IndexesSection,
    /// Canonical coverage report JSON (without `pack_hash`, which is derived from it).
    pub coverage_json: String,
}

impl PackContents {
    /// Encode to pack bytes; returns `(bytes, content_hash)`. Deterministic.
    // @spec CAP-01#6, CAP-01#12.1
    pub fn encode(&self, meta: &HeaderMeta) -> Result<(Vec<u8>, [u8; 32]), PackError> {
        let sections: Vec<(&str, Vec<u8>)> = vec![
            ("symbols", format::encode_section("symbols", &self.symbols)?),
            ("trees", format::encode_section("trees", &self.trees)?),
            ("items", format::encode_section("items", &self.items)?),
            ("items_extra", format::encode_section("items_extra", &self.items_extra)?),
            ("skills", format::encode_section("skills", &self.skills)?),
            ("skill_details", format::encode_section("skill_details", &self.skill_details)?),
            ("monsters", format::encode_section("monsters", &self.monsters)?),
            ("world", format::encode_section("world", &self.world)?),
            ("constants", format::encode_section("constants", &self.constants)?),
            ("config", format::encode_section("config", &self.config)?),
            ("modcache", format::encode_section("modcache", &self.modcache)?),
            ("hooks", format::encode_section("hooks", &self.hooks)?),
            ("indexes", format::encode_section("indexes", &self.indexes)?),
            ("coverage", format::encode_section("coverage", &self.coverage_json)?),
        ];
        format::encode(meta, &sections)
    }
}
