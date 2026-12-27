//! Shared fixtures for the app-jobs integration tests: a fake platform,
//! app-bundle builders and staging helpers.

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use reims_guest_agent::apps::backend::BackendConfig;
use reims_guest_agent::apps::platform::{
    AxRaiseOutcome, AxResizeOutcome, CommandOutcome, Platform, PlatformCall, PlatformReply,
    RunningAppInfo, TrashFailure, WindowBounds,
};

pub const UUID_A: &str = "6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70";

pub struct FakeState {
    pub commands: Vec<(String, Vec<String>)>,
    pub deny_writable: Vec<PathBuf>,
    pub icons: HashMap<PathBuf, Vec<u8>>,
    pub trash_denied: bool,
    pub trashed: Vec<PathBuf>,
    pub running: Vec<RunningAppInfo>,
    pub ax_trusted: bool,
    pub ax_raise_result: AxRaiseOutcome,
    pub ax_resize_result: AxResizeOutcome,
    pub activate_result: bool,
    pub activated: Vec<i32>,
    pub extra_paths: HashSet<PathBuf>,
    pub hdiutil_mount: Option<PathBuf>,
    pub diskutil_apfs: bool,
    pub diskutil_trim_output: String,
    pub df_output: String,
    pub installer_app_source: Option<PathBuf>,
    pub applications_dir: Option<PathBuf>,
    pub installer_exit: Option<i32>,
    pub installer_runs: usize,
    pub bundle_paths: HashMap<String, String>,
    pub open_exit: Option<i32>,
}

impl Default for FakeState {
    fn default() -> Self {
        Self {
            commands: Vec::new(),
            deny_writable: Vec::new(),
            icons: HashMap::new(),
            trash_denied: false,
            trashed: Vec::new(),
            running: Vec::new(),
            ax_trusted: false,
            ax_raise_result: AxRaiseOutcome::Raised,
            ax_resize_result: AxResizeOutcome::Applied(WindowBounds {
                x: 10,
                y: 20,
                w: 900,
                h: 600,
            }),
            activate_result: true,
            activated: Vec::new(),
            extra_paths: HashSet::new(),
            hdiutil_mount: None,
            diskutil_apfs: true,
            diskutil_trim_output: String::from("Trimmed 4096 bytes\n"),
            df_output: String::from(
                "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk1 100000 1000 50000 2% /System/Volumes/Data\n",
            ),
            installer_app_source: None,
            applications_dir: None,
            installer_exit: None,
            installer_runs: 0,
            bundle_paths: HashMap::new(),
            open_exit: None,
        }
    }
}

#[derive(Clone, Default)]
pub struct FakePlatform {
    pub state: Arc<Mutex<FakeState>>,
}

impl FakePlatform {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard)
    }

    pub fn command_programs(&self) -> Vec<String> {
        self.with(|state| {
            state
                .commands
                .iter()
                .map(|(program, _)| program.clone())
                .collect()
        })
    }

    pub fn command_args(&self, program_suffix: &str) -> Vec<Vec<String>> {
        self.with(|state| {
            state
                .commands
                .iter()
                .filter(|(program, _)| program.ends_with(program_suffix))
                .map(|(_, args)| args.clone())
                .collect()
        })
    }
}

fn copy_dir_all(source: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let destination = target.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            #[cfg(unix)]
            {
                let link = std::fs::read_link(entry.path())?;
                let _ = std::os::unix::fs::symlink(link, destination);
            }
        } else if file_type.is_dir() {
            copy_dir_all(&entry.path(), &destination)?;
        } else {
            std::fs::copy(entry.path(), destination)?;
        }
    }
    Ok(())
}

fn success(stdout: impl Into<String>) -> CommandOutcome {
    CommandOutcome {
        code: Some(0),
        timed_out: false,
        spawn_error: None,
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

fn failure(code: i32) -> CommandOutcome {
    CommandOutcome {
        code: Some(code),
        timed_out: false,
        spawn_error: None,
        stdout: String::new(),
        stderr: String::from("fake failure"),
    }
}

impl Platform for FakePlatform {
    fn call(&self, call: PlatformCall) -> PlatformReply {
        match call {
            PlatformCall::Run { program, args, .. } => {
                let name = Path::new(&program)
                    .file_name()
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_else(|| program.clone());
                self.with(|state| {
                    state.commands.push((program.clone(), args.clone()));
                    let outcome = match name.as_str() {
                        "hdiutil" => match args.first().map(String::as_str) {
                            Some("attach") => {
                                let mount = state.hdiutil_mount.clone().unwrap_or_default();
                                success(format!(
                                    "<?xml version=\"1.0\"?><plist version=\"1.0\"><array><dict><key>mount-point</key><string>{}</string></dict></array></plist>",
                                    mount.display()
                                ))
                            }
                            Some("detach") => success(""),
                            _ => failure(1),
                        },
                        "ditto" => {
                            if args.len() >= 2 {
                                match copy_dir_all(Path::new(&args[0]), Path::new(&args[1])) {
                                    Ok(()) => success(""),
                                    Err(_) => failure(1),
                                }
                            } else {
                                failure(1)
                            }
                        }
                        "codesign" | "xattr" | "lsregister" | "plutil" => success(""),
                        "open" => match state.open_exit {
                            Some(code) => failure(code),
                            None => success(""),
                        },
                        "df" => success(state.df_output.clone()),
                        "diskutil" => match args.first().map(String::as_str) {
                            Some("info") => {
                                if state.diskutil_apfs {
                                    success("File System Personality: APFS\n")
                                } else {
                                    success("File System Personality: HFS+\n")
                                }
                            }
                            Some("apfs") => success(state.diskutil_trim_output.clone()),
                            _ => failure(1),
                        },
                        "installer" => {
                            state.installer_runs += 1;
                            if let Some(code) = state.installer_exit {
                                failure(code)
                            } else {
                                if let (Some(source), Some(apps_dir)) = (
                                    state.installer_app_source.clone(),
                                    state.applications_dir.clone(),
                                ) {
                                    let name = source
                                        .file_name()
                                        .map(|value| value.to_os_string())
                                        .unwrap_or_default();
                                    let _ = copy_dir_all(&source, &apps_dir.join(name));
                                }
                                success("")
                            }
                        }
                        _ => success(""),
                    };
                    PlatformReply::Command(outcome)
                })
            }
            PlatformCall::PathExists { path } => {
                let path = PathBuf::from(path);
                let exists = path.exists() || self.with(|state| state.extra_paths.contains(&path));
                PlatformReply::Bool(exists)
            }
            PlatformCall::DirWritable { path } => {
                let path = PathBuf::from(path);
                let denied = self.with(|state| {
                    state
                        .deny_writable
                        .iter()
                        .any(|denied| path == *denied || path.starts_with(denied))
                });
                PlatformReply::Bool(!denied)
            }
            PlatformCall::IconPng { path } => {
                let png = self.with(|state| state.icons.get(Path::new(&path)).cloned());
                PlatformReply::Icon(png)
            }
            PlatformCall::TrashItem { path } => {
                let path = PathBuf::from(path);
                let reply = self.with(|state| {
                    if state.trash_denied {
                        Err(TrashFailure::PermissionDenied)
                    } else {
                        state.trashed.push(path.clone());
                        if path.is_dir() {
                            std::fs::remove_dir_all(&path)
                                .map_err(|error| TrashFailure::Failed(error.to_string()))
                        } else if path.exists() {
                            std::fs::remove_file(&path)
                                .map_err(|error| TrashFailure::Failed(error.to_string()))
                        } else {
                            Ok(())
                        }
                    }
                });
                PlatformReply::Trash(reply)
            }
            PlatformCall::RunningApplications => {
                PlatformReply::Running(self.with(|state| state.running.clone()))
            }
            PlatformCall::Activate { pid } => {
                let result = self.with(|state| {
                    state.activated.push(pid);
                    state.activate_result
                });
                PlatformReply::Bool(result)
            }
            PlatformCall::AxTrusted => PlatformReply::Bool(self.with(|state| state.ax_trusted)),
            PlatformCall::AxRaise { .. } => {
                PlatformReply::Raised(self.with(|state| state.ax_raise_result.clone()))
            }
            PlatformCall::AxResize { .. } => {
                PlatformReply::Resized(self.with(|state| state.ax_resize_result.clone()))
            }
            PlatformCall::BundlePath { bundle } => {
                PlatformReply::Path(self.with(|state| state.bundle_paths.get(&bundle).cloned()))
            }
        }
    }
}

pub fn png_signature_256() -> Vec<u8> {
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png.extend_from_slice(&13_u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&256_u32.to_be_bytes());
    png.extend_from_slice(&256_u32.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0]);
    png.extend_from_slice(&[0, 0, 0, 0]);
    png.resize(64, 0);
    png
}

/// Minimal Mach-O header bytes for the requested architectures.
pub fn macho_bytes(archs: &[&str]) -> Vec<u8> {
    let cpu = |arch: &str| -> u32 {
        match arch {
            "x86_64" => 0x0100_0007,
            "arm64" => 0x0100_000C,
            "i386" => 0x0000_0007,
            _ => 0,
        }
    };
    if archs.len() == 1 {
        let mut bytes = vec![0xCF, 0xFA, 0xED, 0xFE];
        bytes.extend_from_slice(&cpu(archs[0]).to_le_bytes());
        bytes.extend_from_slice(&[0_u8; 24]);
        return bytes;
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
    bytes.extend_from_slice(&u32::try_from(archs.len()).unwrap_or(0).to_be_bytes());
    for arch in archs {
        bytes.extend_from_slice(&cpu(arch).to_be_bytes());
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(&0_u32.to_be_bytes());
    }
    bytes
}

pub fn plist_xml(bundle: &str, name: &str, executable: &str, version: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         <key>CFBundleIdentifier</key><string>{bundle}</string>\n\
         <key>CFBundleName</key><string>{name}</string>\n\
         <key>CFBundleExecutable</key><string>{executable}</string>\n\
         <key>CFBundleShortVersionString</key><string>{version}</string>\n\
         <key>CFBundleDocumentTypes</key><array><dict><key>CFBundleTypeName</key><string>Nested &amp; ignored</string></dict></array>\n\
         </dict>\n</plist>\n"
    )
}

pub fn write_app(
    parent: &Path,
    app_name: &str,
    bundle: &str,
    executable: &str,
    archs: &[&str],
    version: Option<&str>,
) -> PathBuf {
    let app = parent.join(app_name);
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    std::fs::create_dir_all(&macos).expect("create app dirs");
    let plist = match version {
        Some(version) => plist_xml(
            bundle,
            app_name.trim_end_matches(".app"),
            executable,
            version,
        ),
        None => format!(
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>\
             <key>CFBundleIdentifier</key><string>{bundle}</string>\
             <key>CFBundleName</key><string>{}</string>\
             <key>CFBundleExecutable</key><string>{executable}</string>\
             </dict></plist>",
            app_name.trim_end_matches(".app")
        ),
    };
    std::fs::write(contents.join("Info.plist"), plist).expect("write plist");
    std::fs::write(macos.join(executable), macho_bytes(archs)).expect("write executable");
    app
}

pub fn stage_file(share: &Path, uuid: &str, name: &str, bytes: &[u8]) -> PathBuf {
    let dir = share.join(".apps-inbox").join(uuid);
    std::fs::create_dir_all(&dir).expect("create inbox uuid dir");
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write staged file");
    path
}

pub fn copy_dir(source: &Path, target: &Path) {
    copy_dir_all(source, target).expect("copy dir");
}

pub fn test_config(root: &Path) -> BackendConfig {
    let home = root.join("home");
    let share = root.join("share");
    let apps = root.join("apps");
    let data = root.join("data");
    for dir in [&home, &share, &apps, &data] {
        std::fs::create_dir_all(dir).expect("create fixture dirs");
    }
    let mut config = BackendConfig::macos(&home, &share);
    config.applications_dir = apps;
    config.system_applications_dirs = Vec::new();
    config.data_volume = data;
    config.launch_pid_wait_ms = 0;
    config.hdiutil = String::from("/fake/hdiutil");
    config.ditto = String::from("/fake/ditto");
    config.xattr = String::from("/fake/xattr");
    config.codesign = String::from("/fake/codesign");
    config.lsregister = String::from("/fake/lsregister");
    config.open = String::from("/fake/open");
    config.df = String::from("/fake/df");
    config.diskutil = String::from("/fake/diskutil");
    config.plutil = String::from("/fake/plutil");
    config.lipo_fallback = String::from("/fake/lipo");
    config.installer = String::from("/fake/installer");
    config
}

pub fn job_body(id: &str, op: &str, args: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "v": 1,
        "id": id,
        "op": op,
        "args": args,
        "ttl_ms": 15000,
        "lease_ms": 15000,
        "created_ms": 1,
    }))
    .expect("serialize job")
}

pub fn envelope_json(body: &str) -> serde_json::Value {
    serde_json::from_str(body).expect("result envelope json")
}
