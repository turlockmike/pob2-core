//! pob2-model — canonical BuildDoc, format sniffing, GGG Character JSON / GGG Build Planner
//! `.build` / PoB2 XML / share-code import and export (CAP-02). Pure Rust: no GUI, network or
//! filesystem access.

pub mod clipboard;
pub mod code;
pub mod doc;
pub mod error;
pub mod ggg;
pub mod ggg_build;
pub mod itemtext;
pub mod pob_xml;
pub mod quest;
pub mod resolve;
pub mod sniff;
pub mod xmltree;

pub use doc::*;
pub use error::ImportError;
pub use sniff::sniff;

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
// @spec CAP-02#5, CAP-02#6.1, CAP-02#6.2, CAP-02#6.3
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
            return ggg::import(text, pack, opts);
        }
        SourceFormat::GggBuild => {
            let pack = pack.ok_or_else(|| ImportError::new("import.pack_required", "build", "GGG .build import needs a Data Pack"))?;
            return ggg_build::import(text, pack);
        }
    };
    if let Some(pack) = pack {
        resolve::resolve(&mut doc, pack);
    }
    Ok(doc)
}

/// Export as PoB2 XML.
// @spec CAP-02#7
pub fn export_xml(doc: &BuildDoc) -> String {
    pob_xml::export(doc)
}

/// Export as a PoB2 share code.
// @spec CAP-02#5, CAP-02#7
pub fn export_code(doc: &BuildDoc) -> String {
    code::encode(&pob_xml::export(doc))
}

/// Export as GGG in-game Build Planner `.build` JSON (`Documents/My Games/Path of Exile 2/
/// BuildPlanner/*.build`). Needs the pack to map node hashes to tree `stringId`s.
// @spec CAP-02#7
pub fn export_ggg_build(doc: &BuildDoc, pack: &Pack) -> String {
    ggg_build::export(doc, pack)
}
