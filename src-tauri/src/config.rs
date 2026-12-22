use crate::model::{BackendError, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

const CONFIG_VERSION: u32 = 1;
const MAX_KNOWN_REPOS: usize = 50;
const MAX_TABS: usize = 16;
const MAX_RISK_PATTERNS: usize = 200;
const MAX_RISK_PATTERN_LENGTH: usize = 200;
const MIN_SIDEBAR_WIDTH: u32 = 160;
const MAX_SIDEBAR_WIDTH: u32 = 480;
const MIN_DETAILS_WIDTH: u32 = 250;
const MIN_REFS_WIDTH: u32 = 110;
const MAX_REFS_WIDTH: u32 = 420;
const MIN_GRAPH_COLUMN_WIDTH: u32 = 168;
const MAX_GRAPH_COLUMN_WIDTH: u32 = 480;
static TEMP_FILE_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigProfile {
    Installed,
    Development,
}

impl ConfigProfile {
    pub(crate) const fn current() -> Self {
        if cfg!(debug_assertions) {
            Self::Development
        } else {
            Self::Installed
        }
    }

    const fn config_directory(self) -> &'static str {
        match self {
            Self::Installed => "gitreal",
            Self::Development => "gitreal-dev",
        }
    }

    const fn autostart_filename(self) -> &'static str {
        match self {
            Self::Installed => "gitreal.desktop",
            Self::Development => "gitreal-dev.desktop",
        }
    }

    pub(crate) const fn display_name(self) -> &'static str {
        match self {
            Self::Installed => "Gitreal",
            Self::Development => "Gitreal (dev)",
        }
    }

    const fn desktop_entry_name(self) -> &'static str {
        match self {
            Self::Installed => "Gitreal",
            Self::Development => "Gitreal Dev",
        }
    }
}

fn default_check_for_updates() -> bool {
    true
}

fn default_auto_fetch() -> bool {
    true
}

fn default_confirm_discard_single() -> bool {
    true
}

fn default_diff_highlighting() -> bool {
    true
}

fn default_pulls_risk_red() -> Vec<String> {
    [
        ".github/workflows/**",
        ".github/actions/**",
        "scripts/**",
        "Makefile",
        "justfile",
        ".npmrc",
        ".cargo/config.toml",
        "**/tauri.conf.json",
        "**/capabilities/**",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn default_pulls_risk_amber() -> Vec<String> {
    [
        "package.json",
        "**/package.json",
        "pnpm-lock.yaml",
        "package-lock.json",
        "yarn.lock",
        "**/Cargo.toml",
        "**/Cargo.lock",
        "**/build.rs",
        "rust-toolchain.toml",
        "*.config.js",
        "*.config.ts",
        "*.config.mjs",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn default_auto_fetch_interval_minutes() -> u32 {
    crate::repo::auto_fetch::DEFAULT_INTERVAL_MINUTES
}

fn deserialize_auto_fetch_interval<'de, D>(deserializer: D) -> std::result::Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(crate::repo::auto_fetch::clamp_interval_minutes(
        u32::deserialize(deserializer)?,
    ))
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct KnownRepo {
    pub path: String,
    pub name: String,
    pub last_opened: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct OpenTab {
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AppConfig {
    pub version: u32,
    #[serde(default = "default_projects_dir")]
    pub projects_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_tab: Option<String>,
    #[serde(default)]
    pub start_at_login: bool,
    #[serde(default = "default_check_for_updates")]
    pub check_for_updates: bool,
    #[serde(default = "default_auto_fetch")]
    pub auto_fetch: bool,
    #[serde(default = "default_confirm_discard_single")]
    pub confirm_discard_single: bool,
    #[serde(default = "default_diff_highlighting")]
    pub diff_highlighting: bool,
    #[serde(default)]
    pub pulls_open_repos_only: bool,
    /// Globs for files that change what CI runs or trusts.
    #[serde(default = "default_pulls_risk_red")]
    pub pulls_risk_red: Vec<String>,
    /// Globs for files that change what runs during install or build.
    #[serde(default = "default_pulls_risk_amber")]
    pub pulls_risk_amber: Vec<String>,
    #[serde(
        default = "default_auto_fetch_interval_minutes",
        deserialize_with = "deserialize_auto_fetch_interval"
    )]
    pub auto_fetch_interval_minutes: u32,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub launch_commands: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub launch_modes: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_terminal_emoji: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refs_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_width: Option<u32>,
    pub repos: Vec<KnownRepo>,
    pub tabs: Vec<OpenTab>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            projects_dir: default_projects_dir(),
            active_tab: None,
            start_at_login: false,
            check_for_updates: true,
            auto_fetch: true,
            confirm_discard_single: true,
            diff_highlighting: true,
            pulls_open_repos_only: false,
            pulls_risk_red: default_pulls_risk_red(),
            pulls_risk_amber: default_pulls_risk_amber(),
            auto_fetch_interval_minutes: default_auto_fetch_interval_minutes(),
            launch_commands: HashMap::new(),
            launch_modes: HashMap::new(),
            launch_terminal: None,
            external_terminal: None,
            external_terminal_emoji: None,
            sidebar_width: None,
            details_width: None,
            refs_width: None,
            graph_width: None,
            repos: Vec::new(),
            tabs: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct ConfigManager {
    gate: Mutex<()>,
}

impl ConfigManager {
    pub fn get_config(&self) -> Result<AppConfig> {
        let _guard = self.lock()?;
        load_config(&config_path()?)
    }

    pub fn set_projects_dir(&self, projects_dir: String) -> Result<()> {
        let projects_dir = expand_home(&projects_dir)?;
        if !projects_dir.is_absolute() {
            return Err(BackendError::new(
                "invalid_projects_dir",
                "Projects folder must be an absolute path",
            ));
        }
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.projects_dir = projects_dir.to_string_lossy().into_owned();
        save_config(&path, &config)
    }

    pub fn set_open_tabs(&self, paths: Vec<String>, active: Option<String>) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.tabs = normalized_tabs(paths)?;
        config.active_tab = active
            .map(|path| canonicalize_or_preserve(&path))
            .transpose()?
            .filter(|active| config.tabs.iter().any(|tab| &tab.path == active));
        save_config(&path, &config)
    }

    pub fn add_known_repo(&self, path: String) -> Result<()> {
        let _guard = self.lock()?;
        let config_path = config_path()?;
        let mut config = load_config(&config_path)?;
        add_known_repo(&mut config, Path::new(&path), unix_time())?;
        save_config(&config_path, &config)
    }

    pub fn remove_known_repo(&self, path: String) -> Result<()> {
        let _guard = self.lock()?;
        let config_path = config_path()?;
        let mut config = load_config(&config_path)?;
        let path = canonicalize_or_preserve(&path)?;
        config.repos.retain(|repo| repo.path != path);
        save_config(&config_path, &config)
    }

    pub fn set_launch_command(&self, repo_path: String, command: String) -> Result<()> {
        if command.trim().is_empty() || command.contains('\0') {
            return Err(BackendError::new(
                "launch_error",
                "Enter a non-empty launch command",
            ));
        }
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config
            .launch_commands
            .insert(canonicalize_or_preserve(&repo_path)?, command);
        save_config(&path, &config)
    }

    pub fn reset_launch_command(&self, repo_path: String) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        remove_launch_command(&mut config, &repo_path)?;
        save_config(&path, &config)
    }

    pub fn set_launch_mode(&self, repo_path: String, mode: String) -> Result<()> {
        if !matches!(mode.as_str(), "builtin" | "external") {
            return Err(BackendError::new(
                "invalid_launch_mode",
                "Invalid launch mode",
            ));
        }
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config
            .launch_modes
            .insert(canonicalize_or_preserve(&repo_path)?, mode);
        save_config(&path, &config)
    }

    pub fn set_external_terminal(&self, terminal: Option<String>) -> Result<()> {
        if terminal
            .as_deref()
            .is_some_and(|value| !valid_executable_setting(value))
        {
            return Err(BackendError::new(
                "invalid_terminal",
                "Enter a terminal executable name or absolute path",
            ));
        }
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.external_terminal = terminal;
        save_config(&path, &config)
    }

    pub fn set_external_terminal_emoji(&self, emoji: Option<String>) -> Result<()> {
        if emoji.as_deref().is_some_and(|value| {
            !matches!(
                value,
                "💻" | "👻" | "🐱" | "🦊" | "⚡" | "🐚" | "🖥️" | "🚀" | "🧪" | "🛠️"
            )
        }) {
            return Err(BackendError::new(
                "invalid_terminal_emoji",
                "Choose one of the supported terminal button emojis",
            ));
        }
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.external_terminal_emoji = emoji;
        save_config(&path, &config)
    }

    pub fn set_column_widths(&self, sidebar_width: u32, details_width: u32) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.sidebar_width = Some(sidebar_width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH));
        config.details_width = Some(details_width.max(MIN_DETAILS_WIDTH));
        save_config(&path, &config)
    }

    pub fn set_refs_width(&self, refs_width: u32) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.refs_width = Some(clamp_refs_width(refs_width));
        save_config(&path, &config)
    }

    pub fn set_graph_width(&self, graph_width: u32) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.graph_width = Some(clamp_graph_column_width(graph_width));
        save_config(&path, &config)
    }

    pub fn set_start_at_login(&self, enabled: bool) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let autostart_path = autostart_path()?;
        let mut config = load_config(&path)?;
        let executable = if enabled {
            Some(autostart_executable()?)
        } else {
            None
        };
        set_autostart_file(
            &autostart_path,
            enabled,
            executable.as_deref(),
            ConfigProfile::current(),
        )?;
        config.start_at_login = enabled;
        save_config(&path, &config)
    }

    pub fn set_check_for_updates(&self, enabled: bool) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.check_for_updates = enabled;
        save_config(&path, &config)
    }

    pub fn set_auto_fetch(&self, enabled: bool) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.auto_fetch = enabled;
        save_config(&path, &config)
    }

    pub fn set_confirm_discard_single(&self, enabled: bool) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.confirm_discard_single = enabled;
        save_config(&path, &config)
    }

    pub fn set_pulls_open_repos_only(&self, enabled: bool) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.pulls_open_repos_only = enabled;
        save_config(&path, &config)
    }

    pub fn set_diff_highlighting(&self, enabled: bool) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.diff_highlighting = enabled;
        save_config(&path, &config)
    }

    pub fn set_auto_fetch_interval_minutes(&self, minutes: u32) -> Result<()> {
        let _guard = self.lock()?;
        let path = config_path()?;
        let mut config = load_config(&path)?;
        config.auto_fetch_interval_minutes =
            crate::repo::auto_fetch::clamp_interval_minutes(minutes);
        save_config(&path, &config)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.gate
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Configuration state unavailable"))
    }
}

fn valid_executable_setting(value: &str) -> bool {
    if value.trim().is_empty() || value.contains('\0') {
        return false;
    }
    let path = Path::new(value);
    path.is_absolute()
        || (!value.contains('/')
            && path.components().count() == 1
            && matches!(
                path.components().next(),
                Some(std::path::Component::Normal(_))
            ))
}

fn config_path() -> Result<PathBuf> {
    config_path_from(
        std::env::var_os("XDG_CONFIG_HOME")
            .as_deref()
            .map(Path::new),
        std::env::var_os("HOME").as_deref().map(Path::new),
        ConfigProfile::current(),
    )
}

fn config_path_from(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
    profile: ConfigProfile,
) -> Result<PathBuf> {
    if let Some(path) = xdg_config_home.filter(|path| path.is_absolute()) {
        return Ok(path.join(profile.config_directory()).join("config.toml"));
    }
    let home = home.ok_or_else(|| {
        BackendError::new(
            "config_error",
            "Neither XDG_CONFIG_HOME nor HOME is available",
        )
    })?;
    Ok(home
        .join(".config")
        .join(profile.config_directory())
        .join("config.toml"))
}

fn autostart_path() -> Result<PathBuf> {
    autostart_path_from(
        std::env::var_os("XDG_CONFIG_HOME")
            .as_deref()
            .map(Path::new),
        std::env::var_os("HOME").as_deref().map(Path::new),
        ConfigProfile::current(),
    )
}

fn autostart_path_from(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
    profile: ConfigProfile,
) -> Result<PathBuf> {
    let config_dir = if let Some(path) = xdg_config_home.filter(|path| path.is_absolute()) {
        path.to_path_buf()
    } else {
        let home = home.ok_or_else(|| {
            BackendError::new(
                "config_error",
                "Neither XDG_CONFIG_HOME nor HOME is available",
            )
        })?;
        home.join(".config")
    };
    Ok(config_dir
        .join("autostart")
        .join(profile.autostart_filename()))
}

fn default_projects_dir() -> String {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("code")
        .to_string_lossy()
        .into_owned()
}

fn expand_home(path: &str) -> Result<PathBuf> {
    if path == "~" || path.starts_with("~/") {
        let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
            BackendError::new("invalid_projects_dir", "Home folder is unavailable")
        })?;
        return Ok(if path == "~" {
            home
        } else {
            home.join(path.trim_start_matches("~/"))
        });
    }
    Ok(PathBuf::from(path))
}

fn autostart_executable() -> Result<PathBuf> {
    let appimage = std::env::var_os("APPIMAGE");
    let current_exe = if appimage.as_deref().is_none_or(|path| path.is_empty()) {
        Some(std::env::current_exe().map_err(|error| BackendError::new("config_error", error))?)
    } else {
        None
    };
    let current_dir =
        std::env::current_dir().map_err(|error| BackendError::new("config_error", error))?;
    autostart_executable_from(appimage.as_deref(), current_exe.as_deref(), &current_dir)
}

fn autostart_executable_from(
    appimage: Option<&std::ffi::OsStr>,
    current_exe: Option<&Path>,
    current_dir: &Path,
) -> Result<PathBuf> {
    let executable = appimage
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| current_exe.map(Path::to_path_buf))
        .ok_or_else(|| BackendError::new("config_error", "Could not determine executable path"))?;
    Ok(if executable.is_absolute() {
        executable
    } else {
        current_dir.join(executable)
    })
}

fn exec_line(executable: &Path) -> String {
    let path = executable.to_string_lossy();
    let quoted = path.chars().fold(String::new(), |mut output, character| {
        match character {
            '\\' | '"' | '$' | '`' => {
                output.push('\\');
                output.push(character);
            }
            '%' => output.push_str("%%"),
            _ => output.push(character),
        }
        output
    });
    format!("Exec=\"{quoted}\" --hidden\n")
}

fn set_autostart_file(
    path: &Path,
    enabled: bool,
    executable: Option<&Path>,
    profile: ConfigProfile,
) -> Result<()> {
    if enabled {
        let executable = executable.ok_or_else(|| {
            BackendError::new("config_error", "Could not determine executable path")
        })?;
        let parent = path.parent().ok_or_else(|| {
            BackendError::new("config_error", "Autostart path has no parent directory")
        })?;
        fs::create_dir_all(parent).map_err(|error| BackendError::new("config_error", error))?;
        fs::write(
            path,
            format!(
                "[Desktop Entry]\nType=Application\nName={}\n{}X-GNOME-Autostart-enabled=true\n",
                profile.desktop_entry_name(),
                exec_line(executable)
            ),
        )
        .map_err(|error| BackendError::new("config_error", error))
    } else {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BackendError::new("config_error", error)),
        }
    }
}

fn load_config(path: &Path) -> Result<AppConfig> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AppConfig::default());
        }
        Err(error) => return Err(BackendError::new("config_error", error)),
    };
    match toml::from_str::<AppConfig>(&contents) {
        Ok(mut config) if config.version == CONFIG_VERSION => {
            config.repos.truncate(MAX_KNOWN_REPOS);
            config.tabs.truncate(MAX_TABS);
            clamp_loaded_column_widths(&mut config);
            drop_invalid_patterns(&mut config.pulls_risk_red);
            drop_invalid_patterns(&mut config.pulls_risk_amber);
            deduplicate_repos(&mut config);
            normalize_loaded_tabs(&mut config);
            Ok(config)
        }
        _ => {
            backup_corrupt(path);
            Ok(AppConfig::default())
        }
    }
}

fn drop_invalid_patterns(patterns: &mut Vec<String>) {
    patterns.retain(|pattern| {
        let valid = !pattern.is_empty()
            && pattern.len() <= MAX_RISK_PATTERN_LENGTH
            && !pattern.chars().any(char::is_control);
        if !valid {
            eprintln!("Gitreal ignored an invalid risky-file pattern in its configuration");
        }
        valid
    });
    patterns.truncate(MAX_RISK_PATTERNS);
}

fn clamp_loaded_column_widths(config: &mut AppConfig) {
    config.sidebar_width = config
        .sidebar_width
        .map(|width| width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH));
    config.details_width = config
        .details_width
        .map(|width| width.max(MIN_DETAILS_WIDTH));
    config.refs_width = config.refs_width.map(clamp_refs_width);
    config.graph_width = config.graph_width.map(clamp_graph_column_width);
}

fn clamp_refs_width(width: u32) -> u32 {
    width.clamp(MIN_REFS_WIDTH, MAX_REFS_WIDTH)
}

fn clamp_graph_column_width(width: u32) -> u32 {
    width.clamp(MIN_GRAPH_COLUMN_WIDTH, MAX_GRAPH_COLUMN_WIDTH)
}

fn save_config(path: &Path, config: &AppConfig) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        BackendError::new("config_error", "Configuration path has no parent directory")
    })?;
    fs::create_dir_all(parent).map_err(|error| BackendError::new("config_error", error))?;
    let contents =
        toml::to_string_pretty(config).map_err(|error| BackendError::new("config_error", error))?;
    let (temporary_path, mut file) = loop {
        let id = TEMP_FILE_ID.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_extension(format!("toml.tmp-{}-{id}", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&temp) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(BackendError::new("config_error", error)),
        }
    };
    let result = (|| {
        file.write_all(contents.as_bytes())
            .map_err(|error| BackendError::new("config_error", error))?;
        file.sync_all()
            .map_err(|error| BackendError::new("config_error", error))?;
        fs::rename(&temporary_path, path).map_err(|error| BackendError::new("config_error", error))
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary_path);
    }
    result
}

fn backup_corrupt(path: &Path) {
    let backup = path.with_extension("toml.bak");
    let _ = fs::remove_file(&backup);
    if fs::rename(path, &backup).is_err() {
        let _ = fs::copy(path, backup);
    }
}

fn normalized_tabs(paths: Vec<String>) -> Result<Vec<OpenTab>> {
    let mut seen = HashSet::new();
    let mut tabs = Vec::new();
    for path in paths {
        let path = canonicalize_or_preserve(&path)?;
        if seen.insert(path.clone()) {
            tabs.push(OpenTab { path });
        }
        if tabs.len() == MAX_TABS {
            break;
        }
    }
    Ok(tabs)
}

fn canonicalize_or_preserve(path: &str) -> Result<String> {
    match Path::new(path).canonicalize() {
        Ok(path) => Ok(path.to_string_lossy().into_owned()),
        Err(_) if Path::new(path).is_absolute() => Ok(path.to_owned()),
        Err(error) => Err(BackendError::new("invalid_path", error)),
    }
}

fn deduplicate_repos(config: &mut AppConfig) {
    let mut seen = HashSet::new();
    config.repos.retain_mut(|repo| {
        if let Ok(path) = Path::new(&repo.path).canonicalize() {
            repo.path = path.to_string_lossy().into_owned();
        }
        seen.insert(repo.path.clone())
    });
}

fn normalize_loaded_tabs(config: &mut AppConfig) {
    let mut seen = HashSet::new();
    config.tabs.retain_mut(|tab| {
        if let Ok(path) = Path::new(&tab.path).canonicalize() {
            tab.path = path.to_string_lossy().into_owned();
        }
        seen.insert(tab.path.clone())
    });
    if let Some(active) = &mut config.active_tab
        && let Ok(path) = Path::new(active.as_str()).canonicalize()
    {
        *active = path.to_string_lossy().into_owned();
    }
    if !config
        .active_tab
        .as_ref()
        .is_some_and(|active| config.tabs.iter().any(|tab| &tab.path == active))
    {
        config.active_tab = None;
    }
}

fn remove_launch_command(config: &mut AppConfig, repo_path: &str) -> Result<()> {
    config
        .launch_commands
        .remove(&canonicalize_or_preserve(repo_path)?);
    Ok(())
}

fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn add_known_repo(config: &mut AppConfig, path: &Path, last_opened: u64) -> Result<()> {
    let path = path
        .canonicalize()
        .map_err(|error| BackendError::new("invalid_path", error))?;
    let canonical = path.to_string_lossy().into_owned();
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    config.repos.retain(|repo| repo.path != canonical);
    config.repos.insert(
        0,
        KnownRepo {
            path: canonical,
            name,
            last_opened,
        },
    );
    config.repos.truncate(MAX_KNOWN_REPOS);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_config() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let config = AppConfig {
            version: CONFIG_VERSION,
            projects_dir: "/home/test/code".into(),
            active_tab: Some("/repo/one".into()),
            start_at_login: true,
            check_for_updates: true,
            auto_fetch: false,
            confirm_discard_single: true,
            diff_highlighting: false,
            pulls_open_repos_only: true,
            pulls_risk_red: vec!["ci/**".into()],
            pulls_risk_amber: Vec::new(),
            auto_fetch_interval_minutes: 17,
            launch_commands: HashMap::from([("/repo/one".into(), "pnpm tauri dev".into())]),
            launch_modes: HashMap::from([("/repo/one".into(), "external".into())]),
            launch_terminal: Some("cosmic-term".into()),
            external_terminal: Some("ghostty".into()),
            external_terminal_emoji: Some("👻".into()),
            sidebar_width: Some(300),
            details_width: Some(390),
            refs_width: Some(240),
            graph_width: Some(176),
            repos: vec![KnownRepo {
                path: "/repo/one".into(),
                name: "one".into(),
                last_opened: 42,
            }],
            tabs: vec![OpenTab {
                path: "/repo/one".into(),
            }],
        };
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
        assert_eq!(
            fs::read_dir(directory.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>(),
            vec![std::ffi::OsString::from("config.toml")]
        );
    }

    #[test]
    fn missing_config_returns_defaults() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            load_config(&directory.path().join("missing.toml")).unwrap(),
            AppConfig::default()
        );
    }

    #[test]
    fn older_config_defaults_start_at_login_to_false() {
        let config: AppConfig = toml::from_str("version = 1\nrepos = []\ntabs = []").unwrap();
        assert!(!config.start_at_login);
        assert!(config.check_for_updates);
        assert!(config.auto_fetch);
        assert!(config.confirm_discard_single);
        assert!(config.diff_highlighting);
        assert!(!config.pulls_open_repos_only);
        assert_eq!(config.pulls_risk_red, default_pulls_risk_red());
        assert_eq!(config.pulls_risk_amber, default_pulls_risk_amber());
        assert_eq!(config.auto_fetch_interval_minutes, 5);
        assert!(config.launch_commands.is_empty());
        assert!(config.launch_modes.is_empty());
        assert_eq!(config.launch_terminal, None);
        assert_eq!(config.external_terminal, None);
        assert_eq!(config.external_terminal_emoji, None);
        assert_eq!(config.sidebar_width, None);
        assert_eq!(config.details_width, None);
        assert_eq!(config.refs_width, None);
        assert_eq!(config.graph_width, None);
    }

    #[test]
    fn column_widths_are_clamped_when_loaded() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        fs::write(
            &path,
            "version = 1\nrepos = []\ntabs = []\nsidebar_width = 900\ndetails_width = 20",
        )
        .unwrap();
        let config = load_config(&path).unwrap();
        assert_eq!(config.sidebar_width, Some(MAX_SIDEBAR_WIDTH));
        assert_eq!(config.details_width, Some(MIN_DETAILS_WIDTH));
    }

    #[test]
    fn risk_patterns_are_validated_and_an_empty_list_is_kept() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let long = "x".repeat(MAX_RISK_PATTERN_LENGTH + 1);
        fs::write(
            &path,
            format!(
                "version = 1\nrepos = []\ntabs = []\npulls_risk_red = []\npulls_risk_amber = [\"ok/**\", \"\", \"a\\nb\", \"{long}\"]"
            ),
        )
        .unwrap();
        let config = load_config(&path).unwrap();
        assert!(config.pulls_risk_red.is_empty());
        assert_eq!(config.pulls_risk_amber, ["ok/**"]);
    }

    #[test]
    fn refs_width_is_clamped() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        for (stored, expected) in [(20, MIN_REFS_WIDTH), (240, 240), (900, MAX_REFS_WIDTH)] {
            fs::write(
                &path,
                format!("version = 1\nrepos = []\ntabs = []\nrefs_width = {stored}"),
            )
            .unwrap();
            assert_eq!(load_config(&path).unwrap().refs_width, Some(expected));
            assert_eq!(clamp_refs_width(stored), expected);
        }
    }

    #[test]
    fn graph_width_is_clamped() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        for (stored, expected) in [
            (20, MIN_GRAPH_COLUMN_WIDTH),
            (240, 240),
            (900, MAX_GRAPH_COLUMN_WIDTH),
        ] {
            fs::write(
                &path,
                format!("version = 1\nrepos = []\ntabs = []\ngraph_width = {stored}"),
            )
            .unwrap();
            assert_eq!(load_config(&path).unwrap().graph_width, Some(expected));
            assert_eq!(clamp_graph_column_width(stored), expected);
        }
    }

    #[test]
    fn terminal_settings_validate_and_persist() {
        assert!(valid_executable_setting("ghostty"));
        assert!(valid_executable_setting("/usr/bin/ghostty"));
        assert!(!valid_executable_setting("../ghostty"));
        assert!(!valid_executable_setting("bin/ghostty"));
        assert!(!valid_executable_setting(" "));

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let mut config = AppConfig {
            external_terminal: Some("ghostty".into()),
            external_terminal_emoji: Some("👻".into()),
            ..AppConfig::default()
        };
        config
            .launch_modes
            .insert("/repo/one".into(), "builtin".into());
        save_config(&path, &config).unwrap();
        assert_eq!(load_config(&path).unwrap(), config);
    }

    #[test]
    fn auto_fetch_interval_is_clamped_when_loaded() {
        for (value, expected) in [(0, 1), (1, 1), (120, 120), (121, 120)] {
            let config: AppConfig = toml::from_str(&format!(
                "version = 1\nrepos = []\ntabs = []\nauto_fetch_interval_minutes = {value}"
            ))
            .unwrap();
            assert_eq!(config.auto_fetch_interval_minutes, expected);
        }
    }

    #[test]
    fn resetting_launch_command_removes_only_that_repository_command() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        let mut config = AppConfig::default();
        config
            .launch_commands
            .insert(first.to_string_lossy().into_owned(), "npm run dev".into());
        config
            .launch_commands
            .insert(second.to_string_lossy().into_owned(), "cargo run".into());
        save_config(&path, &config).unwrap();
        let mut loaded = load_config(&path).unwrap();
        remove_launch_command(&mut loaded, &first.to_string_lossy()).unwrap();
        save_config(&path, &loaded).unwrap();

        assert_eq!(
            load_config(&path).unwrap().launch_commands,
            HashMap::from([(second.to_string_lossy().into_owned(), "cargo run".into())])
        );
    }

    #[test]
    fn corrupt_config_is_backed_up_and_defaults_are_returned() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        fs::write(&path, "not = [valid toml").unwrap();
        assert_eq!(load_config(&path).unwrap(), AppConfig::default());
        assert_eq!(
            fs::read_to_string(path.with_extension("toml.bak")).unwrap(),
            "not = [valid toml"
        );
        assert!(!path.exists());
    }

    #[test]
    fn xdg_config_home_is_respected() {
        let directory = tempfile::tempdir().unwrap();
        let xdg = directory.path().join("xdg");
        let home = directory.path().join("home");
        for (profile, directory_name) in [
            (ConfigProfile::Installed, "gitreal"),
            (ConfigProfile::Development, "gitreal-dev"),
        ] {
            assert_eq!(
                config_path_from(Some(&xdg), Some(&home), profile).unwrap(),
                xdg.join(directory_name).join("config.toml")
            );
            assert_eq!(
                config_path_from(None, Some(&home), profile).unwrap(),
                home.join(".config")
                    .join(directory_name)
                    .join("config.toml")
            );
        }
    }

    #[test]
    fn autostart_files_are_profile_specific_and_do_not_remove_each_other() {
        let directory = tempfile::tempdir().unwrap();
        let xdg = directory.path().join("xdg");
        let home = directory.path().join("home");
        let installed_path =
            autostart_path_from(Some(&xdg), Some(&home), ConfigProfile::Installed).unwrap();
        let development_path =
            autostart_path_from(Some(&xdg), Some(&home), ConfigProfile::Development).unwrap();
        let executable = std::env::current_exe().unwrap();
        set_autostart_file(
            &installed_path,
            true,
            Some(&executable),
            ConfigProfile::Installed,
        )
        .unwrap();
        set_autostart_file(
            &development_path,
            true,
            Some(&executable),
            ConfigProfile::Development,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&installed_path).unwrap(),
            format!(
                "[Desktop Entry]\nType=Application\nName=Gitreal\n{}X-GNOME-Autostart-enabled=true\n",
                exec_line(&executable)
            )
        );
        assert_eq!(
            fs::read_to_string(&development_path).unwrap(),
            format!(
                "[Desktop Entry]\nType=Application\nName=Gitreal Dev\n{}X-GNOME-Autostart-enabled=true\n",
                exec_line(&executable)
            )
        );
        set_autostart_file(&development_path, false, None, ConfigProfile::Development).unwrap();
        assert!(!development_path.exists());
        assert!(installed_path.is_file());
        set_autostart_file(&development_path, false, None, ConfigProfile::Development).unwrap();
    }

    #[test]
    fn autostart_exec_quotes_spaces_and_uses_appimage_when_set() {
        let directory = tempfile::tempdir().unwrap();
        let normal = directory.path().join("gitreal");
        assert_eq!(
            autostart_executable_from(None, Some(&normal), directory.path()).unwrap(),
            normal
        );
        assert_eq!(
            exec_line(&normal),
            format!("Exec=\"{}\" --hidden\n", normal.display())
        );

        let spaced = directory.path().join("Gitreal App/gitreal");
        assert_eq!(
            exec_line(&spaced),
            format!("Exec=\"{}\" --hidden\n", spaced.display())
        );

        let appimage = directory.path().join("Gitreal.AppImage");
        assert_eq!(
            autostart_executable_from(Some(appimage.as_os_str()), None, directory.path()).unwrap(),
            appimage
        );
    }

    #[test]
    fn autostart_path_respects_xdg_config_home() {
        let directory = tempfile::tempdir().unwrap();
        let xdg = directory.path().join("xdg");
        let home = directory.path().join("home");
        let autostart =
            autostart_path_from(Some(&xdg), Some(&home), ConfigProfile::Installed).unwrap();
        assert_eq!(autostart, xdg.join("autostart/gitreal.desktop"));
        set_autostart_file(
            &autostart,
            true,
            Some(&std::env::current_exe().unwrap()),
            ConfigProfile::Installed,
        )
        .unwrap();
        assert!(autostart.is_file());
        assert_eq!(
            autostart_path_from(None, Some(&home), ConfigProfile::Installed).unwrap(),
            home.join(".config/autostart/gitreal.desktop")
        );
    }

    #[test]
    fn adding_known_repositories_orders_and_caps_the_list() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = AppConfig::default();
        for index in 0..MAX_KNOWN_REPOS + 1 {
            let path = directory.path().join(format!("repo-{index}"));
            fs::create_dir(&path).unwrap();
            add_known_repo(&mut config, &path, index as u64).unwrap();
        }
        assert_eq!(config.repos.len(), MAX_KNOWN_REPOS);
        assert_eq!(config.repos[0].name, "repo-50");
        assert_eq!(config.repos[MAX_KNOWN_REPOS - 1].name, "repo-1");
    }

    #[test]
    fn known_repositories_are_deduplicated_after_canonicalization() {
        let directory = tempfile::tempdir().unwrap();
        let repository = directory.path().join("repo");
        fs::create_dir(&repository).unwrap();
        let alias = directory.path().join("alias");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&repository, &alias).unwrap();
        #[cfg(not(unix))]
        let alias = repository.clone();

        let mut config = AppConfig::default();
        add_known_repo(&mut config, &repository, 1).unwrap();
        add_known_repo(&mut config, &alias, 2).unwrap();
        assert_eq!(config.repos.len(), 1);
        assert_eq!(
            config.repos[0].path,
            repository.canonicalize().unwrap().to_string_lossy()
        );
        assert_eq!(config.repos[0].last_opened, 2);
    }
}
