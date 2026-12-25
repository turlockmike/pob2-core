//! Native stat map (CAP-06 §6.5): PoE2 0.5.5 gem stats PoB2 has no `statMap` entry for, so
//! [`crate::gem::translate_stats`] would otherwise drop them into `skill.unmapped_stat` and the
//! gem would do nothing. Every entry quotes the 0.5.5 gem text it implements and states the
//! assumption it makes where the game effect depends on runtime state the calculator does not
//! simulate (stacks, charge, direction).
//!
//! PoB2's own `statMap` always wins: this table is only consulted for stats without one.
//! Supports whose effect needs several stats at once (extra instances × per-instance modifier)
//! map to intermediate `NativePart:` values that [`combine_native`] folds once per stat set.
//! Registered in `docs/divergences.json` as `beyond_pob.native_support_stat_map`,
//! `beyond_pob.distance_more_damage`, `beyond_pob.sibling_skill_stats` and
//! `beyond_pob.multi_instance_supports`.

use pob2_mods::{KeywordFlags, ListPayload, Lit, LitTable, Mod, ModFlags, ModKind, ModValue, Tag, TagKind};

/// Cadence's maximum Measured Speed stacks at 0.5.5 (`support_measured_speed_max_stacks`).
pub const CADENCE_MAX_STACKS: f64 = 6.0;
/// Volt's maximum Static Charge at 0.5.5 (`support_static_charge_maximum_charge`).
pub const VOLT_MAX_CHARGE: f64 = 30.0;
/// Malady flag: base Bleed chance applies to Poison instead.
pub const MALADY_BLEED_TO_POISON: &str = "BaseBleedChanceIsPoisonChance";
/// Malady flag: base Poison chance applies to Bleeding instead.
pub const MALADY_POISON_TO_BLEED: &str = "BasePoisonChanceIsBleedChance";
/// Tectonic Slams: guaranteed additional Aftershocks per Slam.
pub const AFTERSHOCK_COUNT: &str = "AdditionalAftershockCount";
/// Tectonic Slams: MORE modifier on Aftershock hits only.
pub const AFTERSHOCK_DAMAGE: &str = "AftershockDamage";
/// Profanity II's corpse cap at 0.5.5 ("up to 10 Corpses").
pub const PROFANITY_MAX_CORPSES: f64 = 10.0;
/// Prefix of the intermediate BASE values [`combine_native`] folds into the final mods.
pub const PART_PREFIX: &str = "NativePart:";

/// One native entry: the stat id, the 0.5.5 gem(s) carrying it, and its mapping.
pub struct NativeStat {
    /// The gem stat id.
    pub stat: &'static str,
    /// The 0.5.5 gems (display names) carrying the stat.
    pub gems: &'static [&'static str],
    /// The stat value → mods mapping.
    pub map: fn(f64) -> Vec<Mod>,
}

fn damage_more(v: f64) -> Vec<Mod> {
    vec![Mod::num("Damage", ModKind::More, v)]
}

/// A stat the calculator recognises but deliberately does not model (cosmetic timing, totem
/// life, area penalties on secondary instances): kept out of `unmapped_stat`.
pub(crate) fn acknowledged(_: f64) -> Vec<Mod> {
    Vec::new()
}

/// An intermediate value for [`combine_native`].
fn part(name: &str, v: f64) -> Vec<Mod> {
    vec![Mod::num(&format!("{PART_PREFIX}{name}"), ModKind::Base, v)]
}

/// A `skill(key, nil)` stat-map entry: the LIST `SkillData` mod `{key, value}` PoB2's `statMap`
/// builds (collected by `skills.rs` into `skillData`).
pub fn skill_data(key: &str, value: f64) -> Mod {
    let mut t = LitTable::new();
    t.set("key", Lit::Str(key.to_string()));
    t.set("value", Lit::Num(value));
    Mod::new("SkillData", ModKind::List, ModValue::List(ListPayload::Custom(t)))
}

/// A PoB2 `mod("MinionModifier", "LIST", { mod = inner })`.
pub fn minion_modifier(inner: Mod) -> Mod {
    wrap_list("MinionModifier", inner)
}

/// A PoB2 `mod(name, "LIST", { mod = inner })` (`MinionModifier`, `EnemyModifier`).
pub fn wrap_list(name: &str, inner: Mod) -> Mod {
    Mod::new(name, ModKind::List, ModValue::List(ListPayload::Wrapped { inner: Box::new(inner), fields: std::collections::BTreeMap::new() }))
}

/// The native stat table, in gem order.
pub const NATIVE_STATS: &[NativeStat] = &[
    // Shield Charge / Rake 0.5.5: "Deals up to 100% more damage based on distance travelled."
    // Assumes the full charge distance.
    NativeStat { stat: "base_additional_damage_from_distance_+%_final", gems: &["Shield Charge", "Rake"], map: damage_more },
    // Mark for Death II 0.5.5: "Enemies affected by Supported Marks will have their Armour Broken
    // by Physical Damage they take." Same mapping as Mark for Death I (sibling bug: II was blank).
    NativeStat {
        stat: "marked_target_%_physical_damage_taken_as_armour_break",
        gems: &["Mark for Death II"],
        map: |_| vec![Mod::flag("Condition:CanArmourBreak").tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff").with("effectName", "ArmourBreak"))],
    },
    // Uruk's Smelting 0.5.5: "Supported Skills Break 70% more Armour."
    NativeStat {
        stat: "support_increased_armour_break_armour_break_amount_+%_final",
        gems: &["Uruk's Smelting"],
        map: |v| vec![Mod::num("ArmourBreakPerHit", ModKind::More, v)],
    },
    // Ratha's Assault 0.5.5: "Supported Skills load 3 additional bolts."
    NativeStat {
        stat: "support_double_barrel_number_of_crossbow_bolts_+",
        gems: &["Ratha's Assault"],
        map: |v| vec![Mod::num("CrossbowBoltCount", ModKind::Base, v)],
    },
    // Combo Finisher I/II 0.5.5: "Supported Skills deal 25%/40% more damage, but require Combo
    // stacks to use." Modelled on the finishing hit (the only hit the skill makes).
    NativeStat { stat: "support_combo_finisher_damage_+%_final", gems: &["Combo Finisher I", "Combo Finisher II"], map: damage_more },
    // Profanity I 0.5.5: "Supported Skills deal 30% more Chaos damage if a Corpse was Consumed
    // on use." Gated on the "Consumed a corpse Recently" configuration.
    NativeStat {
        stat: "support_chaos_damage_+%_final_if_corpse_consumed_on_use",
        gems: &["Profanity I"],
        map: |v| vec![Mod::num("ChaosDamage", ModKind::More, v).tag(Tag::new(TagKind::Condition).with("var", "ConsumedCorpseRecently"))],
    },
    // Profanity II 0.5.5: "Supported Skills deal 5% more Chaos damage per Corpse Consumed on use,
    // up to 10 Corpses." Scales with the "# of corpses consumed Recently" configuration.
    NativeStat {
        stat: "support_chaos_damage_+%_final_per_corpse_consumed_on_use",
        gems: &["Profanity II"],
        map: |v| vec![Mod::num("ChaosDamage", ModKind::More, v).tag(Tag::new(TagKind::Multiplier).with("var", "CorpseConsumedRecently").with("limit", PROFANITY_MAX_CORPSES))],
    },
    // Cadence 0.5.5: "Supported Attacks gain 8% more Attack speed per stack of Measured Speed,
    // up to 6." Assumes maximum stacks during sustained use.
    NativeStat {
        stat: "support_measured_speed_attack_speed_+%_final_per_stack",
        gems: &["Cadence"],
        map: |v| vec![Mod::num("Speed", ModKind::More, v * CADENCE_MAX_STACKS).with_flags(ModFlags::ATTACK)],
    },
    // Volt 0.5.5: "Supported Skills gain 10% of damage as Lightning per 10 Static Charge,
    // up to 30 Static Charge." Assumes full charge.
    NativeStat {
        stat: "support_static_charge_%_damage_gained_as_lightning_per_10_charge",
        gems: &["Volt"],
        map: |v| vec![Mod::num("DamageGainAsLightning", ModKind::Base, v * VOLT_MAX_CHARGE / 10.0)],
    },
    // Alignment I/II 0.5.5: "Supported Projectiles deal 30%/40% more damage when fired in the
    // indicated direction." Assumes aligned shots.
    NativeStat {
        stat: "support_called_shots_projectile_damage_+%_final_when_matching_direction",
        gems: &["Alignment I", "Alignment II"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).with_flags(ModFlags::PROJECTILE)],
    },
    // Alignment III 0.5.5: "Supported Skills fire 4 additional Projectiles when fired in the
    // indicated direction." Assumes aligned shots.
    NativeStat {
        stat: "support_called_shots_additional_projectiles_when_matching_indicated_direction",
        gems: &["Alignment III"],
        map: |v| vec![Mod::num("ProjectileCount", ModKind::Base, v)],
    },
    // Tectonic Slams 0.5.5: "Supported Slams have 15% less Attack speed".
    NativeStat {
        stat: "support_dual_cascade_aftershocks_attack_speed_+%_final",
        gems: &["Tectonic Slams"],
        map: |v| vec![Mod::num("Speed", ModKind::More, v).with_flags(ModFlags::ATTACK)],
    },
    // Tectonic Slams 0.5.5: "create simultaneous Aftershocks behind the Slam, but lowering
    // Aftershock damage" — folded into `poe2_stats::slam_aftershocks`.
    NativeStat { stat: "number_of_dual_cascade_aftershocks", gems: &["Tectonic Slams"], map: |v| vec![Mod::num(AFTERSHOCK_COUNT, ModKind::Base, v)] },
    NativeStat {
        stat: "aftershock_damage_+%_final_from_support_dual_cascade_aftershocks",
        gems: &["Tectonic Slams"],
        map: |v| vec![Mod::num(AFTERSHOCK_DAMAGE, ModKind::More, v)],
    },
    NativeStat { stat: "aftershock_area_of_effect_+%_final_from_support_dual_cascade_aftershocks", gems: &["Tectonic Slams"], map: acknowledged },
    // Fist of Kalguur 0.5.5: "Runic-boosted Attacks gain 20% of damage as extra Physical damage."
    NativeStat {
        stat: "runic_boosted_attack_damage_%_gained_as_physical",
        gems: &["Fist of Kalguur"],
        map: |v| vec![Mod::num("DamageGainAsPhysical", ModKind::Base, v).with_flags(ModFlags::ATTACK)],
    },
    // Cirel's Cultivation 0.5.5: "Supported Skills deal 10% more damage per Totem in range, up
    // to 5." Scales with the "# of Summoned Totems" configuration.
    NativeStat {
        stat: "damage_+%_final_per_totem_in_radius_from_support_greatwood",
        gems: &["Cirel's Cultivation"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).tag(Tag::new(TagKind::PerStat).with("stat", "TotemsSummoned").with("limit", 5.0))],
    },
    // Chaos Bolt / Wither 0.5.5: both Wither enemies; the Withered duration stat was their only
    // Wither stat and was unmapped (sibling bug). Enables PoB2's `CanWither`.
    NativeStat { stat: "active_skill_withered_base_duration_ms", gems: &["Chaos Bolt", "Wither"], map: |_| vec![Mod::flag("Condition:CanWither")] },
    // Hailstorm Rounds 0.5.5: bolts rain one hit per 0.2 s per target; PoB2 maps the Rain of
    // Arrows sibling stat `rain_hit_delay_ms` to `skill("maxHitRatePerEnemy")`, div 1000.
    NativeStat { stat: "rain_hit_delay_ms", gems: &["Hailstorm Rounds"], map: |v| vec![skill_data("maxHitRatePerEnemy", v / 1000.0)] },
    NativeStat { stat: "siege_cascade_fall_time_ms", gems: &["Hailstorm Rounds"], map: acknowledged },
    // Stampede 0.5.5: Jagged Ground lasts 6 s; Earthquake's sibling stat maps to
    // `skill("duration")`, div 1000.
    NativeStat { stat: "skill_jagged_ground_base_duration_ms", gems: &["Stampede"], map: |v| vec![skill_data("duration", v / 1000.0)] },
    // Whirling Slash 0.5.5: the collapse nova gains +0.3 m radius per Whirlwind stage after the
    // first (up to 2), like PoB2's `sandstorm_swipe_storm_radius_+_per_stage`.
    NativeStat {
        stat: "sandstorm_swipe_nova_radius_+_per_stage",
        gems: &["Whirling Slash"],
        map: |v| vec![Mod::num("AreaOfEffect", ModKind::Base, v).tag(Tag::new(TagKind::Multiplier).with("var", "WhirlwindStageAfterFirst").with("limit", 2.0))],
    },
    // Whirlwind Lance 0.5.5: the collapse nova has +0.3 m radius.
    NativeStat { stat: "sandstorm_swipe_nova_radius_+", gems: &["Whirlwind Lance"], map: |v| vec![Mod::num("AreaOfEffect", ModKind::Base, v)] },
    // Splinter Totem I/II 0.5.5: "causing that Totem to splinter into smaller versions of itself
    // after it uses an Attack or Spell, with each Totem becoming less effective ... up to a
    // maximum." Folded by `combine_native`.
    NativeStat { stat: "support_splinter_totem_X_times", gems: &["Splinter Totem I", "Splinter Totem II"], map: |v| part("SplinterTimes", v) },
    NativeStat { stat: "support_splinter_totem_damage_+%_final_each_splinter", gems: &["Splinter Totem I", "Splinter Totem II"], map: |v| part("SplinterDamage", v) },
    NativeStat { stat: "support_splinter_totem_skill_speed_+%_final_each_splinter", gems: &["Splinter Totem I", "Splinter Totem II"], map: |v| part("SplinterSpeed", v) },
    NativeStat { stat: "support_splinter_totem_maximum_life_+%_final_each_splinter", gems: &["Splinter Totem I", "Splinter Totem II"], map: acknowledged },
    NativeStat { stat: "support_splinter_totem_area_of_effect_+%_final_each_splinter", gems: &["Splinter Totem I", "Splinter Totem II"], map: acknowledged },
    NativeStat { stat: "support_splinter_totem_splinter_after_X_actions", gems: &["Splinter Totem I", "Splinter Totem II"], map: acknowledged },
    // "preventing having more than one active Totem": the splinters are the only extra totems.
    NativeStat { stat: "number_of_totems_allowed_is_1", gems: &["Splinter Totem I", "Splinter Totem II"], map: |_| vec![Mod::num("ActiveTotemLimit", ModKind::Override, 1.0)] },
    // Branching Fissures I/II 0.5.5: "create additional secondary Fissures which branch off from
    // the primary fissure, with lowered area of effect and Damage" (penalty on branches only).
    NativeStat { stat: "number_of_branching_fissures", gems: &["Branching Fissures I", "Branching Fissures II"], map: |v| part("BranchCount", v) },
    NativeStat { stat: "branching_fissure_damage_+%_final", gems: &["Branching Fissures I", "Branching Fissures II"], map: |v| part("BranchDamage", v) },
    NativeStat { stat: "branching_fissure_area_of_effect_+%_final", gems: &["Branching Fissures I", "Branching Fissures II"], map: acknowledged },
    // Echoing Cry 0.5.5: "Supported Skills Echo twice ... but are less effective" — the original
    // cast and both echoes take the damage penalty: (1 + X) × (1 + d).
    NativeStat { stat: "base_warcry_echo_X_times", gems: &["Echoing Cry"], map: |v| vec![Mod::num("DPS", ModKind::More, v * 100.0)] },
    NativeStat { stat: "support_echoing_cry_damage_+%_final", gems: &["Echoing Cry"], map: damage_more },
    NativeStat { stat: "support_echoing_cry_area_of_effect_+%_final", gems: &["Echoing Cry"], map: acknowledged },
    NativeStat { stat: "support_echoing_cry_warcry_monster_power_+%_final", gems: &["Echoing Cry"], map: acknowledged },
    NativeStat { stat: "warcry_echo_area_of_effect_+%_final_per_repeat", gems: &["Echoing Cry"], map: acknowledged },
    NativeStat { stat: "warcry_echo_delay_ms_from_support", gems: &["Echoing Cry"], map: acknowledged },
    // Fluke / Ixchel's Torment 0.5.5: "Damage[, Area of Effect, and Projectile Speed] randomly
    // raised or lowered when Triggered" — modelled at the 50/50 expectation.
    NativeStat { stat: "support_randomise_higher_damage_+%_final", gems: &["Fluke", "Ixchel's Torment"], map: |v| part("RandomDamage", v) },
    NativeStat { stat: "support_randomise_lower_damage_+%_final", gems: &["Fluke", "Ixchel's Torment"], map: |v| part("RandomDamage", v) },
    NativeStat { stat: "support_randomise_higher_aoe_+%_final", gems: &["Ixchel's Torment"], map: |v| part("RandomArea", v) },
    NativeStat { stat: "support_randomise_lower_aoe_+%_final", gems: &["Ixchel's Torment"], map: |v| part("RandomArea", v) },
    NativeStat { stat: "support_randomise_higher_projectile_speed_+%_final", gems: &["Ixchel's Torment"], map: |v| part("RandomProjectileSpeed", v) },
    NativeStat { stat: "support_randomise_lower_projectile_speed_+%_final", gems: &["Ixchel's Torment"], map: |v| part("RandomProjectileSpeed", v) },
    NativeStat { stat: "support_randomise_higher_recover_%_cost_on_use", gems: &["Fluke", "Ixchel's Torment"], map: acknowledged },
    NativeStat { stat: "support_randomise_lower_recover_%_cost_on_use", gems: &["Fluke", "Ixchel's Torment"], map: acknowledged },
    // Spectral Volley 0.5.5: "deal lower damage initially, but generate Spectral Projectiles,
    // which deal more damage when they fire" — each projectile hits once at (1+i) and once more
    // as a Spectral Projectile at (1+f).
    NativeStat { stat: "support_spectral_arrows_damage_+%_final_with_non_spectral_projectiles", gems: &["Spectral Volley"], map: |v| part("SpectralInitial", v) },
    NativeStat { stat: "support_spectral_arrows_damage_+%_final_with_spectral_projectiles", gems: &["Spectral Volley"], map: |v| part("SpectralFired", v) },
    NativeStat { stat: "support_spectral_arrows_base_duration_ms", gems: &["Spectral Volley"], map: acknowledged },
    NativeStat { stat: "support_spectral_arrows_delay_between_projectiles_ms", gems: &["Spectral Volley"], map: acknowledged },
    NativeStat { stat: "support_spectral_arrows_maximum_spectral_arrows", gems: &["Spectral Volley"], map: acknowledged },
    NativeStat { stat: "skill_has_spectral_arrows", gems: &["Spectral Volley"], map: acknowledged },
    // Malady 0.5.5: "causing base chance to inflict Bleeding with Supported Skills to instead
    // apply to base chance to Poison, and causing base chance to Poison to instead apply to
    // Bleeding" — swapped in `ailments.rs`.
    NativeStat { stat: "base_bleed_chance_is_poison_chance_instead", gems: &["Malady"], map: |_| vec![Mod::flag(MALADY_BLEED_TO_POISON)] },
    NativeStat { stat: "base_poison_chance_is_bleed_chance_instead", gems: &["Malady"], map: |_| vec![Mod::flag(MALADY_POISON_TO_BLEED)] },

    // ---- PoE2 1.0 redesigned / newly added support gem stats ----
    // Brutality I / II 1.0: "Supported Skills Gain 25% / 30% of Damage as Extra Physical Damage.
    // Supported Skills deal 50% less Elemental Damage." (Redesigned from 0.5.5's pure-phys lock,
    // which moved to Pure Brutality / SupportBrutalityPlayerThree.)
    NativeStat {
        stat: "non_skill_base_all_damage_%_to_gain_as_physical",
        gems: &["Brutality I", "Brutality II"],
        map: |v| vec![Mod::num("DamageGainAsPhysical", ModKind::Base, v)],
    },
    NativeStat {
        stat: "support_steel_infusion_elemental_damage_+%_final",
        gems: &["Brutality I", "Brutality II"],
        map: |v| vec![Mod::num("ElementalDamage", ModKind::More, v)],
    },
    // Culling Strike I / II 1.0: stat renamed from `support_culling_strike_vs_rare_or_unique_enemy`
    // to `culling_strike_vs_rare_or_unique_enemy`. Same `CanCull` vs Rare/Unique enemy mapping.
    NativeStat {
        stat: "culling_strike_vs_rare_or_unique_enemy",
        gems: &["Culling Strike I", "Culling Strike II"],
        map: |_| vec![Mod::flag("CanCull").tag(Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "RareOrUnique"))],
    },
    NativeStat { stat: "support_culling_strike_threshold_+%_on_cull_for_seconds_from_code", gems: &["Culling Strike II"], map: acknowledged },
    // Swift Affliction I / II 1.0: "30% more Magnitude of Damaging Ailments inflicted with
    // Supported Skills" (added alongside the existing 30% more DoT stat so ailments scale too).
    NativeStat {
        stat: "support_swift_affliction_damaging_ailment_effect_+%_final",
        gems: &["Swift Affliction I", "Swift Affliction II"],
        map: |v| vec![Mod::num("AilmentMagnitude", ModKind::More, v).with_keywords(KeywordFlags::BLEED | KeywordFlags::POISON | KeywordFlags::IGNITE)],
    },
    // Corrosion 0.5.5 / 1.0: "Poison inflicted by Supported Skills Breaks Enemy Armour".
    NativeStat {
        stat: "armour_break_for_%_of_poison_damage_over_poison_duration",
        gems: &["Corrosion"],
        map: |_| vec![Mod::flag("Condition:CanArmourBreak").tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff").with("effectName", "ArmourBreak"))],
    },
    // Acrimony 1.0: "Supported Skills deal 20% more Damage over Time."
    NativeStat {
        stat: "support_acrimony_damage_over_time_+%_final",
        gems: &["Acrimony"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).with_flags(ModFlags::DOT)],
    },
    // Derange 1.0: "Supported Skills deal 30% more Damage over Time."
    NativeStat {
        stat: "support_derange_damage_over_time_+%_final",
        gems: &["Derange"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).with_flags(ModFlags::DOT)],
    },
    // Heavy Projectiles I / II 1.0: "Supported Skills deal 10% / 15% more Projectile Damage."
    NativeStat {
        stat: "support_deceleration_projectile_damage_+%_final",
        gems: &["Heavy Projectiles I", "Heavy Projectiles II"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).with_flags(ModFlags::PROJECTILE)],
    },
    // Elemental Confluence 1.0 (sibling of Elemental Armament I/II): "Supported Attack Skills
    // deal 20% more Elemental Damage." (PoB2's local statMap wins on Elemental Armament I/II.)
    NativeStat {
        stat: "support_attack_skills_elemental_damage_+%_final",
        gems: &["Elemental Confluence"],
        map: |v| vec![Mod::num("ElementalDamage", ModKind::More, v).with_flags(ModFlags::ATTACK)],
    },
    // Meginord's Pride 1.0: "Supported Skills deal 20% more Damage."
    NativeStat { stat: "support_meginord_damage_+%_final", gems: &["Meginord's Pride"], map: damage_more },
    // Overchannel 1.0: "Supported Skills deal 15% more Damage."
    NativeStat { stat: "support_overflowing_channel_damage_+%_final", gems: &["Overchannel"], map: damage_more },
    // Multitrap 1.0.1: "Supported Skills deal 20% less Damage." (was 30% in 1.0.0)
    // The 1.0.1 client renamed the stat; 1.0.0 packs still carry the old name.
    NativeStat { stat: "support_clustertrap_damage_+%_final", gems: &["Multitrap"], map: damage_more },
    NativeStat { stat: "support_multithrow_damage_+%_final", gems: &["Multitrap"], map: damage_more },
    // Tremors 1.0: "Supported Skills deal 35% less Damage."
    NativeStat { stat: "support_unstable_earth_damage_+%_final", gems: &["Tremors"], map: damage_more },
    // Fusillade 1.0: "Supported Skills have 20% less Skill Speed."
    NativeStat {
        stat: "support_fusillade_skill_speed_+%_final",
        gems: &["Fusillade"],
        map: |v| vec![Mod::num("Speed", ModKind::More, v)],
    },
    // Hyrri's Draw 1.0 (sibling of Multishot's local statMap): "20% less Skill Speed" and
    // "20% less Projectile Speed".
    NativeStat {
        stat: "support_scattershot_skill_speed_+%_final",
        gems: &["Hyrri's Draw"],
        map: |v| vec![Mod::num("Speed", ModKind::More, v)],
    },
    NativeStat {
        stat: "support_multiple_arrows_projectile_speed_+%_final",
        gems: &["Hyrri's Draw"],
        map: |v| vec![Mod::num("ProjectileSpeed", ModKind::More, v)],
    },
    // Prolonged Duration III 1.0 (sibling of Prolonged Duration I/II): "60% more Skill Effect Duration."
    NativeStat {
        stat: "support_more_duration_skill_effect_duration_+%_final",
        gems: &["Prolonged Duration III"],
        map: |v| vec![Mod::num("Duration", ModKind::More, v)],
    },
    // Premeditation 1.0: "Skills Empowered by Supported Skills deal 15% more Damage."
    NativeStat {
        stat: "support_empowered_damage_+%_final",
        gems: &["Premeditation"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).tag(Tag::condition("SkillEmpowered"))],
    },
    // Resilient Shades I / II 1.0: "Supported Minions have 50% more Maximum Life."
    NativeStat {
        stat: "support_shade_maximum_life_+%_final",
        gems: &["Resilient Shades I", "Resilient Shades II"],
        map: |v| vec![minion_modifier(Mod::num("Life", ModKind::More, v))],
    },
    // Greatwood II 1.0: "Totems from Supported Skills have 30% more Maximum Life."
    NativeStat {
        stat: "support_greatwood_maximum_life_+%_final",
        gems: &["Greatwood II"],
        map: |v| vec![Mod::num("TotemLife", ModKind::More, v)],
    },
    // Innervate 1.0: "Supported Skills have 50% less Chance to Shock."
    NativeStat {
        stat: "support_innervate_chance_to_shock_+%_final",
        gems: &["Innervate"],
        map: |v| vec![Mod::num("EnemyShockChance", ModKind::More, v)],
    },
    // Rime 1.0: "Supported Skills have 30% less Chill Magnitude."
    NativeStat {
        stat: "support_winterblast_chill_effect_+%_final",
        gems: &["Rime"],
        map: |v| vec![Mod::num("EnemyChillMagnitude", ModKind::More, v)],
    },
    // Excision / Crystalline Shards 1.0: Impale extraction modifiers acknowledged.
    NativeStat { stat: "extract_up_to_X_additional_impale_stacks_on_hit", gems: &["Excision"], map: acknowledged },
    NativeStat { stat: "cannot_extract_impale", gems: &["Crystalline Shards"], map: acknowledged },
    // Summon Demon Magus 1.0: handled structurally in `minion_setups_indexed` / `build_minion_skill`.
    NativeStat { stat: "damage_+%_final_per_skill_socketed_into_minion_gem", gems: &["Summon Demon Magus"], map: acknowledged },
    NativeStat { stat: "number_of_meta_demon_caster_allowed", gems: &["Summon Demon Magus"], map: acknowledged },
    NativeStat { stat: "active_skill_minion_mana_cost_+%_final", gems: &["Summon Demon Magus"], map: acknowledged },
    NativeStat { stat: "skill_desired_amount_override", gems: &["Summon Demon Magus"], map: acknowledged },
    NativeStat { stat: "parent_pays_for_me", gems: &["Summon Demon Magus"], map: acknowledged },
    NativeStat { stat: "squish_dynamic_minion_effects_levels_if_level_insufficient", gems: &["Summon Demon Magus"], map: acknowledged },
    // Vaal Guard Oil Grenade: slow debuff metadata acknowledged (Elemental Exposure handled via GlobalEffect Debuff).
    NativeStat { stat: "skill_base_oil_movement_speed_+%_final_to_apply", gems: &["Oil Grenade"], map: acknowledged },

    // ---- PoE2 1.0.1 lineage & newly added support gem stats ----
    // Innocence's Ambition (`SupportFlamepiercePlayer`): initial projectiles always pierce Ignited
    // enemies and gain 20-30 added Fire Damage after piercing an Ignited target; cannot Ignite.
    NativeStat {
        stat: "flamepierce_minimum_added_fire_damage_if_pierced_ignited_enemy",
        gems: &["Innocence's Ambition"],
        map: |v| vec![Mod::num("FireMin", ModKind::Base, v).tag(Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "Ignited"))],
    },
    NativeStat {
        stat: "flamepierce_maximum_added_fire_damage_if_pierced_ignited_enemy",
        gems: &["Innocence's Ambition"],
        map: |v| vec![Mod::num("FireMax", ModKind::Base, v).tag(Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "Ignited"))],
    },
    NativeStat {
        stat: "flamepierce_pierce_one_ignited_enemy",
        gems: &["Innocence's Ambition"],
        map: |_| vec![Mod::num("PierceCount", ModKind::Base, 1.0).tag(Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "Ignited"))],
    },
    // Sin's Lament (`SupportFreezeforkPlayer`): projectiles always fork when hitting a Frozen target
    // and gain 40-60 added Cold Damage on forked projectiles; cannot build up Freeze.
    NativeStat {
        stat: "freezefork_minimum_added_cold_damage_if_forked_from_frozen_enemy",
        gems: &["Sin's Lament"],
        map: |v| vec![Mod::num("ColdMin", ModKind::Base, v).tag(Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "Frozen"))],
    },
    NativeStat {
        stat: "freezefork_maximum_added_cold_damage_if_forked_from_frozen_enemy",
        gems: &["Sin's Lament"],
        map: |v| vec![Mod::num("ColdMax", ModKind::Base, v).tag(Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "Frozen"))],
    },
    NativeStat {
        stat: "freezefork_fork_once_on_hitting_frozen_enemy",
        gems: &["Sin's Lament"],
        map: |_| vec![Mod::num("ForkCountMax", ModKind::Base, 1.0).tag(Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "Frozen"))],
    },
    // Toxic Residue (`SupportToxicResiduePlayer`): gas clouds apply residue giving 15% more Poison Magnitude.
    NativeStat {
        stat: "support_toxic_residue_poison_effect_+%_final",
        gems: &["Toxic Residue"],
        map: |v| vec![Mod::num("AilmentMagnitude", ModKind::More, v).with_keywords(KeywordFlags::POISON)],
    },
    NativeStat { stat: "support_poison_gas_clouds_applies_residue_to_projectile", gems: &["Toxic Residue"], map: acknowledged },
    // Scattered Fragments (`SupportScatteredFragmentsPlayer`): 30% more Projectile Speed + scatter distribution.
    NativeStat {
        stat: "support_scattered_fragments_projectile_speed_+%_final",
        gems: &["Scattered Fragments"],
        map: |v| vec![Mod::num("ProjectileSpeed", ModKind::More, v)],
    },
    NativeStat { stat: "support_scattered_fragments_projectile_speed_+%_variation_final", gems: &["Scattered Fragments"], map: acknowledged },
    NativeStat { stat: "skill_fragment_min_firing_distance_override", gems: &["Scattered Fragments"], map: acknowledged },
    NativeStat { stat: "skill_fragment_max_firing_distance_override", gems: &["Scattered Fragments"], map: acknowledged },
    NativeStat { stat: "skill_fragments_use_normal_distribution", gems: &["Scattered Fragments"], map: acknowledged },
];

/// The native mapping of `stat` at `value`, when PoB2 has none.
pub fn native_stat_mods(stat: &str, value: f64) -> Option<Vec<Mod>> {
    super::native_stat_mods(stat, value)
}

/// Folds one stat set's intermediate [`PART_PREFIX`] values into final mods, so supports whose
/// effect depends on several stats scale by both the extra instances and the per-instance
/// modifier (never a bare penalty):
///
/// - Splinter Totem: splinter generation `k = 1..X` deals `((1+d)(1+s))^k` of the original
///   totem (one splinter per generation, assumed) ⇒ `DPS` MORE `Σ ((1+d)(1+s))^k`;
/// - Branching Fissures: `n` branches at `(1+d)` each ⇒ `DPS` MORE `n (1+d)`;
/// - Fluke / Ixchel's: the 50/50 mean of raised and lowered `Damage` / `AreaOfEffect` /
///   `ProjectileSpeed` MORE;
/// - Spectral Volley: each projectile hits at `(1+i)` and again as a Spectral Projectile at
///   `(1+f)`; per-hit `Damage` MORE is the stronger hit (it carries the highest-only ailments)
///   and `DPS` MORE scales the hit rate so hit DPS is `(1+i) + (1+f)`.
pub fn combine_native(mods: &mut Vec<Mod>) {
    if !mods.iter().any(|m| m.name.starts_with(PART_PREFIX)) {
        return;
    }
    let mut parts = std::collections::BTreeMap::<String, (f64, usize)>::new();
    mods.retain(|m| match m.name.strip_prefix(PART_PREFIX) {
        Some(k) => {
            let e = parts.entry(k.to_string()).or_default();
            e.0 += m.number().unwrap_or(0.0);
            e.1 += 1;
            false
        }
        None => true,
    });
    let get = |k: &str| parts.get(k).map(|e| e.0);
    let mean = |k: &str| parts.get(k).map(|e| e.0 / e.1.max(1) as f64);
    if let Some(x) = get("SplinterTimes") {
        let per = ((1.0 + get("SplinterDamage").unwrap_or(0.0) / 100.0) * (1.0 + get("SplinterSpeed").unwrap_or(0.0) / 100.0)).max(0.0);
        let extra: f64 = (1..=x.max(0.0) as i32).map(|k| per.powi(k)).sum();
        mods.push(Mod::num("DPS", ModKind::More, extra * 100.0));
    }
    if let Some(n) = get("BranchCount") {
        let per = (1.0 + get("BranchDamage").unwrap_or(0.0) / 100.0).max(0.0);
        mods.push(Mod::num("DPS", ModKind::More, n.max(0.0) * per * 100.0));
    }
    for (k, name) in [("RandomDamage", "Damage"), ("RandomArea", "AreaOfEffect"), ("RandomProjectileSpeed", "ProjectileSpeed")] {
        if let Some(v) = mean(k) {
            mods.push(Mod::num(name, ModKind::More, v));
        }
    }
    if let Some(i) = get("SpectralInitial") {
        let f = get("SpectralFired").unwrap_or(0.0);
        let strongest = i.max(f);
        let both = (1.0 + i / 100.0).max(0.0) + (1.0 + f / 100.0).max(0.0);
        mods.push(Mod::num("Damage", ModKind::More, strongest));
        mods.push(Mod::num("DPS", ModKind::More, (both / (1.0 + strongest / 100.0).max(0.01) - 1.0) * 100.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_table_has_unique_stats_and_maps_values() {
        let mut seen = std::collections::BTreeSet::new();
        for n in NATIVE_STATS {
            assert!(seen.insert(n.stat), "duplicate native stat {}", n.stat);
            assert!(!n.gems.is_empty());
        }
        assert!(native_stat_mods("not_a_stat", 1.0).is_none());
        let cadence = native_stat_mods("support_measured_speed_attack_speed_+%_final_per_stack", 8.0).unwrap();
        assert_eq!(&*cadence[0].name, "Speed");
    }

    fn total(mods: &[Mod], name: &str) -> f64 {
        mods.iter().filter(|m| &*m.name == name).map(|m| 1.0 + m.number().unwrap_or(0.0) / 100.0).product()
    }

    fn translate(stats: &[(&str, f64)]) -> Vec<Mod> {
        let mut mods: Vec<Mod> = stats.iter().flat_map(|(s, v)| native_stat_mods(s, *v).unwrap()).collect();
        combine_native(&mut mods);
        assert!(mods.iter().all(|m| !m.name.starts_with(PART_PREFIX)));
        mods
    }

    #[test]
    fn multi_instance_supports_scale_by_instances_and_per_hit_modifier() {
        let splinter = translate(&[("support_splinter_totem_X_times", 2.0), ("support_splinter_totem_damage_+%_final_each_splinter", -20.0), ("support_splinter_totem_skill_speed_+%_final_each_splinter", -10.0)]);
        assert!((total(&splinter, "DPS") - (1.0 + 0.72 + 0.72 * 0.72)).abs() < 1e-9);
        let branch = translate(&[("number_of_branching_fissures", 2.0), ("branching_fissure_damage_+%_final", -40.0)]);
        assert!((total(&branch, "DPS") - 2.2).abs() < 1e-9);
        let echo = translate(&[("base_warcry_echo_X_times", 2.0), ("support_echoing_cry_damage_+%_final", -40.0)]);
        assert!((total(&echo, "DPS") * total(&echo, "Damage") - 1.8).abs() < 1e-9);
        let fluke = translate(&[("support_randomise_higher_damage_+%_final", 60.0), ("support_randomise_lower_damage_+%_final", -40.0)]);
        assert!((total(&fluke, "Damage") - 1.1).abs() < 1e-9);
        let volley = translate(&[("support_spectral_arrows_damage_+%_final_with_non_spectral_projectiles", -60.0), ("support_spectral_arrows_damage_+%_final_with_spectral_projectiles", 20.0)]);
        assert!((total(&volley, "Damage") - 1.2).abs() < 1e-9, "per-hit: the stronger Spectral hit");
        assert!((total(&volley, "Damage") * total(&volley, "DPS") - 1.6).abs() < 1e-9, "both hits");
        for m in [&splinter, &branch, &echo, &fluke, &volley] {
            assert!(total(m, "DPS") * total(m, "Damage") > 1.0, "never a bare penalty");
        }
    }

    #[test]
    fn skill_data_mods_carry_key_and_value() {
        let m = skill_data("duration", 6.0);
        let ModValue::List(ListPayload::Custom(t)) = &m.value else { panic!("not a SkillData payload") };
        assert_eq!(t.get("key").and_then(Lit::as_str), Some("duration"));
        assert_eq!(t.get("value").and_then(Lit::as_f64), Some(6.0));
    }
}
