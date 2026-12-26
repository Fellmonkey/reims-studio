//! Offline first-boot provisioning image generator ("REIMSPROV").
//!
//! Port of the Reims-Go reference generator (`provision_pkg.go`,
//! `shadow_hash.go`, `hfs_image.go`, `xar_pkg.go`, `provision_script.go`):
//! validates the user's guest account settings, derives the macOS
//! SALTED-SHA512-PBKDF2 ShadowHashData in memory, renders the offline /
//! postinstall provision scripts, packs the postinstall into a XAR
//! Distribution package, and writes everything into a read-only GPT +
//! HFS+ disk image inside the VM directory.
//!
//! Everything here is wired in: the image builder serves VM creation
//! and the `vm provision` CLI, the lifecycle helpers drive the VM-start
//! sync (attach/strip decision, staged-marker consumption, secure wipe
//! on the strip path) and the delete path's wipe, and the token-level
//! arg merge/strip ride the QEMU extra-args handling, and a successful
//! strip-path wipe records the stored `[provision]` state as `Wiped`.
//! The only pieces not yet wired are the provision-ready marker trio
//! (observing the `REIMS_PROVISION_BOOT_OK` serial marker at boot —
//! so the stored state never advances to `Applied` yet) and the
//! Go-signature string-form arg wrappers, each marked with a targeted
//! `dead_code` expectation where it sits. The plaintext password is
//! used in memory to derive the shadow hash and is never written to
//! the image, a config file, or a log; [`ProvisionConfig`] deliberately
//! does not implement serde traits, and its `Debug` output redacts the
//! password.
//!
//! Guest-tools files ride the image when the caller supplies a payload:
//! the provision script installs the guest agent and its LaunchAgent into
//! the new user's home, so macOS starts the agent at login instead of a
//! bootstrap command being typed into a focused window. The payload comes
//! from the launcher's embedded macOS binaries (see [`guest_agent`]); a
//! build without them, or a caller that passes none, keeps the image
//! account-only exactly as before.

mod args;
mod guest_agent;
mod hfs;
mod lifecycle;
mod script;
mod shadow;
mod xar;

// Wiring surface for the VM lifecycle (start sync, delete, CLI): the
// submodules stay private, these re-exports are the integration seam.
pub(crate) use args::{merge_provision_args, strip_provision_args};
pub(crate) use guest_agent::{
    ProvisionGuestAgent, guest_agent_for_provision, tools_only_for_provision,
};
pub(crate) use lifecycle::{
    ProvisionAttachDecision, SecureRemoveOutcome, clear_provision_staged_marker,
    has_provision_staged_marker, has_provision_wipe_pending, provision_attach_decision,
    secure_remove_provision_image,
};

use std::fmt;
use std::path::{Path, PathBuf};

/// HFS+ volume label mounted at `/Volumes/REIMSPROV`.
pub(crate) const PROVISION_VOLUME_NAME: &str = "REIMSPROV";
/// Per-VM read-only provisioning disk stored inside the VM directory
/// and securely wiped when provisioning finishes or the VM is deleted.
pub(crate) const PROVISION_IMAGE_FILENAME: &str = ".reims-studio-provision.img";
/// One-shot marker: a freshly staged image awaits its first boot.
pub(crate) const PROVISION_STAGED_MARKER_FILENAME: &str = ".reims-studio-provision-staged";
/// Marker: a wipe could not finish; wipe before any re-attach.
pub(crate) const PROVISION_WIPE_PENDING_FILENAME: &str = ".reims-studio-provision-wipe";
/// Marker: the provision-ready serial marker was observed on a boot.
pub(crate) const PROVISION_READY_MARKER_FILENAME: &str = ".reims-studio-provision-ready";
/// Written to the serial/logger by the provision script on completion.
pub(crate) const PROVISION_SERIAL_READY_MARKER: &str = "REIMS_PROVISION_BOOT_OK";

const PBKDF2_ITERATIONS: u32 = 40_000;
const PROVISION_USER_UID: u32 = 501;
const PROVISION_USER_GID: u32 = 20;

/// Why building or wiping a provision image failed. Messages mirror the
/// Go reference strings where they exist.
#[derive(Debug)]
pub(crate) enum ProvisionError {
    /// Invalid user input or internal shape (validation, codec limits).
    Invalid(String),
    /// An underlying filesystem operation failed.
    Io(std::io::Error),
    /// Refused to follow a symlink at a provision path.
    SymlinkRefused,
    /// The provision path exists but is not a regular file.
    NotRegular(PathBuf),
}

impl fmt::Display for ProvisionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => formatter.write_str(message),
            Self::Io(error) => write!(formatter, "{error}"),
            Self::SymlinkRefused => formatter.write_str("provisioning entry is a symbolic link"),
            Self::NotRegular(path) => write!(
                formatter,
                "refusing to wipe non-regular provisioning image {}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ProvisionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Invalid(_) | Self::SymlinkRefused | Self::NotRegular(_) => None,
        }
    }
}

impl From<std::io::Error> for ProvisionError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Guest appearance preference applied by the provision script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ProvisionAppearance {
    /// Follow the system (script writes the auto-switch preference).
    #[default]
    Auto,
    /// Light appearance.
    Light,
    /// Dark appearance.
    Dark,
}

impl ProvisionAppearance {
    /// Lowercase token written to the script's `APPEARANCE` variable.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// User-supplied offline provisioning settings.
///
/// `password` lives only in memory to derive the shadow hash; this
/// struct implements neither `Serialize` nor `Deserialize`, and its
/// manual `Debug` never prints the password. Callers should drop the
/// config (and with it the password string) right after
/// [`build_provision_image`].
pub(crate) struct ProvisionConfig {
    /// Human-readable full name (realname), printable ASCII.
    pub(crate) full_name: String,
    /// dslocal account name; normalized to lowercase by validation.
    pub(crate) account_name: String,
    /// Plaintext guest password (≥4 printable ASCII). In-memory only.
    pub(crate) password: String,
    /// Appearance preference (`auto` default avoids a wrong-mode flash).
    pub(crate) appearance: ProvisionAppearance,
    /// The user explicitly confirmed the Apple SLA — mandatory.
    pub(crate) sla_accepted: bool,
}

impl fmt::Debug for ProvisionConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProvisionConfig")
            .field("full_name", &self.full_name)
            .field("account_name", &self.account_name)
            .field("password", &"<redacted>")
            .field("appearance", &self.appearance)
            .field("sla_accepted", &self.sla_accepted)
            .finish()
    }
}

fn is_printable_ascii(text: &str) -> bool {
    text.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
}

fn is_valid_account_name(account: &str) -> bool {
    // ^[a-z][a-z0-9_-]{0,31}$
    let mut chars = account.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    account.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Normalizes (trims full name, lowercases + trims account name, like the
/// Go `ValidateProvisionConfig`) and checks every safety constraint
/// before an image is built.
///
/// # Errors
///
/// Returns [`ProvisionError::Invalid`] with the Go reference message when
/// the SLA was not accepted, the full name is empty/non-printable-ASCII,
/// the account name fails `^[a-z][a-z0-9_-]{0,31}$`, or the password is
/// shorter than 4 / not printable ASCII. (Appearance needs no check:
/// the enum only carries the three valid values.)
pub(crate) fn validate_provision_config(cfg: &mut ProvisionConfig) -> Result<(), ProvisionError> {
    cfg.full_name = cfg.full_name.trim().to_owned();
    cfg.account_name = cfg.account_name.trim().to_ascii_lowercase();
    if !cfg.sla_accepted {
        return Err(ProvisionError::Invalid(String::from(
            "Apple software license agreement confirmation is required",
        )));
    }
    if cfg.full_name.is_empty() || !is_printable_ascii(&cfg.full_name) {
        return Err(ProvisionError::Invalid(String::from(
            "full_name must be non-empty printable ASCII",
        )));
    }
    if !is_valid_account_name(&cfg.account_name) {
        return Err(ProvisionError::Invalid(String::from(
            "account_name must match ^[a-z][a-z0-9_-]{0,31}$",
        )));
    }
    if cfg.password.len() < 4 || !is_printable_ascii(&cfg.password) {
        return Err(ProvisionError::Invalid(String::from(
            "password must be at least 4 printable ASCII characters",
        )));
    }
    Ok(())
}

/// The per-VM REIMSPROV image path inside `vm_dir` (empty when `vm_dir`
/// is empty, mirroring the Go helper).
pub(crate) fn provision_image_path(vm_dir: &Path) -> PathBuf {
    if vm_dir.as_os_str().is_empty() {
        return PathBuf::new();
    }
    vm_dir.join(PROVISION_IMAGE_FILENAME)
}

/// Whether `vm_dir` currently holds a non-empty regular REIMSPROV image
/// (symlinks never count).
pub(crate) fn has_provision_image(vm_dir: &Path) -> bool {
    if vm_dir.as_os_str().is_empty() {
        return false;
    }
    std::fs::symlink_metadata(provision_image_path(vm_dir))
        .is_ok_and(|metadata| metadata.file_type().is_file() && metadata.len() > 0)
}

/// Builds `<vm_dir>/.reims-studio-provision.img`: validates `cfg`,
/// derives the shadow hash in memory (the plaintext password is dropped
/// with `cfg` when this function returns and is never persisted),
/// renders both scripts, packs `provision.pkg`, adds the guest-agent
/// payload (when supplied) to the volume root, wraps everything in a
/// GPT+HFS+ image, publishes it atomically (`.tmp` + rename via
/// [`crate::fsutil::write_atomic_private`] — the image embeds the guest
/// install script with the bridge token, so it is owner-only), clears any
/// wipe-pending/ready markers, and writes the one-shot staged marker.
///
/// # Errors
///
/// Returns [`ProvisionError`] on validation failure or any filesystem
/// error while creating the directory or publishing the image.
pub(crate) fn build_provision_image(
    vm_dir: &Path,
    mut cfg: ProvisionConfig,
    guest_agent: Option<&ProvisionGuestAgent>,
) -> Result<PathBuf, ProvisionError> {
    if vm_dir.as_os_str().is_empty() {
        return Err(ProvisionError::Invalid(String::from(
            "VM directory is required",
        )));
    }
    validate_provision_config(&mut cfg)?;
    std::fs::create_dir_all(vm_dir)?;

    let shadow_bplist = shadow::derive_shadow_hash_bplist(&cfg.password)?;
    let shadow_b64 = shadow::base64_encode(&shadow_bplist);
    let user_uuid = shadow::new_upper_uuid_v4();

    let postinstall = script::render_provision_script(&cfg, &shadow_b64, &user_uuid, true);
    let offline_script = script::render_provision_script(&cfg, &shadow_b64, &user_uuid, false);
    let pkg_bytes = xar::build_distribution_pkg(&postinstall)?;

    // The password has done its work; `cfg` (and its password string) is
    // dropped at the end of this scope and was never written anywhere.
    let mut files = vec![
        hfs::HfsPlusFile {
            name: "provision.pkg",
            mode: 0o100644,
            data: &pkg_bytes,
        },
        hfs::HfsPlusFile {
            name: "provision-offline.sh",
            mode: 0o100755,
            data: offline_script.as_bytes(),
        },
    ];
    if let Some(payload) = guest_agent {
        append_guest_agent_files(&mut files, payload);
    }
    let image_bytes = hfs::build_hfs_plus_image_bytes(PROVISION_VOLUME_NAME, &files)?;
    publish_provision_image(vm_dir, &image_bytes)
}

/// Appends the guest-tools binaries, data files and Recovery tools script
/// from `payload` to one HFS+ file list, shared by both image builders.
fn append_guest_agent_files<'a>(
    files: &mut Vec<hfs::HfsPlusFile<'a>>,
    payload: &'a ProvisionGuestAgent,
) {
    for (name, data) in &payload.binaries {
        files.push(hfs::HfsPlusFile {
            name,
            mode: 0o100755,
            data,
        });
    }
    for file in &payload.files {
        files.push(hfs::HfsPlusFile {
            name: file.name,
            mode: file.mode,
            data: &file.data,
        });
    }
    if let Some(script) = &payload.tools_script {
        files.push(hfs::HfsPlusFile {
            name: guest_agent::TOOLS_SCRIPT_FILE,
            mode: 0o100755,
            data: script.as_bytes(),
        });
    }
}

/// Account-free script carried by the tools-only image: autoinstall's
/// provision detour types `provision-offline.sh` first, so this exits
/// cleanly instead of failing on a missing file when no account settings
/// were requested.
const TOOLS_ONLY_OFFLINE_STUB: &str = "#!/bin/sh\n\
    # Reims Studio tools-only image: no offline account provisioning was requested.\n\
    echo 'reims-provision: tools-only image; skipping account provisioning'\n";

/// Builds `<vm_dir>/.reims-studio-provision.img` carrying only the root
/// guest-tools daemon payload and `provision-tools.sh`, with no account
/// creation step. An autoinstall VM created without `[provision]` gets
/// this image so the Recovery detour still installs the root daemon; the
/// daemon installs the per-user agent after the first login, so shared
/// folder and clipboard sync work without a manual bootstrap command.
///
/// # Errors
///
/// Returns [`ProvisionError`] when the payload carries no tools script or
/// the image cannot be written/published.
pub(crate) fn build_tools_provision_image(
    vm_dir: &Path,
    guest_agent: &ProvisionGuestAgent,
) -> Result<PathBuf, ProvisionError> {
    if vm_dir.as_os_str().is_empty() {
        return Err(ProvisionError::Invalid(String::from(
            "VM directory is required",
        )));
    }
    if guest_agent.tools_script.is_none() {
        return Err(ProvisionError::Invalid(String::from(
            "tools payload has no provision-tools.sh",
        )));
    }
    std::fs::create_dir_all(vm_dir)?;

    let mut files = vec![hfs::HfsPlusFile {
        name: "provision-offline.sh",
        mode: 0o100755,
        data: TOOLS_ONLY_OFFLINE_STUB.as_bytes(),
    }];
    append_guest_agent_files(&mut files, guest_agent);

    let image_bytes = hfs::build_hfs_plus_image_bytes(PROVISION_VOLUME_NAME, &files)?;
    publish_provision_image(vm_dir, &image_bytes)
}

/// Whether the staged REIMSPROV image carries `provision-tools.sh`.
/// Account-only images (built without a guest-tools payload) do not, so
/// the autoinstall detour must not type a missing tools script.
pub(crate) fn has_provision_tools_script(vm_dir: &Path) -> bool {
    if !has_provision_image(vm_dir) {
        return false;
    }
    std::fs::read(provision_image_path(vm_dir)).is_ok_and(|image| {
        hfs::find_file_in_hfs_plus_image(&image, guest_agent::TOOLS_SCRIPT_FILE).is_some()
    })
}

/// Writes one built GPT+HFS+ provision image atomically and resets the
/// provision markers (staged set, wipe-pending/ready cleared).
fn publish_provision_image(vm_dir: &Path, image_bytes: &[u8]) -> Result<PathBuf, ProvisionError> {
    let out_path = provision_image_path(vm_dir);
    crate::fsutil::write_atomic_private(&out_path, image_bytes)?;

    // Marker housekeeping mirrors the Go builder (best-effort: a marker
    // failure must not fail a successfully published image).
    let _ = std::fs::remove_file(vm_dir.join(PROVISION_WIPE_PENDING_FILENAME));
    let _ = std::fs::remove_file(vm_dir.join(PROVISION_READY_MARKER_FILENAME));
    let _ = lifecycle::write_marker(vm_dir, PROVISION_STAGED_MARKER_FILENAME);
    Ok(out_path)
}

#[cfg(test)]
mod tests {
    use super::guest_agent::{ProvisionGuestAgent, ProvisionPayloadFile};
    use super::{
        ProvisionAppearance, ProvisionConfig, build_provision_image, build_tools_provision_image,
        has_provision_image, has_provision_tools_script, provision_image_path,
        validate_provision_config,
    };
    use crate::provision::hfs::find_file_in_hfs_plus_image;
    use crate::provision::lifecycle::{
        has_provision_staged_marker, has_provision_wipe_pending, secure_remove_provision_image,
    };
    use std::path::Path;

    fn valid_config() -> ProvisionConfig {
        ProvisionConfig {
            full_name: String::from("Reims Test User"),
            account_name: String::from("reimstest"),
            password: String::from("MyTestPass!99"),
            appearance: ProvisionAppearance::Dark,
            sla_accepted: true,
        }
    }

    fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
        !needle.is_empty()
            && haystack
                .windows(needle.len())
                .any(|window| window == needle)
    }

    #[test]
    fn validate_accepts_valid_and_normalizes_like_go() {
        let mut cfg = valid_config();
        cfg.full_name = String::from("  Reims Test User  ");
        cfg.account_name = String::from("  ReimsTest  ");
        validate_provision_config(&mut cfg).expect("valid config");
        assert_eq!(cfg.full_name, "Reims Test User");
        assert_eq!(cfg.account_name, "reimstest");
    }

    #[test]
    fn validate_rejects_every_bad_shape() {
        let cases: Vec<ProvisionConfig> = vec![
            // No SLA acceptance.
            ProvisionConfig {
                sla_accepted: false,
                ..valid_config()
            },
            // Empty / whitespace-only full name.
            ProvisionConfig {
                full_name: String::new(),
                ..valid_config()
            },
            ProvisionConfig {
                full_name: String::from("   "),
                ..valid_config()
            },
            // Non-ASCII full name (Chinese characters, per the Go test).
            ProvisionConfig {
                full_name: String::from("中文名"),
                ..valid_config()
            },
            // Control character in full name.
            ProvisionConfig {
                full_name: String::from("Bad\tName"),
                ..valid_config()
            },
            // Bad accounts: leading digit, too long, illegal char, empty.
            ProvisionConfig {
                account_name: String::from("1bad"),
                ..valid_config()
            },
            ProvisionConfig {
                account_name: "a".repeat(33),
                ..valid_config()
            },
            ProvisionConfig {
                account_name: String::from("bad name"),
                ..valid_config()
            },
            ProvisionConfig {
                account_name: String::new(),
                ..valid_config()
            },
            // Passwords: empty, too short, non-ASCII, control char.
            ProvisionConfig {
                password: String::new(),
                ..valid_config()
            },
            ProvisionConfig {
                password: String::from("123"),
                ..valid_config()
            },
            ProvisionConfig {
                password: String::from("pässwort"),
                ..valid_config()
            },
            ProvisionConfig {
                password: String::from("ab\ncd"),
                ..valid_config()
            },
        ];
        for (index, mut case) in cases.into_iter().enumerate() {
            assert!(
                validate_provision_config(&mut case).is_err(),
                "case {index} must be rejected: {case:?}"
            );
        }
        // Boundary-valid shapes pass: 1-char and 32-char accounts,
        // 4-char password, underscore/dash/digits after the first letter.
        for account in ["a", "a".repeat(32).as_str()] {
            let mut cfg = valid_config();
            cfg.account_name = String::from(account);
            validate_provision_config(&mut cfg).expect("boundary account");
        }
        let mut cfg = valid_config();
        cfg.account_name = String::from("user_1-x");
        cfg.password = String::from("1234");
        validate_provision_config(&mut cfg).expect("boundary password");
    }

    #[test]
    fn debug_output_redacts_password() {
        let rendered = format!("{:?}", valid_config());
        assert!(!rendered.contains("MyTestPass!99"), "{rendered}");
        assert!(rendered.contains("<redacted>"), "{rendered}");
    }

    #[test]
    fn appearance_tokens_match_go_strings() {
        assert_eq!(ProvisionAppearance::Auto.as_str(), "auto");
        assert_eq!(ProvisionAppearance::Light.as_str(), "light");
        assert_eq!(ProvisionAppearance::Dark.as_str(), "dark");
        assert_eq!(ProvisionAppearance::default(), ProvisionAppearance::Auto);
    }

    #[test]
    fn tools_only_image_carries_the_daemon_payload_without_an_account() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path().join("vm");
        let payload = ProvisionGuestAgent {
            binaries: vec![("gt-tools-guest-agent", b"FIXTURE-AGENT")],
            files: vec![
                ProvisionPayloadFile {
                    name: "gt-tools-guest-tools.conf",
                    mode: 0o100600,
                    data: b"token=tok\nenabled=true\n".to_vec(),
                },
                ProvisionPayloadFile {
                    name: "gt-tools-studio.reims.guest-tools.plist",
                    mode: 0o100644,
                    data: b"<?xml version=\"1.0\"?><plist/>".to_vec(),
                },
            ],
            tools_script: Some(String::from("#!/bin/sh\necho guest-tools\n")),
        };
        let path = build_tools_provision_image(&vm_dir, &payload).expect("build tools image");
        assert_eq!(path, provision_image_path(&vm_dir));
        assert!(has_provision_image(&vm_dir));
        assert!(has_provision_staged_marker(&vm_dir));
        assert!(!has_provision_wipe_pending(&vm_dir));

        let image = std::fs::read(&path).expect("read image");
        for name in [
            "provision-offline.sh",
            "provision-tools.sh",
            "gt-tools-guest-agent",
            "gt-tools-guest-tools.conf",
            "gt-tools-studio.reims.guest-tools.plist",
        ] {
            assert!(
                find_file_in_hfs_plus_image(&image, name).is_some(),
                "{name} must be on the volume"
            );
        }
        assert!(
            find_file_in_hfs_plus_image(&image, "provision.pkg").is_none(),
            "a tools-only image carries no account provisioning package"
        );
        let (offset, size) =
            find_file_in_hfs_plus_image(&image, "provision-offline.sh").expect("offline stub");
        let stub = std::str::from_utf8(&image[offset..offset + size]).expect("stub utf8");
        for account_step in ["dscl", "createhomedir", "sysadminctl", "passwd", "dslocal"] {
            assert!(
                !stub.contains(account_step),
                "the tools-only offline stub must create no account ({account_step}): {stub}"
            );
        }
        let (offset, size) =
            find_file_in_hfs_plus_image(&image, "provision-tools.sh").expect("tools script");
        let tools = std::str::from_utf8(&image[offset..offset + size]).expect("tools utf8");
        assert!(tools.contains("guest-tools"), "{tools}");
        assert!(has_provision_tools_script(&vm_dir));
    }

    #[test]
    fn account_only_image_has_no_tools_script() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path().join("vm");
        assert!(!has_provision_tools_script(&vm_dir));
        build_provision_image(&vm_dir, valid_config(), None).expect("account-only image");
        assert!(has_provision_image(&vm_dir));
        assert!(
            !has_provision_tools_script(&vm_dir),
            "an image built without a guest-tools payload must not advertise provision-tools.sh"
        );
        let payload = ProvisionGuestAgent {
            binaries: vec![("gt-tools-guest-agent", b"FIXTURE-AGENT")],
            files: vec![ProvisionPayloadFile {
                name: "gt-tools-guest-tools.conf",
                mode: 0o100600,
                data: b"token=tok\n".to_vec(),
            }],
            tools_script: Some(String::from("#!/bin/sh\necho tools\n")),
        };
        build_tools_provision_image(&vm_dir, &payload).expect("tools image");
        assert!(
            has_provision_tools_script(&vm_dir),
            "the tools-only image must advertise provision-tools.sh"
        );
    }

    #[test]
    fn build_provision_image_end_to_end_without_password_leak() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path().join("vm");
        let cfg = valid_config();
        let path = build_provision_image(&vm_dir, cfg, None).expect("build image");
        assert_eq!(path, provision_image_path(&vm_dir));
        assert!(has_provision_image(&vm_dir));
        assert!(has_provision_staged_marker(&vm_dir));
        assert!(!has_provision_wipe_pending(&vm_dir));
        // The image embeds the guest install script with the bridge token.
        #[cfg(unix)]
        crate::test_support::assert_owner_only(&path);

        let image = std::fs::read(&path).expect("read image");
        // GPT + HFS+ signatures.
        assert_eq!(&image[510..512], &[0x55, 0xaa], "protective MBR");
        assert_eq!(&image[512..520], b"EFI PART", "primary GPT header");
        let part = 2048 * 512;
        assert_eq!(
            &image[part + 1024..part + 1026],
            b"H+",
            "HFS+ volume header"
        );
        // KEY TEST: the plaintext password appears nowhere in the image.
        assert!(
            !contains_bytes(&image, b"MyTestPass!99"),
            "plaintext password leaked into the REIMSPROV image"
        );

        let (pkg_offset, pkg_size) =
            find_file_in_hfs_plus_image(&image, "provision.pkg").expect("provision.pkg inside");
        let pkg = &image[pkg_offset..pkg_offset + pkg_size];
        assert_eq!(&pkg[0..4], b"xar!");
        assert!(
            contains_bytes(pkg, b"#reims-provision.pkg"),
            "Distribution references the nested pkg"
        );

        let (off_offset, off_size) = find_file_in_hfs_plus_image(&image, "provision-offline.sh")
            .expect("provision-offline.sh inside");
        let offline = std::str::from_utf8(&image[off_offset..off_offset + off_size])
            .expect("offline script utf8");
        assert!(!offline.contains("[ \"$cand\" = \"/\" ]"));
        assert!(offline.contains("TARGET_ARG=\"${1:-}\""));
        assert!(offline.contains("REIMSPROV"));
        assert!(!offline.contains("MyTestPass!99"));

        // Secure wipe removes the built image and its markers.
        secure_remove_provision_image(&vm_dir).expect("wipe built image");
        assert!(!has_provision_image(&vm_dir));
        assert!(!has_provision_staged_marker(&vm_dir));
    }

    #[test]
    fn build_rejects_invalid_config_without_writing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path().join("vm");
        let mut cfg = valid_config();
        cfg.sla_accepted = false;
        assert!(build_provision_image(&vm_dir, cfg, None).is_err());
        assert!(!has_provision_image(&vm_dir));
    }

    #[test]
    fn empty_vm_dir_handling_matches_go() {
        assert_eq!(provision_image_path(Path::new("")), Path::new(""));
        assert!(!has_provision_image(Path::new("")));
        assert!(build_provision_image(Path::new(""), valid_config(), None).is_err());
    }
}
