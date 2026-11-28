//! Host-side bridge process. The launcher starts it as a child when a VM
//! boots, so a guest agent can reach the clipboard and file portal at
//! `http://10.222.0.2:<port>` with its bearer token.

use std::path::PathBuf;

use reims_guest_bridge::{BridgeConfig, serve};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut port = 8080u16;
    let mut token = String::new();
    let mut share = PathBuf::from("share");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => port = args.next().ok_or("--port needs a value")?.parse()?,
            "--token" => token = args.next().ok_or("--token needs a value")?,
            "--share" => share = PathBuf::from(args.next().ok_or("--share needs a value")?),
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }
    if token.is_empty() {
        return Err("--token is required".into());
    }
    std::fs::create_dir_all(&share)?;
    serve(BridgeConfig::new(port, token, share)).await?;
    Ok(())
}
