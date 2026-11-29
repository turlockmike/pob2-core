//! Unit tests for ModDB copy-on-write cloning, bucket replacement and CAP-09 §6.2 `ReadTrace`.

use crate::flags::{KeywordFlags, ModFlags};
use crate::model::{Mod, ModKind};

use super::query::base_match;
use super::{kind_bit, ModDB, QueryConfig, ReadTrace, StatId, ALL_KINDS};

/// Deterministic xorshift for the soundness sweep.
// @spec CAP-09#6.2
fn next(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

// @spec CAP-09#6.2
#[test]
fn cow_clone_is_isolated() {
    let mut a = ModDB::new();
    a.add_mod(Mod::num("Life", ModKind::Base, 10.0));
    a.add_mod(Mod::num("Mana", ModKind::Base, 5.0));
    let mut b = a.clone();
    b.add_mod(Mod::num("Life", ModKind::Base, 7.0));
    b.replace_mod(Mod::num("Mana", ModKind::Base, 9.0));
    let q = QueryConfig::new();
    assert_eq!(a.sum(ModKind::Base, &q, &["Life"]), 10.0);
    assert_eq!(a.sum(ModKind::Base, &q, &["Mana"]), 5.0);
    assert_eq!(b.sum(ModKind::Base, &q, &["Life"]), 17.0);
    assert_eq!(b.sum(ModKind::Base, &q, &["Mana"]), 9.0);
    assert_eq!((a.len(), b.len()), (2, 3));
}

// @spec CAP-09#6.2
#[test]
fn replace_bucket_rebuilds_one_stat() {
    let mut a = ModDB::new();
    a.add_list([Mod::num("Life", ModKind::Base, 1.0), Mod::num("Life", ModKind::Inc, 2.0), Mod::num("Mana", ModKind::Base, 3.0)]);
    let base = a.clone();
    let mut bucket = a.bucket_slice("Life").to_vec();
    bucket.insert(1, Mod::num("Life", ModKind::Base, 4.0));
    a.replace_bucket("Life", bucket);
    let mut fresh = ModDB::new();
    fresh.add_list([Mod::num("Life", ModKind::Base, 1.0), Mod::num("Life", ModKind::Base, 4.0), Mod::num("Life", ModKind::Inc, 2.0), Mod::num("Mana", ModKind::Base, 3.0)]);
    assert_eq!(a.mods("Life"), fresh.mods("Life"));
    assert_eq!(a.len(), 4);
    assert_eq!(base.len(), 3);
    assert_eq!(base.mods("Life").len(), 2);
    a.replace_bucket("Mana", Vec::new());
    assert_eq!((a.len(), a.mods("Mana").len()), (3, 0));
    assert!(a.names().all(|n| n != "Mana"));
}

// @spec CAP-09#6.2
#[test]
fn trace_records_kinds_flags_and_raw_reads() {
    let mut db = ModDB::new();
    db.set_traced(true);
    db.add_mod(Mod::num("Damage", ModKind::Inc, 10.0));
    let ((), t) = ReadTrace::scope(|| {
        let q = QueryConfig::new().with_flags(ModFlags::ATTACK | ModFlags::HIT).with_keywords(KeywordFlags::FIRE);
        db.sum(ModKind::Inc, &q, &["Damage"]);
        db.more(&QueryConfig::new(), &["Damage"]);
        let _ = db.mods("Raw");
    });
    let e = t.stats["Damage"];
    assert_eq!(e.kinds_mask, kind_bit(&ModKind::Inc) | kind_bit(&ModKind::More));
    assert_eq!(e.flags_union, (ModFlags::ATTACK | ModFlags::HIT).0);
    assert_eq!(e.kw_union, KeywordFlags::FIRE.0);
    assert!(!e.any_flags && !t.queried_all);
    assert!(t.stats["Raw"].any_flags && t.stats["Raw"].kinds_mask == ALL_KINDS);
    // queried-kind / flag subset mods can affect; others cannot
    assert!(t.mod_can_affect(&Mod::num("Damage", ModKind::Inc, 1.0).with_flags(ModFlags::ATTACK)));
    assert!(!t.mod_can_affect(&Mod::num("Damage", ModKind::Inc, 1.0).with_flags(ModFlags::SPELL)));
    assert!(!t.mod_can_affect(&Mod::num("Damage", ModKind::Base, 1.0)));
    assert!(!t.mod_can_affect(&Mod::num("Life", ModKind::Base, 1.0)));
    let ((), all) = ReadTrace::scope(|| {
        let _ = db.len();
    });
    assert!(all.queried_all && all.mod_can_affect(&Mod::num("Anything", ModKind::Base, 1.0)));
    // nested scopes: the outer trace is a superset; recording stops after the scope
    let ((_, inner), outer) = ReadTrace::scope(|| ReadTrace::scope(|| db.flag(&QueryConfig::new(), &["F"])));
    assert!(inner.stats.contains_key("F") && outer.stats.contains_key("F"));
    assert!(!ReadTrace::is_recording());
}

/// Zero false negatives: whenever a recorded query matches a mod (kind + `base_match`),
/// `mod_can_affect` is `true` — over random flags, keyword flags (any / MATCH_ALL) and kinds.
// @spec CAP-09#6.2
#[test]
fn mod_can_affect_has_no_false_negatives() {
    let kinds = [ModKind::Base, ModKind::Inc, ModKind::More, ModKind::Override, ModKind::Flag, ModKind::List, ModKind::Max];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut skipped = 0usize;
    for _ in 0..400 {
        let mut empty = ModDB::new();
        empty.set_traced(true);
        let mut queries = Vec::new();
        let ((), trace) = ReadTrace::scope(|| {
            for _ in 0..(1 + next(&mut seed) % 4) {
                let flags = ModFlags(next(&mut seed) & 0x3F);
                let kw = KeywordFlags(next(&mut seed) & 0x3F);
                let k = kinds[(next(&mut seed) % kinds.len() as u64) as usize].clone();
                let q = QueryConfig::new().with_flags(flags).with_keywords(kw);
                match k {
                    ModKind::More => {
                        empty.more(&q, &["S"]);
                    }
                    ModKind::Flag => {
                        empty.flag(&q, &["S"]);
                    }
                    ModKind::Override => {
                        empty.override_val(&q, &["S"]);
                    }
                    ModKind::List => {
                        empty.list(&q, &["S"]);
                    }
                    ModKind::Max => {
                        empty.max_val(&q, &["S"]);
                    }
                    ref other => {
                        empty.sum(other.clone(), &q, &["S"]);
                    }
                }
                queries.push((k, flags, kw));
            }
        });
        for _ in 0..50 {
            let mut m = Mod::num("S", kinds[(next(&mut seed) % kinds.len() as u64) as usize].clone(), 1.0);
            m.flags = ModFlags(next(&mut seed) & next(&mut seed) & 0x3F);
            let mut kw = next(&mut seed) & next(&mut seed) & 0x3F;
            if next(&mut seed) % 3 == 0 {
                kw |= KeywordFlags::MATCH_ALL.0;
            }
            m.keyword_flags = KeywordFlags(kw);
            let cfg_match = |(k, f, w): &(ModKind, ModFlags, KeywordFlags)| *k == m.kind && base_match(&m, &QueryConfig::new().with_flags(*f).with_keywords(*w));
            let matched = queries.iter().any(cfg_match);
            let can = trace.mod_can_affect(&m);
            assert!(!matched || can, "false negative: {m:?} vs {queries:?}");
            skipped += usize::from(!can);
        }
    }
    assert!(skipped > 0, "the sweep must exercise the inert branch");
}

/// Only traced layers are recorded: whole-layer and raw reads of an untraced scratch DB or of
/// an untraced child never set `queried_all`, while a query through a child whose parent is
/// traced records the stat; `Clone` keeps the mark.
// @spec CAP-09#6.2
#[test]
fn only_traced_layers_are_recorded() {
    let mut parent = ModDB::new();
    parent.set_traced(true);
    parent.add_mod(Mod::num("Damage", ModKind::Inc, 10.0));
    assert!(parent.is_traced() && !ModDB::new().is_traced() && !ModDB::with_parent(&parent).is_traced());
    let ((), t) = ReadTrace::scope(|| {
        let mut scratch = ModDB::new();
        scratch.add_mod(Mod::num("Life", ModKind::Base, 1.0));
        assert_eq!(scratch.names().count(), 1);
        assert_eq!((scratch.len(), scratch.is_empty()), (1, false));
        let _ = scratch.mods("Life");
        scratch.replace_mod(Mod::num("Life", ModKind::Base, 2.0));
        scratch.sum(ModKind::Base, &QueryConfig::new(), &["Life"]);
        let mut child = ModDB::with_parent(&parent);
        child.add_mod(Mod::num("Mana", ModKind::Base, 3.0));
        assert_eq!(child.names().count(), 1);
        let _ = (child.len(), child.mods("Mana"));
        assert_eq!(child.sum(ModKind::Inc, &QueryConfig::new(), &["Damage"]), 10.0);
    });
    assert!(!t.queried_all, "untraced whole-layer reads must not set queried_all");
    assert!(t.stats.contains_key("Damage"), "a query through a traced parent records");
    assert!(!t.stats.contains_key("Life") && !t.stats.contains_key("Mana"));
    let copy = parent.clone();
    let ((), t) = ReadTrace::scope(|| {
        let _ = copy.names().count();
    });
    assert!(copy.is_traced() && t.queried_all);
}

/// An inert mod (by the trace) leaves every recorded query bit-identical.
// @spec CAP-09#6.2
#[test]
fn inert_mod_leaves_queries_identical() {
    let mut db = ModDB::new();
    db.set_traced(true);
    db.add_list([Mod::num("Damage", ModKind::Inc, 10.0).with_flags(ModFlags::SPELL), Mod::num("Damage", ModKind::More, 20.0)]);
    let run = |db: &ModDB<'_>| {
        let q = QueryConfig::new().with_flags(ModFlags::SPELL | ModFlags::HIT);
        (db.sum(ModKind::Inc, &q, &["Damage"]), db.more(&q, &["Damage"]))
    };
    let (base, trace) = ReadTrace::scope(|| run(&db));
    let inert = Mod::num("Damage", ModKind::Inc, 50.0).with_flags(ModFlags::ATTACK);
    assert!(!trace.mod_can_affect(&inert));
    let mut edited = db.clone();
    edited.add_mod(inert);
    assert_eq!(run(&edited), base);
    let live = Mod::num("Damage", ModKind::Inc, 50.0).with_flags(ModFlags::HIT);
    assert!(trace.mod_can_affect(&live));
}

/// `StatId` lookup negative-caches misses, invalidates cleanly on cross-thread intern, promotes
/// `BucketMap` past `Small` into `Large`, keeps `names()` sorted, and matches `*_ids` bit-for-bit.
// @spec CAP-03#5, CAP-09#6.2
#[test]
fn stat_id_intern_lookup_promotion_and_id_queries() {
    let unique_stat = "Phase12_StatId_CrossThread_Unique_Test_Stat";
    assert_eq!(StatId::lookup(unique_stat), None);
    // Second lookup hits the thread-local negative cache.
    assert_eq!(StatId::lookup(unique_stat), None);
    let interned_elsewhere = std::thread::spawn(move || StatId::intern(unique_stat)).join().unwrap();
    assert_eq!(StatId::lookup(unique_stat), Some(interned_elsewhere));
    assert_eq!(interned_elsewhere.as_str(), unique_stat);

    // Promote BucketMap from Small (>20 distinct stats) to Large and verify sorted names + removal.
    let mut db = ModDB::new();
    db.set_traced(true);
    let mut expected_names: Vec<String> = Vec::new();
    for i in (0..32).rev() {
        let name = format!("P12TestStat_{i:02}");
        db.add_mod(Mod::num(&name, ModKind::Base, f64::from(i + 1)));
        expected_names.push(name);
    }
    expected_names.sort();
    let got_names: Vec<&str> = db.names().collect();
    assert_eq!(got_names, expected_names.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(db.len(), 32);

    // Removing a bucket via replace_bucket keeps bloom + count accurate.
    db.replace_bucket("P12TestStat_05", Vec::new());
    assert_eq!(db.len(), 31);
    assert_eq!(db.sum(ModKind::Base, &QueryConfig::new(), &["P12TestStat_05"]), 0.0);
    assert_eq!(db.sum(ModKind::Base, &QueryConfig::new(), &["P12TestStat_06"]), 7.0);

    // Pre-interned `*_ids` queries match `&str` bit-for-bit and record into ReadTrace.
    db.add_mod(Mod::num("P12TestStat_06", ModKind::More, 25.0));
    db.add_mod(Mod::flag("P12TestFlag"));
    db.add_mod(Mod::num("P12TestOvr", ModKind::Override, 42.0));
    let id6 = StatId::intern("P12TestStat_06");
    let idf = StatId::intern("P12TestFlag");
    let ido = StatId::intern("P12TestOvr");
    let q = QueryConfig::new();
    let ((s_id, m_id, f_id, o_id, h_id), trace_id) = ReadTrace::scope(|| {
        (
            db.sum_ids(ModKind::Base, &q, &[id6]),
            db.more_ids(&q, &[id6]),
            db.flag_ids(&q, &[idf]),
            db.override_val_ids(&q, &[ido]),
            db.has_mod_ids(ModKind::Base, &q, &[id6]),
        )
    });
    assert_eq!(s_id.to_bits(), db.sum(ModKind::Base, &q, &["P12TestStat_06"]).to_bits());
    assert_eq!(m_id.to_bits(), db.more(&q, &["P12TestStat_06"]).to_bits());
    assert_eq!(f_id, db.flag(&q, &["P12TestFlag"]));
    assert_eq!(o_id, db.override_val(&q, &["P12TestOvr"]));
    assert_eq!(h_id, db.has_mod(ModKind::Base, &q, &["P12TestStat_06"]));
    assert!(trace_id.stats.contains_key("P12TestStat_06"));
    assert!(trace_id.stats.contains_key("P12TestFlag"));
    assert!(trace_id.stats.contains_key("P12TestOvr"));
}

/// CoW `TagParams` and `CowFlatMap` preserve sorted iteration, copy-on-write isolation,
/// Small->Large promotion, JSON round-trip, and `-0.0` vs `+0.0` sign bits.
// @spec CAP-03#4.2, CAP-03#5
#[test]
fn cow_tag_params_and_flat_map_semantics() {
    use crate::lit::Lit;
    use crate::model::{Tag, TagKind};

    let t1 = Tag::new(TagKind::Multiplier).with("var", "PowerCharge").with("div", Lit::Num(2.0)).with("base", Lit::Num(1.0));
    let mut t2 = t1.clone();
    assert_eq!(t1, t2);
    let keys: Vec<&str> = t1.params.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["base", "div", "var"]);
    t2.params.insert("limit".into(), Lit::Num(5.0));
    assert_eq!(t1.params.get("limit"), None);
    assert_eq!(t2.num("limit"), Some(5.0));
    let json = serde_json::to_string(&t2).expect("serialize Tag");
    let decoded: Tag = serde_json::from_str(&json).expect("deserialize Tag");
    assert_eq!(decoded, t2);

    let mut db = ModDB::new();
    for i in (0..32).rev() {
        db.set_stat(&format!("Stat_{i:02}"), f64::from(i));
        db.set_condition(&format!("Cond_{i:02}"), i % 2 == 0);
    }
    assert_eq!(db.stats.len(), 32);
    assert!(db.conditions["Cond_00"] && !db.conditions["Cond_01"]);
    let mut cloned = db.clone();
    assert_eq!(cloned.stats, db.stats);
    // Preserve exact `-0.0` vs `+0.0` sign bit on overwrite.
    cloned.set_stat("Stat_00", -0.0);
    assert_eq!(cloned.stats["Stat_00"].to_bits(), (-0.0f64).to_bits());
    assert_eq!(db.stats["Stat_00"].to_bits(), (0.0f64).to_bits());
    let sorted_keys: Vec<&str> = cloned.stats.iter().map(|(k, _)| k).collect();
    assert!(sorted_keys.windows(2).all(|w| w[0] < w[1]));
}
