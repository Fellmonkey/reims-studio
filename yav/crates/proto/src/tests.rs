//! Contract tests for the protocol envelope and message groups.

use super::*;

#[test]
fn envelope_round_trip_tags_version_and_message_type() -> Result<(), Box<dyn std::error::Error>> {
    let hello = SessionHello::new(
        "studio-client",
        vec![Capability::Input, Capability::Surface],
    )?;
    let envelope = Envelope::new(7, Message::Session(SessionMessage::Hello(hello)));
    let bytes = envelope.to_json_vec()?;
    let json: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(json["version"], serde_json::json!(PROTOCOL_VERSION));
    assert_eq!(json["id"], serde_json::json!(7));
    assert_eq!(json["type"], "session");
    assert_eq!(json["payload"]["op"], "hello");
    assert_eq!(json["payload"]["client"], "studio-client");
    assert_eq!(
        json["payload"]["capabilities"],
        serde_json::json!(["input", "surface"])
    );
    assert_eq!(Envelope::from_json_slice(&bytes)?, envelope);
    Ok(())
}

#[test]
fn header_and_decode_reject_unsupported_protocol_versions() {
    let header = Header::new(42);
    assert_eq!(header.version, PROTOCOL_VERSION);
    assert_eq!(header.id, 42);
    assert_eq!(header.validate(), Ok(()));
    let envelope = Envelope::new(1, Message::Input(InputMessage::ReleaseAll));
    assert_eq!(envelope.header.version, PROTOCOL_VERSION);
    let stale = Header {
        version: PROTOCOL_VERSION + 1,
        id: 0,
    };
    assert_eq!(
        stale.validate(),
        Err(ProtocolError::UnsupportedVersion {
            found: PROTOCOL_VERSION + 1,
            expected: PROTOCOL_VERSION,
        })
    );
    let raw = format!(
        r#"{{"version":{},"id":1,"type":"input","payload":{{"op":"release_all"}}}}"#,
        PROTOCOL_VERSION + 1
    );
    assert_eq!(
        Envelope::from_json_slice(raw.as_bytes()),
        Err(ProtocolError::UnsupportedVersion {
            found: PROTOCOL_VERSION + 1,
            expected: PROTOCOL_VERSION,
        })
    );
}

#[test]
fn unknown_message_and_operation_variants_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("telepathy", serde_json::json!({})),
        ("session", serde_json::json!({"op": "reboot"})),
        (
            "surface",
            serde_json::json!({"op": "codec", "codec": "h264"}),
        ),
        ("files", serde_json::json!({"op": "stream"})),
    ];
    for (kind, payload) in cases {
        let raw = serde_json::json!({
            "version": PROTOCOL_VERSION,
            "id": 1,
            "type": kind,
            "payload": payload,
        });
        let bytes = serde_json::to_vec(&raw)?;
        assert!(
            Envelope::from_json_slice(&bytes).is_err(),
            "unknown variant accepted: {raw}"
        );
    }
    let unknown_op = serde_json::json!({
        "type": "input",
        "payload": {"op": "teleport"},
    });
    assert!(serde_json::from_value::<Message>(unknown_op).is_err());
    Ok(())
}

#[test]
fn decode_rejects_envelopes_over_the_size_bound() {
    let oversized = vec![b' '; MAX_ENVELOPE_BYTES + 1];
    assert_eq!(
        Envelope::from_json_slice(&oversized),
        Err(ProtocolError::MessageTooLarge {
            size: MAX_ENVELOPE_BYTES + 1,
            max: MAX_ENVELOPE_BYTES,
        })
    );
}

#[test]
fn session_validation_bounds_labels_and_capabilities() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        SessionHello::new("", Vec::new()),
        Err(ProtocolError::EmptyField { field: "client" })
    );
    let long = "x".repeat(MAX_LABEL_BYTES + 1);
    assert_eq!(
        SessionHello::new(long, Vec::new()),
        Err(ProtocolError::FieldTooLong {
            field: "client",
            len: MAX_LABEL_BYTES + 1,
            max: MAX_LABEL_BYTES,
        })
    );
    let too_many = vec![Capability::Input; MAX_CAPABILITIES + 1];
    assert_eq!(
        SessionHello::new("client", too_many),
        Err(ProtocolError::TooManyItems {
            field: "capabilities",
            count: MAX_CAPABILITIES + 1,
            max: MAX_CAPABILITIES,
        })
    );
    assert_eq!(
        SessionReady::new(""),
        Err(ProtocolError::EmptyField {
            field: "session_id"
        })
    );
    let close = SessionClose::new(CloseReason::IdleTimeout);
    let envelope = Envelope::new(11, Message::Session(SessionMessage::Close(close)));
    let bytes = envelope.to_json_vec()?;
    assert_eq!(Envelope::from_json_slice(&bytes)?, envelope);
    Ok(())
}

#[test]
fn ax_group_round_trips_and_validates_bounds() -> Result<(), Box<dyn std::error::Error>> {
    let node = AxNode {
        id: 5,
        role: "button".to_owned(),
        title: Some("Play".to_owned()),
        frame: AxFrame {
            x: 10,
            y: 20,
            width: 120,
            height: 32,
        },
    };
    let request = AxTreeRequest::new(8)?;
    let action = AxActionRequest::new(5, AxAction::SetValue(AxValue::new("hello")?))?;
    let messages = [
        AxMessage::TreeRequest(request),
        AxMessage::TreeResponse(AxTree::new(vec![node.clone()])?),
        AxMessage::Action(action),
        AxMessage::FocusChanged(AxFocusChanged { node_id: 5 }),
    ];
    for (index, message) in messages.into_iter().enumerate() {
        let envelope = Envelope::new(u64::try_from(index)?, Message::Ax(message));
        let bytes = envelope.to_json_vec()?;
        assert_eq!(Envelope::from_json_slice(&bytes)?, envelope);
    }
    assert_eq!(
        AxTreeRequest::new(0),
        Err(ProtocolError::FieldOutOfRange {
            field: "max_depth",
            value: 0,
            min: 1,
            max: u64::from(MAX_AX_DEPTH),
        })
    );
    assert_eq!(
        AxTreeRequest::new(MAX_AX_DEPTH + 1),
        Err(ProtocolError::FieldOutOfRange {
            field: "max_depth",
            value: u64::from(MAX_AX_DEPTH) + 1,
            min: 1,
            max: u64::from(MAX_AX_DEPTH),
        })
    );
    let too_many_nodes = vec![node.clone(); MAX_AX_NODES + 1];
    assert_eq!(
        AxTree::new(too_many_nodes),
        Err(ProtocolError::TooManyItems {
            field: "nodes",
            count: MAX_AX_NODES + 1,
            max: MAX_AX_NODES,
        })
    );
    let mut invalid_node = node;
    invalid_node.role.clear();
    assert_eq!(
        invalid_node.validate(),
        Err(ProtocolError::EmptyField { field: "role" })
    );
    let too_long = "v".repeat(MAX_AX_VALUE_BYTES + 1);
    assert_eq!(
        AxValue::new(too_long),
        Err(ProtocolError::FieldTooLong {
            field: "value",
            len: MAX_AX_VALUE_BYTES + 1,
            max: MAX_AX_VALUE_BYTES,
        })
    );
    Ok(())
}

#[test]
fn input_group_round_trips_and_defaults_modifiers() -> Result<(), Box<dyn std::error::Error>> {
    let messages = [
        InputMessage::PointerMove(PointerMove { x: 100, y: 200 }),
        InputMessage::PointerButton(PointerButton {
            x: 1,
            y: 2,
            button: MouseButton::Left,
            state: InputState::Pressed,
            modifiers: InputModifiers {
                shift: true,
                ..InputModifiers::default()
            },
        }),
        InputMessage::Key(KeyEvent {
            key_code: 4,
            state: InputState::Released,
            modifiers: InputModifiers::default(),
        }),
        InputMessage::Scroll(ScrollEvent {
            delta_x: 0,
            delta_y: -3,
        }),
        InputMessage::ReleaseAll,
    ];
    for (index, message) in messages.into_iter().enumerate() {
        let envelope = Envelope::new(u64::try_from(index)?, Message::Input(message));
        let bytes = envelope.to_json_vec()?;
        assert_eq!(Envelope::from_json_slice(&bytes)?, envelope);
    }
    let minimal = serde_json::json!({
        "type": "input",
        "payload": {"op": "key", "key_code": 12, "state": "pressed"},
    });
    let decoded: Message = serde_json::from_value(minimal)?;
    assert_eq!(
        decoded,
        Message::Input(InputMessage::Key(KeyEvent {
            key_code: 12,
            state: InputState::Pressed,
            modifiers: InputModifiers::default(),
        }))
    );
    let release: serde_json::Value = serde_json::from_slice(
        &Envelope::new(9, Message::Input(InputMessage::ReleaseAll)).to_json_vec()?,
    )?;
    assert_eq!(release["payload"], serde_json::json!({"op": "release_all"}));
    Ok(())
}

#[test]
fn surface_metadata_is_bgra_iosurface_without_video_codecs()
-> Result<(), Box<dyn std::error::Error>> {
    let descriptor = SurfaceDescriptor::new(3, 1728, 1117, 9)?;
    assert_eq!(descriptor.pixel_format, PixelFormat::Bgra8);
    assert_eq!(descriptor.storage, SurfaceStorage::Iosurface);
    assert_eq!(descriptor.stride_bytes, 1728 * BYTES_PER_PIXEL);
    let envelope = Envelope::new(31, Message::Surface(SurfaceMessage::Frame(descriptor)));
    let bytes = envelope.to_json_vec()?;
    assert_eq!(Envelope::from_json_slice(&bytes)?, envelope);
    let json: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(json["type"], "surface");
    assert_eq!(json["payload"]["op"], "frame");
    assert_eq!(json["payload"]["pixel_format"], "bgra8");
    assert_eq!(json["payload"]["storage"], "iosurface");
    assert_eq!(json["payload"]["width"], serde_json::json!(1728));
    assert_eq!(
        json["payload"]["stride_bytes"],
        serde_json::json!(1728 * BYTES_PER_PIXEL)
    );
    let text = String::from_utf8(bytes)?.to_ascii_lowercase();
    for forbidden in ["h264", "h265", "hevc", "avc", "codec"] {
        assert!(
            !text.contains(forbidden),
            "surface metadata leaked codec token {forbidden}: {text}"
        );
    }
    for message in [
        SurfaceMessage::Resize(SurfaceResize::new(3, 1280, 720)?),
        SurfaceMessage::Release(SurfaceRelease { surface_id: 3 }),
    ] {
        let envelope = Envelope::new(32, Message::Surface(message));
        let bytes = envelope.to_json_vec()?;
        assert_eq!(Envelope::from_json_slice(&bytes)?, envelope);
    }
    Ok(())
}

#[test]
fn surface_validation_bounds_dimensions_and_stride() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        SurfaceDescriptor::new(1, 0, 10, 0),
        Err(ProtocolError::FieldOutOfRange {
            field: "width",
            value: 0,
            min: 1,
            max: u64::from(MAX_SURFACE_DIMENSION),
        })
    );
    assert_eq!(
        SurfaceDescriptor::new(1, 10, MAX_SURFACE_DIMENSION + 1, 0),
        Err(ProtocolError::FieldOutOfRange {
            field: "height",
            value: u64::from(MAX_SURFACE_DIMENSION) + 1,
            min: 1,
            max: u64::from(MAX_SURFACE_DIMENSION),
        })
    );
    let mut descriptor = SurfaceDescriptor::new(1, 4, 2, 0)?;
    descriptor.stride_bytes = 8;
    assert_eq!(
        descriptor.validate(),
        Err(ProtocolError::FieldOutOfRange {
            field: "stride_bytes",
            value: 8,
            min: 16,
            max: u64::from(u32::MAX),
        })
    );
    assert_eq!(
        SurfaceResize::new(1, 0, 2),
        Err(ProtocolError::FieldOutOfRange {
            field: "width",
            value: 0,
            min: 1,
            max: u64::from(MAX_SURFACE_DIMENSION),
        })
    );
    Ok(())
}

#[test]
fn files_group_round_trips_and_enforces_bounds() -> Result<(), Box<dyn std::error::Error>> {
    let entries = vec![
        FileEntry::new(1, "report.pdf", 4096)?,
        FileEntry::new(2, "notes.txt", 12)?,
    ];
    let offer = FileOffer::new(7, entries)?;
    let chunk = FileChunk::new(7, 1, 0, vec![1, 2, 3, 4])?;
    let messages = [
        FilesMessage::Offer(offer),
        FilesMessage::Chunk(chunk),
        FilesMessage::Complete(FileComplete {
            transfer_id: 7,
            file_id: 1,
        }),
        FilesMessage::Cancel(FileCancel::new(7, Some("user cancelled".to_owned()))?),
    ];
    for (index, message) in messages.into_iter().enumerate() {
        let envelope = Envelope::new(u64::try_from(index)?, Message::Files(message));
        let bytes = envelope.to_json_vec()?;
        assert_eq!(Envelope::from_json_slice(&bytes)?, envelope);
    }
    for bad_name in ["", "../secret", "dir/file", "dir\\file", "a\0b"] {
        assert!(
            FileEntry::new(1, bad_name, 0).is_err(),
            "accepted invalid file name: {bad_name:?}"
        );
    }
    let long_name = "x".repeat(MAX_FILE_NAME_BYTES + 1);
    assert_eq!(
        FileEntry::new(1, long_name, 0),
        Err(ProtocolError::FieldTooLong {
            field: "name",
            len: MAX_FILE_NAME_BYTES + 1,
            max: MAX_FILE_NAME_BYTES,
        })
    );
    assert_eq!(
        FileOffer::new(1, Vec::new()),
        Err(ProtocolError::InvalidField {
            field: "files",
            reason: "must contain at least one file",
        })
    );
    let too_many = vec![
        FileEntry {
            file_id: 0,
            name: "a".to_owned(),
            size_bytes: 0,
        };
        MAX_FILES_PER_OFFER + 1
    ];
    assert_eq!(
        FileOffer::new(1, too_many),
        Err(ProtocolError::TooManyItems {
            field: "files",
            count: MAX_FILES_PER_OFFER + 1,
            max: MAX_FILES_PER_OFFER,
        })
    );
    let oversized_chunk = vec![0_u8; MAX_CHUNK_BYTES + 1];
    assert_eq!(
        FileChunk::new(1, 1, 0, oversized_chunk),
        Err(ProtocolError::FieldTooLong {
            field: "data",
            len: MAX_CHUNK_BYTES + 1,
            max: MAX_CHUNK_BYTES,
        })
    );
    let long_reason = Some("r".repeat(MAX_CANCEL_REASON_BYTES + 1));
    assert_eq!(
        FileCancel::new(1, long_reason),
        Err(ProtocolError::FieldTooLong {
            field: "reason",
            len: MAX_CANCEL_REASON_BYTES + 1,
            max: MAX_CANCEL_REASON_BYTES,
        })
    );
    Ok(())
}

#[test]
fn clipboard_group_round_trips_and_validates_payloads() -> Result<(), Box<dyn std::error::Error>> {
    let text = ClipboardText::new("hello clipboard")?;
    let image = ClipboardImage::new(2, 2, vec![0_u8; 16])?;
    let messages = [
        ClipboardMessage::Offer(ClipboardOffer::new(1, ClipboardContent::Text(text))?),
        ClipboardMessage::Offer(ClipboardOffer::new(2, ClipboardContent::Image(image))?),
        ClipboardMessage::Request,
        ClipboardMessage::Cleared,
    ];
    for (index, message) in messages.into_iter().enumerate() {
        let envelope = Envelope::new(u64::try_from(index)?, Message::Clipboard(message));
        let bytes = envelope.to_json_vec()?;
        assert_eq!(Envelope::from_json_slice(&bytes)?, envelope);
    }
    let too_long_text = "t".repeat(MAX_CLIPBOARD_TEXT_BYTES + 1);
    assert_eq!(
        ClipboardText::new(too_long_text),
        Err(ProtocolError::FieldTooLong {
            field: "text",
            len: MAX_CLIPBOARD_TEXT_BYTES + 1,
            max: MAX_CLIPBOARD_TEXT_BYTES,
        })
    );
    assert_eq!(
        ClipboardImage::new(0, 1, Vec::new()),
        Err(ProtocolError::FieldOutOfRange {
            field: "width",
            value: 0,
            min: 1,
            max: u64::from(MAX_CLIPBOARD_IMAGE_DIMENSION),
        })
    );
    assert_eq!(
        ClipboardImage::new(2, 2, vec![0_u8; 15]),
        Err(ProtocolError::InvalidField {
            field: "bytes",
            reason: "must equal width * height * 4",
        })
    );
    let oversized_image = vec![0_u8; MAX_CLIPBOARD_IMAGE_BYTES + 1];
    assert_eq!(
        ClipboardImage::new(1, 1, oversized_image),
        Err(ProtocolError::FieldTooLong {
            field: "bytes",
            len: MAX_CLIPBOARD_IMAGE_BYTES + 1,
            max: MAX_CLIPBOARD_IMAGE_BYTES,
        })
    );
    let request: serde_json::Value = serde_json::from_slice(
        &Envelope::new(3, Message::Clipboard(ClipboardMessage::Request)).to_json_vec()?,
    )?;
    assert_eq!(request["payload"], serde_json::json!({"op": "request"}));
    Ok(())
}
