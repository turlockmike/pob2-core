//! Request params of the Phase 0 methods (CAP-11 §7.2). Unknown members are tolerated.

use crate::protocol::ErrorObject;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Params of methods that take none (`capabilities`, `hello`, `ping`, `builds`, `selftest`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmptyParams {}

/// `load`: exactly one of `xml`, `code`, `json` or `build` (string), plus optional `name`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoadParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Which input member a `load` carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadSource {
    Xml,
    Code,
    Json,
    Build,
}

impl LoadSource {
    /// v0 `info.source` value.
    // @spec CAP-11#7.2
    pub fn as_str(self) -> &'static str {
        match self {
            LoadSource::Xml => "xml",
            LoadSource::Code => "code",
            LoadSource::Json => "json",
            LoadSource::Build => "build",
        }
    }
}

impl LoadParams {
    /// The single input and its kind; `bad_args` unless exactly one is given.
    // @spec CAP-11#7.2
    pub fn input(&self) -> Result<(LoadSource, &str), ErrorObject> {
        let given: Vec<(LoadSource, &str)> = [
            (LoadSource::Xml, &self.xml),
            (LoadSource::Code, &self.code),
            (LoadSource::Json, &self.json),
            (LoadSource::Build, &self.build),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.as_deref().map(|s| (k, s)))
        .collect();
        match given[..] {
            [one] => Ok(one),
            [] => Err(ErrorObject::bad_args("load needs xml, code, json or build")),
            _ => Err(ErrorObject::bad_args("load needs exactly one of xml, code, json or build")),
        }
    }
}

/// Methods acting on one build (`info`, `inspect`, `groups`, …): `build` omitted = most
/// recently loaded (v0 single-build semantics).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BuildParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

/// `drop`: forget a loaded build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DropParams {
    pub build: String,
}

/// `cancel`: the `id` of an in-flight request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CancelParams {
    pub id: crate::protocol::RpcId,
}

/// `schema`: optional type or method name filter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SchemaParams {
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
}
