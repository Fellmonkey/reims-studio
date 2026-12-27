//! Shared fixture loader for `reims-stream` integration tests.

use std::fs;
use std::path::PathBuf;

/// Reads a file under `crates/stream/tests/fixtures/`.
pub fn read_fixture(relative: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(relative);
    match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => panic!("failed to read fixture {}: {error}", path.display()),
    }
}
