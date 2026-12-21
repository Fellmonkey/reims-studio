//! QEMU stream framing: 4-byte big-endian length prefix plus Ethernet
//! payload, in both the allocating and the buffer-reusing spelling.
//!
//! The guest chardev and the management relay both speak this format.
//! [`read_stream_frame_into`] keeps the length prefix in front of the
//! payload inside one reused buffer, so a forwarded frame is written back
//! with a single `write_all` and no second allocation.

use std::io;
use std::sync::Arc;

use crate::unix_sock::{StreamRead, StreamWrite};
use crate::{MAX_FRAME_SIZE, MIN_FRAME_SIZE};

fn read_exact_into<R: StreamRead>(reader: &R, buf: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader.read_some(&mut buf[filled..])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "stream ended mid-frame",
            ));
        }
        filled += n;
    }
    Ok(())
}

/// Writes one QEMU-stream frame (4-byte big-endian length + payload).
pub fn write_stream_frame<W: StreamWrite>(writer: &W, frame: &[u8]) -> io::Result<()> {
    let len = u32::try_from(frame.len()).unwrap_or(u32::MAX);
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(frame)
}

/// One QEMU-stream frame as a shared, ready-to-send buffer: the 4-byte
/// big-endian length prefix followed by the payload. The guest queue
/// carries these, so one inbound frame fans out to every guest as cheap
/// `Arc` clones and each guest write is a single `write_all`.
pub(crate) fn stream_packet(frame: &[u8]) -> Arc<[u8]> {
    let len = u32::try_from(frame.len()).unwrap_or(u32::MAX);
    let mut buf = Vec::with_capacity(4 + frame.len());
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(frame);
    buf.into()
}

/// Reads the 4-byte length prefix; `Ok(None)` is clean EOF at a boundary.
fn read_frame_header<R: StreamRead>(reader: &R) -> io::Result<Option<[u8; 4]>> {
    let mut header = [0u8; 4];
    let mut filled = 0;
    while filled < header.len() {
        let n = reader.read_some(&mut header[filled..])?;
        if n == 0 {
            if filled == 0 {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "stream ended inside frame header",
            ));
        }
        filled += n;
    }
    Ok(Some(header))
}

pub(crate) fn checked_frame_len(header: [u8; 4]) -> io::Result<usize> {
    let len = u32::from_be_bytes(header) as usize;
    if !(MIN_FRAME_SIZE..=MAX_FRAME_SIZE).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid stream frame length {len}"),
        ));
    }
    Ok(len)
}

/// Reads one QEMU-stream frame. `Ok(None)` means clean EOF at a frame
/// boundary; lengths outside `14..=65536` are rejected.
pub fn read_stream_frame<R: StreamRead>(reader: &R) -> io::Result<Option<Vec<u8>>> {
    let Some(header) = read_frame_header(reader)? else {
        return Ok(None);
    };
    let len = checked_frame_len(header)?;
    let mut frame = vec![0u8; len];
    read_exact_into(reader, &mut frame)?;
    Ok(Some(frame))
}

/// Reads one QEMU-stream frame into `buf`, which is reused across calls:
/// `buf` ends up holding the 4-byte length prefix followed by the payload
/// (the exact bytes to write to the peer chardev), so forwarding needs no
/// second allocation or copy. `Ok(false)` means clean EOF at a boundary.
pub(crate) fn read_stream_frame_into<R: StreamRead>(
    reader: &R,
    buf: &mut Vec<u8>,
) -> io::Result<bool> {
    buf.clear();
    let Some(header) = read_frame_header(reader)? else {
        return Ok(false);
    };
    let len = checked_frame_len(header)?;
    buf.resize(4 + len, 0);
    buf[0..4].copy_from_slice(&header);
    read_exact_into(reader, &mut buf[4..])?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{read_stream_frame, read_stream_frame_into, write_stream_frame};
    use crate::tests::Pipe;
    use std::sync::Mutex;

    fn pipe_with(bytes: Vec<u8>) -> Pipe {
        Pipe(Mutex::new(std::io::Cursor::new(bytes)))
    }

    fn rewind(pipe: &Pipe) {
        let mut guard = pipe.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.set_position(0);
    }

    #[test]
    fn stream_framing_round_trip_and_header() {
        let pipe = pipe_with(Vec::new());
        let payload: Vec<u8> = (0..42u8).collect();
        write_stream_frame(&pipe, &payload).unwrap_or_else(|e| panic!("{e}"));
        {
            let guard = pipe.0.lock().unwrap_or_else(|e| e.into_inner());
            let bytes = guard.get_ref();
            assert_eq!(&bytes[0..4], &42u32.to_be_bytes(), "length must be BE u32");
            assert_eq!(&bytes[4..], payload.as_slice());
        }
        rewind(&pipe);
        let back = read_stream_frame(&pipe).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(back.as_deref(), Some(payload.as_slice()));

        // The reusing reader yields the exact write-back bytes: prefix + payload.
        rewind(&pipe);
        let mut buf = Vec::new();
        assert!(read_stream_frame_into(&pipe, &mut buf).unwrap_or_else(|e| panic!("{e}")));
        assert_eq!(buf[0..4], 42u32.to_be_bytes());
        assert_eq!(&buf[4..], payload.as_slice());

        // Clean EOF at a frame boundary reads as None.
        let empty = pipe_with(Vec::new());
        assert_eq!(
            read_stream_frame(&empty).unwrap_or_else(|e| panic!("{e}")),
            None
        );

        // Bogus length (below minimum frame) is rejected.
        let bad = pipe_with(vec![0, 0, 0, 3, 9, 9, 9]);
        assert!(read_stream_frame(&bad).is_err());
    }

    /// The reused-buffer reader is the one the bridge and relay actually
    /// call, and it enforces the same length window and truncation rules
    /// as `read_stream_frame` (the property tests only drive the latter).
    #[test]
    fn read_stream_frame_into_enforces_length_bounds_and_truncation() {
        let mut buf = Vec::new();

        // Below MIN_FRAME_SIZE: rejected from the header alone.
        let short = pipe_with(vec![0, 0, 0, 3, 9, 9, 9]);
        assert!(
            read_stream_frame_into(&short, &mut buf).is_err(),
            "a 3-byte frame is below the minimum"
        );

        // The cap is inclusive at MAX_FRAME_SIZE and rejects one byte more
        // before resizing `buf`: without the check the oversized frame
        // would be read back as valid.
        for (len, expected) in [
            (crate::MAX_FRAME_SIZE, true),
            (crate::MAX_FRAME_SIZE + 1, false),
        ] {
            let mut framed = Vec::with_capacity(4 + len);
            framed.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
            framed.extend_from_slice(&vec![0x5a; len]);
            let got = read_stream_frame_into(&pipe_with(framed), &mut buf);
            assert_eq!(got.is_ok(), expected, "length {len}");
            if expected {
                assert_eq!(buf.len(), 4 + len);
                assert!(buf[4..].iter().all(|&byte| byte == 0x5a));
            }
        }

        // A valid header with a truncated payload is an error, never a
        // short frame: the length prefix promises bytes that are not there.
        let mut truncated = 42u32.to_be_bytes().to_vec();
        truncated.extend_from_slice(&[0x11; 20]);
        assert!(
            read_stream_frame_into(&pipe_with(truncated), &mut buf).is_err(),
            "short payload must not read as a whole frame"
        );

        // Clean EOF at a frame boundary is `Ok(false)`, not an error.
        assert!(
            !read_stream_frame_into(&pipe_with(Vec::new()), &mut buf)
                .unwrap_or_else(|e| panic!("{e}")),
            "empty stream is a clean EOF"
        );
    }
}
