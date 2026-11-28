//! The one diagnostics shape shared by every capability (docs/specs/README.md §5.3):
//! `{ code, severity: error|warning|info, cap, subject, message, location?, data? }`.

use serde::{Deserialize, Serialize};

/// Severity of a [`Diagnostic`]. `error`: the affected subject is not trustworthy;
/// `warning`: modelled with a known gap; `info`: advisory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    // @spec README#5.3
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        }
    }
}

/// Structured record of anything not fully understood or not modelled (C3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Diagnostic {
    /// Dotted, stable code, e.g. `import.unknown_base`, `data.duplicate_key`.
    pub code: String,
    pub severity: Severity,
    /// Capability that raised it, e.g. `CAP-01`.
    pub cap: String,
    /// The entity the diagnostic is about (node id, gem id, item slot, file, ...).
    pub subject: String,
    pub message: String,
    /// Where in the input the problem is, e.g. `equipment[3].explicitMods[2]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// Structured detail. JSON objects use sorted keys (serde_json BTreeMap), so output is deterministic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl Diagnostic {
    // @spec README#5.3
    pub fn new(
        code: impl Into<String>,
        severity: Severity,
        cap: impl Into<String>,
        subject: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Diagnostic {
            code: code.into(),
            severity,
            cap: cap.into(),
            subject: subject.into(),
            message: message.into(),
            location: None,
            data: None,
        }
    }
    // @spec README#5.3
    pub fn error(code: impl Into<String>, cap: impl Into<String>, subject: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, Severity::Error, cap, subject, message)
    }
    // @spec README#5.3
    pub fn warning(code: impl Into<String>, cap: impl Into<String>, subject: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, Severity::Warning, cap, subject, message)
    }
    // @spec README#5.3
    pub fn info(code: impl Into<String>, cap: impl Into<String>, subject: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, Severity::Info, cap, subject, message)
    }
    // @spec README#5.3
    pub fn at(mut self, location: impl Into<String>) -> Self {
        self.location = Some(location.into());
        self
    }
    // @spec README#5.3
    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        self.data = Some(data);
        self
    }
    // @spec README#5.3
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

/// Count diagnostics by severity: `(errors, warnings, infos)`.
// @spec README#5.3
pub fn severity_counts(diags: &[Diagnostic]) -> (usize, usize, usize) {
    let mut c = (0, 0, 0);
    for d in diags {
        match d.severity {
            Severity::Error => c.0 += 1,
            Severity::Warning => c.1 += 1,
            Severity::Info => c.2 += 1,
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // @spec README#5.3
    fn serializes_spec_shape() {
        let d = Diagnostic::warning("data.duplicate_key", "CAP-01", "gems:X", "dup").at("Data/Gems.lua");
        let s = serde_json::to_string(&d).unwrap();
        assert_eq!(
            s,
            r#"{"code":"data.duplicate_key","severity":"warning","cap":"CAP-01","subject":"gems:X","message":"dup","location":"Data/Gems.lua"}"#
        );
        let back: Diagnostic = serde_json::from_str(&s).unwrap();
        assert_eq!(back, d);
        assert_eq!(severity_counts(&[d]), (0, 1, 0));
    }
}
