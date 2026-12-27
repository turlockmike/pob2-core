//! Schema-driven `.datc64` parser with mandatory `0xBB*8` sentinel and strict `row_size` checks.

use crate::bundle::{read_u16, read_u32, read_u64};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

pub const DAT_SENTINEL: [u8; 8] = [0xBB; 8];
pub const KEY_NULL: u64 = 0xFEFE_FEFE_FEFE_FEFE;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SchemaFile {
    pub schema_version: u32,
    pub game_version: String,
    pub steam_build_id: String,
    pub sentinel_hex: String,
    pub tables: BTreeMap<String, TableSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TableSchema {
    pub path: String,
    pub row_size: usize,
    #[serde(default)]
    pub drift_note: Option<String>,
    pub columns: Vec<ColumnSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ColumnSchema {
    pub name: String,
    pub offset: usize,
    pub kind: String,
    #[serde(default)]
    pub list: bool,
    #[serde(default)]
    pub ref_to: Option<String>,
}

impl SchemaFile {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        let txt = fs::read_to_string(path.as_ref())
            .map_err(|e| format!("read schema {}: {e}", path.as_ref().display()))?;
        serde_json::from_str(&txt).map_err(|e| format!("parse schema JSON: {e}"))
    }
}

#[derive(Debug, Clone, Serialize)]
pub enum DatError {
    TooSmall {
        table: String,
        len: usize,
    },
    MissingSentinel {
        table: String,
    },
    UnevenFixedSection {
        table: String,
        fixed_len: usize,
        row_count: usize,
    },
    SchemaDrift {
        table: String,
        expected_row_size: usize,
        actual_row_size: usize,
        drift_bytes: isize,
        row_count: usize,
    },
    UnknownColumn {
        table: String,
        column: String,
    },
}

impl std::fmt::Display for DatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DatError::TooSmall { table, len } => write!(f, "{table}: file too small ({len} bytes)"),
            DatError::MissingSentinel { table } => {
                write!(f, "{table}: missing 0xBB*8 data-section sentinel")
            }
            DatError::UnevenFixedSection { table, fixed_len, row_count } => {
                write!(f, "{table}: fixed section {fixed_len} not divisible by {row_count} rows")
            }
            DatError::SchemaDrift {
                table,
                expected_row_size,
                actual_row_size,
                drift_bytes,
                row_count,
            } => {
                write!(
                    f,
                    "{table}: SCHEMA DRIFT (expected {expected_row_size} B/row, actual {actual_row_size} B/row, diff {drift_bytes:+} B across {row_count} rows)"
                )
            }
            DatError::UnknownColumn { table, column } => {
                write!(f, "{table}: unknown column '{column}'")
            }
        }
    }
}

pub struct Dat64Table {
    pub name: String,
    pub row_count: usize,
    pub row_size: usize,
    pub data_offset: usize,
    raw: Vec<u8>,
    cols: HashMap<String, ColumnSchema>,
}

impl Dat64Table {
    /// Parse a `.datc64` buffer with mandatory sentinel + strict `row_size` assertion.
    pub fn parse(name: &str, raw: Vec<u8>, schema: &TableSchema) -> Result<Self, DatError> {
        if raw.len() < 12 {
            return Err(DatError::TooSmall { table: name.to_string(), len: raw.len() });
        }
        let row_count = read_u32(&raw, 0) as usize;
        let data_offset = raw[4..]
            .windows(8)
            .position(|w| w == DAT_SENTINEL)
            .map(|p| p + 4)
            .ok_or_else(|| DatError::MissingSentinel { table: name.to_string() })?;
        let fixed_len = data_offset - 4;
        let row_size = if row_count == 0 {
            schema.row_size
        } else {
            if fixed_len % row_count != 0 {
                return Err(DatError::UnevenFixedSection {
                    table: name.to_string(),
                    fixed_len,
                    row_count,
                });
            }
            fixed_len / row_count
        };
        if row_size != schema.row_size {
            return Err(DatError::SchemaDrift {
                table: name.to_string(),
                expected_row_size: schema.row_size,
                actual_row_size: row_size,
                drift_bytes: row_size as isize - schema.row_size as isize,
                row_count,
            });
        }
        let mut cols = HashMap::new();
        for c in &schema.columns {
            cols.insert(c.name.clone(), c.clone());
        }
        Ok(Dat64Table {
            name: name.to_string(),
            row_count,
            row_size,
            data_offset,
            raw,
            cols,
        })
    }

    #[inline]
    fn row_base(&self, row: usize) -> usize {
        4 + row * self.row_size
    }

    fn read_utf16_at(&self, data_rel: usize) -> String {
        let start = self.data_offset.saturating_add(data_rel);
        if start >= self.raw.len() {
            return String::new();
        }
        let mut units = Vec::new();
        let mut p = start;
        while p + 1 < self.raw.len() {
            let u = read_u16(&self.raw, p);
            if u == 0 {
                break;
            }
            units.push(u);
            p += 2;
        }
        String::from_utf16_lossy(&units)
    }

    pub fn get_str(&self, row: usize, col: &str) -> String {
        let off = self.row_base(row) + self.cols[col].offset;
        let ptr = read_u64(&self.raw, off) as usize;
        self.read_utf16_at(ptr)
    }

    pub fn get_bool(&self, row: usize, col: &str) -> bool {
        let off = self.row_base(row) + self.cols[col].offset;
        self.raw[off] != 0
    }

    /// Reads `SkillGems.IsSupport` across both 0.5 (`Bool`: 0/1) and 1.0 (`Enum` `GemTypes`:
    /// 0 = ACTIVE, 1 = SUPPORT, 2 = META) so meta gems like `Demon Magus` aren't misclassified.
    pub fn get_is_support(&self, row: usize, col: &str) -> bool {
        let c = &self.cols[col];
        let off = self.row_base(row) + c.offset;
        if c.kind == "Enum" {
            i32::from_le_bytes(self.raw[off..off + 4].try_into().expect("enum i32")) == 1
        } else {
            self.raw[off] != 0
        }
    }

    pub fn get_u16(&self, row: usize, col: &str) -> u16 {
        let off = self.row_base(row) + self.cols[col].offset;
        read_u16(&self.raw, off)
    }

    pub fn get_i32(&self, row: usize, col: &str) -> i32 {
        let off = self.row_base(row) + self.cols[col].offset;
        i32::from_le_bytes(self.raw[off..off + 4].try_into().expect("i32"))
    }

    pub fn get_interval(&self, row: usize, col: &str) -> (i32, i32) {
        let off = self.row_base(row) + self.cols[col].offset;
        let lo = i32::from_le_bytes(self.raw[off..off + 4].try_into().expect("interval lo"));
        let hi = i32::from_le_bytes(self.raw[off + 4..off + 8].try_into().expect("interval hi"));
        (lo, hi)
    }

    pub fn get_u32(&self, row: usize, col: &str) -> u32 {
        let off = self.row_base(row) + self.cols[col].offset;
        read_u32(&self.raw, off)
    }

    pub fn get_f32(&self, row: usize, col: &str) -> f32 {
        let off = self.row_base(row) + self.cols[col].offset;
        f32::from_le_bytes(self.raw[off..off + 4].try_into().expect("f32"))
    }

    pub fn get_key(&self, row: usize, col: &str) -> Option<usize> {
        let off = self.row_base(row) + self.cols[col].offset;
        let k = read_u64(&self.raw, off);
        if k == KEY_NULL {
            None
        } else {
            Some(k as usize)
        }
    }

    pub fn get_key_list(&self, row: usize, col: &str) -> Vec<usize> {
        let off = self.row_base(row) + self.cols[col].offset;
        let count = read_u64(&self.raw, off) as usize;
        let ptr = read_u64(&self.raw, off + 8) as usize;
        let start = self.data_offset.saturating_add(ptr);
        let mut out = Vec::with_capacity(count.min(256));
        for i in 0..count {
            let p = start + i * 16;
            if p + 8 > self.raw.len() {
                break;
            }
            let k = read_u64(&self.raw, p);
            if k != KEY_NULL {
                out.push(k as usize);
            }
        }
        out
    }

    pub fn get_short_key_list(&self, row: usize, col: &str) -> Vec<usize> {
        let Some(spec) = self.cols.get(col) else {
            return Vec::new();
        };
        let off = self.row_base(row) + spec.offset;
        let count = read_u64(&self.raw, off) as usize;
        let ptr = read_u64(&self.raw, off + 8) as usize;
        let start = self.data_offset.saturating_add(ptr);
        let mut out = Vec::with_capacity(count.min(256));
        for i in 0..count {
            let p = start + i * 8;
            if p + 8 > self.raw.len() {
                break;
            }
            let k = read_u64(&self.raw, p);
            if k != KEY_NULL {
                out.push(k as usize);
            }
        }
        out
    }

    pub fn get_i32_list(&self, row: usize, col: &str) -> Vec<i32> {
        let off = self.row_base(row) + self.cols[col].offset;
        let count = read_u64(&self.raw, off) as usize;
        let ptr = read_u64(&self.raw, off + 8) as usize;
        let start = self.data_offset.saturating_add(ptr);
        let mut out = Vec::with_capacity(count.min(256));
        for i in 0..count {
            let p = start + i * 4;
            if p + 4 > self.raw.len() {
                break;
            }
            out.push(i32::from_le_bytes(self.raw[p..p + 4].try_into().expect("i32")));
        }
        out
    }

    pub fn get_f32_list(&self, row: usize, col: &str) -> Vec<f32> {
        let off = self.row_base(row) + self.cols[col].offset;
        let count = read_u64(&self.raw, off) as usize;
        let ptr = read_u64(&self.raw, off + 8) as usize;
        let start = self.data_offset.saturating_add(ptr);
        let mut out = Vec::with_capacity(count.min(256));
        for i in 0..count {
            let p = start + i * 4;
            if p + 4 > self.raw.len() {
                break;
            }
            out.push(f32::from_le_bytes(self.raw[p..p + 4].try_into().expect("f32")));
        }
        out
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PassiveSkillRow {
    pub row: usize,
    pub id: String,
    pub icon: String,
    pub node_hash: u16,
    pub name: String,
    pub class_start: Vec<usize>,
    pub keystone: bool,
    pub notable: bool,
    pub is_only_image: bool,
    pub jewel_socket: bool,
    pub ascendancy: Option<usize>,
    pub ascendancy_start: bool,
    pub passive_points_granted: i32,
    pub weapon_points_granted: i32,
    pub multiple_choice: bool,
    pub multiple_choice_option: bool,
    pub anoint_only: bool,
    pub attribute: bool,
    pub free_allocate: bool,
    pub apply_to_armour: bool,
    pub granted_skill: Option<usize>,
    pub constraint_nodes: Vec<usize>,
    /// Which `PassiveSkillVariants` set the player picks from, for quest rewards and ascendancy
    /// nodes that offer a choice.
    pub variant_type: Option<usize>,
    pub stats: Vec<usize>,
    pub stat_values: Vec<i32>,
}

pub fn decode_passive_skills(t: &Dat64Table) -> Vec<PassiveSkillRow> {
    (0..t.row_count)
        .map(|r| PassiveSkillRow {
            row: r,
            id: t.get_str(r, "Id"),
            icon: t.get_str(r, "Icon"),
            node_hash: t.get_u16(r, "PassiveSkillNodeId"),
            name: t.get_str(r, "Name"),
            class_start: t.get_key_list(r, "ClassStart"),
            keystone: t.get_bool(r, "Keystone"),
            notable: t.get_bool(r, "Notable"),
            is_only_image: t.get_bool(r, "IsOnlyImage"),
            jewel_socket: t.get_bool(r, "JewelSocket"),
            ascendancy: t.get_key(r, "Ascendancy"),
            ascendancy_start: t.get_bool(r, "AscendancyStart"),
            passive_points_granted: t.get_i32(r, "PassivePointsGranted"),
            weapon_points_granted: t.get_i32(r, "WeaponPointsGranted"),
            multiple_choice: t.get_bool(r, "MultipleChoice"),
            multiple_choice_option: t.get_bool(r, "MultipleChoiceOption"),
            anoint_only: t.get_bool(r, "AnointOnly"),
            attribute: t.get_bool(r, "Attribute"),
            free_allocate: t.get_bool(r, "FreeAllocate"),
            apply_to_armour: t.get_bool(r, "ApplyToArmour?"),
            granted_skill: t.get_key(r, "GrantedSkill"),
            constraint_nodes: t.get_short_key_list(r, "ConstraintNode"),
            variant_type: t.cols.contains_key("VariantType").then(|| t.get_key(r, "VariantType")).flatten(),
            stats: t.get_key_list(r, "Stats"),
            stat_values: vec![
                t.get_i32(r, "Stat1"),
                t.get_i32(r, "Stat2"),
                t.get_i32(r, "Stat3"),
                t.get_i32(r, "Stat4"),
                t.get_i32(r, "Stat5"),
                t.get_i32(r, "Stat6"),
                t.get_i32(r, "Stat7"),
            ],
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct AscendancyRow {
    pub row: usize,
    pub id: String,
    pub index: i32,
    pub name: String,
    pub disabled: bool,
}

pub fn decode_ascendancy(t: &Dat64Table) -> Vec<AscendancyRow> {
    (0..t.row_count)
        .map(|r| AscendancyRow {
            row: r,
            id: t.get_str(r, "Id"),
            index: t.get_i32(r, "Index"),
            name: t.get_str(r, "Name"),
            disabled: t.get_bool(r, "isDisabled"),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct BaseItemTypeRow {
    pub row: usize,
    pub id: String,
    pub item_class: Option<usize>,
    pub name: String,
    pub drop_level: i32,
}

pub fn decode_base_item_types(t: &Dat64Table) -> Vec<BaseItemTypeRow> {
    (0..t.row_count)
        .map(|r| BaseItemTypeRow {
            row: r,
            id: t.get_str(r, "Id"),
            item_class: t.get_key(r, "ItemClass"),
            name: t.get_str(r, "Name"),
            drop_level: t.get_i32(r, "DropLevel"),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillGemRow {
    pub row: usize,
    pub base_item_type: Option<usize>,
    pub str_req: i32,
    pub dex_req: i32,
    pub int_req: i32,
    pub is_support: bool,
    pub gem_colour: i32,
    pub min_level_req: i32,
    pub tier: i32,
}

pub fn decode_skill_gems(t: &Dat64Table) -> Vec<SkillGemRow> {
    (0..t.row_count)
        .map(|r| SkillGemRow {
            row: r,
            base_item_type: t.get_key(r, "BaseItemType"),
            str_req: t.get_i32(r, "Str"),
            dex_req: t.get_i32(r, "Dex"),
            int_req: t.get_i32(r, "Int"),
            is_support: t.get_is_support(r, "IsSupport"),
            gem_colour: t.get_i32(r, "GemColour"),
            min_level_req: t.get_i32(r, "MinLevelReq"),
            tier: t.get_i32(r, "Tier"),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct GrantedEffectRow {
    pub row: usize,
    pub id: String,
    pub is_support: bool,
    pub hash32: u32,
    pub cast_time: i32,
    pub stat_set: Option<usize>,
}

pub fn decode_granted_effects(t: &Dat64Table) -> Vec<GrantedEffectRow> {
    (0..t.row_count)
        .map(|r| GrantedEffectRow {
            row: r,
            id: t.get_str(r, "Id"),
            is_support: t.get_is_support(r, "IsSupport"),
            hash32: t.get_u32(r, "Hash32"),
            cast_time: t.get_i32(r, "CastTime"),
            stat_set: t.get_key(r, "GrantedEffectStatSets"),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct GrantedEffectPerLevelRow {
    pub row: usize,
    pub granted_effect: Option<usize>,
    pub level: i32,
    pub cost_multiplier: i32,
    pub stored_uses: i32,
    pub cooldown: i32,
    pub vaal_souls: i32,
    pub pvp_damage_multiplier: i32,
    pub attack_speed_multiplier: i32,
    pub attack_time: i32,
    pub additional_attack_time: i32,
    pub spirit_reservation: i32,
    pub cost_amounts: Vec<i32>,
    pub actor_level: f32,
    pub reservation_multiplier: i32,
}

pub fn decode_granted_effects_per_level(t: &Dat64Table) -> Vec<GrantedEffectPerLevelRow> {
    (0..t.row_count)
        .map(|r| GrantedEffectPerLevelRow {
            row: r,
            granted_effect: t.get_key(r, "GrantedEffect"),
            level: t.get_i32(r, "Level"),
            cost_multiplier: t.get_i32(r, "CostMultiplier"),
            stored_uses: t.get_i32(r, "StoredUses"),
            cooldown: t.get_i32(r, "Cooldown"),
            vaal_souls: t.get_i32(r, "VaalSouls"),
            pvp_damage_multiplier: t.get_i32(r, "PvPDamageMultiplier"),
            attack_speed_multiplier: t.get_i32(r, "AttackSpeedMultiplier"),
            attack_time: t.get_i32(r, "AttackTime"),
            additional_attack_time: t.get_i32(r, "AdditionalAttackTime"),
            spirit_reservation: t.get_i32(r, "SpiritReservation"),
            cost_amounts: t.get_i32_list(r, "CostAmounts"),
            actor_level: t.get_f32(r, "ActorLevel"),
            reservation_multiplier: t.get_i32(r, "ReservationMultiplier"),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct UniqueMagesLegacyRow {
    pub row: usize,
    pub name: String,
    pub display_text: String,
    pub stats: Vec<usize>,
    pub stat_values: Vec<i32>,
}

pub fn decode_unique_mages_legacy(t: &Dat64Table) -> Vec<UniqueMagesLegacyRow> {
    (0..t.row_count)
        .map(|r| UniqueMagesLegacyRow {
            row: r,
            name: t.get_str(r, "Name"),
            display_text: t.get_str(r, "DisplayText"),
            stats: t.get_key_list(r, "Stats"),
            stat_values: t.get_i32_list(r, "StatValues"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_schema_drift() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&[0u8; 12]);
        raw.extend_from_slice(&DAT_SENTINEL);
        let ts = TableSchema {
            path: "data/balance/test.datc64".into(),
            row_size: 8,
            drift_note: None,
            columns: vec![],
        };
        let err = Dat64Table::parse("Test", raw, &ts).err().expect("should fail");
        assert!(err.to_string().contains("SCHEMA DRIFT"));
        match err {
            DatError::SchemaDrift {
                expected_row_size: 8,
                actual_row_size: 12,
                drift_bytes: 4,
                ..
            } => {}
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn parses_synthetic_datc64_fields() {
        // 1 row: String(8) @ 0, UInt16(2) @ 8, Bool(1) @ 10 -> row_size = 11
        let mut raw = Vec::new();
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&8u64.to_le_bytes()); // string at data_offset + 8 (past sentinel)
        raw.extend_from_slice(&364u16.to_le_bytes());
        raw.push(1u8);
        raw.extend_from_slice(&DAT_SENTINEL);
        for u in "attributes107".encode_utf16() {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        raw.extend_from_slice(&0u16.to_le_bytes());

        let ts = TableSchema {
            path: "data/balance/passiveskills.datc64".into(),
            row_size: 11,
            drift_note: None,
            columns: vec![
                ColumnSchema { name: "Id".into(), offset: 0, kind: "String".into(), list: false, ref_to: None },
                ColumnSchema { name: "PassiveSkillNodeId".into(), offset: 8, kind: "UInt16".into(), list: false, ref_to: None },
                ColumnSchema { name: "Notable".into(), offset: 10, kind: "Bool".into(), list: false, ref_to: None },
            ],
        };
        let tbl = Dat64Table::parse("PassiveSkills", raw, &ts).expect("parse");
        assert_eq!(tbl.get_str(0, "Id"), "attributes107");
        assert_eq!(tbl.get_u16(0, "PassiveSkillNodeId"), 364);
        assert!(tbl.get_bool(0, "Notable"));
    }
}
