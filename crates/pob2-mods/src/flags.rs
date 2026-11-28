//! Damage-mode (`ModFlag`) and skill-keyword (`KeywordFlag`) bitsets, bit-for-bit equal to PoB2
//! `Data/Global.lua` so parsed mods and cached mods compare as plain integers.

use std::ops::{BitAnd, BitOr, BitOrAssign};

/// PoB2 `ModFlag` bitset. A mod applies when `query ⊇ mod` (CAP-03 §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ModFlags(pub u64);

/// PoB2 `KeywordFlag` bitset. Default semantics match **any** bit; `MATCH_ALL` requires all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct KeywordFlags(pub u64);

impl ModFlags {
    pub const NONE: ModFlags = ModFlags(0);
    // Damage modes
    pub const ATTACK: ModFlags = ModFlags(0x0000_0000_0000_0001);
    pub const SPELL: ModFlags = ModFlags(0x0000_0000_0000_0002);
    pub const HIT: ModFlags = ModFlags(0x0000_0000_0000_0004);
    pub const DOT: ModFlags = ModFlags(0x0000_0000_0000_0008);
    pub const CAST: ModFlags = ModFlags(0x0000_0000_0000_0010);
    pub const THORNS: ModFlags = ModFlags(0x0000_0000_0000_0020);
    // Damage sources
    pub const MELEE: ModFlags = ModFlags(0x0000_0000_0000_0100);
    pub const AREA: ModFlags = ModFlags(0x0000_0000_0000_0200);
    pub const PROJECTILE: ModFlags = ModFlags(0x0000_0000_0000_0400);
    pub const SOURCE_MASK: ModFlags = ModFlags(0x0000_0000_0000_0600);
    pub const AILMENT: ModFlags = ModFlags(0x0000_0000_0000_0800);
    pub const MELEE_HIT: ModFlags = ModFlags(0x0000_0000_0000_1000);
    pub const WEAPON: ModFlags = ModFlags(0x0000_0000_0000_2000);
    // Weapon types
    pub const AXE: ModFlags = ModFlags(0x0000_0000_0001_0000);
    pub const BOW: ModFlags = ModFlags(0x0000_0000_0002_0000);
    pub const CLAW: ModFlags = ModFlags(0x0000_0000_0004_0000);
    pub const DAGGER: ModFlags = ModFlags(0x0000_0000_0008_0000);
    pub const MACE: ModFlags = ModFlags(0x0000_0000_0010_0000);
    pub const STAFF: ModFlags = ModFlags(0x0000_0000_0020_0000);
    pub const SWORD: ModFlags = ModFlags(0x0000_0000_0040_0000);
    pub const WAND: ModFlags = ModFlags(0x0000_0000_0080_0000);
    pub const UNARMED: ModFlags = ModFlags(0x0000_0000_0100_0000);
    pub const FISHING: ModFlags = ModFlags(0x0000_0000_0200_0000);
    pub const CROSSBOW: ModFlags = ModFlags(0x0000_0000_0400_0000);
    pub const FLAIL: ModFlags = ModFlags(0x0000_0000_0800_0000);
    pub const SPEAR: ModFlags = ModFlags(0x0000_0000_1000_0000);
    pub const WARSTAFF: ModFlags = ModFlags(0x0000_0000_2000_0000);
    pub const TALISMAN: ModFlags = ModFlags(0x0000_0000_4000_0000);
    // Weapon classes
    pub const WEAPON_MELEE: ModFlags = ModFlags(0x0000_0001_0000_0000);
    pub const WEAPON_RANGED: ModFlags = ModFlags(0x0000_0002_0000_0000);
    pub const WEAPON_1H: ModFlags = ModFlags(0x0000_0004_0000_0000);
    pub const WEAPON_2H: ModFlags = ModFlags(0x0000_0008_0000_0000);
    pub const WEAPON_MASK: ModFlags = ModFlags(0x0000_000F_5FFF_0000);

    /// `true` when every bit of `required` is set in `self` (`band(flags, mod.flags) == mod.flags`).
    // @spec CAP-03#4.1, CAP-03#5
    pub fn contains(self, required: ModFlags) -> bool {
        self.0 & required.0 == required.0
    }

    /// `true` when any bit is shared (PoB `ModFlagOr` tag).
    // @spec CAP-03#4.2
    pub fn intersects(self, other: ModFlags) -> bool {
        self.0 & other.0 != 0
    }
}

impl KeywordFlags {
    pub const NONE: KeywordFlags = KeywordFlags(0);
    pub const AURA: KeywordFlags = KeywordFlags(0x0000_0001);
    pub const CURSE: KeywordFlags = KeywordFlags(0x0000_0002);
    pub const WARCRY: KeywordFlags = KeywordFlags(0x0000_0004);
    pub const MOVEMENT: KeywordFlags = KeywordFlags(0x0000_0008);
    pub const PHYSICAL: KeywordFlags = KeywordFlags(0x0000_0010);
    pub const FIRE: KeywordFlags = KeywordFlags(0x0000_0020);
    pub const COLD: KeywordFlags = KeywordFlags(0x0000_0040);
    pub const LIGHTNING: KeywordFlags = KeywordFlags(0x0000_0080);
    pub const CHAOS: KeywordFlags = KeywordFlags(0x0000_0100);
    pub const VAAL: KeywordFlags = KeywordFlags(0x0000_0200);
    pub const BOW: KeywordFlags = KeywordFlags(0x0000_0400);
    pub const ARROW: KeywordFlags = KeywordFlags(0x0000_0800);
    pub const TRAP: KeywordFlags = KeywordFlags(0x0000_1000);
    pub const MINE: KeywordFlags = KeywordFlags(0x0000_2000);
    pub const TOTEM: KeywordFlags = KeywordFlags(0x0000_4000);
    pub const MINION: KeywordFlags = KeywordFlags(0x0000_8000);
    pub const ATTACK: KeywordFlags = KeywordFlags(0x0001_0000);
    pub const SPELL: KeywordFlags = KeywordFlags(0x0002_0000);
    pub const HIT: KeywordFlags = KeywordFlags(0x0004_0000);
    pub const AILMENT: KeywordFlags = KeywordFlags(0x0008_0000);
    pub const BRAND: KeywordFlags = KeywordFlags(0x0010_0000);
    pub const POISON: KeywordFlags = KeywordFlags(0x0020_0000);
    pub const BLEED: KeywordFlags = KeywordFlags(0x0040_0000);
    pub const IGNITE: KeywordFlags = KeywordFlags(0x0080_0000);
    pub const PHYSICAL_DOT: KeywordFlags = KeywordFlags(0x0100_0000);
    pub const LIGHTNING_DOT: KeywordFlags = KeywordFlags(0x0200_0000);
    pub const COLD_DOT: KeywordFlags = KeywordFlags(0x0400_0000);
    pub const FIRE_DOT: KeywordFlags = KeywordFlags(0x0800_0000);
    pub const CHAOS_DOT: KeywordFlags = KeywordFlags(0x1000_0000);
    pub const MATCH_ALL: KeywordFlags = KeywordFlags(0x4000_0000);

    /// PoB2 `MatchKeywordFlags(query, mod)`: with `MatchAll` every mod bit must be present,
    /// otherwise a mod with no bits always matches and one with bits needs any shared bit.
    // @spec CAP-03#4.1, CAP-03#5
    pub fn matches(query: KeywordFlags, module: KeywordFlags) -> bool {
        let mask = !Self::MATCH_ALL.0;
        let mod_masked = module.0 & mask;
        let query_masked = query.0 & mask;
        if module.0 & Self::MATCH_ALL.0 != 0 {
            query_masked & mod_masked == mod_masked
        } else {
            mod_masked == 0 || query_masked & mod_masked != 0
        }
    }

    /// `true` when every bit of `required` is set (PoB `KeywordFlagAnd` tag).
    // @spec CAP-03#4.2
    pub fn contains(self, required: KeywordFlags) -> bool {
        self.0 & required.0 == required.0
    }
}

macro_rules! bitops {
    ($t:ty) => {
        impl BitOr for $t {
            type Output = $t;
            // @spec CAP-03#4.1
            fn bitor(self, o: $t) -> $t {
                Self(self.0 | o.0)
            }
        }
        impl BitOrAssign for $t {
            // @spec CAP-03#4.1
            fn bitor_assign(&mut self, o: $t) {
                self.0 |= o.0;
            }
        }
        impl BitAnd for $t {
            type Output = $t;
            // @spec CAP-03#4.1
            fn bitand(self, o: $t) -> $t {
                Self(self.0 & o.0)
            }
        }
    };
}
bitops!(ModFlags);
bitops!(KeywordFlags);

/// PoB2 `OR64` on 53-bit doubles: the parser combines flags stored as Lua numbers.
// @spec CAP-03#4.1, CAP-03#6.2
pub fn or64(a: f64, b: f64) -> f64 {
    ((a as u64) | (b as u64)) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-03#4.1, CAP-03#5
    #[test]
    fn keyword_matching_follows_match_all_semantics() {
        let q = KeywordFlags::FIRE | KeywordFlags::SPELL;
        assert!(KeywordFlags::matches(q, KeywordFlags::NONE));
        assert!(KeywordFlags::matches(q, KeywordFlags::FIRE | KeywordFlags::ATTACK));
        assert!(!KeywordFlags::matches(q, KeywordFlags::COLD));
        let all = KeywordFlags::FIRE | KeywordFlags::ATTACK | KeywordFlags::MATCH_ALL;
        assert!(!KeywordFlags::matches(q, all));
        assert!(KeywordFlags::matches(q | KeywordFlags::ATTACK, all));
        assert!(q.contains(KeywordFlags::FIRE) && !q.contains(KeywordFlags::COLD));
        assert_eq!((q & KeywordFlags::FIRE), KeywordFlags::FIRE);
    }

    // @spec CAP-03#4.1, CAP-03#4.2, CAP-03#6.2
    #[test]
    fn mod_flags_superset_rule_and_or64() {
        let q = ModFlags::ATTACK | ModFlags::HIT | ModFlags::MELEE;
        assert!(q.contains(ModFlags::ATTACK | ModFlags::MELEE));
        assert!(!q.contains(ModFlags::SPELL));
        assert!(q.intersects(ModFlags::SPELL | ModFlags::HIT));
        let mut f = ModFlags::NONE;
        f |= ModFlags::WEAPON_2H;
        assert_eq!(f.0, 0x0000_0008_0000_0000);
        assert_eq!(or64(65536.0, 1.0), 65537.0);
        assert_eq!(or64(ModFlags::WEAPON_2H.0 as f64, 2.0), (0x0000_0008_0000_0002u64) as f64);
    }
}
