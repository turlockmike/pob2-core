//! Result objects of the Phase 0 methods and the server notifications (CAP-11 §5.2, §6.2–§6.4,
//! §7, §11). Every result carries `schema` (`pob2/1`), `pack_hash` when a pack is loaded, and
//! `diagnostics` (CAP-11 §6.3). Results derived from build state echo `build_id` /
//! `snapshot_id` (CAP-11 §5.2 Identity). v0 key names (`treeVersion`, `includeInFullDPS`, …)
//! are kept verbatim.

use crate::protocol::{PROTOCOL, SCHEMA, VERSION};
use pob2_data::{Diagnostic, Pack};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// @spec CAP-11#5.2, CAP-11#6.3
pub(crate) fn schema_tag() -> String {
    SCHEMA.to_owned()
}

/// Build identity echoed by every build-derived result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Identity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    /// Edit-session id (inside edit sessions only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

impl Identity {
    // @spec CAP-11#5.2
    pub fn build(build_id: impl Into<String>, snapshot_id: impl Into<String>) -> Identity {
        Identity { build_id: Some(build_id.into()), snapshot_id: Some(snapshot_id.into()), ..Identity::default() }
    }
}

/// Host platform (`capabilities.platform`, `selftest.platform`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Platform {
    /// `linux`, `macos`, `windows`, …
    pub os: String,
    /// `x86_64`, `aarch64`, …
    pub arch: String,
    /// Rust target triple, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

impl Platform {
    /// The platform this binary was compiled for.
    // @spec CAP-11#5.2
    pub fn current() -> Platform {
        let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
        let env = if cfg!(target_env = "gnu") {
            "gnu"
        } else if cfg!(target_env = "musl") {
            "musl"
        } else if cfg!(target_env = "msvc") {
            "msvc"
        } else {
            ""
        };
        let target = match (os, env) {
            ("linux", e) if !e.is_empty() => Some(format!("{arch}-unknown-linux-{e}")),
            ("macos", _) => Some(format!("{arch}-apple-darwin")),
            ("windows", e) if !e.is_empty() => Some(format!("{arch}-pc-windows-{e}")),
            _ => None,
        };
        Platform { os: os.to_owned(), arch: arch.to_owned(), target }
    }
}

/// Request limits advertised in `capabilities.limits`; exceeding them ⇒ `bad_args`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Limits {
    pub max_request_bytes: u64,
    pub max_batch: u32,
}

impl Default for Limits {
    /// 64 MiB requests (room for multi-MB GGG JSON), 64-element batches.
    // @spec CAP-11#5.2
    fn default() -> Limits {
        Limits { max_request_bytes: 64 * 1024 * 1024, max_batch: 64 }
    }
}

/// `capabilities` / `hello`: the handshake every client runs first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CapabilitiesResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    /// `pob2-rpc/1`.
    pub protocol: String,
    /// Wire schemas spoken, e.g. `["pob2/1"]`.
    pub schemas: Vec<String>,
    pub methods: Vec<String>,
    /// Optional features (open set; see `KNOWN_FEATURES`).
    pub features: Vec<String>,
    pub version: String,
    pub pack_hash: String,
    pub tree_versions: Vec<String>,
    pub platform: Platform,
    /// `stdio`, `unix-socket`, `named-pipe`, `loopback-http`, `loopback-ws`, `in-process`.
    pub transport: String,
    pub limits: Limits,
    /// Advertised `export` formats (e.g. `["xml", "code", "build"]`); omitted when not advertised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_formats: Option<Vec<String>>,
    /// Advertised `load` input members (e.g. `["xml", "code", "json", "build"]`); omitted when not advertised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_formats: Option<Vec<String>>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

impl CapabilitiesResult {
    /// Phase 0 capabilities: [`crate::PHASE0_METHODS`], no optional features.
    // @spec CAP-11#5.2
    pub fn phase0(pack_hash: impl Into<String>, tree_versions: Vec<String>, transport: impl Into<String>) -> CapabilitiesResult {
        CapabilitiesResult {
            schema: schema_tag(),
            protocol: PROTOCOL.to_owned(),
            schemas: vec![SCHEMA.to_owned()],
            methods: crate::PHASE0_METHODS.iter().map(|m| (*m).to_owned()).collect(),
            features: Vec::new(),
            version: VERSION.to_owned(),
            pack_hash: pack_hash.into(),
            tree_versions,
            platform: Platform::current(),
            transport: transport.into(),
            limits: Limits::default(),
            export_formats: None,
            load_formats: None,
            diagnostics: Vec::new(),
        }
    }
    /// Capabilities for a loaded pack (Phase 0 method set).
    // @spec CAP-11#5.2
    pub fn for_pack(pack: &Pack, transport: impl Into<String>) -> CapabilitiesResult {
        CapabilitiesResult::phase0(pack.pack_hash(), pack.tree_versions().map(str::to_owned).collect(), transport)
    }
    /// Phase 1 capabilities: Phase 0 plus [`crate::PHASE1_METHODS`] and [`crate::PHASE1_FEATURES`].
    // @spec CAP-11#5.2, CAP-11#5.3, CAP-11#6.4
    pub fn phase1(pack: &Pack, transport: impl Into<String>) -> CapabilitiesResult {
        let mut caps = CapabilitiesResult::for_pack(pack, transport);
        caps.methods.extend(crate::PHASE1_METHODS.iter().map(|m| (*m).to_owned()));
        caps.features.extend(crate::PHASE1_FEATURES.iter().map(|f| (*f).to_owned()));
        caps
    }
    /// Phase 2 capabilities: Phase 1 plus [`crate::PHASE2_METHODS`] (no new feature).
    // @spec CAP-11#5.2, CAP-11#7.2
    pub fn phase2(pack: &Pack, transport: impl Into<String>) -> CapabilitiesResult {
        let mut caps = CapabilitiesResult::phase1(pack, transport);
        caps.methods.extend(crate::PHASE2_METHODS.iter().map(|m| (*m).to_owned()));
        caps
    }
    // @spec CAP-11#5.2
    pub fn has_feature(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }
    /// True when `method` is advertised and its feature (if gated) is too (TS `supports`).
    // @spec CAP-11#5.2
    pub fn supports(&self, method: &str) -> bool {
        matches!(method, "capabilities" | "hello")
            || (self.methods.iter().any(|m| m == method) && crate::method_feature(method).is_none_or(|f| self.has_feature(f)))
    }
    /// `None` when compatible with this SDK's protocol/schema majors, else a `version` error
    /// carrying `sdk.schema_mismatch` (TS `checkCompatibility`).
    // @spec CAP-11#5.2
    pub fn check_compatibility(&self) -> Option<crate::ErrorObject> {
        let proto_ok = crate::same_major(&self.protocol, PROTOCOL);
        let schema_ok = self.schemas.iter().any(|s| crate::same_major(s, SCHEMA));
        if proto_ok && schema_ok {
            return None;
        }
        let message = format!(
            "server speaks protocol {} / schemas [{}]; this SDK requires {PROTOCOL} / {SCHEMA}",
            self.protocol,
            self.schemas.join(", ")
        );
        Some(crate::ErrorObject::new(crate::ErrorCode::Version, message.clone()).with_data(serde_json::json!({
            "diagnostic": Diagnostic::error("sdk.schema_mismatch", "CAP-11", "capabilities", message),
            "server": { "protocol": self.protocol, "schemas": self.schemas, "version": self.version },
            "sdk": { "protocol": PROTOCOL, "schema": SCHEMA, "version": VERSION },
        })))
    }
}

/// `ping` (v0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PingResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    pub pong: bool,
    pub version: String,
    pub boot_ms: f64,
    pub workers: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `info` (v0 keys plus Rust identity); also the result of `load`, `allocate`, `deallocate`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InfoResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    /// Input kind: `xml`, `code` or `json` (v0).
    pub source: String,
    /// Import time in ms (v0 `load_ms`).
    pub load_ms: f64,
    pub class: String,
    /// Ascendancy display name, `None` when the build has none (PoB `curAscendClassName`).
    pub ascendancy: String,
    pub level: u32,
    #[serde(rename = "treeVersion")]
    pub tree_version: String,
    /// Allocated passives excluding class/ascendancy start nodes.
    #[serde(rename = "allocatedNodes")]
    pub allocated_nodes: u32,
    /// 1-based main socket group.
    #[serde(rename = "mainSocketGroup")]
    pub main_socket_group: u32,
    /// First gem of the main group.
    #[serde(rename = "mainSkill", default, skip_serializing_if = "Option::is_none")]
    pub main_skill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `load` returns `info` for the new build.
pub type LoadResult = InfoResult;

/// The `build` block of a `summary` (CAP-11 §6.4): the v0 build reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BuildSummaryRef {
    pub source: String,
    pub load_ms: f64,
    pub class: String,
    pub ascendancy: String,
    pub level: u32,
    #[serde(rename = "treeVersion")]
    pub tree_version: String,
    #[serde(rename = "allocatedNodes")]
    pub allocated_nodes: u32,
    #[serde(rename = "mainSocketGroup")]
    pub main_socket_group: u32,
    #[serde(rename = "mainSkill", default, skip_serializing_if = "Option::is_none")]
    pub main_skill: Option<String>,
}

impl From<&InfoResult> for BuildSummaryRef {
    // @spec CAP-11#6.4
    fn from(i: &InfoResult) -> BuildSummaryRef {
        BuildSummaryRef {
            source: i.source.clone(),
            load_ms: i.load_ms,
            class: i.class.clone(),
            ascendancy: i.ascendancy.clone(),
            level: i.level,
            tree_version: i.tree_version.clone(),
            allocated_nodes: i.allocated_nodes,
            main_socket_group: i.main_socket_group,
            main_skill: i.main_skill.clone(),
        }
    }
}

/// Resolution status of one pack reference in `inspect` (CAP-02 §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ResolutionStatus {
    Resolved,
    Unresolved,
    /// Not checked against a pack.
    Unchecked,
}

impl From<pob2_model::Res> for ResolutionStatus {
    // @spec CAP-11#6.2
    fn from(r: pob2_model::Res) -> ResolutionStatus {
        match r {
            pob2_model::Res::Resolved => ResolutionStatus::Resolved,
            pob2_model::Res::Unresolved => ResolutionStatus::Unresolved,
            pob2_model::Res::Unchecked => ResolutionStatus::Unchecked,
        }
    }
}

impl ResolutionStatus {
    /// Combined status: unresolved if any part is, else unchecked if any is, else resolved.
    // @spec CAP-11#6.2
    pub fn all(parts: impl IntoIterator<Item = ResolutionStatus>) -> ResolutionStatus {
        parts.into_iter().max_by_key(|s| match s {
            ResolutionStatus::Resolved => 0,
            ResolutionStatus::Unchecked => 1,
            ResolutionStatus::Unresolved => 2,
        })
        .unwrap_or(ResolutionStatus::Resolved)
    }
}

/// `inspect.items[]`: one equipped item or socketed jewel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InspectItem {
    /// PoB slot (`Weapon 1`, `Flask 2`, `Jewel 7960`, …).
    pub slot: String,
    /// Display name (`Title, Base` or `Prefix Base Suffix`).
    pub name: String,
    pub base: String,
    /// `NORMAL`, `MAGIC`, `RARE`, `UNIQUE`, `RELIC`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rarity: Option<String>,
    /// Base (and, for uniques, unique) resolution.
    pub status: ResolutionStatus,
    /// Weapon set of the slot: 0 = both, 1 / 2 = Weapon Set I / II (Phase 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_set: Option<u8>,
    /// In the evaluated env for the active weapon set; flasks / charms: enabled (Phase 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    /// Modifier lines with scope, section and parse status (Phase 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<crate::phase1::ItemLineInfo>>,
    /// Engine-computed local values (defences, Spirit, weapon damage, requirements), verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computed: Option<std::collections::BTreeMap<String, Option<f64>>>,
    /// Socketed augments of this item (Phase 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runes: Option<Vec<crate::phase1::InspectItemRune>>,
}

/// `inspect.runes[]`: one socketed augment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InspectRune {
    pub slot: String,
    /// 0-based socket index.
    pub index: u32,
    pub name: String,
    pub status: ResolutionStatus,
}

/// `inspect.gems[]`: one gem of a socket group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InspectGem {
    /// 1-based socket group.
    pub group: u32,
    /// Pack gem id (`Metadata/Items/Gems/…`), or the imported id when unresolved.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Selected minion (spectre / companion id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minion: Option<String>,
    pub status: ResolutionStatus,
}

/// `inspect.tree`: allocation summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InspectTree {
    pub version: String,
    pub allocated: u32,
    /// Nodes bound to weapon set 1 / 2.
    pub ws1: u32,
    pub ws2: u32,
    /// Allocated hashes not in the tree.
    pub unknown: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jewels: Option<u32>,
}

/// `inspect.config[]`: one config input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InspectConfig {
    pub var: String,
    pub value: serde_json::Value,
    pub status: ResolutionStatus,
}

/// `inspect`: items, runes, gems, tree allocation and config with resolution status per id.
/// Shape grows additively by phase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InspectResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub items: Vec<InspectItem>,
    /// Flasks / charms as separate lists (servers may instead keep them in `items` by slot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flasks: Option<Vec<InspectItem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charms: Option<Vec<InspectItem>>,
    pub runes: Vec<InspectRune>,
    pub gems: Vec<InspectGem>,
    pub tree: InspectTree,
    pub config: Vec<InspectConfig>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `groups[]` (v0 shape): one socket group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupInfo {
    /// 1-based.
    pub index: u32,
    pub label: String,
    /// Item slot the group belongs to (`""` when none).
    pub slot: String,
    pub enabled: bool,
    #[serde(rename = "includeInFullDPS")]
    pub include_in_full_dps: bool,
    /// Gem names (PoB `nameSpec`).
    pub gems: Vec<String>,
    pub main: bool,
}

/// `groups`, `set_fulldps`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GroupsResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub groups: Vec<GroupInfo>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `builds[]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BuildListEntry {
    pub build_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `builds`: the loaded builds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BuildsResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    pub builds: Vec<BuildListEntry>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `drop`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DropResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    pub dropped: String,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `cancel`: `ok` is false when no such request was in flight.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CancelResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    pub ok: bool,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `schema`: the JSON Schema document of [`crate::generate_schema`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SchemaResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    pub json_schema: serde_json::Value,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// One self-test check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SelftestCheck {
    pub name: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<serde_json::Value>,
}

impl SelftestCheck {
    // @spec CAP-11#11
    pub fn new(name: impl Into<String>, ok: bool, detail: Option<serde_json::Value>) -> SelftestCheck {
        SelftestCheck { name: name.into(), ok, detail }
    }
}

/// `selftest` / `pob2 --selftest` (CAP-11 §11): non-zero exit when `failed > 0`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SelftestResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    pub passed: u32,
    pub failed: u32,
    pub platform: Platform,
    pub checks: Vec<SelftestCheck>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

impl SelftestResult {
    /// Tally `checks` into `passed` / `failed`.
    // @spec CAP-11#11
    pub fn from_checks(checks: Vec<SelftestCheck>, pack_hash: Option<String>) -> SelftestResult {
        let passed = checks.iter().filter(|c| c.ok).count() as u32;
        SelftestResult {
            schema: schema_tag(),
            pack_hash,
            passed,
            failed: checks.len() as u32 - passed,
            platform: Platform::current(),
            checks,
            diagnostics: Vec::new(),
        }
    }
    // @spec CAP-11#11
    pub fn ok(&self) -> bool {
        self.failed == 0
    }
}

/// Data Pack description (`pack list|which`, selftest detail).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackInfo {
    pub pack_hash: String,
    pub game_version: String,
    pub fork_commit: String,
    pub exporter_version: String,
    pub compiler_version: String,
    pub tree_versions: Vec<String>,
    pub latest_tree_version: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl PackInfo {
    // @spec CAP-11#10.3, CAP-11#6.2
    pub fn from_pack(pack: &Pack, path: Option<String>) -> PackInfo {
        let h = pack.header();
        PackInfo {
            pack_hash: pack.pack_hash().to_owned(),
            game_version: h.game_version.clone(),
            fork_commit: h.fork_commit.clone(),
            exporter_version: h.exporter_version.clone(),
            compiler_version: h.compiler_version.clone(),
            tree_versions: h.tree_versions.clone(),
            latest_tree_version: h.latest_tree_version.clone(),
            bytes: pack.byte_len() as u64,
            path,
        }
    }
}

/// `pob2 --version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VersionInfo {
    pub version: String,
    pub schema: String,
    pub protocol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
}

impl VersionInfo {
    // @spec CAP-11#6.2
    pub fn current(pack_hash: Option<String>) -> VersionInfo {
        VersionInfo {
            version: VERSION.to_owned(),
            schema: SCHEMA.to_owned(),
            protocol: PROTOCOL.to_owned(),
            target: Platform::current().target,
            pack_hash,
        }
    }
}

/// Ready record: first stdout line of `serve --stdio` (inside `{"id":0,"result":…}`), or one
/// stderr line for IPC/HTTP listeners (CAP-11 §7.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReadyRecord {
    pub ready: bool,
    pub workers: u32,
    pub boot_s: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// `progress` notification params.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProgressParams {
    /// Id of the request reporting progress.
    pub id: crate::RpcId,
    pub done: u64,
    pub total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_rows: Option<Vec<serde_json::Value>>,
}

/// `snapshot_changed` notification params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotChanged {
    pub build_id: String,
    pub snapshot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}
