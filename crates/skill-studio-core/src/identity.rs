//! Identity model: harness ids, root references, deployment and owner ids.
//!
//! Every id is an opaque newtype around its current wire string. The `dep:v1`
//! and `owner:v1` formats stay as they are; the newtypes only stop callers
//! from building or parsing them outside the core.

use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, ErrorCode};

/// Kebab-case harness identifier, for example `claude-code` or `opencode`.
///
/// Legacy spellings are normalized at input boundaries.
//
// `#[schemars(rename)]`: the desktop's own `agents::AgentId` (a closed
// kebab-string enum) is a structurally different type with the same short
// name - reachable from the same generated schema document via
// `InstallPreferences.harnesses`. Without a stable name here, `schemars`
// picks whichever type it walks to first and silently suffixes the other
// (`AgentId2`), which flips based on unrelated edits (review round 1, item
// 10).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(transparent)]
#[schemars(rename = "AgentIdentity")]
pub struct AgentId(String);

impl<'de> Deserialize<'de> for AgentId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse_harness(&raw).map_err(serde::de::Error::custom)
    }
}

/// The key of Grok Build's `.cursor/skills` folder, and a spelling of its id
/// in typed input and in saved data.
pub const CURSOR_KEY: &str = "cursor";

impl AgentId {
    /// The id for a spelling that input or saved data can hold.
    pub fn current(raw: &str) -> &str {
        match raw {
            "open-code" => Self::OPEN_CODE,
            CURSOR_KEY => Self::GROK_BUILD,
            _ => raw,
        }
    }

    /// Parses a kebab-case id. Rejects empty strings and characters outside
    /// `a-z`, `0-9`, and `-`.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        let ok = !raw.is_empty()
            && raw
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !raw.starts_with('-')
            && !raw.ends_with('-');
        if ok {
            Ok(AgentId(Self::current(raw).to_string()))
        } else {
            Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("`{raw}` is not a kebab-case agent id"),
            ))
        }
    }

    /// Returns the wire string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Parses a harness id from a caller-facing spelling (a CLI flag or a
    /// desktop `AgentId::cli_name()`), accepting hyphen, underscore, and
    /// no-separator variants of every first-class harness's wire name,
    /// case-insensitively - `opencode`, `open_code`, and `Open-Code` all
    /// resolve to the same [`Self::OPEN_CODE`]. Every caller that turns a
    /// harness spelling into an `AgentId` for a request
    /// must go through this, not [`Self::parse`], so `open-code` and
    /// `opencode` (the CLI binary name) never diverge again.
    pub fn parse_harness(raw: &str) -> Result<Self, CoreError> {
        if raw.eq_ignore_ascii_case(CURSOR_KEY) {
            return Ok(Self::from(CURSOR_KEY));
        }
        let normalized = |byte: &u8| !matches!(byte, b'-' | b'_' | b' ');
        for row in crate::harness::BUILTIN_HARNESSES {
            let id = row.agent.cli_name();
            if raw
                .bytes()
                .filter(normalized)
                .map(|b| b.to_ascii_lowercase())
                .eq(id.bytes().filter(normalized))
            {
                return Ok(Self::from(id));
            }
        }
        Self::parse(raw)
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&'static str> for AgentId {
    fn from(id: &'static str) -> Self {
        AgentId(Self::current(id).to_string())
    }
}

/// Lexical skill name: the directory name that holds `SKILL.md`.
///
/// Invariant: two deployments with the same `SkillName` are the same skill,
/// even when their bytes differ. A symlink alias with another name is another
/// skill.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
#[schemars(extend("x-untrusted" = true))]
pub struct SkillName(pub String);

impl fmt::Display for SkillName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Absolute path of a tracked project directory.
///
/// Invariant: the path is canonical inside a [`crate::scope::NormalizedScope`].
/// Wire values are the lexical path the caller gave.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
#[schemars(extend("x-untrusted" = true))]
pub struct ProjectRef(pub PathBuf);

/// Where a root lives.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case", tag = "scope", content = "project")]
pub enum RootScope {
    /// Under the scope home.
    Global,
    /// Under one tracked project.
    Project(ProjectRef),
}

impl RootScope {
    /// The project it is under, if it is.
    pub fn project(&self) -> Option<&Path> {
        match self {
            Self::Global => None,
            Self::Project(project) => Some(&project.0),
        }
    }
}

/// A skills folder of an agent's own, such as `~/.claude/skills`.
///
/// Parked paths, copy ids and history rows hold the folder's key, not the
/// agent, so a copy goes back to the folder it came from when an agent has
/// more than one. The key is the agent's id, except for a second folder
/// ([`crate::harness::RootSpec::folder_key`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentFolder {
    agent: AgentId,
    key: String,
}

impl AgentFolder {
    /// The folder of `agent` with `key`, or its main one.
    pub(crate) fn new(agent: AgentId, key: Option<&str>) -> Self {
        let key = key.unwrap_or(agent.as_str()).to_string();
        AgentFolder { agent, key }
    }

    /// The folder that `key` names: a key is an agent's id, or that of one of
    /// its other folders.
    fn with_key(key: &str) -> Self {
        let agent = AgentId(AgentId::current(key).to_string());
        let key = (key == CURSOR_KEY).then_some(key);
        AgentFolder::new(agent, key)
    }

    /// The agent the folder belongs to.
    pub fn agent(&self) -> &AgentId {
        &self.agent
    }

    /// The folder's name in parked paths, copy ids and history rows.
    pub fn key(&self) -> &str {
        &self.key
    }
}

impl From<AgentId> for AgentFolder {
    fn from(agent: AgentId) -> Self {
        AgentFolder::new(agent, None)
    }
}

/// What kind of root a path is.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(from = "RootKindWire", into = "RootKindWire")]
#[schemars(with = "RootKindWire")]
pub enum RootKind {
    /// A harness's own skills directory (`~/.claude/skills`).
    Harness(AgentFolder),
    /// The shared `.agents/skills` root.
    Universal,
    /// The `.agents/skills-parked` holding root (global only).
    Parked,
    /// A legacy directory a harness still reads (`OpenCode` `skill/`).
    Legacy(AgentId),
    /// A plugin cache the harness ships skills in.
    PluginCache(AgentId),
}

/// [`RootKind`] as JSON.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "kind")]
#[schemars(rename = "RootKind")]
enum RootKindWire {
    /// A harness's own skills directory (`~/.claude/skills`).
    Harness {
        #[schemars(with = "AgentId")]
        harness: String,
        /// The folder's key, when it is not the agent's main one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    /// The shared `.agents/skills` root.
    Universal,
    /// The `.agents/skills-parked` holding root (global only).
    Parked,
    /// A legacy directory a harness still reads (`OpenCode` `skill/`).
    Legacy { harness: AgentId },
    /// A plugin cache the harness ships skills in.
    PluginCache { harness: AgentId },
}

impl From<RootKind> for RootKindWire {
    fn from(kind: RootKind) -> Self {
        match kind {
            RootKind::Harness(AgentFolder { agent, key }) => Self::Harness {
                folder: (key != agent.0).then_some(key),
                harness: agent.0,
            },
            RootKind::Universal => Self::Universal,
            RootKind::Parked => Self::Parked,
            RootKind::Legacy(harness) => Self::Legacy { harness },
            RootKind::PluginCache(harness) => Self::PluginCache { harness },
        }
    }
}

impl From<RootKindWire> for RootKind {
    fn from(wire: RootKindWire) -> Self {
        match wire {
            // Saved data can hold the key in place of the agent.
            RootKindWire::Harness { harness, folder } => {
                Self::Harness(AgentFolder::with_key(folder.as_deref().unwrap_or(&harness)))
            }
            RootKindWire::Universal => Self::Universal,
            RootKindWire::Parked => Self::Parked,
            RootKindWire::Legacy { harness } => Self::Legacy(harness),
            RootKindWire::PluginCache { harness } => Self::PluginCache(harness),
        }
    }
}

impl RootKind {
    /// The agent whose own folder this is, its legacy folder included.
    pub fn owner(&self) -> Option<&AgentId> {
        match self {
            RootKind::Harness(folder) => Some(folder.agent()),
            RootKind::Legacy(agent) => Some(agent),
            RootKind::Universal | RootKind::Parked | RootKind::PluginCache(_) => None,
        }
    }
}

/// Relative path of the universal root under the home or a project.
pub const UNIVERSAL_ROOT_RELATIVE: &str = ".agents/skills";
/// Relative path of the parked holding root under the home.
pub const PARKED_ROOT_RELATIVE: &str = ".agents/skills-parked";
/// Directory name, inside a skills root, that holds moved-aside skills.
///
/// A one-level reader never reaches `<root>/.skill-studio-disabled/<skill>`;
/// whether a recursive reader does is the harness fact
/// `skips_hidden_entries`.
pub const MOVE_ASIDE_DIR_NAME: &str = ".skill-studio-disabled";

/// A root, before it is resolved on disk.
///
/// Invariant: `(scope, kind)` is unique inside one normalized scope, and
/// `Parked` exists only at `Global`. `RootRef::new` enforces the second
/// rule; `scan` rejects a deserialized value that breaks it with
/// [`ErrorCode::InvalidRequest`] through [`RootRef::validate`].
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
pub struct RootRef {
    /// Global or project.
    pub scope: RootScope,
    /// Harness, universal, parked, legacy, or plugin cache.
    pub kind: RootKind,
}

impl RootRef {
    /// Builds a root reference, refusing `Parked` outside `Global`.
    pub fn new(scope: RootScope, kind: RootKind) -> Result<Self, CoreError> {
        let root = RootRef { scope, kind };
        root.validate()?;
        Ok(root)
    }

    /// The global parked root.
    pub fn parked() -> Self {
        RootRef {
            scope: RootScope::Global,
            kind: RootKind::Parked,
        }
    }

    /// Checks the `Parked` rule on a value built or deserialized elsewhere.
    pub fn validate(&self) -> Result<(), CoreError> {
        match (&self.scope, &self.kind) {
            (RootScope::Project(project), RootKind::Parked) => Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "the parked root exists only at global scope",
            )
            .at(&project.0)),
            _ => Ok(()),
        }
    }
}

/// Opaque deployment id.
///
/// Invariant: the string starts with `dep:v1/`. Its internal layout is a core
/// detail; adapters and the UI compare it as a string and never split it.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
#[schemars(description = "Opaque deployment id.")]
pub struct DeploymentId(String);

impl DeploymentId {
    /// Prefix every valid id carries.
    pub const PREFIX: &'static str = "dep:v1/";

    /// Accepts a wire string from a caller. Rejects ids without the prefix.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        if raw.starts_with(Self::PREFIX) {
            Ok(DeploymentId(raw.to_string()))
        } else {
            Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("`{raw}` is not a copy id"),
            ))
        }
    }

    /// Returns the wire string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The skill folder name the id was derived for, so a write can scan
    /// that one skill instead of everything. `None` for an id whose layout
    /// this build does not recognise; callers then fall back to a full scan.
    pub fn skill_name(&self) -> Option<SkillName> {
        // `{scope}/{slot}/{destination}/{name}/{project}/{entry}`; the name
        // is never percent-encoded because a folder name holds no `/`.
        let name = self.0.strip_prefix(Self::PREFIX)?.split('/').nth(3)?;
        (!name.is_empty()).then(|| SkillName(name.to_string()))
    }

    /// Builds an id from a string `ops` already assembled with
    /// [`Self::PREFIX`], skipping the `parse` round trip for a value that
    /// cannot fail its own invariant.
    pub(crate) fn derived(raw: String) -> Self {
        debug_assert!(raw.starts_with(Self::PREFIX));
        DeploymentId(raw)
    }
}

/// Opaque lifecycle owner id.
///
/// Invariant: the string starts with `owner:v1/`. It names the ledger entry
/// that installed the skill, not a path.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct OwnerId(String);

impl OwnerId {
    /// Prefix every valid id carries.
    pub const PREFIX: &'static str = "owner:v1/";

    /// Accepts a wire string from a caller. Rejects ids without the prefix.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        if raw.starts_with(Self::PREFIX) {
            Ok(OwnerId(raw.to_string()))
        } else {
            Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("`{raw}` is not an owner id"),
            ))
        }
    }

    /// Returns the wire string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Builds an id from a string `ops` already assembled with
    /// [`Self::PREFIX`], skipping the `parse` round trip for a value that
    /// cannot fail its own invariant.
    pub(crate) fn derived(raw: String) -> Self {
        debug_assert!(raw.starts_with(Self::PREFIX));
        OwnerId(raw)
    }
}

/// Exactly one of a deployment or an owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "target", content = "id")]
pub enum LifecycleTarget {
    /// One deployment.
    Deployment(DeploymentId),
    /// Every deployment installed by one owner.
    Owner(OwnerId),
}

/// How a deployment is wired to its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BackingRelationship {
    /// The directory holds the bytes.
    Canonical,
    /// A symlink to another deployment.
    LinkedTo,
    /// A copy that no longer tracks its source.
    Independent,
}

/// Whether Skill Studio may change a deployment in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentMutability {
    /// Writes are allowed.
    Mutable,
    /// Plugin caches, wildcard dotagents, in-repo, manual and ambiguous
    /// deployments, and links to a deployment another owner holds. Each
    /// operation decides what it allows on such a copy: park and remove move a
    /// real manual or in-repo folder, and the desktop's frontmatter repair can fix
    /// a manual copy in place. Other skills.sh, dotagents, Copy and fork
    /// deployments are `Mutable`.
    ReadOnly,
}

/// Universal (`.agents/skills`) or per-harness destination.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillDestination {
    /// The shared root.
    #[default]
    Universal,
    /// A harness's own root.
    PerHarness,
}

/// Which ledger owns a deployment's lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleOwnerKind {
    /// `~/.agents/.skill-lock.json`.
    SkillsSh,
    /// A dotagents ledger.
    Dotagents,
    /// A copy install recorded by Skill Studio.
    Copy,
    /// A fork recorded by Skill Studio.
    Fork,
    /// A harness plugin cache.
    Plugin,
    /// Committed in the project repository.
    InRepo,
    /// Placed by hand.
    Manual,
    /// A dotagents wildcard entry.
    WildcardDotagents,
    /// More than one ledger claims the name.
    Ambiguous,
}

impl LifecycleOwnerKind {
    /// True when Skill Studio may update or edit the deployment.
    pub const fn is_mutable(self) -> bool {
        matches!(
            self,
            LifecycleOwnerKind::SkillsSh
                | LifecycleOwnerKind::Dotagents
                | LifecycleOwnerKind::Copy
                | LifecycleOwnerKind::Fork
        )
    }

    /// True when no installer and no record of Skill Studio's names the
    /// folder: the user wrote it, copied it there or cloned it.
    pub const fn is_placed_by_user(self) -> bool {
        matches!(
            self,
            LifecycleOwnerKind::Manual | LifecycleOwnerKind::InRepo
        )
    }
}

/// How a skill made it onto disk.
///
/// Ported from the desktop's `provenance::SourceKind`. Serializes to the same
/// kebab-case strings the frontend has always used. Declaration order doubles
/// as precedence order (dotagents beats plugin beats skills-sh beats in-repo
/// beats manual) via the derived `Ord`, matching the desktop's
/// `classify_source_kind`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    /// Symlinked in by getsentry/dotagents.
    Dotagents,
    /// Shipped by an agent plugin.
    Plugin,
    /// Present in the skills.sh lock file.
    SkillsSh,
    /// A plain directory with no skill-manager provenance, but sitting
    /// inside a git working tree.
    InRepo,
    /// A plain directory with no other provenance signal.
    Manual,
    /// Detached from its dotagents/skills.sh ledger via "Fork" so local
    /// edits survive `sync`/`update`. Never produced by classification
    /// directly; assigned afterward from the fork registry.
    Fork,
}

/// Whether a split copy belongs to the same GitHub source the skills.sh lock tracks.
pub fn tracks_split_copy(
    source: &str,
    source_type: &str,
    has_skill_path: bool,
    split_source: Option<&str>,
) -> bool {
    source_type == "github" && has_skill_path && split_source == Some(source)
}

/// Content fingerprint in the `sha256:<hex>` form.
///
/// Invariant: the hex is lowercase and 64 characters long. One scheme covers
/// files, trees, and proposals; the old untyped hex form is parsed on read.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Fingerprint(String);

impl Fingerprint {
    /// Prefix of the typed form.
    pub const PREFIX: &'static str = "sha256:";

    /// Hashes bytes.
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Fingerprint(format!("{}{}", Self::PREFIX, sha256_hex(bytes)))
    }

    pub(crate) fn from_digest(digest: [u8; 32]) -> Self {
        use std::fmt::Write as _;
        let mut text = String::with_capacity(Self::PREFIX.len() + 64);
        text.push_str(Self::PREFIX);
        for byte in digest {
            let _ = write!(text, "{byte:02x}");
        }
        Self(text)
    }

    /// Accepts `sha256:<hex>` or a bare 64-character hex (legacy rows).
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        let hex = raw.strip_prefix(Self::PREFIX).unwrap_or(raw);
        if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Fingerprint(format!(
                "{}{}",
                Self::PREFIX,
                hex.to_ascii_lowercase()
            )))
        } else {
            Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("`{raw}` is not a sha256 fingerprint"),
            ))
        }
    }

    /// Returns the typed wire string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the bare hex, without the `sha256:` prefix - the form the
    /// desktop's `InverseOp` schema stores for `pre_fingerprint`/
    /// `post_fingerprint` (alongside its literal `"absent"` sentinel), so
    /// any code writing or comparing against that schema must use this, not
    /// [`Fingerprint::as_str`], or a core-authored row would never drift-
    /// check clean against a desktop-authored one and vice versa.
    pub fn bare_hex(&self) -> &str {
        self.0.strip_prefix(Self::PREFIX).unwrap_or(&self.0)
    }
}

/// Id of a frontmatter repair proposal.
///
/// Invariant: sha256 over deployment id, path, owner id, owner kind, the
/// expected fingerprint, and the proposed text. Any change makes a new id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ProposalId(pub String);

/// History event id (ULID string).
///
/// Invariant: lexical order equals creation order inside one store.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct EventId(pub String);

impl EventId {
    /// Wraps a freshly generated ULID.
    pub fn from_ulid(id: ulid::Ulid) -> Self {
        EventId(id.to_string())
    }
}

/// Journal plan id (ULID string).
///
/// Invariant: lexical order equals creation order inside one journal.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct PlanId(pub String);

impl PlanId {
    /// Wraps a freshly generated ULID.
    pub fn from_ulid(id: ulid::Ulid) -> Self {
        PlanId(id.to_string())
    }
}

/// Correlation id an adapter attaches to one request.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct CorrelationId(pub String);

/// Returns the lexical last path component, or an empty string.
pub fn leaf_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// SHA-256 as lowercase hex.
///
/// Implemented here so the core needs no crypto dependency. The digest must
/// equal `shasum -a 256`; see the test below.
// The round constants and the `a..=h` working variables are FIPS 180-4's own
// names and hex literals; renaming or re-grouping them would make this
// harder to check against the spec, not easier.
#[allow(clippy::many_single_char_names, clippy::unreadable_literal)]
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(v);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        write!(out, "{word:08x}").ok();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_accepts_legacy_bare_hex() {
        let typed = Fingerprint::of_bytes(b"abc");
        let bare = Fingerprint::parse(&typed.as_str()[Fingerprint::PREFIX.len()..]).unwrap();
        assert_eq!(typed, bare);
    }
}

#[cfg(test)]
mod legacy_agent_flows {
    /// Flow: decode old event harnesses. Expect canonical ids; failure breaks events.
    #[test]
    fn events_read_display_names_as_ids_or_reject_legacy_rows() {
        let id: super::AgentId = serde_json::from_str("\"Claude Code\"").unwrap();
        assert_eq!(id.as_str(), "claude-code");
    }
}
