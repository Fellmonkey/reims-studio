//! Clipboard longpoll tests: immediate answers, timeouts, wakeups,
//! the never-set slot and bad `since`/`wait` values. Split out of
//! `tests.rs` to keep every file reviewable.

use super::fixture::{
    fixture, fixture_with_policy, http_request, request, request_bytes, response_body,
};

#[tokio::test]
async fn longpoll_answers_immediately_when_id_differs_and_since_is_zero() {
    let fixture = fixture().await;
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"first"),
        )
        .await
        .contains("204 No Content")
    );
    // since=0 answers at once on a SET slot (every set id is ≥ 1, so
    // the `!=` comparison delivers it), with the policy header stamped.
    // The never-set slot is the exception: it waits instead (see
    // `longpoll_on_never_set_slot_waits_then_304`).
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=0&wait=5", b""),
    )
    .await;
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "set-slot since=0 answered at once: {:?}",
        started.elapsed()
    );
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(
        response.contains("X-Clip-Policy: enabled=1;dir=bidirectional;text=1;files=1;images=1"),
        "got: {response}"
    );
    // The header also carries the bridge session epoch (additive, after the
    // policy bits): payload ids restart at 1 per session, so the guest
    // agent keys its id-scoped markers by it.
    let policy_line = response
        .lines()
        .find(|line| line.starts_with("X-Clip-Policy:"))
        .expect("policy header line");
    let epoch = policy_line
        .split(';')
        .find_map(|part| part.strip_prefix("epoch="))
        .expect("epoch field");
    assert_ne!(epoch, "0", "the epoch is never the agent's no-epoch 0");
    assert!(epoch.parse::<u64>().is_ok(), "numeric epoch: {epoch}");
    assert!(response.ends_with("kind=text\nid=1\n"), "got: {response:?}");
    // Any id unequal to the current SET slot's id also answers
    // immediately — including a stale `since` above it left over from
    // before a bridge restart — on the JSON form as well.
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json?since=99&wait=5", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.contains(r#""id":1"#), "got: {response}");
    // The no-query legacy forms stay immediate reads.
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta", b""),
    )
    .await;
    assert!(response.ends_with("kind=text\nid=1\n"), "got: {response:?}");
}

#[tokio::test]
async fn longpoll_timeout_answers_304_with_policy_header() {
    let fixture = fixture().await;
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"first"),
        )
        .await
        .contains("204 No Content")
    );
    let started = std::time::Instant::now();
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=1&wait=1", b""),
    )
    .await;
    assert!(
        String::from_utf8_lossy(&response).contains("304 Not Modified"),
        "got: {}",
        String::from_utf8_lossy(&response)
    );
    assert!(response_body(&response).is_empty(), "304 carries no body");
    assert!(
        String::from_utf8_lossy(&response).contains("X-Clip-Policy: enabled=1;"),
        "got: {}",
        String::from_utf8_lossy(&response)
    );
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(900),
        "the wait actually waited: {:?}",
        started.elapsed()
    );
    // wait=0 never waits.
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json?since=1&wait=0", b""),
    )
    .await;
    assert!(response.contains("304 Not Modified"), "got: {response}");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "wait=0 answered at once: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn longpoll_wakes_when_another_task_posts() {
    let fixture = fixture().await;
    assert!(
        request(fixture.address, &http_request("POST", "/clipboard", b"one"),)
            .await
            .contains("204 No Content")
    );
    let address = fixture.address;
    let (ready_tx, mut ready_rx) = tokio::sync::mpsc::channel::<()>(1);
    let waiter = tokio::spawn(async move {
        let _ = ready_tx.send(()).await;
        request(
            address,
            &http_request("GET", "/clipboard/meta?since=1&wait=5", b""),
        )
        .await
    });
    // Wait until the longpoll is about to send its request, so the POST
    // below wakes a parked waiter instead of racing it.
    ready_rx.recv().await.expect("longpoll ready");
    assert!(
        request(fixture.address, &http_request("POST", "/clipboard", b"two"),)
            .await
            .contains("204 No Content")
    );
    let response = waiter.await.expect("longpoll task");
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.ends_with("kind=text\nid=2\n"), "got: {response:?}");
}

#[test]
fn never_set_slot_is_only_the_initial_id_zero_text() {
    // Id 0 + empty text is only the never-set slot (the longpoll
    // "unchanged" rule); a posted empty text gets id ≥ 1 — a real payload.
    let mut state = crate::ClipboardState::default();
    assert!(state.payload().is_initial_empty());
    assert_eq!(state.set_text(String::new()), 1);
    assert!(!state.payload().is_initial_empty());
}

#[tokio::test]
async fn longpoll_on_never_set_slot_waits_then_304() {
    // S8c regression: `since=0&wait=1` on the empty initial slot used
    // to answer 200 (kind=text id=0) instantly, so the guest agent
    // spun at full speed re-applying nothing. It must now wait
    // like an unchanged id and answer 304 at the deadline.
    let fixture = fixture().await;
    let started = std::time::Instant::now();
    let response = request_bytes(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=0&wait=1", b""),
    )
    .await;
    assert!(
        String::from_utf8_lossy(&response).contains("304 Not Modified"),
        "got: {}",
        String::from_utf8_lossy(&response)
    );
    assert!(response_body(&response).is_empty(), "304 carries no body");
    assert!(
        String::from_utf8_lossy(&response).contains("X-Clip-Policy: enabled=1;"),
        "got: {}",
        String::from_utf8_lossy(&response)
    );
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(900),
        "the wait actually waited: {:?}",
        started.elapsed()
    );
    // A stale pre-restart `since` above the current id (0) on the
    // still never-set slot waits the same way instead of taking the
    // old `!=` immediate path — on the JSON form too.
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard.json?since=5&wait=1", b""),
    )
    .await;
    assert!(response.contains("304 Not Modified"), "got: {response}");
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(900),
        "stale-since wait actually waited: {:?}",
        started.elapsed()
    );
    // wait=0 never waits, but still answers 304 (not the empty 200)
    // for the never-set slot.
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=0&wait=0", b""),
    )
    .await;
    assert!(response.contains("304 Not Modified"), "got: {response}");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "wait=0 answered at once: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn longpoll_on_never_set_slot_wakes_on_first_post() {
    let fixture = fixture().await;
    let address = fixture.address;
    let (ready_tx, mut ready_rx) = tokio::sync::mpsc::channel::<()>(1);
    let waiter = tokio::spawn(async move {
        let _ = ready_tx.send(()).await;
        request(
            address,
            &http_request("GET", "/clipboard/meta?since=0&wait=5", b""),
        )
        .await
    });
    ready_rx.recv().await.expect("longpoll ready");
    assert!(
        !waiter.is_finished(),
        "never-set slot must hold the longpoll open, not answer at once"
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"first"),
        )
        .await
        .contains("204 No Content")
    );
    let response = waiter.await.expect("longpoll task");
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.ends_with("kind=text\nid=1\n"), "got: {response:?}");
    // The slot is set now: a stale `since` above the current id (the
    // pre-restart shapes) answers immediately via `!=`, no wait.
    let started = std::time::Instant::now();
    let response = request(
        fixture.address,
        &http_request("GET", "/clipboard/meta?since=99&wait=5", b""),
    )
    .await;
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "set-slot stale since answered at once: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn longpoll_stale_since_colliding_with_first_post_still_delivers() {
    // Bridge-restart corner: the poller carries `since=1` from the
    // previous incarnation, the slot reset to the never-set id 0, and
    // the first post in this incarnation is assigned id 1 again. The
    // id comparison alone would read "unchanged" forever; the watch
    // firing during the wait is what makes this waiter deliver.
    let fixture = fixture().await;
    let address = fixture.address;
    let (ready_tx, mut ready_rx) = tokio::sync::mpsc::channel::<()>(1);
    let waiter = tokio::spawn(async move {
        let _ = ready_tx.send(()).await;
        request(
            address,
            &http_request("GET", "/clipboard/meta?since=1&wait=5", b""),
        )
        .await
    });
    ready_rx.recv().await.expect("longpoll ready");
    assert!(
        !waiter.is_finished(),
        "stale since on the never-set slot must wait for the first post"
    );
    assert!(
        request(
            fixture.address,
            &http_request("POST", "/clipboard", b"first"),
        )
        .await
        .contains("204 No Content")
    );
    let response = waiter.await.expect("longpoll task");
    assert!(response.contains("200 OK"), "got: {response}");
    assert!(response.ends_with("kind=text\nid=1\n"), "got: {response:?}");
}

#[tokio::test]
async fn longpoll_rejects_bad_since_and_wait() {
    let fixture = fixture().await;
    for path in [
        "/clipboard/meta?since=abc&wait=1",
        "/clipboard/meta?since=1&wait=-1",
        "/clipboard.json?since=1&wait=abc",
        "/clipboard.json?since=1.5&wait=1",
    ] {
        let response = request(fixture.address, &http_request("GET", path, b"")).await;
        assert!(
            response.contains("400 Bad Request"),
            "{path}: got: {response}"
        );
    }
}

#[tokio::test]
async fn longpoll_waking_into_a_disabled_policy_answers_503() {
    use reims_core::contracts::ClipboardPolicy;
    let (fixture, handle) = fixture_with_policy(ClipboardPolicy::default()).await;
    assert!(
        request(fixture.address, &http_request("POST", "/clipboard", b"one"),)
            .await
            .contains("204 No Content")
    );
    let address = fixture.address;
    let (ready_tx, mut ready_rx) = tokio::sync::mpsc::channel::<()>(1);
    let waiter = tokio::spawn(async move {
        let _ = ready_tx.send(()).await;
        request(
            address,
            &http_request("GET", "/clipboard/meta?since=1&wait=5", b""),
        )
        .await
    });
    ready_rx.recv().await.expect("longpoll ready");
    *handle.write().expect("policy lock") = ClipboardPolicy {
        enabled: false,
        ..ClipboardPolicy::default()
    };
    let response = waiter.await.expect("longpoll task");
    assert!(
        response.contains("503 Service Unavailable"),
        "got: {response}"
    );
    assert!(response.contains("Retry-After: 5"), "got: {response}");
}

/// Session epochs are fresh per bridge instance and never 0 (the guest
/// agent reads 0 as "no epoch"), so an id-scoped marker from one session
/// can never match another's.
#[test]
fn bridge_session_epochs_are_fresh_and_nonzero() {
    let first = crate::next_session_epoch();
    let second = crate::next_session_epoch();
    assert_ne!(first, 0);
    assert_ne!(first, second);
}
