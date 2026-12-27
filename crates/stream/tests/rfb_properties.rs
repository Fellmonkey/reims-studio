//! Proptest coverage for arbitrary chunking, prefixes and mutated input.

mod common;

use std::sync::{Arc, Mutex};

use common::read_fixture;
use proptest::prelude::*;
use reims_stream::rfb::{
    CursorImage, RfbClient, RfbConfig, RfbError, RfbEvent, RfbState, SharedFrame,
};
use reims_stream::types::FrameBuffer;

struct FixtureSpec {
    bytes: Vec<u8>,
    config: RfbConfig,
}

fn valid_fixtures() -> Vec<FixtureSpec> {
    vec![
        FixtureSpec {
            bytes: read_fixture("rfb_none_session.bin"),
            config: RfbConfig::default(),
        },
        FixtureSpec {
            bytes: read_fixture("rfb_vnc_auth_session.bin"),
            config: RfbConfig {
                password: Some("reims123".to_owned()),
                ..RfbConfig::default()
            },
        },
    ]
}

fn make_client(config: &RfbConfig) -> (RfbClient, SharedFrame) {
    let frame: SharedFrame = Arc::new(Mutex::new(FrameBuffer::new(0, 0)));
    let client = RfbClient::new(config.clone(), Arc::clone(&frame));
    (client, frame)
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    events: Vec<RfbEvent>,
    outgoing: Vec<u8>,
    state: RfbState,
    awaiting: bool,
    dims: (u16, u16),
    frame_dims: (u16, u16),
    pixels: Vec<u8>,
    cursor: Option<CursorImage>,
    server_name: String,
}

fn snapshot(client: &mut RfbClient, frame: &SharedFrame, events: Vec<RfbEvent>) -> Outcome {
    let guard = frame
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Outcome {
        events,
        outgoing: client.poll_outgoing(),
        state: client.state(),
        awaiting: client.awaiting_update(),
        dims: client.dimensions(),
        frame_dims: guard.dims(),
        pixels: guard.pixels().to_vec(),
        cursor: client.cursor().cloned(),
        server_name: client.server_name().to_owned(),
    }
}

fn feed_chunks(
    client: &mut RfbClient,
    bytes: &[u8],
    chunks: &[usize],
) -> Result<Vec<RfbEvent>, RfbError> {
    if chunks.is_empty() {
        return client.push_bytes(bytes);
    }
    let mut events = Vec::new();
    let mut offset = 0usize;
    let mut index = 0usize;
    while offset < bytes.len() {
        let size = chunks[index % chunks.len()].max(1);
        let end = offset.saturating_add(size).min(bytes.len());
        events.extend(client.push_bytes(&bytes[offset..end])?);
        offset = end;
        index += 1;
    }
    Ok(events)
}

fn run_whole(spec: &FixtureSpec, bytes: &[u8]) -> Outcome {
    let (mut client, frame) = make_client(&spec.config);
    let events = client
        .push_bytes(bytes)
        .unwrap_or_else(|error| panic!("valid fixture failed: {error:?}"));
    snapshot(&mut client, &frame, events)
}

fn run_chunked(spec: &FixtureSpec, bytes: &[u8], chunks: &[usize]) -> Outcome {
    let (mut client, frame) = make_client(&spec.config);
    let events = feed_chunks(&mut client, bytes, chunks)
        .unwrap_or_else(|error| panic!("valid fixture chunked failed: {error:?}"));
    snapshot(&mut client, &frame, events)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn prop_chunked_valid_sessions_match_whole(
        chunks in prop::collection::vec(1usize..=64, 1..48),
    ) {
        for spec in valid_fixtures() {
            let whole = run_whole(&spec, &spec.bytes);
            let chunked = run_chunked(&spec, &spec.bytes, &chunks);
            prop_assert_eq!(chunked, whole);
        }
    }

    #[test]
    fn prop_chunked_prefix_matches_whole_prefix(
        prefix_len in 0usize..=40_000,
        chunks in prop::collection::vec(1usize..=97, 1..32),
    ) {
        for spec in valid_fixtures() {
            let end = prefix_len.min(spec.bytes.len());
            let prefix = &spec.bytes[..end];
            let whole = run_whole(&spec, prefix);
            let chunked = run_chunked(&spec, prefix, &chunks);
            prop_assert_eq!(chunked, whole);
        }
    }

    #[test]
    fn prop_bit_flips_never_panic_and_stay_bounded(
        positions in prop::collection::vec(any::<usize>(), 1..=4),
        mask in any::<u8>(),
        chunks in prop::collection::vec(1usize..=53, 1..32),
    ) {
        for spec in valid_fixtures() {
            let mut mutated = spec.bytes.clone();
            for position in &positions {
                let index = position % mutated.len();
                mutated[index] ^= mask | 1;
            }
            let (mut client, frame) = make_client(&spec.config);
            let mut error = None;
            let mut offset = 0usize;
            let mut index = 0usize;
            while offset < mutated.len() {
                let size = chunks[index % chunks.len()];
                let end = offset.saturating_add(size).min(mutated.len());
                match client.push_bytes(&mutated[offset..end]) {
                    Ok(_) => {}
                    Err(actual) => {
                        error = Some(actual);
                        break;
                    }
                }
                offset = end;
                index += 1;
            }
            if let Some(expected) = error {
                prop_assert_eq!(client.push_bytes(&[0]).unwrap_err(), expected);
                prop_assert_eq!(client.state(), RfbState::Failed);
            }
            let outgoing = client.poll_outgoing();
            prop_assert!(outgoing.len() <= mutated.len().saturating_mul(4).saturating_add(4096));
            let (width, height) = client.dimensions();
            prop_assert!(width <= 5120 && height <= 2160);
            let guard = frame.lock().unwrap();
            let (frame_width, frame_height) = guard.dims();
            prop_assert!(frame_width <= 5120 && frame_height <= 2160);
            prop_assert_eq!(
                guard.pixels().len(),
                usize::from(frame_width) * usize::from(frame_height) * 4
            );
            drop(guard);
            if let Some(cursor) = client.cursor() {
                prop_assert!(cursor.width <= 512 && cursor.height <= 512);
                prop_assert_eq!(
                    cursor.pixels.len(),
                    usize::from(cursor.width) * usize::from(cursor.height) * 4
                );
            }
        }
    }

    #[test]
    fn prop_arbitrary_bytes_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..=256),
        chunks in prop::collection::vec(1usize..=31, 0..24),
    ) {
        let spec = FixtureSpec {
            bytes: Vec::new(),
            config: RfbConfig::default(),
        };
        let (mut client, frame) = make_client(&spec.config);
        let result = feed_chunks(&mut client, &bytes, &chunks);
        if let Err(error) = result {
            prop_assert_eq!(client.push_bytes(&[]).unwrap_err(), error);
            prop_assert_eq!(client.state(), RfbState::Failed);
        }
        let _ = client.poll_outgoing();
        let (width, height) = client.dimensions();
        prop_assert!(width <= 5120 && height <= 2160);
        let guard = frame.lock().unwrap();
        prop_assert!(guard.dims().0 <= 5120 && guard.dims().1 <= 2160);
    }
}
