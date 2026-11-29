//! Enemy modifiers (`EnemyModifier` payloads) and per-slot bonus effect scaling.

use pob2_mods::{ListPayload, Mod, ModKind, ModValue, TagKind};

use super::buffs::same_params;
use super::init::sourced;
use super::Env;
use crate::equipment::EquippedSlot;
use crate::stat_keys::with_concat;

// @spec CAP-08#6.1
pub(super) fn apply_enemy_modifiers(env: &mut Env<'_>) {
    let mods = enemy_modifier_mods(env);
    env.enemy.add_list(mods);
}

/// The `EnemyModifier` payloads of an env's actor, each with its own source or the outer one.
// @spec CAP-08#6.1, CAP-07#6.7
pub(crate) fn enemy_modifier_mods(env: &Env<'_>) -> Vec<Mod> {
    env
        .player
        .tabulate(None, &env.q(), &["EnemyModifier"])
        .into_iter()
        .filter_map(|r| match &r.value {
            ModValue::List(ListPayload::Wrapped { inner, .. }) => {
                let mut m = (**inner).clone();
                if m.source_label.is_none() {
                    m.source_label = r.modifier.source_label.clone();
                }
                Some(m)
            }
            _ => None,
        })
        .collect()
}

/// Item slot bonus effect (`EffectOfBonusesFrom<Slot>`, Amulet excluded): numeric BASE / INC
/// mods are grouped by params and re-added scaled; others are re-added scaled one by one.
// @spec CAP-05#6.4, CAP-08#6.1
pub(super) fn slot_bonus_effects(env: &mut Env<'_>) {
    let slots: Vec<&EquippedSlot> = env.item_list.clone();
    for s in slots {
        if s.slot == "Amulet" {
            continue;
        }
        let eff = with_concat(&["EffectOfBonusesFrom", &s.slot], |k| env.sum(ModKind::Inc, &[k])) / 100.0;
        if eff <= 0.0 {
            continue;
        }
        let mut item = s;
        if s.item.name.contains("Kalandra's Touch") {
            let other = match s.slot.as_str() {
                "Ring 2" => Some("Ring 1"),
                "Ring 1" => Some("Ring 2"),
                _ => None,
            };
            match other.and_then(|o| env.item(o)) {
                Some(o) => item = o,
                None => continue,
            }
        }
        // `"Many Sources:" .. colorCodes.SOURCE .. tostring(slotEffectMod * 100)` (`%.14g`).
        let label = format!("Many Sources:^x88FFFF{}% {} Bonus Effect", pob2_mods::template::lua_num_str(eff * 100.0), s.slot);
        let mut grouped: Vec<Mod> = Vec::new();
        for m in &item.item.mods {
            if m.tags.iter().any(|t| t.kind == Some(TagKind::SocketedIn)) {
                continue;
            }
            if matches!(m.kind, ModKind::Base | ModKind::Inc) && m.number().is_some() {
                if let Some(g) = grouped.iter_mut().find(|g| same_params(g, m)) {
                    g.value = ModValue::Number(g.number().unwrap_or(0.0) + m.number().unwrap_or(0.0));
                } else {
                    grouped.push(sourced(m.clone(), &label));
                }
            } else {
                env.player.scaled_insert(&[sourced(m.clone(), &label)], eff, None);
            }
        }
        env.player.scaled_insert(&grouped, eff, None);
    }
}
