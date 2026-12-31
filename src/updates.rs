use std::{fs, time::Duration};

#[cfg(windows)]
use std::path::Path;

use serde::Deserialize;
use slint::ComponentHandle;
use tokio::runtime::Handle;

use crate::storage;
use crate::{App, UpdateState, settings::UpdateMode};

const RELEASE_URL: &str = "https://api.github.com/repos/realSZ27/slintfin/releases/latest";
#[cfg(windows)]
const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;
const RELEASES_PAGE: &str = "https://github.com/realSZ27/slintfin/releases";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[cfg(windows)]
    assets: Vec<Asset>,
}

#[cfg(windows)]
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

pub fn check(app: &App, rt: &Handle, mode: UpdateMode) {
    if mode == UpdateMode::Disabled {
        return;
    }

    let app = app.as_weak();
    if let Some(error) = take_apply_error() {
        notify(app.clone(), String::new(), error, RELEASES_PAGE.to_string());
    }
    rt.spawn(async move {
        match latest_release().await {
            Ok(Some(release)) => handle_release(app, mode, release).await,
            Ok(None) => {}
            Err(error) => log::warn!("could not check for updates: {error}"),
        }
    });
}

fn take_apply_error() -> Option<String> {
    let path = match storage::path("update-error.txt") {
        Ok(path) => path,
        Err(error) => {
            log::warn!("could not find the update error log: {error}");
            return None;
        }
    };
    match fs::read_to_string(&path) {
        Ok(message) => {
            if let Err(error) = fs::remove_file(path) {
                log::warn!("could not remove the update error log: {error}");
            }
            Some(message.trim().trim_start_matches('\u{feff}').to_string())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            log::warn!("could not read the update error log: {error}");
            None
        }
    }
}

async fn latest_release() -> Result<Option<Release>, String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("Slintfin/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|error| error.to_string())?;
    let release = client
        .get(RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| error.to_string())?
        .json::<Release>()
        .await
        .map_err(|error| error.to_string())?;
    let release_url = reqwest::Url::parse(&release.html_url).map_err(|error| error.to_string())?;
    if release_url.scheme() != "https"
        || release_url.host_str() != Some("github.com")
        || !release_url
            .path()
            .starts_with("/realSZ27/slintfin/releases/tag/")
    {
        return Err("the release page URL isn't an official HTTPS release".into());
    }

    if !is_newer(&release.tag_name)? {
        return Ok(None);
    }
    Ok(Some(release))
}

fn is_newer(tag: &str) -> Result<bool, String> {
    let latest = tag.strip_prefix('v').unwrap_or(tag);
    let latest = semver::Version::parse(latest)
        .map_err(|error| format!("invalid release tag {tag:?}: {error}"))?;
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION"))
        .expect("CARGO_PKG_VERSION is a valid Cargo version");
    Ok(latest > current)
}

async fn handle_release(app: slint::Weak<App>, mode: UpdateMode, release: Release) {
    if mode == UpdateMode::Auto {
        #[cfg(windows)]
        {
            match install_windows(&release).await {
                Ok(()) => {
                    notify(
                        app,
                        release.tag_name,
                        "The update is ready and will be installed when Slintfin closes."
                            .to_string(),
                        release.html_url,
                    );
                }
                Err(error) => {
                    log::error!("could not stage update {}: {error}", release.tag_name);
                    notify(
                        app,
                        release.tag_name,
                        format!(
                            "Slintfin couldn't install this update automatically: {error}. You can download it from the release page."
                        ),
                        release.html_url,
                    );
                }
            }
            return;
        }
    }

    notify(
        app,
        release.tag_name,
        "A newer release is available to download.".to_string(),
        release.html_url,
    );
}

fn notify(app: slint::Weak<App>, version: String, message: String, release_url: String) {
    let _ = app.upgrade_in_event_loop(move |app| {
        let state = app.global::<UpdateState>();
        state.set_version(version.into());
        state.set_message(message.into());
        state.set_release_url(release_url.into());
        state.set_visible(true);
    });
}

#[cfg(windows)]
async fn install_windows(release: &Release) -> Result<(), String> {
    use std::{fs, process::Stdio};

    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == "Slintfin-windows-x86_64.zip")
        .ok_or_else(|| "the Windows ZIP is missing from this release".to_string())?;
    let download_url = reqwest::Url::parse(&asset.browser_download_url)
        .map_err(|error| format!("invalid Windows download URL: {error}"))?;
    if download_url.scheme() != "https"
        || download_url.host_str() != Some("github.com")
        || !download_url
            .path()
            .starts_with("/realSZ27/slintfin/releases/download/")
    {
        return Err("the Windows download URL isn't an official HTTPS release asset".into());
    }

    let response = reqwest::Client::builder()
        .user_agent(concat!("Slintfin/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|error| error.to_string())?
        .get(download_url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| error.to_string())?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_UPDATE_BYTES)
    {
        return Err("the Windows release archive is unexpectedly large".into());
    }
    let archive_bytes = response.bytes().await.map_err(|error| error.to_string())?;
    if archive_bytes.len() as u64 > MAX_UPDATE_BYTES {
        return Err("the Windows release archive is unexpectedly large".into());
    }

    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    if executable.file_name().and_then(|name| name.to_str()) != Some("Slintfin.exe") {
        return Err("automatic updates need the app to be named Slintfin.exe".into());
    }
    let install_dir = executable
        .parent()
        .ok_or_else(|| "the app's install folder couldn't be found".to_string())?;
    let error_log = storage::path("update-error.txt").map_err(|error| error.to_string())?;
    let settings_path = storage::path(storage::SETTINGS).map_err(|error| error.to_string())?;
    if let Some(parent) = error_log.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }

    let work_dir = std::env::temp_dir().join(format!("Slintfin-update-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&work_dir).map_err(|error| error.to_string())?;
    let archive = work_dir.join("release.zip");
    let stage = work_dir.join("stage");
    let script = work_dir.join("update.ps1");
    if let Err(error) = fs::write(&archive, &archive_bytes) {
        cleanup_work_dir(&work_dir);
        return Err(error.to_string());
    }
    if let Err(error) = fs::write(&script, include_str!("../packaging/update.ps1")) {
        cleanup_work_dir(&work_dir);
        return Err(error.to_string());
    }

    let stage_result = match tokio::task::spawn_blocking({
        let script = script.clone();
        let archive = archive.clone();
        let stage = stage.clone();
        move || {
            powershell(&script)
                .args([
                    "-Mode",
                    "Stage",
                    "-Archive",
                    &archive.to_string_lossy(),
                    "-Stage",
                    &stage.to_string_lossy(),
                ])
                .output()
        }
    })
    .await
    {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            cleanup_work_dir(&work_dir);
            return Err(error.to_string());
        }
        Err(error) => {
            cleanup_work_dir(&work_dir);
            return Err(error.to_string());
        }
    };
    if !stage_result.status.success() {
        cleanup_work_dir(&work_dir);
        return Err(command_error(&stage_result));
    }
    if let Err(error) = fs::remove_file(&archive) {
        cleanup_work_dir(&work_dir);
        return Err(error.to_string());
    }

    let process_id = std::process::id().to_string();
    let version = release.tag_name.clone();
    let install_dir = install_dir.to_path_buf();
    let error_log = error_log.to_path_buf();
    let script_for_apply = script.clone();
    let stage_for_apply = stage.clone();
    let apply_result = match tokio::task::spawn_blocking(move || {
        let mut command = powershell(&script_for_apply);
        command.args([
            "-Mode",
            "Apply",
            "-Stage",
            &stage_for_apply.to_string_lossy(),
            "-InstallDir",
            &install_dir.to_string_lossy(),
            "-ProcessId",
            &process_id,
            "-Version",
            &version,
            "-ErrorLog",
            &error_log.to_string_lossy(),
            "-SettingsPath",
            &settings_path.to_string_lossy(),
        ]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    })
    .await
    {
        Ok(Ok(child)) => child,
        Ok(Err(error)) => {
            cleanup_work_dir(&work_dir);
            return Err(error.to_string());
        }
        Err(error) => {
            cleanup_work_dir(&work_dir);
            return Err(error.to_string());
        }
    };

    drop(apply_result);
    Ok(())
}

#[cfg(windows)]
fn cleanup_work_dir(path: &Path) {
    if let Err(error) = std::fs::remove_dir_all(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("could not clean up update files: {error}");
    }
}

#[cfg(windows)]
fn powershell(script: &Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;

    let mut command = std::process::Command::new("powershell.exe");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script)
        .creation_flags(0x0800_0000);
    command
}

#[cfg(windows)]
fn command_error(output: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    let text = text.trim();
    if text.is_empty() {
        format!("PowerShell exited with {}", output.status)
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_release_versions() {
        assert!(is_newer("v99.0.0").unwrap());
        assert!(!is_newer(env!("CARGO_PKG_VERSION")).unwrap());
        assert!(!is_newer("not-a-version").is_ok());
    }
}
