//! Config-driven tag evaluators (`DistanceRamp`, `SocketedIn`, `SkillName`, `ItemCondition`) and
//! their string/slot/gem matching helpers.

use std::borrow::Cow;

use crate::lit::Lit;
use crate::model::{ModValue, Tag};

use super::eval::{map_number, negate_check, str_items};
use super::{GemInfo, ItemInfo, QueryConfig};

/// `DistanceRamp` tag: piecewise-linear factor over `ramp = {{dist, factor}, …}` at
/// `cfg.skillDist`; fails without a distance.
// @spec CAP-03#4.2
pub(super) fn tag_distance_ramp(tag: &Tag, cfg: &QueryConfig<'_>, value: &mut Cow<'_, ModValue>) -> Option<()> {
    let dist = cfg.skill_dist?;
    let ramp = match tag.get("ramp") {
        Some(Lit::Table(t)) => &t.seq,
        _ => return Some(()),
    };
    let point = |i: usize| -> Option<(f64, f64)> {
        let p = ramp.get(i)?.as_table()?;
        Some((p.at(1)?.as_f64()?, p.at(2)?.as_f64()?))
    };
    let (Some(first), Some(last)) = (point(0), ramp.len().checked_sub(1).and_then(point)) else { return Some(()) };
    let factor = if dist <= first.0 {
        Some(first.1)
    } else if dist >= last.0 {
        Some(last.1)
    } else {
        (0..ramp.len()).find_map(|i| {
            let (d0, v0) = point(i)?;
            let (d1, v1) = point(i + 1)?;
            (dist <= d1).then(|| v0 + (v1 - v0) * (dist - d0) / (d1 - d0))
        })
    };
    if let Some(k) = factor {
        map_number(value, |v| v * k);
    }
    Some(())
}

/// `calcLib.gemIsType(gem, type)` (without transfigured matching), zero heap allocations.
// @spec CAP-03#4.2
fn gem_is_type(gem: &GemInfo<'_>, ty: &str) -> bool {
    let has = |t: &str| gem.tags.iter().any(|x| x.eq_ignore_ascii_case(t));
    let active = matches!(ty, "active skill" | "grants_active_skill" | "skill");
    let stripped_name = if gem.name.len() >= 5 && gem.name.as_bytes()[..5].eq_ignore_ascii_case(b"vaal ") {
        &gem.name[5..]
    } else {
        gem.name
    };
    ty == "all"
        || (ty == "corrupted" && gem.corrupted)
        || (ty == "elemental" && (has("fire") || has("cold") || has("lightning")))
        || (ty == "aoe" && has("area"))
        || (ty == "trap or mine" && (has("trap") || has("mine")))
        || (active && has("grants_active_skill") && !has("support"))
        || (ty == "non-vaal" && !has("vaal"))
        || ty.eq_ignore_ascii_case(gem.name)
        || ty.eq_ignore_ascii_case(stripped_name)
        || (!active && has(ty))
}

/// `SocketedIn` tag: slot / gem keyword / socket colour / socket count predicates.
// @spec CAP-03#4.2
pub(super) fn tag_socketed_in(tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
    let slot_name = tag.str("slotName");
    let keyword = tag.str("keyword");
    let color = tag.str("socketColor");
    let has_slot_type = tag.get("slotType").is_some();
    if slot_name.is_none() && keyword.is_none() && color.is_none() && !has_slot_type {
        return None;
    }
    let mut checks: [Option<bool>; 3] = [None; 3];
    if has_slot_type {
        checks[0] = Some(true);
    } else if let Some(s) = slot_name {
        checks[0] = Some(Some(s) == cfg.slot_name);
    }
    let sockets = tag.get("sockets");
    let sockets_all = sockets.and_then(Lit::as_str) == Some("all");
    if let Some(k) = keyword {
        checks[1] = Some(cfg.skill_gem.is_some_and(|g| gem_is_type(g, k)));
    } else if color.is_some() && !sockets_all {
        checks[1] = Some(color == cfg.socket_color);
    }
    if let Some(s) = sockets {
        let count = match color {
            Some("R") => cfg.strength_gems,
            Some("G") => cfg.dexterity_gems,
            Some("B") => cfg.intelligence_gems,
            _ => None,
        }
        .unwrap_or(0.0);
        checks[2] = Some(match s {
            Lit::Str(a) if a == "all" => {
                let total = cfg.intelligence_gems.unwrap_or(0.0) + cfg.dexterity_gems.unwrap_or(0.0) + cfg.strength_gems.unwrap_or(0.0);
                total == count && total > 0.0
            }
            Lit::Table(t) if cfg.socket_num.is_some() => t.seq.iter().any(|x| x.as_f64() == cfg.socket_num),
            Lit::Num(n) => count < *n,
            _ => return None,
        });
    }
    let neg = tag.flag("neg");
    if checks.iter().flatten().any(|&v| v == neg) {
        return None;
    }
    Some(())
}

/// ASCII case-insensitive substring test (Lua `lower():find(x, 1, true)`).
// @spec CAP-03#4.2
fn contains_ci(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    n.is_empty() || h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// `SkillName` tag: exact / partial (case-insensitive) or transfigured-aware game-id match.
// @spec CAP-03#4.2
pub(super) fn tag_skill_name(tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
    let summon = tag.flag("summonSkill");
    let matched = if tag.flag("includeTransfigured") {
        let gid = |name: &str| -> Option<&str> { cfg.gem_game_ids?.get(&name.to_ascii_lowercase()).map(String::as_str) };
        let own = if summon { cfg.summon_skill_name } else { cfg.skill_name };
        let match_id = own.and_then(gid).unwrap_or("");
        if tag.get("skillNameList").is_some() {
            str_items(tag, "skillNameList").any(|n| gid(n) == Some(match_id))
        } else {
            tag.str("skillName").is_some_and(|n| gid(n) == Some(match_id))
        }
    } else {
        let name = if summon { cfg.summon_skill_name } else { cfg.skill_name }.unwrap_or("");
        let partial = tag.flag("partialMatch");
        let hit = |x: &str| (partial && contains_ci(name, x)) || x.eq_ignore_ascii_case(name);
        if tag.get("skillNameList").is_some() {
            str_items(tag, "skillNameList").any(hit)
        } else {
            tag.str("skillName").is_some_and(hit)
        }
    };
    negate_check(tag, matched)
}

/// PoB `itemSlot:lower():gsub("(%l)(%w*)", upperFirst)` + trim: title-case each word.
// @spec CAP-03#4.2
fn title_slot(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut prev_alnum = false;
    for c in lower.chars() {
        if !prev_alnum && c.is_ascii_lowercase() {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
        prev_alnum = c.is_ascii_alphanumeric();
    }
    out.trim().to_string()
}

/// `Item:FindModifierSubstring(substring)`: an active line contains `substring` but not
/// `substring .. " modifier"`; `explicit ` restricts the search to explicit lines.
/// PoB's tag-special tables (`data.itemTagSpecial*`) are applied by CAP-05 item setup.
// @spec CAP-03#4.2
fn find_modifier_substring(item: &ItemInfo<'_>, substring: &str) -> bool {
    let explicit = substring.contains("explicit ");
    let sub_owned;
    let sub: &str = if !explicit {
        substring
    } else if let Some(rest) = substring.strip_prefix("explicit ") {
        if rest.contains("explicit ") {
            sub_owned = substring.replace("explicit ", "");
            &sub_owned
        } else {
            rest
        }
    } else {
        sub_owned = substring.replace("explicit ", "");
        &sub_owned
    };
    const SUFFIX: &str = " modifier";
    let mut stack = [0u8; 128];
    let n = sub.len() + SUFFIX.len();
    let with_mod_owned;
    let with_mod: &str = if n <= stack.len() {
        stack[..sub.len()].copy_from_slice(sub.as_bytes());
        stack[sub.len()..n].copy_from_slice(SUFFIX.as_bytes());
        match std::str::from_utf8(&stack[..n]) {
            Ok(s) => s,
            Err(_) => {
                with_mod_owned = format!("{sub}{SUFFIX}");
                &with_mod_owned
            }
        }
    } else {
        with_mod_owned = format!("{sub}{SUFFIX}");
        &with_mod_owned
    };
    let check = |l: &&str| contains_ci(l, sub) && !contains_ci(l, with_mod);
    item.explicit_lines.iter().any(check) || (!explicit && item.other_lines.iter().any(check))
}

/// `ItemCondition` tag: rarity / corruption / modifier-substring predicates on equipped items.
// @spec CAP-03#4.2
pub(super) fn tag_item_condition(tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
    let slot = title_slot(tag.str("itemSlot").unwrap_or(""));
    let all_slots = tag.flag("allSlots");
    let kalandra = |i: &ItemInfo<'_>| i.name.contains("Kalandra's Touch");
    let mut items: Vec<(String, &ItemInfo<'_>)> = Vec::new();
    if all_slots {
        for it in cfg.actors.items.unwrap_or(&[]) {
            items.push((it.slot.to_string(), it));
        }
    } else if let Some(list) = cfg.actors.items {
        let find = |s: &str| list.iter().find(|i| i.slot == s);
        if tag.flag("bothSlots") {
            let (n1, n2) = (format!("{slot} 1"), format!("{slot} 2"));
            let (mut s1, mut s2) = (find(&n1), find(&n2));
            if s1.is_some_and(kalandra) {
                s1 = s2;
            }
            if s2.is_some_and(kalandra) {
                s2 = s1;
            }
            if let (Some(a), Some(b)) = (s1, s2) {
                items.push((n1, a));
                items.push((n2, b));
            }
        } else {
            let mut item = find(&slot).or(cfg.item);
            if item.is_some_and(kalandra) {
                let swapped = match slot.as_bytes().last() {
                    Some(b'1') => format!("{}2", &slot[..slot.len() - 1]),
                    Some(b'2') => format!("{}1", &slot[..slot.len() - 1]),
                    _ => slot.clone(),
                };
                item = find(&swapped);
            }
            if let Some(it) = item.or(cfg.item) {
                items.push((slot.clone(), it));
            }
        }
    }
    let neg = tag.flag("neg");
    let mut matches: Vec<bool> = Vec::new();
    if let Some(search) = tag.str("searchCond") {
        let search = search.to_ascii_lowercase();
        let exclude_self = tag.flag("excludeSelf");
        for (s, it) in &items {
            if ((!all_slots || it.item_type != "Jewel") && *s != slot) || !exclude_self {
                matches.push(find_modifier_substring(it, &search));
            }
        }
    }
    if let Some(r) = tag.str("rarityCond") {
        matches.extend(items.iter().map(|(_, it)| it.rarity == r));
    }
    if tag.flag("corruptedCond") {
        matches.extend(items.iter().map(|(_, it)| it.corrupted));
    }
    let ok = !matches.contains(&neg);
    if !ok || (items.is_empty() && !neg) {
        return None;
    }
    Some(())
}
