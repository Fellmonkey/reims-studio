//! Guest-tools route tests: the `/tools/...` payload outside the share,
//! the off switch, authentication, and the DAV-alias containment. Split
//! out of `http_units.rs` for the source-files line cap.

use super::fixture::{fixture, http_request, request, request_bytes};

fn bearer(token: &str, path: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n")
        .into_bytes()
}

#[tokio::test]
async fn tools_are_served_from_outside_the_share() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    tokio::fs::create_dir_all(&fixture.tools)
        .await
        .expect("tools dir");
    tokio::fs::write(
        fixture.share.join("guest-agent.version"),
        b"version=9.9.9\n",
    )
    .await
    .expect("share manifest");
    tokio::fs::write(
        fixture.tools.join("guest-agent.version"),
        b"version=1.2.3\n",
    )
    .await
    .expect("tools manifest");
    let response = request(
        fixture.address,
        &http_request("GET", "/tools/guest-agent.version", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.ends_with("version=1.2.3\n"), "got: {response}");

    // The share copy is not aliased under /tools: a path-shaped name is
    // refused and nothing joins the tools root.
    for bad in [
        "/tools/../share/guest-agent.version",
        "/tools/%2e%2e/share/guest-agent.version",
    ] {
        let response = request(fixture.address, &http_request("GET", bad, b"")).await;
        assert!(
            !response.contains("version=9.9.9"),
            "{bad} reached the share: {response}"
        );
        assert!(
            response.contains("400 Bad Request") || response.contains("404 Not Found"),
            "{bad}: got: {response}"
        );
    }
}

/// Turning guest tools off closes both the manifest and the bootstrap
/// route explicitly with 403, even for an authenticated caller, while the
/// rest of the bridge keeps serving.
#[tokio::test]
async fn guest_tools_off_stops_serving_the_manifest() {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let tools = directory.path().join("guest-tools");
    tokio::fs::create_dir_all(&tools).await.expect("tools");
    tokio::fs::write(tools.join("guest-agent.version"), b"version=1.2.3\n")
        .await
        .expect("manifest");
    tokio::fs::write(tools.join("install.sh"), b"echo install\n")
        .await
        .expect("install");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let config = crate::BridgeConfig::new(0, "secret", share)
        .with_tools_dir(tools)
        .with_guest_tools(false);
    let server = tokio::spawn(crate::serve_on(listener, config));
    for target in ["/tools/guest-agent.version", "/bootstrap"] {
        let response = request(address, &http_request("GET", target, b"")).await;
        assert!(
            response.contains("403 Forbidden"),
            "{target}: got: {response}"
        );
        assert!(
            response.contains("guest tools disabled"),
            "{target}: got: {response}"
        );
    }
    // The rest of the portal still answers.
    let response = request(address, b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
    assert!(response.contains("200 OK"), "{response}");
    server.abort();
}

/// The default tools root is a sibling of the share, never inside it, and
/// extra listener ports are deduplicated and skip the primary port.
#[test]
fn the_default_tools_dir_is_a_sibling_of_the_share() {
    let config = crate::BridgeConfig::new(8080, "token", std::path::Path::new("/tmp/root/share"));
    assert_eq!(
        config.tools_dir,
        std::path::PathBuf::from("/tmp/root/guest-tools")
    );
    assert!(!config.tools_dir.starts_with(&config.share_dir));
    assert!(config.guest_tools, "tools are served unless switched off");
    assert_eq!(
        config.with_extra_ports([8081, 8081, 0, 8080]).extra_ports,
        vec![8081]
    );
}

/// A share root (or a named mount) that overlaps the tools directory is
/// refused, so the payload can never be read or replaced through a DAV
/// alias.
#[tokio::test]
async fn a_shared_folder_cannot_alias_the_tools_directory() {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let tools = directory.path().join("guest-tools");
    tokio::fs::create_dir_all(&tools).await.expect("tools");
    tokio::fs::write(tools.join("guest-agent.version"), b"version=1.2.3\n")
        .await
        .expect("manifest");
    // The whole portable root as a named mount would contain the tools.
    let config = crate::BridgeConfig::new(0, "secret", share)
        .with_tools_dir(tools)
        .with_folder(crate::SharedFolderMount {
            id: String::from("alias"),
            dir: directory.path().to_path_buf(),
            writable: true,
        });
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let server = tokio::spawn(crate::serve_on(listener, config));
    let response = request(
        address,
        &http_request("GET", "/davf/alias/guest-tools/guest-agent.version", b""),
    )
    .await;
    assert!(
        !response.contains("version=1.2.3"),
        "the tools directory is reachable through a DAV alias: {response}"
    );
    // The dedicated route still serves it.
    let response = request(
        address,
        &http_request("GET", "/tools/guest-agent.version", b""),
    )
    .await;
    assert!(response.ends_with("version=1.2.3\n"), "got: {response}");
    server.abort();
}

/// Tools configured inside the share root are refused at serve time: the
/// guest can write the share, so serving the agent from there would let it
/// replace the binary it is told to run.
#[test]
fn a_tools_dir_inside_the_share_is_refused() {
    let config = crate::BridgeConfig::new(0, "secret", std::path::Path::new("root/share"))
        .with_tools_dir(std::path::Path::new("root/share/guest-tools"));
    assert!(config.validate_for_serve(false).is_err());
    // The same directory as a sibling passes.
    let config = crate::BridgeConfig::new(0, "secret", std::path::Path::new("root/share"))
        .with_tools_dir(std::path::Path::new("root/guest-tools"));
    config.validate_for_serve(false).expect("sibling tools dir");
}

/// The tools route authenticates like every other guest route: no bearer
/// token, no payload.
#[tokio::test]
async fn tools_require_the_bearer_token() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.tools)
        .await
        .expect("tools dir");
    tokio::fs::write(fixture.tools.join("guest-agent"), b"agent")
        .await
        .expect("agent");
    let response = request(
        fixture.address,
        b"GET /tools/guest-agent HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(response.contains("401 Unauthorized"), "got: {response}");
    assert!(!response.contains("agent"), "payload leaked: {response}");
}

/// Toggling guest tools on a running VM reconfigures the live bridge through
/// the shared handle: the dashboard's bootstrap command is no longer rejected
/// with 403 until the VM restarts.
#[tokio::test]
async fn live_guest_tools_switch_reconfigures_the_running_bridge() {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let tools = directory.path().join("guest-tools");
    tokio::fs::create_dir_all(&tools).await.expect("tools");
    tokio::fs::write(tools.join("guest-agent.version"), b"version=1.2.3\n")
        .await
        .expect("manifest");
    tokio::fs::write(tools.join("install.sh"), b"echo install\n")
        .await
        .expect("install");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let config = crate::BridgeConfig::new(0, "secret", share)
        .with_tools_dir(tools)
        .with_guest_tools(false);
    let handle = config.guest_tools_handle();
    let server = tokio::spawn(crate::serve_on(listener, config));
    for target in ["/tools/guest-agent.version", "/bootstrap"] {
        let response = request(address, &http_request("GET", target, b"")).await;
        assert!(response.contains("403 Forbidden"), "{target}: {response}");
    }
    *handle.write().expect("lock") = true;
    for target in ["/tools/guest-agent.version", "/bootstrap"] {
        let response = request(address, &http_request("GET", target, b"")).await;
        assert!(response.contains("200 OK"), "{target}: {response}");
    }
    *handle.write().expect("lock") = false;
    let response = request(
        address,
        &http_request("GET", "/tools/guest-agent.version", b""),
    )
    .await;
    assert!(response.contains("403 Forbidden"), "{response}");
    server.abort();
}

/// After `bridge.token` rotates, the previously served token still fetches
/// the version manifest and the two confs so the root daemon and user agent
/// can learn the current token. It never authorizes binaries, bootstrap or
/// any clipboard/other route.
#[tokio::test]
async fn a_rotated_token_authorizes_conf_reconciliation_only() {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let tools = directory.path().join("guest-tools");
    tokio::fs::create_dir_all(&tools).await.expect("tools");
    tokio::fs::write(
        tools.join("guest-agent.version"),
        b"version=1.2.3\nsize=5\nsha256=0000000000000000000000000000000000000000000000000000000000000000\n",
    )
    .await
    .expect("manifest");
    for name in ["guest-tools.conf", "guest-tools-daemon.conf"] {
        tokio::fs::write(tools.join(name), b"token=new-secret\n")
            .await
            .expect("conf");
    }
    tokio::fs::write(tools.join("guest-agent"), b"agent")
        .await
        .expect("agent");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let config = crate::BridgeConfig::new(0, "new-secret", share)
        .with_tools_dir(tools)
        .with_previous_tokens(["old-secret"])
        .with_install_secret(Some(String::from("bootstrap-secret")));
    let server = tokio::spawn(crate::serve_on(listener, config));
    for target in [
        "/tools/guest-agent.version",
        "/tools/guest-tools.conf",
        "/tools/guest-tools-daemon.conf",
    ] {
        let response = request_bytes(address, &bearer("old-secret", target)).await;
        let response = String::from_utf8_lossy(&response);
        assert!(response.contains("200 OK"), "{target}: {response}");
    }
    for target in [
        "/tools/guest-agent",
        "/bootstrap?secret=wrong",
        "/clipboard",
    ] {
        let response = request_bytes(address, &bearer("old-secret", target)).await;
        let response = String::from_utf8_lossy(&response);
        assert!(
            response.contains("401 Unauthorized"),
            "{target}: {response}"
        );
    }
    let response = request_bytes(address, &bearer("new-secret", "/tools/guest-agent")).await;
    assert!(
        String::from_utf8_lossy(&response).contains("agent"),
        "the current token still serves binaries"
    );
    server.abort();
}

/// A shared folder pointing at the parent tools root or a sibling VM's
/// payload is refused by `with_folder` (and again by `validate_for_serve`),
/// so a guest can never reach another VM's bearer token through DAV.
#[test]
fn tools_root_guard_refuses_parent_and_sibling_mounts() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let share = root.join("share");
    let tools_root = root.join("guest-tools");
    let own = tools_root.join("vm-a");
    let sibling = tools_root.join("vm-b");
    let mut config = crate::BridgeConfig::new(8080, "token", &share)
        .with_tools_dir(&own)
        .with_tools_root(&tools_root);
    for dir in [&tools_root, &own, &sibling] {
        config = config.with_folder(crate::SharedFolderMount {
            id: String::from("probe"),
            dir: dir.clone(),
            writable: true,
        });
        assert!(
            config.folders().iter().all(|folder| folder.id != "probe"),
            "a mount overlapping {} must be refused",
            dir.display()
        );
    }
    // A folder outside the tools root still mounts.
    config = config.with_folder(crate::SharedFolderMount {
        id: String::from("docs"),
        dir: root.join("docs"),
        writable: true,
    });
    assert!(config.folders().iter().any(|folder| folder.id == "docs"));
}
