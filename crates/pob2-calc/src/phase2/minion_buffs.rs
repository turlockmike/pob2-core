//! Which skills can curse or debuff, and the minions each skill brings.

use super::*;

/// `true` when `m` carries a `GlobalEffect` tag with `effectType == "Curse"`.
fn mod_may_curse(m: &Mod) -> bool {
    m.tags.iter().any(|t| t.kind == Some(TagKind::GlobalEffect) && t.str("effectType") == Some("Curse"))
}

/// `true` when a stat-map entry can emit a `Curse` global effect.
fn entry_may_curse(e: &StatMapEntry) -> bool {
    e.items.iter().any(|it| match it {
        StatMapItem::Mod(m) => mod_may_curse(m),
        StatMapItem::Group(g) => entry_may_curse(g),
    })
}

/// Sound superset test: `true` when `eff` could emit a `Curse` global effect (`minionCurses`).
pub(super) fn effect_may_curse(cat: &SkillCatalog, eff: &GrantedEffect) -> bool {
    if cat.skill_types.has(&eff.skill_types, "Curse") {
        return true;
    }
    let global = |s: &String| cat.global_stat_map.get(s).is_some_and(entry_may_curse);
    eff.quality_stats.iter().chain(&eff.alt_quality_stats).map(|(s, _)| s).any(global)
        || eff.stat_sets.iter().any(|set| {
            set.base_mods.iter().any(mod_may_curse)
                || set.stat_map.values().any(entry_may_curse)
                || set.stats.iter().chain(set.constant_stats.iter().map(|(s, _)| s)).any(global)
        })
}

/// `true` when `m` carries a `GlobalEffect` tag with `effectType == "Debuff"`.
fn mod_may_debuff(m: &Mod) -> bool {
    m.tags.iter().any(|t| t.kind == Some(TagKind::GlobalEffect) && t.str("effectType") == Some("Debuff"))
}

/// `true` when a stat-map entry can emit a `Debuff` global effect.
fn entry_may_debuff(e: &StatMapEntry) -> bool {
    e.items.iter().any(|it| match it {
        StatMapItem::Mod(m) => mod_may_debuff(m),
        StatMapItem::Group(g) => entry_may_debuff(g),
    })
}

/// Sound superset test: `true` when `eff` could emit a `Debuff` global effect (e.g. Oil Grenade).
pub(super) fn effect_may_debuff(cat: &SkillCatalog, eff: &GrantedEffect) -> bool {
    let global = |s: &String| cat.global_stat_map.get(s).is_some_and(entry_may_debuff);
    eff.quality_stats.iter().chain(&eff.alt_quality_stats).map(|(s, _)| s).any(global)
        || eff.stat_sets.iter().any(|set| {
            set.base_mods.iter().any(mod_may_debuff)
                || set.stat_map.values().any(entry_may_debuff)
                || set.stats.iter().chain(set.constant_stats.iter().map(|(s, _)| s)).any(global)
        })
}

/// The minion skills and buff lists of every summoning skill of the pass-1 skill set, in skill
/// order (`Build minion skills` at the start of `calcs.perform`, then the GlobalEffect split of
/// `buildActiveSkillModList`), for the `minionCurses` (and in 1.0, minion `Debuff`s such as
/// Vaal Guard's Oil Grenade Exposure) of the buff section. Skill-build diagnostics are left to
/// the main minion's pass-2 build.
pub(super) fn minion_skill_buffs<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, opts: &SkillOptions, env: &Env<'_>, set: &SkillSet<'_>, setups: &[MinionSetup]) -> Vec<MinionSkillBuffs<'a>> {
    if !env.mode_effective || setups.is_empty() {
        return Vec::new();
    }
    // `minion_curses` inspects `Curse` GlobalEffects; in PoE2 1.0, `collect_effects` also
    // collects enabled minion `Debuff` GlobalEffects (e.g. Oil Grenade Elemental Exposure).
    let extra_may_inject = !env.player.mods("ExtraSkillMod").is_empty() || !env.player.mods("ExtraSkillStat").is_empty();
    let mut out = Vec::new();
    let mut next = setups.iter();
    let mut pending = next.next();
    for s in &set.skills {
        let Some(setup) = pending.filter(|st| st.group == s.group && st.skill_id == s.effect.id && s.minion.is_some()) else { continue };
        pending = next.next();
        let may_curse = setup.actor.skill_list.iter().filter_map(|id| cx.catalog.effect(id)).any(|e| effect_may_curse(cx.catalog, e));
        let may_debuff = env.rules.is_1_0() && !setup.disabled && setup.actor.skill_list.iter().filter_map(|id| cx.catalog.effect(id)).any(|e| effect_may_debuff(cx.catalog, e));
        if !extra_may_inject && !may_curse && !may_debuff {
            continue;
        }
        let mut skills = create_minion_skills_for(cx, doc, opts, env, s, setup, &mut Vec::new());
        let mut buffs: Vec<Vec<SkillBuff>> = skills.iter_mut().map(split_global_effects).collect();
        if setup.disabled {
            for bl in &mut buffs {
                bl.retain(|b| b.kind != "Debuff");
            }
        }
        out.push(MinionSkillBuffs { skills, buffs });
    }
    out
}

/// [`MinionSetup`]s of every minion-summoning skill of the pass-1 skill set (skill order) and the
/// index of the main skill's (`env.minion = mainSkill.minion`). Unknown templates
/// (`minion.unknown_minion` / `minion.unknown_spectre`) and every actor diagnostic
/// (`minion.level_table_exhausted`, `minion.inheritance_unmodelled`) go to `diagnostics`.
pub fn minion_setups(pack: &Pack, game: &GameData, cat: &SkillCatalog, env: &Env<'_>, set: &SkillSet<'_>, diagnostics: &mut Vec<Diagnostic>) -> (Vec<MinionSetup>, Option<usize>) {
    let (setups, index) = minion_setups_indexed(pack, game, cat, None, env, set, diagnostics);
    let main = set.main_skill.and_then(|m| index.iter().position(|&i| i == m));
    (setups, main)
}

/// [`minion_setups`] with the skill-list index of each setup's summoning skill.
pub(super) fn minion_setups_indexed(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: Option<&BuildDoc>, env: &Env<'_>, set: &SkillSet<'_>, diagnostics: &mut Vec<Diagnostic>) -> (Vec<MinionSetup>, Vec<usize>) {
    let mut setups = Vec::new();
    let mut index = Vec::new();
    for (i, s) in set.skills.iter().enumerate() {
        if env.rules.is_1_0() && crate::squire::is_squire_skill_id(&s.effect.id) {
            let setup = crate::squire::build_squire_setup(game, cat, doc, env, set, s, diagnostics);
            index.push(i);
            setups.push(setup);
            continue;
        }
        match build_minion_setup(pack, game, cat, env, s) {
            Some(Ok(mut setup)) => {
                if env.rules.is_1_0() && s.effect.id == "DemonMagusPlayer" {
                    // PoE2 1.0 Summon Demon Magus casts active Spell skills socketed in the same
                    // group and gains +15% more Damage per socketed skill.
                    let mut socketed: Vec<(&str, u32)> = Vec::new();
                    for o in &set.skills {
                        if o.group == s.group
                            && o.effect.id != s.effect.id
                            && o.disabled.is_none()
                            && o.has_type(cat, "Spell")
                            && !socketed.iter().any(|(id, _)| *id == o.effect.id.as_str())
                        {
                            socketed.push((o.effect.id.as_str(), o.level.max(1)));
                        }
                    }
                    if !socketed.is_empty() {
                        let first_socketed_idx = setup.actor.skill_list.len() + 1;
                        for &(id, lvl) in &socketed {
                            if !setup.actor.skill_list.iter().any(|existing| existing == id) {
                                setup.actor.skill_list.push(id.to_string());
                            }
                            setup.socketed_skill_levels.insert(id.to_string(), lvl);
                        }
                        let per_skill = s
                            .effect
                            .stat_sets
                            .first()
                            .and_then(|ss| {
                                ss.constant_stats
                                    .iter()
                                    .find(|(k, _)| k == "damage_+%_final_per_skill_socketed_into_minion_gem")
                                    .map(|(_, v)| *v)
                            })
                            .unwrap_or(15.0);
                        setup.extra_skill_mods.push(crate::perform::sourced(
                            Mod::num("Damage", ModKind::More, per_skill * socketed.len() as f64),
                            "Skill:DemonMagusPlayer",
                        ));
                        // When multiple spells are socketed into Demon Magus without an explicit
                        // skillMinionSkill selection, prefer the first low/no-cooldown damaging
                        // spell over long-cooldown utility debuffs (e.g. Frost Bomb 5s CD).
                        let default_idx = socketed
                            .iter()
                            .enumerate()
                            .find(|(_, &(id, lvl))| {
                                cat.effect(id).is_some_and(|e| {
                                    let cd = e.level(lvl).and_then(|r| r.get("cooldown")).unwrap_or(0.0);
                                    let is_curse = cat.skill_types.id("AppliesCurse").is_some_and(|tid| e.skill_types.contains(&tid));
                                    cd <= 1.0 && !is_curse
                                })
                            })
                            .map(|(off, _)| first_socketed_idx + off)
                            .unwrap_or(first_socketed_idx);
                        let main_idx = s.minion_skill_index.map(|idx| idx as usize).unwrap_or(default_idx).clamp(1, setup.actor.skill_list.len());
                        setup.actor.main_skill_index = main_idx;
                        setup.main_skill = setup.actor.skill_list.get(main_idx - 1).and_then(|id| cat.effect(id)).map(|e| crate::minions::minion_skill_facts(cat, e));
                    }
                }
                diagnostics.extend(setup.actor.diagnostics.iter().cloned());
                index.push(i);
                setups.push(setup);
            }
            Some(Err(d)) => diagnostics.push(d),
            None => {}
        }
    }
    (setups, index)
}
