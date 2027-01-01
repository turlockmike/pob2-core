//! pob2-model — canonical BuildDoc, format sniffing, GGG Character JSON / GGG Build Planner
//! `.build` / PoB2 XML / share-code import and export (CAP-02). Pure Rust: no GUI, network or
//! filesystem access.

#![forbid(unsafe_code)]

pub mod clipboard;
pub mod code;
pub mod doc;
pub mod error;
pub mod ggg;
pub mod ggg_build;
pub mod itemtext;
pub mod listings;
pub mod pob_xml;
pub mod quest;
pub mod resolve;
pub mod sniff;
pub mod squire;
pub mod xmltree;

pub use doc::*;
pub use error::ImportError;
pub use ggg::merge_character_sync;
pub use sniff::sniff;
pub use squire::attach_squire_gear_json;

use pob2_data::Pack;

/// Import flags (CAP-02 §8).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportOptions {
    /// Force a format instead of sniffing.
    pub format: Option<SourceFormat>,
    /// PoB `charImportItemsIgnoreWeaponSwap` (default off).
    pub ignore_weapon_swap: bool,
}

/// Import any supported input. GGG JSON and `.build` need a pack; XML/code resolve against it
/// when given.
pub fn import(input: &str, pack: Option<&Pack>, opts: &ImportOptions) -> Result<BuildDoc, ImportError> {
    let text = sniff::clean_input(input);
    let format = match opts.format {
        Some(f) => f,
        None => sniff(text)?,
    };
    let mut doc = match format {
        SourceFormat::Xml => pob_xml::import(text, SourceFormat::Xml)?,
        SourceFormat::Code => pob_xml::import(&code::decode(text)?, SourceFormat::Code)?,
        SourceFormat::GggJson => {
            let pack = pack.ok_or_else(|| ImportError::new("import.pack_required", "json", "GGG JSON import needs a Data Pack"))?;
            let doc = ggg::import(text, pack, opts)?;
            return require_supported_game(doc);
        }
        SourceFormat::GggBuild => {
            let pack = pack.ok_or_else(|| ImportError::new("import.pack_required", "build", "GGG .build import needs a Data Pack"))?;
            return ggg_build::import(text, pack);
        }
    };
    doc = require_supported_game(doc)?;
    if let Some(pack) = pack {
        resolve::resolve(&mut doc, pack);
    }
    Ok(doc)
}

/// Refuse a build made for PoE2 0.x. Its passive tree, gems and items differ from 1.0, so results
/// would look plausible and be wrong. Input that states no version is taken as current.
fn require_supported_game(doc: BuildDoc) -> Result<BuildDoc, ImportError> {
    let old = |v: &str, sep: char| v.trim().split(sep).next() == Some("0");
    let stated = match doc.game_version.as_deref() {
        Some(v) if old(v, '.') => v.to_owned(),
        _ if old(&doc.tree_version, '_') => doc.tree_version.replace('_', "."),
        _ => return Ok(doc),
    };
    Err(ImportError::new(
        "import.unsupported_game",
        &stated,
        format!("this build is for Path of Exile 2 {stated}, but only 1.0 and later is supported; update it to the 1.0 passive tree in Path of Building 2 (or import the character again) and export it"),
    ))
}

/// Export as PoB2 XML.
pub fn export_xml(doc: &BuildDoc) -> String {
    pob_xml::export(doc)
}

/// Export as a PoB2 share code.
pub fn export_code(doc: &BuildDoc) -> String {
    code::encode(&pob_xml::export(doc))
}

/// Export as GGG in-game Build Planner `.build` JSON (`Documents/My Games/Path of Exile 2/
/// BuildPlanner/*.build`). Needs the pack to map node hashes to tree `stringId`s.
pub fn export_ggg_build(doc: &BuildDoc, pack: &Pack) -> String {
    ggg_build::export(doc, pack)
}

#[cfg(test)]
mod supported_game_tests {
    use super::*;

    fn xml(tree: &str) -> String {
        format!(r#"<PathOfBuilding2><Build level="10" className="Witch" ascendClassName="None" mainSocketGroup="1"/><Tree activeSpec="1"><Spec {tree} classId="3" ascendClassId="0" nodes=""/></Tree></PathOfBuilding2>"#)
    }

    #[test]
    fn a_build_on_a_0_x_tree_is_refused() {
        let opts = ImportOptions::default();
        for v in ["0_1", "0_5"] {
            let e = import(&xml(&format!(r#"treeVersion="{v}""#)), None, &opts).unwrap_err();
            assert_eq!(e.code, "import.unsupported_game");
            assert!(e.message.contains(&v.replace('_', ".")), "{}", e.message);
        }
        assert_eq!(import(&xml(r#"treeVersion="1_0""#), None, &opts).unwrap().tree_version, "1_0");
        assert!(import(&xml(""), None, &opts).is_ok(), "no stated version is taken as current");
    }

    #[test]
    fn a_share_code_on_a_0_x_tree_is_refused() {
        let e = import(&code::encode(&xml(r#"treeVersion="0_5""#)), None, &ImportOptions::default()).unwrap_err();
        assert_eq!(e.code, "import.unsupported_game");
    }

    #[test]
    fn a_character_from_a_0_x_client_is_refused() {
        let mut doc = BuildDoc::empty(SourceFormat::GggJson, "1_0");
        doc.game_version = Some("0.5.5g".into());
        assert_eq!(require_supported_game(doc).unwrap_err().code, "import.unsupported_game");
    }
}
