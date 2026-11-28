//! PoB2 share codes (CAP-02 §5, §7): `base64url(zlib(xml))`.
//!
//! Decode: strip whitespace, map `-`→`+` and `_`→`/`, base64-decode (padding optional),
//! zlib-inflate. Encode: deflate, base64 with `=` padding (as PoB writes it), map back.

use crate::error::ImportError;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::{Read, Write};

/// Inflated share codes larger than this are rejected (zip-bomb guard).
pub const MAX_INFLATED_BYTES: u64 = 64 * 1024 * 1024;

const URL_SAFE_LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true),
);
const URL_SAFE_PADDED: GeneralPurpose = GeneralPurpose::new(&alphabet::URL_SAFE, GeneralPurposeConfig::new().with_encode_padding(true));

/// True if `c` may appear in a share code (base64url alphabet, standard `+`/`/`, padding).
// @spec CAP-02#5
pub fn is_code_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '/' | '=')
}

/// Decode a share code to the bytes of the XML it carries.
// @spec CAP-02#5
pub fn decode_bytes(code: &str) -> Result<Vec<u8>, ImportError> {
    let cleaned: String = code
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    if cleaned.is_empty() {
        return Err(ImportError::new("import.unknown_format", "input", "empty build code"));
    }
    if let Some(bad) = cleaned.chars().find(|&c| !is_code_char(c)) {
        return Err(ImportError::new("import.code_inflate_failed", "code", format!("invalid character {bad:?} in build code")));
    }
    let trimmed = cleaned.trim_end_matches('=');
    let compressed = URL_SAFE_LENIENT
        .decode(trimmed)
        .map_err(|e| ImportError::new("import.code_inflate_failed", "code", format!("base64 decode failed: {e}")))?;
    let mut out = Vec::new();
    ZlibDecoder::new(compressed.as_slice())
        .take(MAX_INFLATED_BYTES + 1)
        .read_to_end(&mut out)
        .map_err(|e| ImportError::new("import.code_inflate_failed", "code", format!("zlib inflate failed: {e}")))?;
    if out.len() as u64 > MAX_INFLATED_BYTES {
        return Err(ImportError::new("import.code_inflate_failed", "code", "inflated build code exceeds 64 MiB"));
    }
    Ok(out)
}

/// Decode a share code to XML text.
// @spec CAP-02#5
pub fn decode(code: &str) -> Result<String, ImportError> {
    let bytes = decode_bytes(code)?;
    String::from_utf8(bytes).map_err(|_| ImportError::new("import.code_inflate_failed", "code", "inflated build code is not UTF-8"))
}

/// Encode XML text as a share code (deflate → base64url, no line breaks).
// @spec CAP-02#5, CAP-02#7
pub fn encode(xml: &str) -> String {
    let mut enc = ZlibEncoder::new(Vec::with_capacity(xml.len() / 4), Compression::default());
    // Writing into a Vec cannot fail.
    enc.write_all(xml.as_bytes()).expect("deflate into Vec");
    let compressed = enc.finish().expect("deflate into Vec");
    URL_SAFE_PADDED.encode(compressed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // @spec CAP-02#5, CAP-02#7, CAP-02#11.4
    fn round_trip_is_byte_exact() {
        let xml = "<?xml version=\"1.0\"?>\n<PathOfBuilding2><Build level=\"97\"/>ünïcödé</PathOfBuilding2>";
        let code = encode(xml);
        assert!(code.chars().all(is_code_char));
        assert!(!code.contains('+') && !code.contains('/') && !code.contains('\n'));
        assert_eq!(decode(&code).unwrap(), xml);
        // Whitespace and standard alphabet / missing padding are tolerated.
        let messy: String = code.trim_end_matches('=').replace('-', "+").replace('_', "/");
        let spaced = format!("  {}\n{}  ", &messy[..10], &messy[10..]);
        assert_eq!(decode(&spaced).unwrap(), xml);
    }

    #[test]
    // @spec CAP-02#5, CAP-02#9, CAP-02#11.6
    fn malformed_codes_are_errors() {
        assert_eq!(decode("").unwrap_err().code, "import.unknown_format");
        assert_eq!(decode("!!!").unwrap_err().code, "import.code_inflate_failed");
        assert_eq!(decode("AAAA").unwrap_err().code, "import.code_inflate_failed");
        assert_eq!(decode("A").unwrap_err().code, "import.code_inflate_failed");
    }
}
