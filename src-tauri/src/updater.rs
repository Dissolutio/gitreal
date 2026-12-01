use crate::model::{BackendError, Result};
use serde::Serialize;
use std::{
    ffi::OsStr,
    fs,
    path::Path,
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::{Update, Updater, UpdaterExt};

pub const RELEASE_PAGE: &str = "https://github.com/Dissolutio/gitreal/releases/latest";
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const UPDATER_CONFIG: &str = include_str!("../tauri.conf.json");
const PLACEHOLDER_PUBKEY: &str = "REPLACE_WITH_OWNER_PUBKEY";
const DEB_EXECUTABLE: &str = "/usr/bin/gitreal";
const DEB_PACKAGE_LIST: &str = "/var/lib/dpkg/info/gitreal.list";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallKind {
    AppImage,
    Deb,
    Unmanaged,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: Option<String>,
    pub date: Option<String>,
    pub can_install: bool,
    pub install_kind: InstallKind,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

pub fn updater_configured() -> bool {
    let config: serde_json::Value =
        serde_json::from_str(UPDATER_CONFIG).expect("tauri.conf.json must be valid JSON");
    updater_configured_with_key(config["plugins"]["updater"]["pubkey"].as_str())
}

fn updater_configured_with_key(pubkey: Option<&str>) -> bool {
    pubkey.is_some_and(|key| !key.is_empty() && key != PLACEHOLDER_PUBKEY)
}

pub fn detect_install_kind(
    appimage: Option<&OsStr>,
    executable: Option<&Path>,
    package_files: Option<&str>,
) -> InstallKind {
    if appimage.is_some_and(|path| !path.is_empty()) {
        return InstallKind::AppImage;
    }

    if executable == Some(Path::new(DEB_EXECUTABLE))
        && package_files.is_some_and(|files| files.lines().any(|file| file.trim() == DEB_EXECUTABLE))
    {
        return InstallKind::Deb;
    }

    InstallKind::Unmanaged
}

pub fn current_install_kind() -> InstallKind {
    let appimage = std::env::var_os("APPIMAGE");
    let executable = std::env::current_exe()
        .ok()
        .and_then(|path| path.canonicalize().ok());
    let package_files = if executable.as_deref() == Some(Path::new(DEB_EXECUTABLE)) {
        fs::read_to_string(DEB_PACKAGE_LIST).ok()
    } else {
        None
    };

    detect_install_kind(
        appimage.as_deref(),
        executable.as_deref(),
        package_files.as_deref(),
    )
}

pub fn can_install(install_kind: InstallKind) -> bool {
    install_kind != InstallKind::Unmanaged
}

pub fn updater_target_for_install_kind(
    install_kind: InstallKind,
    base_target: Option<&str>,
) -> Option<String> {
    if install_kind == InstallKind::Deb {
        base_target.map(|target| format!("{target}-deb"))
    } else {
        None
    }
}

pub fn next_check_time(
    start: Duration,
    last_check: Option<Duration>,
    now: Duration,
    enabled: bool,
) -> Option<Duration> {
    if !enabled {
        return None;
    }
    let interval = if last_check.is_some() {
        CHECK_INTERVAL
    } else {
        FIRST_CHECK_DELAY
    };
    Some(
        last_check
            .unwrap_or(start)
            .saturating_add(interval)
            .max(now),
    )
}

pub fn ensure_no_running_jobs(running: bool) -> Result<()> {
    if running {
        Err(BackendError::new(
            "update_jobs_running",
            "Wait for running Git operations to finish before installing an update.",
        ))
    } else {
        Ok(())
    }
}

fn updater_for_install_kind(app: &AppHandle, install_kind: InstallKind) -> Result<Updater> {
    let mut builder = app.updater_builder();
    if let Some(target) = updater_target_for_install_kind(
        install_kind,
        tauri_plugin_updater::target().as_deref(),
    ) {
        builder = builder.target(target);
    }
    builder.build().map_err(updater_error)
}

pub async fn check_update_for_install_kind(
    app: &AppHandle,
    install_kind: InstallKind,
) -> Result<Option<Update>> {
    if cfg!(debug_assertions) || !updater_configured() {
        return Ok(None);
    }
    updater_for_install_kind(app, install_kind)?
        .check()
        .await
        .map_err(updater_error)
}

pub async fn check_update(app: &AppHandle) -> Result<Option<Update>> {
    check_update_for_install_kind(app, current_install_kind()).await
}

pub fn update_info(update: &Update, install_kind: InstallKind) -> UpdateInfo {
    UpdateInfo {
        version: update.version.clone(),
        notes: update.body.clone(),
        date: update.date.map(|date| date.to_string()),
        can_install: can_install(install_kind),
        install_kind,
    }
}

pub async fn check_and_emit(app: &AppHandle) -> Result<Option<UpdateInfo>> {
    let install_kind = current_install_kind();
    match check_update_for_install_kind(app, install_kind).await {
        Ok(Some(update)) => {
            let info = update_info(&update, install_kind);
            let _ = app.emit("update-found", info.clone());
            Ok(Some(info))
        }
        Ok(None) => Ok(None),
        Err(error) => {
            emit_error(app, &error);
            Err(error)
        }
    }
}

pub fn emit_error(app: &AppHandle, error: &BackendError) {
    let _ = app.emit(
        "update-error",
        serde_json::json!({ "message": crate::repo::jobs::redact_credentials(&error.message) }),
    );
}

pub fn updater_error(error: impl std::fmt::Display) -> BackendError {
    BackendError::new(
        "updater_error",
        crate::repo::jobs::redact_credentials(&error.to_string()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn checks_are_scheduled_thirty_seconds_after_start_then_every_six_hours() {
        let start = Duration::from_secs(12);
        assert_eq!(
            next_check_time(start, None, Duration::from_secs(20), true),
            Some(Duration::from_secs(42))
        );
        assert_eq!(
            next_check_time(
                start,
                Some(Duration::from_secs(100)),
                Duration::from_secs(101),
                true
            ),
            Some(Duration::from_secs(21_700))
        );
        assert_eq!(
            next_check_time(
                start,
                Some(Duration::from_secs(100)),
                Duration::from_secs(22_000),
                true
            ),
            Some(Duration::from_secs(22_000))
        );
        assert_eq!(
            next_check_time(start, None, Duration::from_secs(50), false),
            None
        );
    }

    #[test]
    fn install_kind_detection_distinguishes_managed_packages_and_appimages() {
        let deb_executable = PathBuf::from(DEB_EXECUTABLE);
        let package_files = "/usr/bin/gitreal\n/usr/share/applications/gitreal.desktop\n";
        assert_eq!(
            detect_install_kind(
                Some(OsStr::new("/tmp/gitreal.AppImage")),
                Some(&deb_executable),
                Some(package_files)
            ),
            InstallKind::AppImage
        );
        assert_eq!(
            detect_install_kind(Some(OsStr::new("")), None, None),
            InstallKind::Unmanaged
        );
        assert_eq!(
            detect_install_kind(None, Some(&deb_executable), Some(package_files)),
            InstallKind::Deb
        );
        assert_eq!(
            detect_install_kind(None, Some(&deb_executable), None),
            InstallKind::Unmanaged
        );
        assert_eq!(
            detect_install_kind(
                None,
                Some(Path::new("/opt/gitreal")),
                Some(package_files)
            ),
            InstallKind::Unmanaged
        );
    }

    #[test]
    fn deb_install_kind_selects_the_deb_updater_target() {
        assert_eq!(
            updater_target_for_install_kind(InstallKind::Deb, Some("linux-x86_64")),
            Some("linux-x86_64-deb".to_owned())
        );
        assert_eq!(
            updater_target_for_install_kind(InstallKind::AppImage, Some("linux-x86_64")),
            None
        );
        assert_eq!(
            updater_target_for_install_kind(InstallKind::Deb, None),
            None
        );
    }

    #[test]
    fn updater_config_has_the_expected_endpoint_and_generates_artifacts() {
        let config: serde_json::Value = serde_json::from_str(UPDATER_CONFIG).unwrap();
        assert_eq!(
            config["plugins"]["updater"]["endpoints"][0],
            "https://github.com/Dissolutio/gitreal/releases/latest/download/latest.json"
        );
        assert_eq!(config["plugins"]["updater"]["requireSignedVersion"], true);
        assert_eq!(config["bundle"]["createUpdaterArtifacts"], true);
        assert!(!updater_configured_with_key(Some(PLACEHOLDER_PUBKEY)));
        assert!(!updater_configured_with_key(None));
        assert!(updater_configured_with_key(Some("owner-public-key")));
    }

    #[test]
    fn update_install_is_refused_while_a_git_job_is_running() {
        let error = ensure_no_running_jobs(true).unwrap_err();
        assert_eq!(error.code, "update_jobs_running");
        assert!(error.message.contains("Wait"));
        ensure_no_running_jobs(false).unwrap();
    }
}
