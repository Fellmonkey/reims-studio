//! `shrink_preflight` and `shrink`: data-volume free space and APFS TRIM.

use serde_json::{Value, json};

use crate::apps::core_backend::CoreBackend;
use crate::apps::protocol::{ErrorCode, GuestError, MAX_PATH_BYTES, sanitize_text};

struct Preflight {
    free_bytes: u64,
    apfs: bool,
    trim_supported: bool,
}

/// Parses `df -kP` output and returns available bytes (fourth column).
#[must_use]
pub fn parse_df_available_bytes(output: &str) -> Option<u64> {
    let line = output.lines().rev().find(|line| !line.trim().is_empty())?;
    let columns: Vec<&str> = line.split_whitespace().collect();
    if columns.len() < 4 {
        return None;
    }
    let available_kib: u64 = columns[3].parse().ok()?;
    available_kib.checked_mul(1024)
}

/// True when `diskutil info` describes an APFS volume.
#[must_use]
pub fn parse_diskutil_is_apfs(output: &str) -> bool {
    output.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        (lower.contains("file system personality") || lower.contains("type (bundle)"))
            && lower.contains("apfs")
    })
}

/// Parses a reclaim/trim byte count from `diskutil apfs trimspace` output.
#[must_use]
pub fn parse_trimmed_bytes(output: &str) -> u64 {
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        if !(lower.contains("trim") || lower.contains("reclaim")) {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for (index, token) in tokens.iter().enumerate() {
            let cleaned: String = token
                .chars()
                .filter(|ch| ch.is_ascii_digit() || *ch == '.')
                .collect();
            let Ok(number) = cleaned.parse::<f64>() else {
                continue;
            };
            if !number.is_finite() || number < 0.0 {
                continue;
            }
            let next = tokens
                .get(index + 1)
                .copied()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let multiplier = if next.starts_with("kb") || next.starts_with("kib") {
                1024.0
            } else if next.starts_with("mb") || next.starts_with("mib") {
                1024.0 * 1024.0
            } else if next.starts_with("gb") || next.starts_with("gib") {
                1024.0 * 1024.0 * 1024.0
            } else {
                1.0
            };
            let bytes = number * multiplier;
            if bytes.is_finite() && bytes >= 0.0 {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "the value is finite and non-negative; disk sizes fit u64"
                )]
                let rounded = bytes as u64;
                return rounded;
            }
        }
    }
    0
}

fn combined_output(outcome: &crate::apps::platform::CommandOutcome) -> String {
    format!("{}\n{}", outcome.stdout, outcome.stderr).to_ascii_lowercase()
}

impl CoreBackend {
    fn preflight(&self) -> Result<Preflight, GuestError> {
        let volume_path = self.config.data_volume.clone();
        if !self.platform.path_exists(&volume_path) {
            return Err(GuestError::new(
                ErrorCode::Failed,
                "the guest data volume is not available",
            )
            .with_detail(json!({"stage": "volume"})));
        }
        let volume = volume_path.to_string_lossy().into_owned();
        let df = self
            .platform
            .run(&self.config.df, &["-kP", &volume], 10_000);
        if df.timed_out {
            return Err(GuestError::new(ErrorCode::Timeout, "df timed out")
                .with_detail(json!({"stage": "df"})));
        }
        if !df.success() {
            let mut detail = json!({"stage": "df"});
            if let Some(code) = df.code
                && let Some(object) = detail.as_object_mut()
            {
                object.insert(String::from("exit"), json!(code));
            }
            return Err(
                GuestError::new(ErrorCode::Failed, "could not read free space").with_detail(detail),
            );
        }
        let free_bytes = parse_df_available_bytes(&df.stdout).ok_or_else(|| {
            GuestError::new(ErrorCode::Failed, "could not parse free space")
                .with_detail(json!({"stage": "df"}))
        })?;
        let info = self
            .platform
            .run(&self.config.diskutil, &["info", &volume], 10_000);
        let apfs = info.success() && parse_diskutil_is_apfs(&info.stdout);
        let trim_supported = apfs
            && self
                .platform
                .path_exists(std::path::Path::new(&self.config.diskutil));
        Ok(Preflight {
            free_bytes,
            apfs,
            trim_supported,
        })
    }

    pub(crate) fn shrink_preflight(&self) -> Result<Value, GuestError> {
        let preflight = self.preflight()?;
        let volume = sanitize_text(&self.config.data_volume.to_string_lossy(), MAX_PATH_BYTES);
        Ok(json!({
            "free_bytes": preflight.free_bytes,
            "volume": volume,
            "trim_supported": preflight.trim_supported,
            "apfs": preflight.apfs,
        }))
    }

    pub(crate) fn shrink(&self) -> Result<Value, GuestError> {
        if self.is_busy() {
            return Err(GuestError::busy("shrink"));
        }
        let preflight = self.preflight()?;
        if !preflight.trim_supported {
            return Ok(json!({
                "trimmed_bytes": 0,
                "method": "none",
                "supported": false,
            }));
        }
        let volume = self.config.data_volume.to_string_lossy().into_owned();
        let outcome = self.platform.run(
            &self.config.diskutil,
            &["apfs", "trimspace", &volume],
            90_000,
        );
        if outcome.timed_out {
            return Err(GuestError::new(ErrorCode::Timeout, "APFS trim timed out")
                .with_detail(json!({"stage": "trim"})));
        }
        if !outcome.success() {
            let combined = combined_output(&outcome);
            if combined.contains("not support") || combined.contains("unsupported") {
                return Ok(json!({
                    "trimmed_bytes": 0,
                    "method": "none",
                    "supported": false,
                }));
            }
            let mut detail = json!({"stage": "trim"});
            if let Some(code) = outcome.code
                && let Some(object) = detail.as_object_mut()
            {
                object.insert(String::from("exit"), json!(code));
            }
            return Err(GuestError::new(ErrorCode::Failed, "APFS trim failed").with_detail(detail));
        }
        Ok(json!({
            "trimmed_bytes": parse_trimmed_bytes(&outcome.stdout),
            "method": "apfs_trimspace",
            "supported": true,
        }))
    }
}
