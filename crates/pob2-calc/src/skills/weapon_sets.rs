//! Weapon-set bindings (`set1`/`set2`) and weapon mod flag resolution.

use pob2_model::BuildDoc;
use pob2_mods::ModFlags;

use crate::constants::GameData;
use crate::gem::SkillCatalog;
use crate::phase1::doc_weapon_set;

/// Weapon-set binding of a socket group (`set1` / `set2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeaponSetBinding {
    Both,
    Set1,
    Set2,
}

impl WeaponSetBinding {
    /// From the group flags (`set1 ~= false and set2 ~= false` = both).
    // @spec CAP-06#6.1, CAP-06#4.2
    pub fn from_flags(set1: bool, set2: bool) -> WeaponSetBinding {
        match (set1, set2) {
            (true, true) | (false, false) => WeaponSetBinding::Both,
            (false, true) => WeaponSetBinding::Set2,
            (true, false) => WeaponSetBinding::Set1,
        }
    }

    /// `GetSocketGroupWeaponSet`: the set a group evaluates in (`both` → the item set's).
    // @spec CAP-06#6.1
    pub fn using_set(self, item_set_second: bool) -> u8 {
        match self {
            WeaponSetBinding::Both => {
                if item_set_second {
                    2
                } else {
                    1
                }
            }
            WeaponSetBinding::Set1 => 1,
            WeaponSetBinding::Set2 => 2,
        }
    }
}

/// `itemsTab.slots[slot].weaponSet`: 1 for `Weapon 1|2`, 2 for their ` Swap` slots.
// @spec CAP-06#6.1, CAP-05#6.1
pub fn slot_weapon_set(slot: &str) -> Option<u8> {
    if !slot.starts_with("Weapon") {
        return None;
    }
    Some(if slot.ends_with(" Swap") { 2 } else { 1 })
}

/// `env.weaponSet = override.weaponSet or GetSocketGroupWeaponSet(mainSocketGroup)`: the set
/// the main socket group is bound to (a group bound to both sets, or a generated group past
/// the BuildDoc's list, evaluates in the item set's own weapon set).
// @spec CAP-06#6.1, CAP-05#6.1
pub fn main_group_weapon_set(doc: &BuildDoc, main_socket_group: Option<u32>) -> u8 {
    let groups = doc.groups();
    let idx = main_socket_group.unwrap_or(doc.selection.main_socket_group).max(1) as usize;
    match groups.get(idx - 1).map(|g| WeaponSetBinding::from_flags(g.set1, g.set2)) {
        Some(WeaponSetBinding::Set1) => 1,
        Some(WeaponSetBinding::Set2) => 2,
        _ => doc_weapon_set(doc),
    }
}

/// `getWeaponFlags`: weapon mod flags (or `None` with the type info when the skill's weapon
/// types exclude the weapon).
// @spec CAP-06#4.3, CAP-05#6.1
pub(super) fn weapon_flags(cat: &SkillCatalog, game: &GameData, wtype: Option<&str>, tables: &[&Vec<String>]) -> (Option<ModFlags>, bool) {
    let Some(t) = wtype else { return (None, false) };
    let Some(info) = game.weapon_types.get(t) else { return (None, false) };
    for types in tables {
        if !types.iter().any(|x| x == t) {
            return (None, true);
        }
    }
    let mut flags = ModFlags(cat.mod_flag_bits.get(&info.flag).copied().unwrap_or(0));
    if t != "None" {
        flags = flags | ModFlags::WEAPON | if info.one_hand { ModFlags::WEAPON_1H } else { ModFlags::WEAPON_2H } | if info.melee { ModFlags::WEAPON_MELEE } else { ModFlags::WEAPON_RANGED };
    }
    (Some(flags), true)
}
