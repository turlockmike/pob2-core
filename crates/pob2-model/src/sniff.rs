//! Content-based input format detection (CAP-02 §5): `<PathOfBuilding2` ⇒ XML, JSON object with a
//! `passives` array and no character keys ⇒ GGG Build Planner `.build`, other JSON ⇒ GGG character
//! JSON, base64url text ⇒ share code. PoE1 `<PathOfBuilding>` is rejected.

use crate::code::is_code_char;
use crate::doc::SourceFormat;
use crate::error::ImportError;
use crate::xmltree;

/// Strip a UTF-8 BOM and surrounding whitespace.
// @spec CAP-02#5
pub fn clean_input(input: &str) -> &str {
    input.strip_prefix('\u{feff}').unwrap_or(input).trim()
}

/// Detect the format of `input`. Errors: `import.poe1_build`, `import.xml_malformed`
/// (XML whose prolog does not parse), `import.unknown_format`.
// @spec CAP-02#5
pub fn sniff(input: &str) -> Result<SourceFormat, ImportError> {
    let s = clean_input(input);
    if s.is_empty() {
        return Err(ImportError::new("import.unknown_format", "input", "input is empty"));
    }
    if s.starts_with('<') {
        return match xmltree::root_name(s)?.as_deref() {
            Some("PathOfBuilding2") => Ok(SourceFormat::Xml),
            Some("PathOfBuilding") => Err(ImportError::new(
                "import.poe1_build",
                "xml",
                "this is a Path of Building (PoE1) build; only PathOfBuilding2 is supported",
            )),
            Some(other) => Err(ImportError::new("import.unknown_format", "xml", format!("unknown XML root element <{other}>"))),
            None => Err(ImportError::new("import.xml_malformed", "xml", "no root element")),
        };
    }
    if s.starts_with('{') || s.starts_with('[') {
        // Unparsable JSON stays GggJson so its importer reports `import.json_malformed`.
        let build = s.starts_with('{') && serde_json::from_str::<serde_json::Value>(s).is_ok_and(|v| crate::ggg_build::is_ggg_build(&v));
        return Ok(if build { SourceFormat::GggBuild } else { SourceFormat::GggJson });
    }
    if s.chars().all(|c| is_code_char(c) || c.is_whitespace()) {
        return Ok(SourceFormat::Code);
    }
    Err(ImportError::new("import.unknown_format", "input", "input is neither PoB2 XML, GGG character JSON nor a PoB2 build code"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // @spec CAP-02#5, CAP-02#11.5
    fn three_file_sniff() {
        // v0 `test_sniff`: each of XML, JSON and code detected exactly once.
        let inputs = [
            "<?xml version=\"1.0\"?>\n<PathOfBuilding2><Build/></PathOfBuilding2>",
            "{\"character\": {\"class\": \"Witch3\"}}",
            "eNqzCXBJLEnMSbSzCcgvzSvJLwIAHxsEtQ==",
        ];
        let got: Vec<_> = inputs.iter().map(|i| sniff(i).unwrap()).collect();
        assert_eq!(got, [SourceFormat::Xml, SourceFormat::GggJson, SourceFormat::Code]);
        assert_eq!(sniff("\u{feff}  <PathOfBuilding2/>").unwrap(), SourceFormat::Xml);
        assert_eq!(sniff("<!-- hi --><PathOfBuilding2/>").unwrap(), SourceFormat::Xml);
    }

    #[test]
    // @spec CAP-02#5, CAP-02#6.3
    fn build_planner_sniff() {
        let build = r#"{"name": "b", "ascendancy": "Mercenary3", "passives": [{"id": "attributes107"}], "skills": []}"#;
        assert_eq!(sniff(build).unwrap(), SourceFormat::GggBuild);
        assert_eq!(sniff("\u{feff}{\"passives\": []}").unwrap(), SourceFormat::GggBuild);
        // A bare character object also has `passives` (an object): still character JSON.
        assert_eq!(sniff(r#"{"class": "Witch3", "passives": {"hashes": []}, "equipment": []}"#).unwrap(), SourceFormat::GggJson);
        assert_eq!(sniff(r#"{"character": {"class": "Witch3"}, "passives": []}"#).unwrap(), SourceFormat::GggJson);
        // Malformed JSON keeps the character-JSON route (its importer reports json_malformed).
        assert_eq!(sniff(r#"{"passives": ["#).unwrap(), SourceFormat::GggJson);
    }

    #[test]
    // @spec CAP-02#5, CAP-02#9, CAP-02#11.6
    fn rejects_poe1_and_garbage() {
        assert_eq!(sniff("<PathOfBuilding><Build/></PathOfBuilding>").unwrap_err().code, "import.poe1_build");
        assert_eq!(sniff("<Other/>").unwrap_err().code, "import.unknown_format");
        assert_eq!(sniff("").unwrap_err().code, "import.unknown_format");
        assert_eq!(sniff("hello world!").unwrap_err().code, "import.unknown_format");
        assert_eq!(sniff("<<<").unwrap_err().code, "import.xml_malformed");
    }
}
