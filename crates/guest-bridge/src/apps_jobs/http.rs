//! HTTP handlers for the two app-jobs channels.

use std::time::Duration;

use tokio::net::TcpStream;

use crate::http::respond;
use crate::{
    APPS_POLL_DEFAULT_WAIT_SECS, APPS_POLL_MAX_WAIT_SECS, APPS_POLL_MIN_WAIT_SECS, AppsChannel,
    BridgeError, PollOutcome, State, SubmitOutcome,
};

/// Parses the `/apps/poll` query string: mandatory `agent`
/// (`1..=32` chars of `[A-Za-z0-9_-]`) and optional `wait` seconds
/// (default 25, clamped to 1..=30, non-numeric falls back to 25).
pub(crate) fn parse_poll_query(query: Option<&str>) -> Result<(String, Duration), &'static str> {
    let mut agent: Option<&str> = None;
    let mut wait_raw: Option<&str> = None;
    for pair in query.unwrap_or_default().split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key {
            "agent" => agent = Some(value),
            "wait" => wait_raw = Some(value),
            _ => {}
        }
    }
    let Some(agent) = agent else {
        return Err("missing agent");
    };
    if agent.is_empty()
        || agent.len() > 32
        || !agent
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err("bad agent");
    }
    let wait_secs = wait_raw
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(APPS_POLL_DEFAULT_WAIT_SECS)
        .clamp(APPS_POLL_MIN_WAIT_SECS, APPS_POLL_MAX_WAIT_SECS);
    Ok((agent.to_owned(), Duration::from_secs(wait_secs)))
}

pub(crate) async fn handle_poll(
    stream: &mut TcpStream,
    state: &State,
    channel: AppsChannel,
    query: Option<&str>,
) -> Result<(), BridgeError> {
    let Some(service) = state.apps_jobs.as_ref() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"apps jobs disabled",
        )
        .await;
    };
    let (agent, wait) = match parse_poll_query(query) {
        Ok(parsed) => parsed,
        Err(reason) => {
            return respond(stream, "400 Bad Request", "text/plain", reason.as_bytes()).await;
        }
    };
    let _ = agent;
    match service.poll(channel, wait).await {
        PollOutcome::Job(job) => {
            let body = serde_json::to_vec(&job).unwrap_or_default();
            respond(stream, "200 OK", "application/json", &body).await
        }
        PollOutcome::None => respond(stream, "204 No Content", "text/plain", b"").await,
    }
}

pub(crate) async fn handle_result(
    stream: &mut TcpStream,
    state: &State,
    channel: AppsChannel,
    body: &[u8],
) -> Result<(), BridgeError> {
    let Some(service) = state.apps_jobs.as_ref() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"apps jobs disabled",
        )
        .await;
    };
    match service.submit_result_json(channel, body) {
        SubmitOutcome::Accepted | SubmitOutcome::Duplicate => {
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        SubmitOutcome::AlreadyFinished => {
            respond(
                stream,
                "409 Conflict",
                "application/json",
                br#"{"error":"already_finished"}"#,
            )
            .await
        }
        SubmitOutcome::UnknownJob => {
            respond(
                stream,
                "410 Gone",
                "application/json",
                br#"{"error":"unknown_job"}"#,
            )
            .await
        }
        SubmitOutcome::Invalid(reason) => {
            respond(stream, "400 Bad Request", "text/plain", reason.as_bytes()).await
        }
        SubmitOutcome::TooLarge => {
            respond(stream, "413 Payload Too Large", "text/plain", b"too large").await
        }
    }
}
