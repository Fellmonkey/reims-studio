//! Helper for local e2e runs: unpack an engine `.tar.zst` into a directory.
//!
//! Usage: `cargo run -p reims-engine-mgr --example unpack_cli -- <archive> <dest>`

use std::path::PathBuf;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let Some(archive) = args.next() else {
        eprintln!("usage: unpack_cli <archive> <destination>");
        std::process::exit(2);
    };
    let Some(destination) = args.next() else {
        eprintln!("usage: unpack_cli <archive> <destination>");
        std::process::exit(2);
    };
    if let Err(error) =
        reims_engine_mgr::unpack_tar_zst(&PathBuf::from(archive), &PathBuf::from(destination))
    {
        eprintln!("unpack failed: {error}");
        std::process::exit(1);
    }
}
