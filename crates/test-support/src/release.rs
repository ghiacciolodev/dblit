//! `just release`: a signed Windows build and the `latest.json` the updater reads.
//!
//! The signing key is read from `~/.tauri/dblit-updater.key` and handed to the Tauri CLI in its
//! environment only; it is never written anywhere else. A key with a password needs
//! `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` set in the shell that runs the release.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, ensure};

const REPOSITORY: &str = "https://github.com/ghiacciolodev/dblit";

/// Builds the signed installer and writes `latest.json` next to it.
///
/// # Errors
///
/// Fails when the public key is not configured, the private key is missing, or the build fails.
pub fn run(root: &Path) -> anyhow::Result<PathBuf> {
    let conf_path = root.join("crates/app/tauri.conf.json");
    let conf: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&conf_path)?)?;
    let pubkey = conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .unwrap_or_default();
    ensure!(
        !pubkey.trim().is_empty(),
        "plugins.updater.pubkey in crates/app/tauri.conf.json is empty: run `just updater-keys` \
         and put the public key there first"
    );
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .context("no home folder")?;
    let key_file = PathBuf::from(home).join(".tauri").join("dblit-updater.key");
    let key = std::fs::read_to_string(&key_file).with_context(|| {
        format!(
            "cannot read {}: run `just updater-keys`",
            key_file.display()
        )
    })?;

    let pnpm = if cfg!(windows) { "pnpm.cmd" } else { "pnpm" };
    let status = std::process::Command::new(pnpm)
        .args(["--dir", "ui", "tauri", "build"])
        .current_dir(root)
        .env("TAURI_SIGNING_PRIVATE_KEY", key.trim())
        .env("TAURI_APP_PATH", root.join("crates/app"))
        .env("TAURI_FRONTEND_PATH", root.join("ui"))
        .status()
        .context("the Tauri CLI could not run")?;
    ensure!(status.success(), "the build failed");

    let version = workspace_version(root)?;
    let folder = root.join("target/release/bundle/nsis");
    let installer = format!("dblit_{version}_x64-setup.exe");
    let signature = std::fs::read_to_string(folder.join(format!("{installer}.sig")))
        .with_context(|| format!("no signature next to {installer}"))?;
    let manifest = manifest(&version, signature.trim(), &installer, &now_rfc3339());
    let out = folder.join("latest.json");
    std::fs::write(&out, serde_json::to_string_pretty(&manifest)?)?;
    Ok(out)
}

/// What the updater reads: the version, and per platform the installer and its signature.
#[must_use]
pub fn manifest(version: &str, signature: &str, installer: &str, date: &str) -> serde_json::Value {
    serde_json::json!({
        "version": version,
        "notes": format!("dblit {version}: see {REPOSITORY}/releases/tag/v{version}"),
        "pub_date": date,
        "platforms": {
            "windows-x86_64": {
                "signature": signature,
                "url": format!("{REPOSITORY}/releases/download/v{version}/{installer}"),
            }
        }
    })
}

fn workspace_version(root: &Path) -> anyhow::Result<String> {
    let manifest: toml::Value = toml::from_str(&std::fs::read_to_string(root.join("Cargo.toml"))?)?;
    manifest["workspace"]["package"]["version"]
        .as_str()
        .map(str::to_owned)
        .context("no workspace.package.version in Cargo.toml")
}

/// Now as `YYYY-MM-DDTHH:MM:SSZ`, without a date library.
fn now_rfc3339() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let seconds = i64::try_from(seconds).unwrap_or(0);
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Civil date from days since 1970, Howard Hinnant's algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_points_at_the_tagged_release() {
        let m = manifest(
            "0.1.0",
            "sig",
            "dblit_0.1.0_x64-setup.exe",
            "2026-11-29T00:00:00Z",
        );
        assert_eq!(m["version"], "0.1.0");
        assert_eq!(
            m["platforms"]["windows-x86_64"]["url"],
            "https://github.com/ghiacciolodev/dblit/releases/download/v0.1.0/dblit_0.1.0_x64-setup.exe"
        );
        assert_eq!(m["platforms"]["windows-x86_64"]["signature"], "sig");
    }

    #[test]
    fn dates_are_rfc3339() {
        let date = now_rfc3339();
        assert_eq!(date.len(), 20, "{date}");
        assert!(date.ends_with('Z') && date.as_bytes()[10] == b'T', "{date}");
    }
}
