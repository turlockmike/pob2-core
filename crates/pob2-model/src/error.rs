//! Import failure: the input as a whole could not become a BuildDoc (CAP-02 §9, CAP-11 §9 `import`).

use pob2_data::Diagnostic;
use std::fmt;

pub const CAP: &str = "CAP-02";

/// Structured import error. `code` is the dotted CAP-02 code of the first error
/// (`import.xml_malformed`, `import.poe1_build`, ...); `diagnostics` holds every error found.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportError {
    pub code: String,
    pub message: String,
    pub diagnostics: Vec<Diagnostic>,
}

impl ImportError {
    // @spec CAP-02#9, README#5.3
    pub fn new(code: &str, subject: &str, message: impl Into<String>) -> ImportError {
        let message = message.into();
        ImportError { code: code.to_owned(), diagnostics: vec![Diagnostic::error(code, CAP, subject, message.clone())], message }
    }
    // @spec CAP-02#9, README#5.3
    pub fn at(mut self, location: impl Into<String>) -> ImportError {
        if let Some(d) = self.diagnostics.last_mut() {
            d.location = Some(location.into());
        }
        self
    }
}

impl fmt::Display for ImportError {
    // @spec CAP-02#9, README#5.3
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ImportError {}

/// Shorthand constructors for CAP-02 diagnostics.
pub(crate) mod diag {
    use super::CAP;
    use pob2_data::Diagnostic;

    // @spec CAP-02#9, README#5.3
    pub fn error(code: &str, subject: impl Into<String>, msg: impl Into<String>, loc: impl Into<String>) -> Diagnostic {
        Diagnostic::error(code, CAP, subject, msg).at(loc)
    }
    // @spec CAP-02#9, README#5.3
    pub fn warning(code: &str, subject: impl Into<String>, msg: impl Into<String>, loc: impl Into<String>) -> Diagnostic {
        Diagnostic::warning(code, CAP, subject, msg).at(loc)
    }
    // @spec CAP-02#9, README#5.3
    pub fn info(code: &str, subject: impl Into<String>, msg: impl Into<String>, loc: impl Into<String>) -> Diagnostic {
        Diagnostic::info(code, CAP, subject, msg).at(loc)
    }
}
