//! Per-VM folder and host-managed file guards against cross-VM writes.

use super::fixture::{
    fixture, fixture_with_folders, http_request, request, request_bytes, response_body,
};

/// A guest in one VM must not be able to overwrite the SSH key or Recovery
/// script that another VM's bootstrap consumes from the shared root.
#[tokio::test]
async fn guests_cannot_overwrite_or_delete_host_managed_share_files() {
    let fixture = fixture().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    tokio::fs::write(fixture.share.join("reims-install.sh"), b"echo install")
        .await
        .expect("seed install");
    tokio::fs::write(
        fixture.share.join("ssh-pubkey.txt"),
        b"ssh-ed25519 host-key",
    )
    .await
    .expect("seed pubkey");
    let post = http_request("POST", "/files/ssh-pubkey.txt", b"ssh-ed25519 attacker");
    assert!(
        request(fixture.address, &post)
            .await
            .contains("403 Forbidden"),
        "a guest must not overwrite the SSH key installed by install.sh"
    );
    let put = http_request("PUT", "/dav/reims-install.sh", b"echo evil");
    let put_response = request(fixture.address, &put).await;
    assert!(
        put_response.contains("403 Forbidden"),
        "a guest must not overwrite the Recovery script: {put_response}"
    );
    let del = http_request("DELETE", "/dav/reims-install.sh", b"");
    assert!(
        request(fixture.address, &del)
            .await
            .contains("403 Forbidden")
    );
    assert_eq!(
        tokio::fs::read(fixture.share.join("reims-install.sh"))
            .await
            .expect("untouched"),
        b"echo install"
    );
    assert_eq!(
        tokio::fs::read(fixture.share.join("ssh-pubkey.txt"))
            .await
            .expect("untouched"),
        b"ssh-ed25519 host-key"
    );
}

/// The folder list comes from this bridge's own mounted folders, not a
/// guest-writable file in the shared root owned by the active VM.
#[tokio::test]
async fn dav_folders_list_comes_from_this_bridges_mounts() {
    let fixture = fixture_with_folders().await;
    tokio::fs::create_dir_all(&fixture.share)
        .await
        .expect("share dir");
    tokio::fs::write(fixture.share.join(".reims-folders"), "spoofed\n")
        .await
        .expect("tampered manifest");
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/dav/.reims-folders", b""),
    )
    .await;
    assert!(response.starts_with(b"HTTP/1.1 200 OK"), "{response:?}");
    assert_eq!(
        response_body(&response),
        b"extra\nreadonly",
        "only this bridge's mounts"
    );
}
