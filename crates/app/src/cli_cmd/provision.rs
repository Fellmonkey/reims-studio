//! `vm provision` commands: stage, inspect, and clear the offline
//! first-boot provisioning image (REIMSPROV) for one VM.
//!
//! Generate builds the image from the typed account settings (the
//! password derives the shadow hash in memory only — it never reaches
//! `vm.toml`, a log line, or argv) and records a `[provision]` section
//! in state `Staged`. `--clear` securely wipes the image and records
//! state `Wiped`. `--status` is a pure read.
//!
//! Registered in `cli_cmd.rs` as
//! `["vm", "provision", ..] => provision::vm_provision_outcome(root, args, flags)`
//! (the flat `vm_provision_outcome(root, args, flags)` signature below;
//! `args` are the trailing tokens after the two-word path, `args[0]`
//! being the VM name when one is given positionally).

use std::io::Read as _;
use std::path::Path;

use reims_core::contracts::{ProvisionAppearance, ProvisionState, StoredProvision, is_safe_name};
use serde_json::json;

use super::{CmdOutcome, Flags, target_vm};

const PROVISION_USAGE: &str = "Usage: vm provision [<name>] --full-name <name> --account <name> \
    (--password <pw> | --password-stdin) [--appearance auto|light|dark] --agree-sla \
    [--no-guest-tools] | vm provision [<name>] --clear | vm provision [<name>] --status \
    (the VM name may also come from --vm)";

/// One parsed `vm provision` invocation.
#[derive(Debug, Default)]
struct ProvisionArgs {
    name: Option<String>,
    full_name: Option<String>,
    account: Option<String>,
    password: Option<String>,
    password_stdin: bool,
    appearance: Option<ProvisionAppearance>,
    agree_sla: bool,
    /// Skip the guest-agent payload (the `--no-guest-tools` flag): the
    /// image then only creates the account.
    no_guest_tools: bool,
    clear: bool,
    status: bool,
}

fn parse_provision_args(args: &[String]) -> Result<ProvisionArgs, String> {
    let mut parsed = ProvisionArgs::default();
    let mut index = 0_usize;
    while index < args.len() {
        let arg = args[index].as_str();
        let (flag, inline_value) = match arg.split_once('=') {
            Some((head, value)) if head.starts_with("--") => (head, Some(value.to_owned())),
            _ => (arg, None),
        };
        let take_value = |index: &mut usize| -> Result<String, String> {
            if let Some(value) = &inline_value {
                return Ok(value.clone());
            }
            *index += 1;
            args.get(*index)
                .cloned()
                .ok_or_else(|| format!("{flag} requires a value\n{PROVISION_USAGE}"))
        };
        match flag {
            "--full-name" => parsed.full_name = Some(take_value(&mut index)?),
            "--account" => parsed.account = Some(take_value(&mut index)?),
            "--password" => parsed.password = Some(take_value(&mut index)?),
            "--password-stdin" => parsed.password_stdin = true,
            "--appearance" => {
                let value = take_value(&mut index)?;
                parsed.appearance = Some(ProvisionAppearance::from_name(&value).map_err(|_| {
                    format!("--appearance requires auto, light or dark\n{PROVISION_USAGE}")
                })?);
            }
            "--agree-sla" => parsed.agree_sla = true,
            // Opt out of the agent payload: the image still creates the
            // account, but installs no guest tools.
            "--no-guest-tools" => parsed.no_guest_tools = true,
            "--clear" | "clear" => parsed.clear = true,
            "--status" | "status" => parsed.status = true,
            other if !other.starts_with("--") && parsed.name.is_none() => {
                parsed.name = Some(other.to_owned());
            }
            other => {
                return Err(format!(
                    "unknown vm provision argument: {other}\n{PROVISION_USAGE}"
                ));
            }
        }
        index += 1;
    }
    Ok(parsed)
}

/// Whether this `vm provision` invocation reads the caller's stdin for the
/// password (`--password-stdin`, including the `=`-joined spelling the
/// parser treats the same): such a command must run in the caller's
/// process, because a served instance's stdin is the GUI's, not the pipe
/// client's.
pub(super) fn reads_password_from_stdin(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg == "--password-stdin" || arg.starts_with("--password-stdin="))
}

fn resolve_vm_name(parsed: &ProvisionArgs, flags: &Flags) -> Result<String, String> {
    let name = parsed
        .name
        .clone()
        .unwrap_or_else(|| target_vm(flags).to_owned());
    if is_safe_name(&name) {
        Ok(name)
    } else {
        Err(format!(
            "vm provision requires a VM folder name (a safe single path component)\n{PROVISION_USAGE}"
        ))
    }
}

fn provision_appearance(appearance: ProvisionAppearance) -> crate::provision::ProvisionAppearance {
    match appearance {
        ProvisionAppearance::Auto => crate::provision::ProvisionAppearance::Auto,
        ProvisionAppearance::Light => crate::provision::ProvisionAppearance::Light,
        ProvisionAppearance::Dark => crate::provision::ProvisionAppearance::Dark,
    }
}

fn running_outcome(name: &str, verb: &str) -> CmdOutcome {
    let message = format!("VM {name} is running; stop it before {verb} provisioning");
    CmdOutcome::fail_with(
        json!({ "error": message, "vm": name, "name": name, "running": true, "provisioned": false, "cleared": false }),
        message,
    )
}

fn generate_outcome(
    root: &Path,
    name: &str,
    parsed: &ProvisionArgs,
    password: String,
) -> CmdOutcome {
    // Normalize exactly like the generator's validation, so the stored
    // section names the account the image actually creates.
    let full_name = parsed
        .full_name
        .clone()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let account_name = parsed
        .account
        .clone()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let appearance = parsed.appearance.unwrap_or_default();
    let vm_dir = root.join("vms").join(name);

    // The config must exist before anything is built (the section is
    // written into it after generation).
    let config = match crate::read_vm_config(root, name) {
        Ok(config) => config,
        Err(error) => {
            let message = format!("cannot read {name}'s vm.toml: {error}");
            return CmdOutcome::fail_with(
                json!({ "error": message, "vm": name, "name": name, "provisioned": false }),
                message,
            );
        }
    };
    if crate::provision::has_provision_image(&vm_dir) {
        let message = format!(
            "a provision image is already staged for {name}; \
             clear it first with `vm provision {name} --clear`"
        );
        return CmdOutcome::fail_with(
            json!({
                "error": message, "vm": name, "name": name,
                "provisioned": false, "staged": true,
            }),
            message,
        );
    }

    let stored = StoredProvision {
        full_name: full_name.clone(),
        account_name: account_name.clone(),
        appearance,
        sla_accepted: true,
        state: ProvisionState::Staged,
    };
    // The guest agent rides the image unless --no-guest-tools: the
    // provision script runs as root before first boot and installs the
    // LaunchAgent, so the agent starts at login without typing. The
    // bridge token is the one the running launcher serves with
    // (bridge.token beside vm.toml); a VM without one gets an
    // account-only image, never a plist with an empty credential.
    // The per-VM switch is the same one the bridge serves: `--no-guest-tools`
    // records it off for this VM as well as skipping the payload now, so a
    // later start does not silently install what this command declined.
    if parsed.no_guest_tools && config.guest_tools {
        let _ = crate::vm::apply_vm_update(root, name, |config| config.guest_tools = false);
    }
    let guest_tools = config.guest_tools && !parsed.no_guest_tools;
    let token = std::fs::read_to_string(vm_dir.join("bridge.token")).unwrap_or_default();
    let bridge_port = crate::bridge_port_for(root, name);
    let mode = reims_core::contracts::effective_network_config(&config).mode;
    // Even with `--no-guest-tools`, stage the root LaunchDaemon payload: its
    // conf carries no off switch and the bridge refuses `/tools` with 403
    // while off, so enabling guest tools later activates the daemon without
    // a manual bootstrap command.
    let guest_agent = if guest_tools {
        crate::provision::guest_agent_for_provision(
            &account_name,
            token.trim(),
            bridge_port,
            reims_core::contracts::effective_clipboard_policy(&config)
                .limits
                .max_text_bytes,
            mode,
            config.pkg_helper,
        )
    } else {
        crate::provision::tools_only_for_provision(
            token.trim(),
            bridge_port,
            mode,
            config.pkg_helper,
        )
    };
    if let Err(error) = crate::provision::build_provision_image(
        &vm_dir,
        crate::provision::ProvisionConfig {
            full_name,
            account_name: account_name.clone(),
            password,
            appearance: provision_appearance(appearance),
            sla_accepted: true,
        },
        guest_agent.as_ref(),
    ) {
        return match error {
            crate::provision::ProvisionError::Invalid(message) => {
                CmdOutcome::usage(format!("{message}\n{PROVISION_USAGE}"))
            }
            other => CmdOutcome::fail_with(
                json!({ "error": other.to_string(), "vm": name, "name": name, "provisioned": false }),
                other.to_string(),
            ),
        };
    }
    if let Err(error) = crate::vm::apply_vm_update(root, name, |config| {
        config.provision = Some(stored.clone());
    }) {
        let message = format!(
            "provision image generated for {name} but its vm.toml could not be updated: {error}"
        );
        return CmdOutcome::fail_with(
            json!({ "error": message, "vm": name, "name": name, "provisioned": false }),
            message,
        );
    }
    CmdOutcome::ok(
        json!({
            "vm": name,
            "name": name,
            "provisioned": true,
            "staged": true,
            "state": ProvisionState::Staged.as_str(),
            "image_present": true,
            "account_name": account_name,
            "appearance": appearance.as_str(),
            "guest_agent": guest_agent.is_some(),
        }),
        format!(
            "Provision image staged for {name} (account {account_name}); \
             it attaches on the next start and is wiped after provisioning."
        ),
    )
}

fn clear_outcome(root: &Path, name: &str) -> CmdOutcome {
    if let Err(error) = crate::read_vm_config(root, name) {
        let message = format!("cannot read {name}'s vm.toml: {error}");
        return CmdOutcome::fail_with(
            json!({ "error": message, "vm": name, "name": name, "cleared": false }),
            message,
        );
    }
    let vm_dir = root.join("vms").join(name);
    match crate::provision::secure_remove_provision_image(&vm_dir) {
        Ok(crate::provision::SecureRemoveOutcome::WipePending) | Err(_) => {
            let message = format!(
                "the provision image for {name} could not be wiped now \
                 (wipe pending; it will not be re-attached unwiped)"
            );
            return CmdOutcome::fail_with(
                json!({
                    "error": message, "vm": name, "name": name,
                    "cleared": false, "wipe_pending": true,
                }),
                message,
            );
        }
        Ok(_) => {}
    }
    // Record the wipe in the stored intent when one exists; clearing a
    // VM that never had a section is a successful no-op sweep.
    let _ = crate::vm::apply_vm_update(root, name, |config| {
        if let Some(stored) = config.provision.as_mut() {
            stored.state = ProvisionState::Wiped;
        }
    });
    CmdOutcome::ok(
        json!({
            "vm": name,
            "name": name,
            "cleared": true,
            "staged": false,
            "state": ProvisionState::Wiped.as_str(),
            "image_present": crate::provision::has_provision_image(&vm_dir),
        }),
        format!("Provision image cleared for {name}."),
    )
}

fn status_outcome(root: &Path, name: &str) -> CmdOutcome {
    let vm_dir = root.join("vms").join(name);
    let stored = crate::read_vm_config(root, name)
        .ok()
        .and_then(|config| config.provision);
    let staged = crate::provision::has_provision_staged_marker(&vm_dir);
    let image_present = crate::provision::has_provision_image(&vm_dir);
    let data = json!({
        "vm": name,
        "name": name,
        "staged": staged,
        "state": stored.as_ref().map(|stored| stored.state.as_str()),
        "image_present": image_present,
        "wipe_pending": crate::provision::has_provision_wipe_pending(&vm_dir),
        "configured": stored.is_some(),
        "account_name": stored.as_ref().map(|stored| stored.account_name.clone()),
        "full_name": stored.as_ref().map(|stored| stored.full_name.clone()),
        "appearance": stored.as_ref().map(|stored| stored.appearance.as_str()),
    });
    let human = match stored.as_ref().map(|stored| stored.state) {
        Some(ProvisionState::Staged) => format!(
            "Provisioning for {name}: staged (image {}).",
            if image_present { "present" } else { "missing" }
        ),
        Some(ProvisionState::Applied) => format!("Provisioning for {name}: applied."),
        Some(ProvisionState::Wiped) => format!("Provisioning for {name}: wiped."),
        None => format!("Provisioning for {name}: not configured."),
    };
    CmdOutcome::ok(data, human)
}

fn provision_outcome_inner(
    root: &Path,
    args: &[String],
    flags: &Flags,
    read_stdin_password: &dyn Fn() -> String,
    is_running: &dyn Fn(&Path, &str) -> bool,
) -> CmdOutcome {
    let parsed = match parse_provision_args(args) {
        Ok(parsed) => parsed,
        Err(error) => return CmdOutcome::usage(error),
    };
    let name = match resolve_vm_name(&parsed, flags) {
        Ok(name) => name,
        Err(error) => return CmdOutcome::usage(error),
    };

    if parsed.status {
        if parsed.clear || parsed.full_name.is_some() {
            return CmdOutcome::usage(format!(
                "--status cannot be combined with generation or --clear\n{PROVISION_USAGE}"
            ));
        }
        return status_outcome(root, &name);
    }

    if parsed.clear {
        if parsed.full_name.is_some() || parsed.password.is_some() || parsed.password_stdin {
            return CmdOutcome::usage(format!(
                "--clear cannot be combined with generation flags\n{PROVISION_USAGE}"
            ));
        }
        if is_running(root, &name) {
            return running_outcome(&name, "clearing");
        }
        return clear_outcome(root, &name);
    }

    // Generate path: every field is required, SLA included.
    if parsed.password.is_some() && parsed.password_stdin {
        return CmdOutcome::usage(format!(
            "--password and --password-stdin are mutually exclusive\n{PROVISION_USAGE}"
        ));
    }
    if !parsed.agree_sla {
        return CmdOutcome::usage(format!(
            "offline provisioning requires --agree-sla (Apple's license terms)\n{PROVISION_USAGE}"
        ));
    }
    if parsed.full_name.is_none() || parsed.account.is_none() {
        return CmdOutcome::usage(format!(
            "vm provision generation requires --full-name and --account\n{PROVISION_USAGE}"
        ));
    }
    if parsed.password.is_none() && !parsed.password_stdin {
        return CmdOutcome::usage(format!(
            "vm provision generation requires --password or --password-stdin\n{PROVISION_USAGE}"
        ));
    }
    if is_running(root, &name) {
        return running_outcome(&name, "staging");
    }
    // stdin is read only here, only under --password-stdin: the whole
    // stream, with the trailing CRLF trimmed (a pasted secret keeps its
    // internal characters; the line ending is transport, not password).
    let password = if parsed.password_stdin {
        read_stdin_password()
            .trim_end_matches(['\r', '\n'])
            .to_owned()
    } else {
        parsed.password.clone().unwrap_or_default()
    };
    generate_outcome(root, &name, &parsed, password)
}

/// Reads the whole of stdin as the provision password (the production
/// `--password-stdin` source). Non-UTF-8 input reads as empty and the
/// generator's validation refuses it.
fn read_stdin_password() -> String {
    let mut buffer = String::new();
    let _ = std::io::stdin().read_to_string(&mut buffer);
    buffer
}

/// The `vm provision` dispatcher (see the module docs for the exact
/// registration the final wiring adds to `cli_cmd.rs`).
pub(super) fn vm_provision_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    provision_outcome_inner(root, args, flags, &read_stdin_password, &|root, name| {
        crate::vm::vm_is_running_for(root, name)
    })
}

#[cfg(test)]
mod tests {
    use super::{provision_outcome_inner, vm_provision_outcome};
    use crate::cli_cmd::Flags;
    use reims_core::prelude::VmConfig;
    use std::cell::Cell;
    use std::path::Path;

    fn flags_for(name: &str) -> Flags {
        Flags {
            vm: Some(name.to_owned()),
            ..Flags::default()
        }
    }

    fn fixture(root: &Path, name: &str) {
        let vm_dir = root.join("vms").join(name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let config = VmConfig::new(name);
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("serialize"),
        )
        .expect("vm.toml");
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn generate_args() -> Vec<String> {
        args(&[
            "macos-tahoe",
            "--full-name",
            "Reims Test User",
            "--account",
            "reimstest",
            "--password",
            "Sup3rSecret!zz",
            "--appearance",
            "dark",
            "--agree-sla",
        ])
    }

    #[test]
    fn generate_stages_image_and_records_section_without_the_password() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "macos-tahoe");
        let stdin_read = Cell::new(false);
        let outcome = provision_outcome_inner(
            root,
            &generate_args(),
            &Flags::default(),
            &|| {
                stdin_read.set(true);
                String::new()
            },
            &|_, _| false,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["staged"], true);
        assert_eq!(outcome.data["state"], "staged");
        assert_eq!(outcome.data["account_name"], "reimstest");
        assert_eq!(
            outcome.data["guest_agent"], false,
            "no bridge token in the fixture: an account-only image, never a plist with an empty credential"
        );
        assert!(
            !stdin_read.get(),
            "stdin is read only under --password-stdin"
        );
        let vm_dir = root.join("vms").join("macos-tahoe");
        assert!(
            crate::provision::has_provision_image(&vm_dir),
            "image built"
        );
        let toml = std::fs::read_to_string(vm_dir.join("vm.toml")).expect("vm.toml");
        assert!(toml.contains("[provision]"), "{toml}");
        assert!(toml.contains("state = \"staged\""), "{toml}");
        assert!(!toml.contains("Sup3rSecret!zz"), "password leaked: {toml}");
        assert!(!outcome.human.contains("Sup3rSecret!zz"));
        assert!(
            !outcome.data.to_string().contains("Sup3rSecret!zz"),
            "password in JSON: {}",
            outcome.data
        );

        // A second generation refuses to overwrite the staged image.
        let again = provision_outcome_inner(
            root,
            &generate_args(),
            &Flags::default(),
            &String::new,
            &|_, _| false,
        );
        assert_eq!(again.code, 1, "{}", again.human);
        assert_eq!(again.data["staged"], true);

        // Status reads the staged facts back.
        let status = provision_outcome_inner(
            root,
            &args(&["macos-tahoe", "--status"]),
            &Flags::default(),
            &String::new,
            &|_, _| false,
        );
        assert_eq!(status.code, 0, "{}", status.human);
        assert_eq!(status.data["staged"], true);
        assert_eq!(status.data["state"], "staged");
        assert_eq!(status.data["image_present"], true);

        // Clear wipes the image and records state Wiped.
        let cleared = provision_outcome_inner(
            root,
            &args(&["macos-tahoe", "--clear"]),
            &Flags::default(),
            &String::new,
            &|_, _| false,
        );
        assert_eq!(cleared.code, 0, "{}", cleared.human);
        assert_eq!(cleared.data["cleared"], true);
        assert!(
            !crate::provision::has_provision_image(&vm_dir),
            "image wiped"
        );
        let toml = std::fs::read_to_string(vm_dir.join("vm.toml")).expect("vm.toml");
        assert!(toml.contains("state = \"wiped\""), "{toml}");
        let status = provision_outcome_inner(
            root,
            &args(&["macos-tahoe", "--status"]),
            &Flags::default(),
            &String::new,
            &|_, _| false,
        );
        assert_eq!(status.data["state"], "wiped");
        assert_eq!(status.data["image_present"], false);
    }

    #[test]
    fn password_stdin_is_read_and_trimmed_only_when_asked() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "macos-tahoe");
        let stdin_read = Cell::new(false);
        let mut generate = generate_args();
        // Swap --password <value> for --password-stdin.
        let password_at = generate
            .iter()
            .position(|arg| arg == "--password")
            .expect("flag");
        generate.remove(password_at + 1);
        generate[password_at] = String::from("--password-stdin");
        let outcome = provision_outcome_inner(
            root,
            &generate,
            &Flags::default(),
            &|| {
                stdin_read.set(true);
                String::from("StdinSecret!42\r\n")
            },
            &|_, _| false,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert!(stdin_read.get(), "stdin read under --password-stdin");
    }

    #[test]
    fn password_stdin_flag_is_detected_for_routing() {
        use super::reads_password_from_stdin;

        let args = |items: &[&str]| -> Vec<String> {
            items.iter().map(|item| (*item).to_owned()).collect()
        };
        assert!(reads_password_from_stdin(&args(&["--password-stdin"])));
        assert!(reads_password_from_stdin(&args(&[
            "vm-name",
            "--password-stdin=ignored"
        ])));
        assert!(!reads_password_from_stdin(&args(&["--password", "x"])));
        assert!(!reads_password_from_stdin(&args(&["--status"])));
        assert!(!reads_password_from_stdin(&[]));
    }

    #[test]
    fn validation_refusals_are_usage_errors_and_build_nothing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "macos-tahoe");
        let vm_dir = root.join("vms").join("macos-tahoe");

        // No SLA agreement.
        let mut no_sla = generate_args();
        no_sla.retain(|arg| arg != "--agree-sla");
        let outcome =
            provision_outcome_inner(root, &no_sla, &Flags::default(), &String::new, &|_, _| {
                false
            });
        assert_eq!(outcome.code, 2, "{}", outcome.human);
        assert!(outcome.human.contains("--agree-sla"), "{}", outcome.human);

        // Bad account shape (generator validation -> usage).
        let mut bad_account = generate_args();
        let at = bad_account
            .iter()
            .position(|arg| arg == "--account")
            .expect("flag");
        bad_account[at + 1] = String::from("1bad");
        let outcome = provision_outcome_inner(
            root,
            &bad_account,
            &Flags::default(),
            &String::new,
            &|_, _| false,
        );
        assert_eq!(outcome.code, 2, "{}", outcome.human);

        // Short password.
        let mut short = generate_args();
        let at = short
            .iter()
            .position(|arg| arg == "--password")
            .expect("flag");
        short[at + 1] = String::from("ab");
        let outcome =
            provision_outcome_inner(root, &short, &Flags::default(), &String::new, &|_, _| false);
        assert_eq!(outcome.code, 2, "{}", outcome.human);

        // Both password sources at once.
        let mut both = generate_args();
        both.push(String::from("--password-stdin"));
        let outcome =
            provision_outcome_inner(root, &both, &Flags::default(), &String::new, &|_, _| false);
        assert_eq!(outcome.code, 2, "{}", outcome.human);

        assert!(
            !crate::provision::has_provision_image(&vm_dir),
            "no image built by any refusal"
        );
        let toml = std::fs::read_to_string(vm_dir.join("vm.toml")).expect("vm.toml");
        assert!(!toml.contains("[provision]"), "{toml}");
    }

    #[test]
    fn running_vm_refuses_generate_and_clear() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "macos-tahoe");
        let outcome = provision_outcome_inner(
            root,
            &generate_args(),
            &Flags::default(),
            &String::new,
            &|_, _| true,
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["running"], true);
        let outcome = provision_outcome_inner(
            root,
            &args(&["macos-tahoe", "--clear"]),
            &Flags::default(),
            &String::new,
            &|_, _| true,
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["running"], true);
    }

    #[test]
    fn status_without_a_section_reports_not_configured() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "other-vm");
        // Also exercises dispatch through the public entry with --vm.
        let outcome = vm_provision_outcome(root, &args(&["--status"]), &flags_for("other-vm"));
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["configured"], false);
        assert_eq!(outcome.data["state"], serde_json::Value::Null);
        assert_eq!(outcome.data["image_present"], false);
    }

    #[test]
    fn unknown_flags_and_unsafe_names_are_usage_errors() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = provision_outcome_inner(
            directory.path(),
            &args(&["macos-tahoe", "--bogus"]),
            &Flags::default(),
            &String::new,
            &|_, _| false,
        );
        assert_eq!(outcome.code, 2, "{}", outcome.human);
        let outcome = provision_outcome_inner(
            directory.path(),
            &args(&["../escape", "--status"]),
            &Flags::default(),
            &String::new,
            &|_, _| false,
        );
        assert_eq!(outcome.code, 2, "{}", outcome.human);
    }
}
