use serde_json::{Value, json};

use super::test_support::{FakeRunner, layer, load_manifest, manifest_raw, record};
use super::{HostMutationsError, MutationSpec, MutationStatus, PlanAction, RunnerEvidence};
use reims_testkit::temp_root;

fn valid_specs(root: &std::path::Path) -> Vec<MutationSpec> {
    vec![
        MutationSpec::Autostart {
            exe: root.join("reims-studio.exe"),
            workdir: root.to_path_buf(),
        },
        MutationSpec::Whpx,
        MutationSpec::HypervHypervisor,
        MutationSpec::TapWindows {
            driver_dir: root.join("cache").join("tap0901"),
            launcher_exe: root.join("reims-studio.exe"),
        },
        MutationSpec::TapBridge {
            tap_guid: String::from("{12345678-9ABC-DEF0-1122-334455667788}"),
        },
        MutationSpec::Udmabuf,
        MutationSpec::UdmabufListLimit { target: 32_768 },
        MutationSpec::KvmGroup {
            user: String::from("alice"),
        },
        MutationSpec::MaxMapCount { target: 1_048_576 },
        MutationSpec::MinTtl,
        MutationSpec::KvmIgnoreMsrs,
        MutationSpec::UsbUdev,
        MutationSpec::RawDisks {
            user: String::from("alice"),
        },
        MutationSpec::BridgePrepare,
        MutationSpec::LinuxTap {
            vm: String::from("tahoe"),
            tap: String::from("tap-tahoe"),
            bridge: String::from("reimsbr0"),
            uplink: String::from("eth0"),
            user: String::from("alice"),
            create_tap: true,
            attach_uplink: true,
            bridge_up: true,
            attach_tap: true,
            tap_up: true,
        },
        MutationSpec::AppShortcut {
            bundle_id: String::from("com.apple.Safari"),
            app_name: String::from("Safari"),
            launcher_exe: root.join("reims-studio.exe"),
            icon_path: root.join("icons").join("safari.png"),
            install_icon: true,
        },
        MutationSpec::AppFileAssociations {
            launcher_exe: root.join("reims-studio.exe"),
            install_args: vec![String::from("--install-app")],
        },
    ]
}

#[test]
fn manifest_roundtrip_private_permissions_and_atomic_rewrite() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let specs = valid_specs(root.path());
    let raw = MutationSpec::RawDisks {
        user: String::from("alice"),
    };
    fake.set_apply_evidence(
        &raw,
        RunnerEvidence {
            fingerprint: Some(String::from("raw-fp")),
            previous: Some(String::from("member")),
        },
    );
    let autostart = &specs[0];
    fake.set_apply_evidence(
        autostart,
        RunnerEvidence {
            fingerprint: Some(String::from("auto-fp")),
            previous: None,
        },
    );

    for spec in &specs {
        let outcome = layer.apply(spec).expect("apply succeeds");
        assert_eq!(outcome.status, MutationStatus::Applied);
        assert!(outcome.changed);
    }

    let raw_record = record(&layer, "raw-disks:alice").expect("raw-disks recorded");
    assert_eq!(raw_record.fingerprint.as_deref(), Some("raw-fp"));
    assert_eq!(raw_record.previous.as_deref(), Some("member"));
    let autostart_record = record(&layer, "autostart").expect("autostart recorded");
    assert_eq!(autostart_record.fingerprint.as_deref(), Some("auto-fp"));

    let bytes = manifest_raw(&layer);
    let value: Value = serde_json::from_slice(&bytes).expect("manifest JSON");
    assert_eq!(value["version"], json!(1));
    assert_eq!(
        value["mutations"].as_array().map(Vec::len),
        Some(specs.len())
    );
    assert_eq!(value["journal"].as_array().map(Vec::len), Some(specs.len()));
    assert_eq!(value["mutations"][0]["id"], json!("autostart"));
    assert_eq!(value["mutations"][0]["spec"]["type"], json!("autostart"));
    assert_eq!(
        value["mutations"][6]["spec"]["type"],
        json!("udmabuf.list_limit")
    );
    assert_eq!(value["mutations"][6]["spec"]["target"], json!(32_768));
    assert_eq!(value["mutations"][14]["spec"]["type"], json!("linux-tap"));
    assert_eq!(
        value["mutations"][15]["spec"]["type"],
        json!("app-shortcut")
    );
    assert_eq!(
        value["mutations"][16]["spec"]["type"],
        json!("app-file-associations")
    );
    assert_eq!(
        value["mutations"][15]["spec"]["bundle_id"],
        json!("com.apple.Safari")
    );
    assert_eq!(value["mutations"][15]["spec"]["install_icon"], json!(true));
    assert_eq!(
        value["mutations"][16]["spec"]["install_args"],
        json!(["--install-app"])
    );

    for spec in &specs {
        fake.set_probe(spec, super::HostProbe::Owned);
    }
    let listed = layer.list().expect("list");
    assert_eq!(listed.len(), specs.len());
    for (view, spec) in listed.iter().zip(&specs) {
        assert_eq!(view.id, spec.id());
        assert_eq!(view.kind, spec.kind());
        assert_eq!(&view.spec, spec);
        assert_eq!(view.status, MutationStatus::Applied);
        assert!(view.recorded);
        assert!(view.supported);
        assert_eq!(view.remove_steps, spec.remove_steps());
    }
    let status = layer.status().expect("status");
    assert!(status.manifest_present);
    assert_eq!(status.applied, specs.len());
    assert_eq!(status.missing, 0);
    assert_eq!(status.journal.len(), specs.len());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(layer.manifest_path())
            .expect("manifest metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "manifest is owner-only on Unix");
    }

    let mut names: Vec<String> = std::fs::read_dir(root.path())
        .expect("root listing")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            String::from(".host-mutations.lock"),
            String::from("host-mutations.json"),
        ]
    );
}

#[test]
fn manifest_validation_rejects_corrupt_shapes() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    layer.apply(&MutationSpec::Udmabuf).expect("apply udmabuf");
    layer
        .apply(&MutationSpec::KvmGroup {
            user: String::from("alice"),
        })
        .expect("apply kvm");
    let valid: Value = serde_json::from_slice(&manifest_raw(&layer)).expect("manifest JSON");
    let path = layer.manifest_path();

    let cases: Vec<(&str, Value)> = vec![
        ("missing journal", {
            let mut value = valid.clone();
            value.as_object_mut().expect("object").remove("journal");
            value
        }),
        ("unknown top-level field", {
            let mut value = valid.clone();
            value["extra"] = json!(true);
            value
        }),
        ("wrong version", {
            let mut value = valid.clone();
            value["version"] = json!(2);
            value
        }),
        ("mutations not array", {
            let mut value = valid.clone();
            value["mutations"] = json!({});
            value
        }),
        ("mutation missing field", {
            let mut value = valid.clone();
            value["mutations"][0]
                .as_object_mut()
                .expect("mutation object")
                .remove("last_error");
            value
        }),
        ("unknown spec type", {
            let mut value = valid.clone();
            value["mutations"][0]["spec"] = json!({"type": "mystery"});
            value
        }),
        ("spec id mismatch", {
            let mut value = valid.clone();
            value["mutations"][0]["id"] = json!("kvm");
            value
        }),
        ("duplicate mutation id", {
            let mut value = valid.clone();
            let first = value["mutations"][0].clone();
            value["mutations"][1] = first;
            value
        }),
        ("unknown spec field", {
            let mut value = valid.clone();
            value["mutations"][0]["spec"]["extra"] = json!(1);
            value
        }),
        ("journal bool wrong type", {
            let mut value = valid.clone();
            value["journal"][0]["ok"] = json!("yes");
            value
        }),
        ("root not object", json!(["not", "an", "object"])),
    ];

    for (label, value) in cases {
        std::fs::write(
            &path,
            serde_json::to_vec_pretty(&value).expect("encode case"),
        )
        .expect("write case");
        let error = layer.list().expect_err(label);
        assert!(
            matches!(error, HostMutationsError::ManifestInvalid { .. }),
            "{label}: {error:?}"
        );
    }
}

#[test]
fn journal_caps_at_64_newest_events() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let spec = MutationSpec::Udmabuf;
    for _ in 0..33 {
        layer.apply(&spec).expect("apply");
        layer.remove(&spec).expect("remove");
    }
    let manifest = load_manifest(&layer);
    assert_eq!(manifest.journal.len(), 64);
    let last = manifest.journal.last().expect("last journal event");
    assert_eq!(last.action, "remove");
    assert_eq!(last.id, "udmabuf");
    assert!(last.ok);
    let value: Value = serde_json::from_slice(&manifest_raw(&layer)).expect("manifest JSON");
    assert_eq!(value["journal"].as_array().map(Vec::len), Some(64));
}

#[test]
fn manifest_decodes_autostart_paths_from_either_platform() {
    let root = temp_root();
    let path = root.path().join("host-mutations.json");
    for exe in [
        r"C:\Users\A\Reims Studio\reims-studio.exe",
        "/home/a/Reims Studio/reims-studio",
    ] {
        let workdir = if exe.starts_with('/') {
            "/home/a/Reims Studio"
        } else {
            r"C:\Users\A\Reims Studio"
        };
        let value = json!({
            "version": 1,
            "mutations": [{
                "id": "autostart",
                "spec": {"type": "autostart", "exe": exe, "workdir": workdir},
                "applied_at": 10,
                "fingerprint": null,
                "previous": null,
                "last_error": null,
            }],
            "journal": [],
        });
        std::fs::write(&path, serde_json::to_vec(&value).expect("encode")).expect("write");
        let manifest = super::manifest::Manifest::load(&path).expect("cross-platform path decodes");
        assert_eq!(manifest.mutations.len(), 1);
        assert_eq!(manifest.mutations[0].id, "autostart");
    }
}

#[test]
fn manifest_decodes_app_integration_paths_from_either_platform() {
    let root = temp_root();
    let path = root.path().join("host-mutations.json");
    for (launcher, icon) in [
        (
            r"C:\Users\A\Reims Studio\reims-studio.exe",
            r"C:\Users\A\Reims Studio\icons\safari.ico",
        ),
        (
            "/home/a/Reims Studio/reims-studio",
            "/home/a/Reims Studio/icons/safari.png",
        ),
    ] {
        let value = json!({
            "version": 1,
            "mutations": [
                {
                    "id": "app-shortcut:com.apple.Safari",
                    "spec": {
                        "type": "app-shortcut",
                        "bundle_id": "com.apple.Safari",
                        "app_name": "Safari",
                        "launcher_exe": launcher,
                        "icon_path": icon,
                        "install_icon": true,
                    },
                    "applied_at": 10,
                    "fingerprint": "desktop=abc",
                    "previous": null,
                    "last_error": null,
                },
                {
                    "id": "app-file-associations",
                    "spec": {
                        "type": "app-file-associations",
                        "launcher_exe": launcher,
                        "install_args": ["--install-app"],
                    },
                    "applied_at": 11,
                    "fingerprint": null,
                    "previous": null,
                    "last_error": null,
                },
            ],
            "journal": [],
        });
        std::fs::write(&path, serde_json::to_vec(&value).expect("encode")).expect("write");
        let manifest =
            super::manifest::Manifest::load(&path).expect("cross-platform app entries decode");
        assert_eq!(manifest.mutations.len(), 2);
        assert_eq!(manifest.mutations[0].id, "app-shortcut:com.apple.Safari");
        assert_eq!(manifest.mutations[1].id, "app-file-associations");
    }
}

#[test]
fn manifest_rejects_invalid_app_integration_specs() {
    let root = temp_root();
    let path = root.path().join("host-mutations.json");
    let cases = [
        json!({
            "type": "app-shortcut",
            "bundle_id": "../evil",
            "app_name": "Evil",
            "launcher_exe": r"C:\Reims\reims-studio.exe",
            "icon_path": r"C:\Reims\evil.ico",
            "install_icon": false,
        }),
        json!({
            "type": "app-shortcut",
            "bundle_id": "com.apple.Safari",
            "app_name": "Bad\nName",
            "launcher_exe": r"C:\Reims\reims-studio.exe",
            "icon_path": r"C:\Reims\safari.ico",
            "install_icon": false,
        }),
        json!({
            "type": "app-shortcut",
            "bundle_id": "com.apple.Safari",
            "app_name": "Safari",
            "launcher_exe": "relative/reims-studio.exe",
            "icon_path": r"C:\Reims\safari.ico",
            "install_icon": false,
        }),
        json!({
            "type": "app-shortcut",
            "bundle_id": "com.apple.Safari",
            "app_name": "Safari",
            "launcher_exe": r"C:\Reims\reims-studio.exe",
            "icon_path": r"C:\Reims\safari.exe",
            "install_icon": false,
        }),
        json!({
            "type": "app-file-associations",
            "launcher_exe": "/reims/reims-studio",
            "install_args": [1],
        }),
        json!({
            "type": "app-file-associations",
            "launcher_exe": r"C:\Reims\..\evil.exe",
            "install_args": [],
        }),
    ];
    for spec in cases {
        let id = if spec["type"] == "app-shortcut" {
            format!(
                "app-shortcut:{}",
                spec["bundle_id"].as_str().expect("bundle id string")
            )
        } else {
            String::from("app-file-associations")
        };
        let value = json!({
            "version": 1,
            "mutations": [{
                "id": id,
                "spec": spec,
                "applied_at": 10,
                "fingerprint": null,
                "previous": null,
                "last_error": null,
            }],
            "journal": [],
        });
        std::fs::write(&path, serde_json::to_vec(&value).expect("encode")).expect("write");
        let error = super::manifest::Manifest::load(&path)
            .expect_err("invalid app integration spec is rejected");
        assert!(
            format!("{error:?}").contains("ManifestInvalid"),
            "{error:?}"
        );
    }
}

#[test]
fn udmabuf_list_limit_manifest_records_target_and_rejects_zero() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let spec = MutationSpec::UdmabufListLimit { target: 32_768 };
    layer.apply(&spec).expect("apply");
    let stored = record(&layer, "udmabuf.list_limit").expect("record");
    assert_eq!(stored.spec, spec);
    let value: Value = serde_json::from_slice(&manifest_raw(&layer)).expect("manifest JSON");
    assert_eq!(
        value["mutations"][0]["spec"]["type"],
        json!("udmabuf.list_limit")
    );
    assert_eq!(value["mutations"][0]["spec"]["target"], json!(32_768));
    assert_eq!(
        load_manifest(&layer)
            .get_record("udmabuf.list_limit")
            .expect("reloaded record")
            .spec,
        spec
    );

    let zero = json!({
        "version": 1,
        "mutations": [{
            "id": "udmabuf.list_limit",
            "spec": {"type": "udmabuf.list_limit", "target": 0},
            "applied_at": 10,
            "fingerprint": null,
            "previous": null,
            "last_error": null,
        }],
        "journal": [],
    });
    let path = root.path().join("zero-target.json");
    std::fs::write(&path, serde_json::to_vec(&zero).expect("encode")).expect("write");
    assert!(
        super::manifest::Manifest::load(&path).is_err(),
        "a zero target must be rejected when decoding"
    );
}

#[test]
fn manifest_path_lives_under_root_and_missing_manifest_is_empty() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    assert_eq!(
        layer.manifest_path(),
        root.path().join(super::MANIFEST_FILE_NAME)
    );
    assert_eq!(layer.root(), root.path());
    assert!(!layer.manifest_path().exists());
    let views = layer.list().expect("empty list");
    assert!(views.is_empty());
    let plan = layer.dry_run(&MutationSpec::Udmabuf).expect("dry run");
    assert_eq!(plan.action, PlanAction::WouldApply);
    assert!(!layer.manifest_path().exists(), "dry run writes nothing");
    assert_eq!(fake.apply_calls("udmabuf"), 0);
    assert!(fake.revert_calls().is_empty());
}

#[test]
fn public_spec_helpers_are_callable_with_expected_shapes() {
    let user = String::from("alice");
    let spec = MutationSpec::KvmGroup { user: user.clone() };
    assert!(spec.command_preview().contains(&user));
    let raw = MutationSpec::RawDisks { user };
    assert_eq!(spec.kind(), "kvm");
    assert!(!raw.description().is_empty());
    assert!(raw.command_preview().contains("usermod -aG disk"));
    assert_eq!(spec.target(), "kvm group (alice)");
}
