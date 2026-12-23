//! The tools manifest wire format (`/tools/guest-agent.version`): the agent
//! entry plus one hashed entry per covered helper, plist and conf. Split out
//! of `update.rs` for the source-files line cap; `update` re-exports the
//! public surface.

/// Hard cap on a served agent binary: far above the real binary, so a
/// hostile or misconfigured payload can never make the guest write an
/// unbounded file.
pub const MAX_AGENT_BYTES: u64 = 64 * 1024 * 1024;
/// Hard cap on any other served tool file (helpers are small; the plist
/// and conf are tiny).
const MAX_TOOL_BYTES: u64 = 64 * 1024 * 1024;

/// One non-agent file the manifest covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFile {
    /// Flat file name (`wingeom`, `overlayd`, `reims-clip-agent.plist`,
    /// `guest-tools.conf`).
    pub name: String,
    /// Exact byte length.
    pub size: u64,
    /// SHA-256 of the file.
    pub sha256: [u8; 32],
}

impl ManifestFile {
    /// Parses one `file=` value: `<name> size=<n> sha256=<hex>`.
    fn parse(value: &str) -> Option<Self> {
        let mut words = value.split_whitespace();
        let name = words.next()?;
        if !is_tool_file_name(name) {
            return None;
        }
        let mut size = None;
        let mut sha256 = None;
        for word in words {
            let (key, value) = word.split_once('=')?;
            match key {
                "size" => {
                    let value: u64 = value.parse().ok()?;
                    if value == 0 || value > MAX_TOOL_BYTES {
                        return None;
                    }
                    size = Some(value);
                }
                "sha256" => sha256 = Some(super::parse_sha256(value)?),
                _ => {}
            }
        }
        Some(Self {
            name: name.to_owned(),
            size: size?,
            sha256: sha256?,
        })
    }
}

/// The served tools manifest parsed from `/tools/guest-agent.version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentManifest {
    /// The served agent's version (`0.6.4`).
    pub version: String,
    /// Exact byte length of the served agent binary.
    pub size: u64,
    /// SHA-256 of the served agent binary, when the manifest carries one.
    pub sha256: Option<[u8; 32]>,
    /// The helpers, plist and conf covered by the same manifest.
    pub files: Vec<ManifestFile>,
}

impl AgentManifest {
    /// Parses the `key=value` manifest. Unknown keys are ignored (the
    /// format is additive), but a missing or unparsable `version` or
    /// `size`, a zero/oversized size, or a malformed `sha256` rejects
    /// the whole manifest: an update is never attempted from it.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut version = None;
        let mut size = None;
        let mut sha256 = None;
        let mut files = Vec::new();
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "version" => {
                    let value = value.trim();
                    super::parse_version(value)?;
                    version = Some(value.to_owned());
                }
                "size" => {
                    let value: u64 = value.trim().parse().ok()?;
                    if value == 0 || value > MAX_AGENT_BYTES {
                        return None;
                    }
                    size = Some(value);
                }
                "sha256" => sha256 = Some(super::parse_sha256(value.trim())?),
                "file" => files.push(ManifestFile::parse(value)?),
                _ => {}
            }
        }
        Some(Self {
            version: version?,
            size: size?,
            sha256,
            files,
        })
    }
}

/// Whether `name` is a flat, safe tool file name (ASCII letters, digits,
/// `.`, `-`, `_`; no leading dot, no separators): the only names a manifest
/// line may install.
#[must_use]
pub fn is_tool_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}
