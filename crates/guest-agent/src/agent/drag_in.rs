//! Native drag-in worker: queues the host's drag-in source commands to the
//! resident overlay helper and reports its source events back to the bridge.
//!
//! The launcher's drag-in coordinator sends commands through the bridge's
//! guest longpoll (`GET /drag-in/poll`); this worker hands each command to
//! `overlayd` through a small state-dir file. `overlayd` runs the real
//! AppKit `NSDraggingSession` and appends `ready`/`ended`/`failed` lines to
//! the event log, which this worker forwards as `POST /drag-in/event`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::bridge::BridgeClient;

/// The command file `overlayd` polls.
const COMMAND_FILE: &str = "drag-in-cmd.json";
/// The event log `overlayd` appends to.
const EVENTS_FILE: &str = "drag-in-events.log";
/// How long one command longpoll waits on the bridge side.
const POLL_WAIT_SECS: u64 = 25;
/// How often the event log is read for new `overlayd` lines.
const EVENT_POLL: Duration = Duration::from_millis(10);

/// One command from the launcher; the same JSON shape `reims_guest_bridge` sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum IncomingCommand {
    Start {
        id: u64,
        x: f64,
        y: f64,
        files: Vec<String>,
    },
    Cancel {
        id: u64,
    },
}

/// The command handed to `overlayd`; files are absolute guest paths under the
/// live WebDAV mount root (`<state>/mount-node`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum OverlayCommand {
    Start {
        id: u64,
        x: f64,
        y: f64,
        files: Vec<String>,
    },
    Cancel {
        id: u64,
    },
}

/// One parsed `overlayd` event line.
#[derive(Debug, Clone, PartialEq)]
enum OverlayEvent {
    Ready { id: u64, x: f64, y: f64 },
    Started(u64),
    Ended { id: u64, accepted: bool },
    Failed { id: u64, reason: String },
}

/// Starts the worker's command and event tasks. On macOS only the agent runs
/// this; the code stays platform-free so its parsing is unit-tested on the host.
pub(crate) fn spawn(client: BridgeClient, state_dir: PathBuf) {
    let _ = std::fs::write(state_dir.join(EVENTS_FILE), b"");
    let _ = std::fs::remove_file(state_dir.join(COMMAND_FILE));
    tokio::spawn(command_loop(client.clone(), state_dir.clone()));
    tokio::spawn(event_loop(client, state_dir));
}

async fn command_loop(client: BridgeClient, state_dir: PathBuf) {
    loop {
        match client.longpoll_drag_in(POLL_WAIT_SECS).await {
            Ok(Some(body)) => {
                if let Ok(command) = serde_json::from_slice::<IncomingCommand>(&body)
                    && let Some(overlay) = to_overlay_command(command, &state_dir)
                {
                    let _ = write_command(&overlay, &state_dir);
                }
            }
            Ok(None) => {}
            Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
}

/// Resolves a launcher command's relative share paths under the live WebDAV
/// mount root (`<state>/mount-node`) and validates the rest of the shape before
/// `overlayd` sees it.
fn to_overlay_command(command: IncomingCommand, state_dir: &Path) -> Option<OverlayCommand> {
    match command {
        IncomingCommand::Cancel { id } => (id > 0).then_some(OverlayCommand::Cancel { id }),
        IncomingCommand::Start { id, x, y, files } => {
            let unit = |value: f64| value.is_finite() && (0.0..=1.0).contains(&value);
            if id == 0 || !unit(x) || !unit(y) || files.is_empty() || files.len() > 64 {
                return None;
            }
            // The live WebDAV mount root rather than the `~/ReimsShare` symlink:
            // the watchdog may have flipped the symlink to the local sync copy,
            // whose new files arrive on a tick, while the mount reads the host
            // share as it is now.
            let root = state_dir.join("mount-node");
            let mut resolved = Vec::with_capacity(files.len());
            for file in files {
                if file.is_empty()
                    || file.starts_with('/')
                    || file.contains('\\')
                    || file.split('/').any(|part| part.is_empty() || part == "..")
                {
                    return None;
                }
                let path = root.join(&file);
                resolved.push(path.to_string_lossy().into_owned());
            }
            Some(OverlayCommand::Start {
                id,
                x,
                y,
                files: resolved,
            })
        }
    }
}

fn write_command(command: &OverlayCommand, state_dir: &Path) -> std::io::Result<()> {
    let path = state_dir.join(COMMAND_FILE);
    let tmp = state_dir.join(format!("{COMMAND_FILE}.tmp-{}", std::process::id()));
    let body = serde_json::to_vec(command).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, body)?;
    std::fs::rename(tmp, path)
}

async fn event_loop(client: BridgeClient, state_dir: PathBuf) {
    let path = state_dir.join(EVENTS_FILE);
    let mut offset = 0u64;
    let mut partial = String::new();
    loop {
        match std::fs::read(&path) {
            Ok(bytes) => {
                if (bytes.len() as u64) < offset {
                    offset = 0;
                    partial.clear();
                }
                if (bytes.len() as u64) > offset {
                    let start = usize::try_from(offset).unwrap_or(bytes.len());
                    let chunk = &bytes[start..];
                    offset = bytes.len() as u64;
                    partial.push_str(&String::from_utf8_lossy(chunk));
                    while let Some(end) = partial.find('\n') {
                        let line = partial[..end].trim_end_matches('\r').to_owned();
                        partial.drain(..=end);
                        if let Some(event) = parse_event(&line) {
                            let body = event_json(&event);
                            let _ = client.post_drag_in_event(body.as_bytes()).await;
                        }
                    }
                    if partial.len() > 4096 {
                        partial.clear();
                    }
                }
            }
            Err(_) => {
                offset = 0;
                partial.clear();
            }
        }
        tokio::time::sleep(EVENT_POLL).await;
    }
}

fn parse_event(line: &str) -> Option<OverlayEvent> {
    let mut parts = line.split_whitespace();
    let kind = parts.next()?;
    let id: u64 = parts.next()?.parse().ok()?;
    if id == 0 {
        return None;
    }
    match kind {
        "ready" => {
            let x: f64 = parts.next()?.parse().ok()?;
            let y: f64 = parts.next()?.parse().ok()?;
            (x.is_finite() && y.is_finite()).then_some(OverlayEvent::Ready { id, x, y })
        }
        "started" => Some(OverlayEvent::Started(id)),
        "ended" => {
            let accepted = match parts.next()? {
                "0" => false,
                "1" => true,
                _ => return None,
            };
            Some(OverlayEvent::Ended { id, accepted })
        }
        "failed" => Some(OverlayEvent::Failed {
            id,
            reason: parts.collect::<Vec<_>>().join(" "),
        }),
        _ => None,
    }
}

fn event_json(event: &OverlayEvent) -> String {
    let value = match event {
        OverlayEvent::Ready { id, x, y } => {
            serde_json::json!({ "event": "ready", "id": id, "x": x, "y": y })
        }
        OverlayEvent::Started(id) => serde_json::json!({ "event": "started", "id": id }),
        OverlayEvent::Ended { id, accepted } => {
            serde_json::json!({ "event": "ended", "id": id, "accepted": accepted })
        }
        OverlayEvent::Failed { id, reason } => {
            serde_json::json!({ "event": "failed", "id": id, "reason": reason })
        }
    };
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_resolve_files_under_mount_node_and_refuse_escapes() {
        let start = IncomingCommand::Start {
            id: 7,
            x: 0.25,
            y: 0.5,
            files: vec![String::from(".drag-in/7/a.txt")],
        };
        let overlay = to_overlay_command(start, Path::new("/state")).expect("command");
        let expected = Path::new("/state")
            .join("mount-node")
            .join(".drag-in/7/a.txt")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            overlay,
            OverlayCommand::Start {
                id: 7,
                x: 0.25,
                y: 0.5,
                files: vec![expected],
            }
        );
        for bad in ["../a", "/a", "a\\b", "", ".drag-in//a"] {
            assert!(
                to_overlay_command(
                    IncomingCommand::Start {
                        id: 7,
                        x: 0.25,
                        y: 0.5,
                        files: vec![String::from(bad)],
                    },
                    Path::new("/state"),
                )
                .is_none(),
                "{bad:?}"
            );
        }
        assert_eq!(
            to_overlay_command(IncomingCommand::Cancel { id: 7 }, Path::new("/state")),
            Some(OverlayCommand::Cancel { id: 7 })
        );
    }

    #[test]
    fn overlay_event_lines_parse_and_serialize() {
        assert_eq!(
            parse_event("ready 4 0.25 0.75"),
            Some(OverlayEvent::Ready {
                id: 4,
                x: 0.25,
                y: 0.75
            })
        );
        assert_eq!(parse_event("started 4"), Some(OverlayEvent::Started(4)));
        assert_eq!(
            parse_event("ended 4 1"),
            Some(OverlayEvent::Ended {
                id: 4,
                accepted: true
            })
        );
        assert_eq!(
            parse_event("ended 4 0"),
            Some(OverlayEvent::Ended {
                id: 4,
                accepted: false
            })
        );
        assert_eq!(
            parse_event("failed 4 no-mount"),
            Some(OverlayEvent::Failed {
                id: 4,
                reason: String::from("no-mount")
            })
        );
        assert_eq!(parse_event("ready 0 0.1 0.2"), None);
        assert_eq!(parse_event("ready 4"), None);
        assert_eq!(parse_event("ready 4 NaN 0.2"), None);
        assert_eq!(parse_event("bogus 4 1"), None);
        assert_eq!(
            event_json(&OverlayEvent::Ended {
                id: 4,
                accepted: true
            }),
            "{\"accepted\":true,\"event\":\"ended\",\"id\":4}"
        );
    }
}
