//! CAP-02 §11.2, §11.4–§11.6: XML round trip, share-code round trip, content sniffing and
//! malformed-input robustness (no panics; every failure is an `import.*` error).

mod common;

use common::*;
use pob2_model::*;
use std::panic::{catch_unwind, AssertUnwindSafe};

// @spec CAP-02#11.2
fn opts() -> ImportOptions {
    ImportOptions::default()
}

/// moonlaif GGG JSON → BuildDoc → PoB2 XML.
// @spec CAP-02#11.2
fn moonlaif_xml() -> String {
    export_xml(&import(&moonlaif_json(), Some(pack()), &opts()).unwrap())
}

/// A hand-written PoB2 XML exercising typed fields and passthrough: unknown root/section
/// attributes, unknown elements at several depths, a second (inactive) Spec, config inputs of
/// all three kinds, a custom modifier block, a jewel socket, attribute overrides and weapon sets.
const RICH_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2 futureRootAttr="kept">
	<Build level="90" targetVersion="0_1" className="Witch" ascendClassName="Lich" mainSocketGroup="2" viewMode="TREE" characterLevelAutoMode="false" bandit="None">
		<Spectre id="Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer"/>
		<PlayerStat stat="Life" value="1234"/>
		<FutureBuildChild a="1"/>
	</Build>
	<Calcs>
		<Input name="misc_buffMode" string="EFFECTIVE"/>
	</Calcs>
	<Config activeConfigSet="1">
		<ConfigSet id="1" title="Default">
			<Input name="enemyIsBoss" string="Pinnacle"/>
			<Input name="conditionStationary" boolean="true"/>
			<Input name="multiplierPoisonOnEnemy" number="12.5"/>
			<Placeholder name="enemyLevel" number="83"/>
			<CustomModifierBlock title="extra" enabled="true">+10 to maximum Life</CustomModifierBlock>
		</ConfigSet>
	</Config>
	<Items activeItemSet="1" useSecondWeaponSet="false" showStatDifferences="true">
		<Item id="1">Rarity: RARE
Doom Crown
Vermeil Circlet
Item Level: 80
Quality: 20
Sockets: S
Rune: Greater Iron Rune
Implicits: 1
{rune}20% increased Armour, Evasion and Energy Shield
+80 to maximum Energy Shield
+30% to Fire Resistance</Item>
		<Item id="2">Rarity: UNIQUE
From Nothing
Diamond
Item Level: 80
Implicits: 0
Passives in Radius of Ritual Sacrifice can be Allocated without being connected to your tree</Item>
		<ItemSet id="1" useSecondWeaponSet="false">
			<Slot name="Helmet" itemId="1"/>
			<FutureSlotChild x="y"/>
		</ItemSet>
	</Items>
	<Notes>Line one
Line two &amp; three</Notes>
	<Skills activeSkillSet="1" sortGemsByDPS="true" defaultGemLevel="normalMaximum" defaultGemQuality="0">
		<SkillSet id="1" title="Main">
			<Skill enabled="true" includeInFullDPS="false" mainActiveSkill="1" mainActiveSkillCalcs="1" label="Curses" slot="" futureSkillAttr="7">
				<Gem nameSpec="Elemental Weakness" level="20" quality="0" enabled="true" enableGlobal1="true" enableGlobal2="true" count="1" statSetIndex="1"/>
				<Gem nameSpec="Heightened Curse" level="20" quality="0" enabled="true" enableGlobal1="true" enableGlobal2="true" count="1"/>
			</Skill>
			<Skill enabled="true" includeInFullDPS="true" mainActiveSkill="1" mainActiveSkillCalcs="1" label="" slot="">
				<Gem nameSpec="Frost Bomb" level="20" quality="20" enabled="true" enableGlobal1="true" enableGlobal2="true" count="1"/>
			</Skill>
		</SkillSet>
	</Skills>
	<Tree activeSpec="1">
		<Spec title="Main" treeVersion="0_5" classId="3" ascendClassId="3" nodes="7960,14761" masteryEffects="">
			<Sockets>
				<Socket nodeId="7960" itemId="2"/>
			</Sockets>
			<Overrides>
				<AttributeOverride strNodes="" dexNodes="" intNodes=""/>
			</Overrides>
			<WeaponSet1 nodes="14761"/>
			<URL>https://example.invalid/tree</URL>
		</Spec>
		<Spec title="Leveling" treeVersion="0_5" classId="3" ascendClassId="0" nodes=""/>
	</Tree>
	<TreeView searchStr="" zoomLevel="3"/>
</PathOfBuilding2>
"#;

#[test]
// @spec CAP-02#6.2, CAP-02#7, CAP-02#11.2
fn xml_round_trip_moonlaif() {
    let x1 = moonlaif_xml();
    let d1 = import(&x1, Some(pack()), &opts()).unwrap();
    let x2 = export_xml(&d1);
    let d2 = import(&x2, Some(pack()), &opts()).unwrap();
    assert_eq!(d1, d2, "import(xml) == import(export(import(xml)))");
    assert_eq!(x1, x2, "export is a fixed point");
    assert_eq!(d1.error_count(), 0, "{:#?}", d1.diagnostics);

    // The XML carries everything the GGG import modelled, including native PoB2 quest reward
    // `<Config>` inputs and `configBossFaceBroken` placeholder (CAP-02 §6.1 / §7, CAP-10 §6.6).
    let d0 = import(&moonlaif_json(), Some(pack()), &opts()).unwrap();
    assert_eq!(d1.source, SourceFormat::Xml);
    assert_eq!(d1.character.class, d0.character.class);
    assert_eq!(d1.character.ascendancy, d0.character.ascendancy);
    assert_eq!(d1.character.level, d0.character.level);
    assert_eq!(d1.tree_version, d0.tree_version);
    assert_eq!(d1.passives.nodes.keys().collect::<Vec<_>>(), d0.passives.nodes.keys().collect::<Vec<_>>());
    assert_eq!(d1.passives.attribute_choices, d0.passives.attribute_choices);
    assert_eq!(d1.passives.jewel_sockets, d0.passives.jewel_sockets);
    assert_eq!(group_gem_names(&d1), group_gem_names(&d0));
    assert_eq!(d1.selection.main_socket_group, d0.selection.main_socket_group);
    assert_eq!(d1.items.len(), d0.items.len());
    for (id, item) in &d0.items {
        let back = &d1.items[id];
        assert_eq!(back.display_name(), item.display_name(), "item {id}");
        assert_eq!(back.runes, item.runes, "item {id}");
        assert_eq!(back.anoints, item.anoints, "item {id}");
    }
    assert_eq!(d1.active_item_set().unwrap().slots.len(), 15);
    assert_eq!(d1.spectres, d0.spectres);
    assert_eq!(d1.config.sets, d0.config.sets, "quest reward config inputs/placeholders must survive XML export");
    let cfg = d1.active_config_set().unwrap();
    assert_eq!(
        cfg.inputs.get("questAct 3Venom CryptsVenom Draught"),
        Some(&ConfigValue::String("25% increased Mana Regeneration Rate".into()))
    );
    assert_eq!(
        cfg.inputs.get("questInterlude 2QimahSeven Pillars"),
        Some(&ConfigValue::String("3% increased Movement Speed".into()))
    );
    assert_eq!(
        cfg.inputs.get("questAct 2Valley of the TitansMedallion"),
        Some(&ConfigValue::String("30% increased Charm Charges Gained\n\t+1 Charm Slot".into()))
    );
    assert_eq!(cfg.placeholders.get("configBossFaceBroken"), Some(&ConfigValue::Number(59.0)));
    assert!(cfg.unresolved_vars.is_empty(), "quest config vars must resolve in pack: {:?}", cfg.unresolved_vars);
}

#[test]
// @spec CAP-02#4, CAP-02#6.2, CAP-02#7, CAP-02#11.2
fn xml_round_trip_preserves_passthrough() {
    let d1 = import(RICH_XML, Some(pack()), &opts()).unwrap();
    let x = export_xml(&d1);
    let d2 = import(&x, Some(pack()), &opts()).unwrap();
    assert_eq!(d1, d2);
    assert_eq!(export_xml(&d2), x);
    // Without a pack the round trip is equally exact.
    let u1 = import(RICH_XML, None, &opts()).unwrap();
    assert_eq!(import(&export_xml(&u1), None, &opts()).unwrap(), u1);

    for kept in [
        "futureRootAttr=\"kept\"",
        "<FutureBuildChild",
        "<Calcs>",
        "misc_buffMode",
        "<FutureSlotChild",
        "Line two &amp; three",
        "futureSkillAttr=\"7\"",
        "<URL>https://example.invalid/tree</URL>",
        "title=\"Leveling\"",
        "<TreeView",
        "sortGemsByDPS=\"true\"",
        "statSetIndex=\"1\"",
        "viewMode=\"TREE\"",
    ] {
        assert!(x.contains(kept), "export lost {kept}:\n{x}");
    }
    // Engine outputs are never inputs.
    assert!(!x.contains("PlayerStat"));

    assert_eq!(d1.character.class, "Witch");
    assert_eq!(d1.character.level, 90);
    assert_eq!(d1.selection.main_socket_group, 2);
    assert_eq!(d1.passives.nodes.len(), 2);
    assert_eq!(d1.passives.nodes[&14761].weapon_set, 1);
    assert_eq!(d1.passives.jewel_sockets.get(&7960), Some(&2));
    let cfg = d1.active_config_set().unwrap();
    assert_eq!(cfg.inputs["enemyIsBoss"], ConfigValue::String("Pinnacle".into()));
    assert_eq!(cfg.inputs["conditionStationary"], ConfigValue::Bool(true));
    assert_eq!(cfg.inputs["multiplierPoisonOnEnemy"], ConfigValue::Number(12.5));
    assert_eq!(cfg.placeholders["enemyLevel"], ConfigValue::Number(83.0));
    assert_eq!(cfg.custom_mods.len(), 1);
    assert_eq!(group_gem_names(&d1), [vec!["Elemental Weakness", "Heightened Curse"], vec!["Frost Bomb"]]);
    let helmet = &d1.items[&1];
    assert_eq!(helmet.base_res, Res::Resolved);
    assert_eq!(helmet.runes.len(), 1);
    assert_eq!(helmet.runes[0].res, Res::Resolved);
    assert!(d1.groups().iter().flat_map(|g| &g.gems).all(|g| g.res == Res::Resolved));
    assert_eq!(d1.error_count(), 0, "{:#?}", d1.diagnostics);
}

#[test]
// @spec CAP-02#5, CAP-02#7, CAP-02#11.4
fn share_code_round_trip() {
    for xml in [moonlaif_xml(), RICH_XML.to_owned()] {
        let c = code::encode(&xml);
        assert_eq!(code::decode(&c).unwrap(), xml, "decode(encode(xml)) == xml byte for byte");
        assert_eq!(sniff(&c).unwrap(), SourceFormat::Code);
        let from_xml = import(&xml, Some(pack()), &opts()).unwrap();
        let mut from_code = import(&c, Some(pack()), &opts()).unwrap();
        assert_eq!(from_code.source, SourceFormat::Code);
        from_code.source = SourceFormat::Xml;
        assert_eq!(from_code, from_xml);
    }
    // v0 path: the engine's own XML export and the same build as a build code load identically.
    let doc = import(&moonlaif_json(), Some(pack()), &opts()).unwrap();
    let via_xml = import(&export_xml(&doc), Some(pack()), &opts()).unwrap();
    let via_code = import(&export_code(&doc), Some(pack()), &opts()).unwrap();
    assert_eq!(group_gem_names(&via_code), group_gem_names(&via_xml));
    assert_eq!(via_code.passives, via_xml.passives);
    assert_eq!(via_code.items, via_xml.items);
    assert_eq!(code::decode(&export_code(&doc)).unwrap(), export_xml(&doc));
}

#[test]
// @spec CAP-02#5, CAP-02#11.5
fn sniffing_three_real_inputs() {
    let xml = moonlaif_xml();
    let json = moonlaif_json();
    let code = code::encode(&xml);
    let got: Vec<SourceFormat> = [&xml, &json, &code].iter().map(|s| sniff(s).unwrap()).collect();
    assert_eq!(got, [SourceFormat::Xml, SourceFormat::GggJson, SourceFormat::Code]);
    // BOM, surrounding whitespace and line-wrapped codes.
    assert_eq!(sniff(&format!("\u{feff}\n  {xml}")).unwrap(), SourceFormat::Xml);
    let wrapped: String = code.as_bytes().chunks(76).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("\n");
    assert_eq!(sniff(&wrapped).unwrap(), SourceFormat::Code);
    assert_eq!(import(&wrapped, Some(pack()), &opts()).unwrap().passives.nodes.len(), 128);
    // Forced format overrides sniffing.
    let forced = ImportOptions { format: Some(SourceFormat::Xml), ..opts() };
    assert_eq!(import(&json, Some(pack()), &forced).unwrap_err().code, "import.xml_malformed");
}

#[test]
// @spec CAP-02#5, CAP-02#9
fn poe1_builds_are_rejected() {
    let poe1 = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<PathOfBuilding>\n\t<Build level=\"90\" className=\"Witch\"/>\n</PathOfBuilding>";
    assert_eq!(sniff(poe1).unwrap_err().code, "import.poe1_build");
    assert_eq!(import(poe1, Some(pack()), &opts()).unwrap_err().code, "import.poe1_build");
    // ... also when it arrives as a share code, and when the format is forced.
    let c = code::encode(poe1);
    assert_eq!(import(&c, Some(pack()), &opts()).unwrap_err().code, "import.poe1_build");
    let forced = ImportOptions { format: Some(SourceFormat::Xml), ..opts() };
    assert_eq!(import(poe1, None, &forced).unwrap_err().code, "import.poe1_build");
}

/// Deterministic xorshift PRNG so fuzz cases are reproducible.
struct Rng(u64);
impl Rng {
    // @spec CAP-02#11.6
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    // @spec CAP-02#11.6
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const NOISE: &[&str] = &["<", ">", "\"", "&", "{", "}", "[", "]", ",", ":", "=", "\0", "é", "\u{feff}", "<!--", "]]>", "\\u12", "-", "_", " ", "\n", "9999999999999999999999"];

/// Mutate `s` at char boundaries: truncate, delete a span, duplicate a span or insert noise.
// @spec CAP-02#11.6
fn mutate(s: &str, rng: &mut Rng) -> String {
    let bounds: Vec<usize> = s.char_indices().map(|(i, _)| i).chain(std::iter::once(s.len())).collect();
    let pick = |rng: &mut Rng| bounds[rng.below(bounds.len())];
    let (mut a, mut b) = (pick(rng), pick(rng));
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    match rng.below(4) {
        0 => s[..a].to_owned(),
        1 => format!("{}{}", &s[..a], &s[b..]),
        2 => format!("{}{}{}", &s[..b], &s[a..b], &s[b..]),
        _ => format!("{}{}{}", &s[..a], NOISE[rng.below(NOISE.len())], &s[a..]),
    }
}

/// Import `input`; it must not panic, and any error must be an `import.*` error with diagnostics.
// @spec CAP-02#11.6
fn must_not_panic(input: &str, label: &str) {
    let r = catch_unwind(AssertUnwindSafe(|| import(input, Some(pack()), &opts())));
    match r {
        Err(_) => panic!("import panicked on {label} input:\n{}", input.chars().take(400).collect::<String>()),
        Ok(Ok(doc)) => {
            // A document that imports must also export and re-import without panicking.
            let x = export_xml(&doc);
            let back = catch_unwind(AssertUnwindSafe(|| import(&x, Some(pack()), &opts())));
            assert!(back.is_ok(), "re-import of exported {label} mutant panicked");
        }
        Ok(Err(e)) => {
            assert!(e.code.starts_with("import."), "{label}: non-import error code {}", e.code);
            assert!(!e.diagnostics.is_empty(), "{label}: error without diagnostics");
        }
    }
}

#[test]
// @spec CAP-02#11.6
fn malformed_inputs_never_panic() {
    let xml = moonlaif_xml();
    let json = moonlaif_json();
    let code = code::encode(RICH_XML);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..150 {
        must_not_panic(&mutate(RICH_XML, &mut rng), "rich xml");
    }
    for _ in 0..40 {
        must_not_panic(&mutate(&xml, &mut rng), "moonlaif xml");
    }
    for _ in 0..40 {
        must_not_panic(&mutate(&json, &mut rng), "moonlaif json");
    }
    for _ in 0..150 {
        must_not_panic(&mutate(&code, &mut rng), "share code");
    }
    // Systematic truncation of the small inputs at every 7th char boundary.
    for (label, s) in [("rich xml", RICH_XML), ("share code", code.as_str())] {
        for (n, (i, _)) in s.char_indices().enumerate() {
            if n % 7 == 0 {
                must_not_panic(&s[..i], label);
            }
        }
    }
}

#[test]
// @spec CAP-02#9, CAP-02#11.6
fn malformed_inputs_report_specific_codes() {
    let cases: &[(&str, &str)] = &[
        ("", "import.unknown_format"),
        ("   \n\t ", "import.unknown_format"),
        ("hello world!", "import.unknown_format"),
        ("<PathOfBuilding2><Build>", "import.xml_malformed"),
        ("<PathOfBuilding2><Build></Items></PathOfBuilding2>", "import.xml_malformed"),
        ("<<<", "import.xml_malformed"),
        ("<Other/>", "import.unknown_format"),
        ("{\"character\": ", "import.json_malformed"),
        ("[1, 2, 3]", "import.unknown_format"),
        ("{\"name\": \"x\"}", "import.unknown_format"),
        ("{\"character\": {\"class\": \"Witch3\", \"equipment\": []}}", "import.wrong_realm"),
        ("AAAA", "import.code_inflate_failed"),
        ("eJzLSM3JyVcozy_KSQEAGgsEXQ==", "import.xml_malformed"), // zlib("hello world"): a code whose payload is not XML
    ];
    for (input, want) in cases {
        let e = import(input, Some(pack()), &opts()).expect_err(input);
        assert_eq!(&e.code, want, "input {input:?}: {e}");
        assert_eq!(e.diagnostics[0].code, e.code);
        assert_eq!(e.diagnostics[0].cap, "CAP-02");
    }
    // A share code that inflates to non-UTF-8 bytes.
    let bad = {
        use base64::Engine;
        use std::io::Write;
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&[0xff, 0xfe, 0x00, 0x80]).unwrap();
        base64::engine::general_purpose::URL_SAFE.encode(enc.finish().unwrap())
    };
    assert_eq!(import(&bad, None, &opts()).unwrap_err().code, "import.code_inflate_failed");
}
