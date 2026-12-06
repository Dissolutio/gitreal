use crate::model::{BackendError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    os::unix::fs::PermissionsExt,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const NO_TERMINAL: &str = "No terminal found — set launch_terminal in config";
const EXTERNAL_LAUNCH_REPORT_WINDOW: Duration = Duration::from_secs(15);
static NEXT_LAUNCH_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LaunchStart {
    pub launch_id: String,
    pub app_name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ExternalLaunchExited {
    pub launch_id: String,
    pub success: bool,
    pub code: Option<i32>,
}

pub type LaunchExitHandler = Arc<dyn Fn(ExternalLaunchExited) + Send + Sync + 'static>;

fn next_launch_id() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        NEXT_LAUNCH_ID.fetch_add(1, Ordering::Relaxed)
    )
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LaunchSuggestion {
    pub command: String,
    pub reason: String,
}

fn resolve_configured_terminal(configured: &str, search_path: Option<&OsStr>) -> Result<Terminal> {
    let executable = resolve_executable(configured, search_path).ok_or_else(|| {
        BackendError::new(
            "terminal_unavailable",
            format!("Configured terminal `{configured}` is not executable or not on PATH"),
        )
    })?;
    let name = Path::new(configured)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or(configured)
        .to_owned();
    Ok(Terminal { name, executable })
}

#[derive(Default)]
struct LaunchFiles {
    package_json: Option<String>,
    pnpm_lock: bool,
    yarn_lock: bool,
    bun_lock: bool,
    package_lock: bool,
    cargo_toml: bool,
    makefile: Option<String>,
    compose: bool,
}

impl LaunchFiles {
    fn read(root: &Path) -> Result<Self> {
        fn is_root_file(root: &Path, name: &str) -> bool {
            fs::symlink_metadata(root.join(name))
                .is_ok_and(|metadata| metadata.file_type().is_file())
        }

        fn optional(root: &Path, name: &str) -> Result<Option<String>> {
            if !is_root_file(root, name) {
                return Ok(None);
            }
            match fs::read_to_string(root.join(name)) {
                Ok(contents) => Ok(Some(contents)),
                Err(error) => Err(BackendError::new("launch_error", error)),
            }
        }

        Ok(Self {
            package_json: optional(root, "package.json")?,
            pnpm_lock: is_root_file(root, "pnpm-lock.yaml"),
            yarn_lock: is_root_file(root, "yarn.lock"),
            bun_lock: is_root_file(root, "bun.lockb") || is_root_file(root, "bun.lock"),
            package_lock: is_root_file(root, "package-lock.json"),
            cargo_toml: is_root_file(root, "Cargo.toml"),
            makefile: optional(root, "Makefile")?,
            compose: is_root_file(root, "docker-compose.yml") || is_root_file(root, "compose.yaml"),
        })
    }
}

fn detect_suggestion(files: &LaunchFiles) -> Option<LaunchSuggestion> {
    let package = files
        .package_json
        .as_deref()
        .and_then(|contents| serde_json::from_str::<Value>(contents).ok());

    if let Some(package) = &package {
        let package_manager = package
            .get("packageManager")
            .and_then(Value::as_str)
            .and_then(package_manager_name);
        let (manager, manager_reason) = package_manager
            .map(|manager| {
                let raw = package["packageManager"].as_str().unwrap_or_default();
                (manager, format!("package.json packageManager '{raw}'"))
            })
            .unwrap_or_else(|| {
                let (manager, reason) = if files.pnpm_lock {
                    ("pnpm", "pnpm-lock.yaml")
                } else if files.yarn_lock {
                    ("yarn", "yarn.lock")
                } else if files.bun_lock {
                    ("bun", "bun.lock/bun.lockb")
                } else if files.package_lock {
                    ("npm", "package-lock.json")
                } else {
                    ("npm", "default npm")
                };
                (manager, reason.to_owned())
            });

        let scripts = package.get("scripts");
        let tauri_dev_script = scripts
            .and_then(|scripts| scripts.get("tauri:dev"))
            .and_then(Value::as_str)
            .is_some();
        let tauri_script = scripts
            .and_then(|scripts| scripts.get("tauri"))
            .and_then(Value::as_str)
            .is_some();
        if tauri_dev_script {
            return Some(LaunchSuggestion {
                command: format!("{manager} run tauri:dev"),
                reason: format!("{manager_reason} + package.json script 'tauri:dev'"),
            });
        }
        let tauri_dependency = ["dependencies", "devDependencies"].iter().any(|section| {
            package
                .get(section)
                .and_then(|dependencies| dependencies.get("@tauri-apps/cli"))
                .is_some()
        });
        if tauri_script || tauri_dependency {
            let detail = if tauri_script {
                "package.json script 'tauri'"
            } else {
                "package.json dependency '@tauri-apps/cli'"
            };
            return Some(LaunchSuggestion {
                command: format!("{manager} tauri dev"),
                reason: format!("{manager_reason} + {detail}"),
            });
        }

        for script in ["dev", "start", "serve"] {
            if scripts
                .and_then(|scripts| scripts.get(script))
                .and_then(Value::as_str)
                .is_some()
            {
                return Some(LaunchSuggestion {
                    command: format!("{manager} run {script}"),
                    reason: format!("{manager_reason} + package.json script '{script}'"),
                });
            }
        }
    }

    if files.cargo_toml {
        return Some(LaunchSuggestion {
            command: "cargo run".into(),
            reason: "Cargo.toml".into(),
        });
    }

    if let Some(makefile) = &files.makefile {
        for target in ["dev", "run"] {
            if makefile.lines().any(|line| {
                line.split_once(':')
                    .is_some_and(|(name, _)| name.trim() == target)
            }) {
                return Some(LaunchSuggestion {
                    command: format!("make {target}"),
                    reason: format!("Makefile target '{target}'"),
                });
            }
        }
    }

    files.compose.then(|| LaunchSuggestion {
        command: "docker compose up".into(),
        reason: "docker-compose.yml/compose.yaml".into(),
    })
}

fn package_manager_name(value: &str) -> Option<&'static str> {
    match value.split('@').next()? {
        "pnpm" => Some("pnpm"),
        "yarn" => Some("yarn"),
        "bun" => Some("bun"),
        "npm" => Some("npm"),
        _ => None,
    }
}

pub fn detect_at(root: &Path) -> Result<Option<LaunchSuggestion>> {
    Ok(detect_suggestion(&LaunchFiles::read(root)?))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn terminal_argv(terminal: &str, shell: &str, command: &str, cwd: &Path) -> Vec<OsString> {
    let executable = OsString::from(shell);
    let script = format!("{command}; exec {}", shell_quote(shell));
    let directory = cwd.as_os_str().to_os_string();
    let terminal_name = Path::new(terminal)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or(terminal);
    let mut args = Vec::new();
    match terminal_name {
        "ghostty" => {
            args.push(format!("--working-directory={}", cwd.display()).into());
            args.push("-e".into());
        }
        "cosmic-term" => args.push("--".into()),
        "gnome-terminal" => {
            args.push(format!("--working-directory={}", cwd.display()).into());
            args.push("--".into());
        }
        "konsole" => {
            args.push("--workdir".into());
            args.push(directory);
            args.push("-e".into());
        }
        "kitty" => {
            args.push("--directory".into());
            args.push(directory);
        }
        "alacritty" => {
            args.push("--working-directory".into());
            args.push(directory);
            args.push("-e".into());
        }
        "x-terminal-emulator" | "xterm" => args.push("-e".into()),
        _ => args.push("-e".into()),
    }
    args.push(executable);
    args.push("-lc".into());
    args.push(script.into());
    args
}

pub fn terminal_here_argv(terminal: &str, cwd: &Path) -> Vec<OsString> {
    let directory = cwd.as_os_str().to_os_string();
    let terminal_name = Path::new(terminal)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or(terminal);
    match terminal_name {
        "ghostty" => vec![format!("--working-directory={}", cwd.display()).into()],
        "gnome-terminal" => vec![format!("--working-directory={}", cwd.display()).into()],
        "konsole" => vec!["--workdir".into(), directory],
        "kitty" => vec!["--directory".into(), directory],
        "alacritty" => vec!["--working-directory".into(), directory],
        _ => Vec::new(),
    }
}

#[derive(Clone, Debug)]
struct Terminal {
    name: String,
    executable: PathBuf,
}

fn is_executable(path: &Path) -> bool {
    path.is_file()
        && fs::metadata(path).is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
}

fn resolve_executable(name: &str, search_path: Option<&OsStr>) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.components().count() > 1 {
        return is_executable(path).then(|| path.to_path_buf());
    }
    env::split_paths(search_path?)
        .map(|directory| directory.join(name))
        .find(|path| is_executable(path))
}

fn select_terminal(configured: Option<&str>, search_path: Option<&OsStr>) -> Result<Terminal> {
    let defaults = [
        "cosmic-term",
        "ghostty",
        "x-terminal-emulator",
        "gnome-terminal",
        "konsole",
        "kitty",
        "alacritty",
        "xterm",
    ];
    let mut candidates = Vec::with_capacity(defaults.len() + usize::from(configured.is_some()));
    if let Some(configured) = configured {
        candidates.push(configured);
    }
    candidates.extend(
        defaults
            .into_iter()
            .filter(|candidate| Some(*candidate) != configured),
    );
    for candidate in candidates {
        if let Some(executable) = resolve_executable(candidate, search_path) {
            let name = Path::new(candidate)
                .file_name()
                .and_then(OsStr::to_str)
                .unwrap_or(candidate)
                .to_owned();
            return Ok(Terminal { name, executable });
        }
    }
    Err(BackendError::new("no_terminal", NO_TERMINAL))
}

pub fn detected_terminals(search_path: Option<&OsStr>) -> Vec<String> {
    [
        "cosmic-term",
        "ghostty",
        "x-terminal-emulator",
        "gnome-terminal",
        "konsole",
        "kitty",
        "alacritty",
        "xterm",
    ]
    .into_iter()
    .filter(|candidate| resolve_executable(candidate, search_path).is_some())
    .map(str::to_owned)
    .collect()
}

pub fn launch_repo(
    cwd: &Path,
    command: &str,
    configured_terminal: Option<&str>,
    search_path: Option<&OsStr>,
    shell: &str,
) -> Result<(String, u32)> {
    let user_environment = crate::shell_env::resolved_environment();
    launch_repo_with_environment(
        cwd,
        command,
        configured_terminal,
        search_path,
        shell,
        &user_environment,
    )
}

fn launch_repo_with_environment(
    cwd: &Path,
    command: &str,
    configured_terminal: Option<&str>,
    search_path: Option<&OsStr>,
    shell: &str,
    user_environment: &crate::shell_env::UserEnvironment,
) -> Result<(String, u32)> {
    if command.trim().is_empty() || command.contains('\0') {
        return Err(BackendError::new(
            "launch_error",
            "Enter a non-empty launch command",
        ));
    }
    let terminal = select_terminal(configured_terminal, search_path)?;
    let args = terminal_argv(&terminal.name, shell, command, cwd);
    let mut process = Command::new(terminal.executable);
    crate::shell_env::apply_user_env_from(&mut process, user_environment);
    if let Some(search_path) = search_path {
        process.env("PATH", search_path);
    }
    let child = process
        .args(args)
        .current_dir(cwd)
        .process_group(0)
        .spawn()
        .map_err(|error| BackendError::new("launch_error", error))?;
    let pid = child.id();
    reap_child(child);
    Ok((terminal.name, pid))
}

pub fn open_external_terminal(
    cwd: &Path,
    configured_terminal: Option<&str>,
    on_exit: LaunchExitHandler,
) -> Result<LaunchStart> {
    let user_environment = crate::shell_env::resolved_environment();
    let path = user_environment.path();
    let terminal = match configured_terminal {
        Some(configured) => resolve_configured_terminal(configured, path)?,
        None => select_terminal(None, path)?,
    };
    spawn_terminal_here(cwd, terminal, on_exit, &user_environment)
}

pub fn open_external_terminal_fallback(
    cwd: &Path,
    configured_terminal: Option<&str>,
    on_exit: LaunchExitHandler,
) -> Result<LaunchStart> {
    let user_environment = crate::shell_env::resolved_environment();
    let path = user_environment.path();
    let terminal = select_terminal(configured_terminal, path)?;
    spawn_terminal_here(cwd, terminal, on_exit, &user_environment)
}

fn spawn_terminal_here(
    cwd: &Path,
    terminal: Terminal,
    on_exit: LaunchExitHandler,
    user_environment: &crate::shell_env::UserEnvironment,
) -> Result<LaunchStart> {
    let mut command = Command::new(terminal.executable);
    crate::shell_env::apply_user_env_from(&mut command, user_environment);
    let child = command
        .args(terminal_here_argv(&terminal.name, cwd))
        .current_dir(cwd)
        .process_group(0)
        .spawn()
        .map_err(|error| BackendError::new("launch_error", error))?;
    Ok(reap_external_child(child, terminal.name, on_exit))
}

pub fn launch_external_repo(
    cwd: &Path,
    command: &str,
    configured_terminal: Option<&str>,
    on_exit: LaunchExitHandler,
) -> Result<LaunchStart> {
    if command.trim().is_empty() || command.contains('\0') {
        return Err(BackendError::new(
            "launch_error",
            "Enter a non-empty launch command",
        ));
    }
    let user_environment = crate::shell_env::resolved_environment();
    let path = user_environment.path();
    let shell = user_environment
        .shell()
        .map(|shell| shell.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/bin/bash".into());
    let terminal = match configured_terminal {
        Some(configured) => resolve_configured_terminal(configured, path)?,
        None => select_terminal(None, path)?,
    };
    spawn_external_repo(cwd, command, shell, terminal, on_exit, &user_environment)
}

pub fn launch_external_repo_fallback(
    cwd: &Path,
    command: &str,
    configured_terminal: Option<&str>,
    on_exit: LaunchExitHandler,
) -> Result<LaunchStart> {
    if command.trim().is_empty() || command.contains('\0') {
        return Err(BackendError::new(
            "launch_error",
            "Enter a non-empty launch command",
        ));
    }
    let user_environment = crate::shell_env::resolved_environment();
    let path = user_environment.path();
    let shell = user_environment
        .shell()
        .map(|shell| shell.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/bin/bash".into());
    let terminal = select_terminal(configured_terminal, path)?;
    spawn_external_repo(cwd, command, shell, terminal, on_exit, &user_environment)
}

fn spawn_external_repo(
    cwd: &Path,
    command: &str,
    shell: String,
    terminal: Terminal,
    on_exit: LaunchExitHandler,
    user_environment: &crate::shell_env::UserEnvironment,
) -> Result<LaunchStart> {
    let args = terminal_argv(&terminal.name, &shell, command, cwd);
    let mut process = Command::new(terminal.executable);
    crate::shell_env::apply_user_env_from(&mut process, user_environment);
    let child = process
        .args(args)
        .current_dir(cwd)
        .process_group(0)
        .spawn()
        .map_err(|error| BackendError::new("launch_error", error))?;
    Ok(reap_external_child(child, terminal.name, on_exit))
}

pub(crate) fn reap_external_child(
    child: Child,
    app_name: String,
    on_exit: LaunchExitHandler,
) -> LaunchStart {
    let launch_id = next_launch_id();
    reap_external_child_with_window(
        child,
        launch_id.clone(),
        on_exit,
        EXTERNAL_LAUNCH_REPORT_WINDOW,
    );
    LaunchStart {
        launch_id,
        app_name,
    }
}

fn reap_external_child_with_window(
    child: Child,
    launch_id: String,
    on_exit: LaunchExitHandler,
    report_window: Duration,
) {
    let started = Instant::now();
    let child = Arc::new(Mutex::new(Some(child)));
    let reaper = Arc::clone(&child);
    let reaper_handler = Arc::clone(&on_exit);
    let reaper_launch_id = launch_id.clone();
    if let Err(error) = thread::Builder::new()
        .name("gitreal-external-launch-reaper".into())
        .spawn(move || {
            if let Some(child) = reaper.lock().ok().and_then(|mut child| child.take()) {
                wait_external_child(
                    child,
                    &reaper_launch_id,
                    started,
                    report_window,
                    &reaper_handler,
                );
            }
        })
    {
        eprintln!("Gitreal could not start external launch reaper: {error}");
        if let Some(child) = child.lock().ok().and_then(|mut child| child.take()) {
            wait_external_child(child, &launch_id, started, report_window, &on_exit);
        }
    }
}

fn wait_external_child(
    mut child: Child,
    launch_id: &str,
    started: Instant,
    report_window: Duration,
    on_exit: &LaunchExitHandler,
) {
    match child.wait() {
        Ok(status) if started.elapsed() <= report_window => on_exit(ExternalLaunchExited {
            launch_id: launch_id.to_owned(),
            success: status.success(),
            code: status.code(),
        }),
        Ok(_) => {}
        Err(error) => {
            eprintln!("Gitreal could not reap external launch: {error}");
            if started.elapsed() <= report_window {
                on_exit(ExternalLaunchExited {
                    launch_id: launch_id.to_owned(),
                    success: false,
                    code: None,
                });
            }
        }
    }
}

fn reap_child(child: Child) {
    let child = std::sync::Arc::new(std::sync::Mutex::new(Some(child)));
    let reaper = std::sync::Arc::clone(&child);
    if let Err(error) = thread::Builder::new()
        .name("gitreal-terminal-reaper".into())
        .spawn(move || {
            if let Some(mut child) = reaper.lock().ok().and_then(|mut child| child.take())
                && let Err(error) = child.wait()
            {
                eprintln!("Gitreal could not reap external terminal: {error}");
            }
        })
    {
        eprintln!("Gitreal could not start external terminal reaper: {error}");
        if let Some(mut child) = child.lock().ok().and_then(|mut child| child.take())
            && let Err(error) = child.wait()
        {
            eprintln!("Gitreal could not reap external terminal: {error}");
        }
    }
}

pub fn launch_terminal(
    cwd: &Path,
    command: &str,
    configured_terminal: Option<&str>,
) -> Result<String> {
    let user_environment = crate::shell_env::resolved_environment();
    let path = user_environment.path();
    let shell = user_environment
        .shell()
        .unwrap_or_else(|| OsStr::new("/bin/bash"))
        .to_string_lossy();
    launch_repo_with_environment(
        cwd,
        command,
        configured_terminal,
        path,
        &shell,
        &user_environment,
    )
    .map(|(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use tempfile::tempdir;

    fn suggestion(contents: &[(&str, &str)]) -> Option<LaunchSuggestion> {
        let directory = tempdir().unwrap();
        for (name, value) in contents {
            fs::write(directory.path().join(name), value).unwrap();
        }
        detect_at(directory.path()).unwrap()
    }

    #[test]
    fn detects_package_manager_commands_and_prioritizes_tauri() {
        assert_eq!(
            suggestion(&[
                (
                    "package.json",
                    r#"{"scripts":{"tauri":"tauri","tauri:dev":"tauri dev --config src-tauri/tauri.dev.conf.json"},"dependencies":{}}"#
                ),
                ("pnpm-lock.yaml", ""),
            ]),
            Some(LaunchSuggestion {
                command: "pnpm run tauri:dev".into(),
                reason: "pnpm-lock.yaml + package.json script 'tauri:dev'".into(),
            })
        );
        assert_eq!(
            suggestion(&[
                (
                    "package.json",
                    r#"{"scripts":{"tauri":"tauri"},"dependencies":{}}"#
                ),
                ("pnpm-lock.yaml", ""),
            ]),
            Some(LaunchSuggestion {
                command: "pnpm tauri dev".into(),
                reason: "pnpm-lock.yaml + package.json script 'tauri'".into(),
            })
        );
        assert_eq!(
            suggestion(&[
                ("package.json", r#"{"scripts":{"dev":"vite"}}"#),
                ("package-lock.json", "")
            ])
            .unwrap()
            .command,
            "npm run dev"
        );
        assert_eq!(
            suggestion(&[
                ("package.json", r#"{"scripts":{"start":"vite"}}"#),
                ("yarn.lock", "")
            ])
            .unwrap()
            .command,
            "yarn run start"
        );
        assert_eq!(
            suggestion(&[
                ("package.json", r#"{"scripts":{"serve":"vite"}}"#),
                ("bun.lockb", "")
            ])
            .unwrap()
            .command,
            "bun run serve"
        );
    }

    #[test]
    fn package_manager_field_overrides_lockfile_and_tauri_dependency_is_detected() {
        assert_eq!(
            suggestion(&[
                (
                    "package.json",
                    r#"{"packageManager":"yarn@4.1.0","scripts":{"dev":"vite"}}"#
                ),
                ("pnpm-lock.yaml", ""),
            ])
            .unwrap()
            .command,
            "yarn run dev"
        );
        assert_eq!(
            suggestion(&[(
                "package.json",
                r#"{"devDependencies":{"@tauri-apps/cli":"2.0.0"}}"#,
            )])
            .unwrap()
            .command,
            "npm tauri dev"
        );
    }

    #[test]
    fn detects_cargo_make_compose_and_no_suggestion() {
        assert_eq!(
            suggestion(&[("Cargo.toml", "[package]")]).unwrap().command,
            "cargo run"
        );
        assert_eq!(
            suggestion(&[("Makefile", ".PHONY: dev\ndev:\n\tvite\nrun:\n\tnode .\n")])
                .unwrap()
                .command,
            "make dev"
        );
        assert_eq!(
            suggestion(&[("compose.yaml", "services:")])
                .unwrap()
                .command,
            "docker compose up"
        );
        assert_eq!(suggestion(&[("README.md", "nothing to launch")]), None);
    }

    #[test]
    fn builds_argv_for_each_supported_terminal_and_quotes_shell_script() {
        let cwd = Path::new("/repo with spaces");
        let script = "echo \"hello world\"; exec '/bin/my'\\''shell'";
        let shell = "/bin/my'shell";
        let cases = [
            (
                "ghostty",
                vec![
                    "--working-directory=/repo with spaces",
                    "-e",
                    shell,
                    "-lc",
                    script,
                ],
            ),
            ("cosmic-term", vec!["--", shell, "-lc", script]),
            ("x-terminal-emulator", vec!["-e", shell, "-lc", script]),
            (
                "gnome-terminal",
                vec![
                    "--working-directory=/repo with spaces",
                    "--",
                    shell,
                    "-lc",
                    script,
                ],
            ),
            (
                "konsole",
                vec!["--workdir", "/repo with spaces", "-e", shell, "-lc", script],
            ),
            (
                "kitty",
                vec!["--directory", "/repo with spaces", shell, "-lc", script],
            ),
            (
                "alacritty",
                vec![
                    "--working-directory",
                    "/repo with spaces",
                    "-e",
                    shell,
                    "-lc",
                    script,
                ],
            ),
            ("xterm", vec!["-e", shell, "-lc", script]),
        ];
        for (terminal, expected) in cases {
            assert_eq!(
                terminal_argv(terminal, shell, "echo \"hello world\"", cwd),
                expected.into_iter().map(OsString::from).collect::<Vec<_>>(),
                "{terminal}"
            );
        }
        assert_eq!(
            terminal_here_argv("ghostty", cwd),
            vec![OsString::from("--working-directory=/repo with spaces")]
        );
        assert_eq!(
            terminal_here_argv("/usr/bin/ghostty", cwd),
            terminal_here_argv("ghostty", cwd)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn terminal_preference_and_fallback_order_are_respected() {
        let directory = tempdir().unwrap();
        for name in ["cosmic-term", "gnome-terminal", "xterm"] {
            let executable = directory.path().join(name);
            fs::write(&executable, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = directory.path().as_os_str();
        assert_eq!(
            select_terminal(None, Some(path)).unwrap().name,
            "cosmic-term"
        );
        fs::remove_file(directory.path().join("cosmic-term")).unwrap();
        assert_eq!(
            select_terminal(None, Some(path)).unwrap().name,
            "gnome-terminal"
        );
        assert_eq!(
            select_terminal(Some("xterm"), Some(path)).unwrap().name,
            "xterm"
        );
        assert_eq!(
            select_terminal(Some("not-installed"), Some(path))
                .unwrap()
                .name,
            "gnome-terminal"
        );
        let empty = tempdir().unwrap();
        assert_eq!(
            select_terminal(None, Some(empty.path().as_os_str()))
                .unwrap_err()
                .message,
            NO_TERMINAL
        );
    }

    #[cfg(unix)]
    #[test]
    fn detection_does_not_follow_root_metadata_symlinks() {
        let directory = tempdir().unwrap();
        let external = tempdir().unwrap();
        fs::write(
            external.path().join("package.json"),
            r#"{"scripts":{"dev":"vite"}}"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            external.path().join("package.json"),
            directory.path().join("package.json"),
        )
        .unwrap();
        assert_eq!(detect_at(directory.path()).unwrap(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn launch_uses_terminal_argv_cwd_and_reaps_the_child() {
        let directory = tempdir().unwrap();
        let bin = directory.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let terminal = bin.join("xterm");
        let capture = directory.path().join("captured.txt");
        fs::write(
            &terminal,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$PWD\" > {}\nfor arg do printf '%s\\n' \"$arg\" >> {}; done\nsleep 0.1\n",
                shell_quote(&capture.to_string_lossy()),
                shell_quote(&capture.to_string_lossy()),
            ),
        )
        .unwrap();
        fs::set_permissions(&terminal, fs::Permissions::from_mode(0o755)).unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let (name, pid) = launch_repo(
            &repo,
            "echo 'hello world'",
            Some("xterm"),
            Some(bin.as_os_str()),
            "/bin/bash",
        )
        .unwrap();
        assert_eq!(name, "xterm");
        let deadline = Instant::now() + Duration::from_secs(3);
        while !fs::read_to_string(&capture).is_ok_and(|contents| contents.lines().count() >= 5)
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        let output = fs::read_to_string(&capture).unwrap();
        let arguments: Vec<_> = output.lines().collect();
        assert_eq!(arguments[0], repo.to_string_lossy());
        assert_eq!(arguments[1], "-e");
        assert_eq!(arguments[2], "/bin/bash");
        assert_eq!(arguments[3], "-lc");
        assert_eq!(arguments[4], "echo 'hello world'; exec '/bin/bash'");

        let process = PathBuf::from(format!("/proc/{pid}"));
        while process.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!process.exists(), "terminal child was not reaped");
    }

    /// Spawns a script the test just wrote. Tests run in parallel, and another
    /// thread's fork can briefly inherit the script's write descriptor, making
    /// exec fail with ETXTBSY ("Text file busy"); retry for a moment.
    #[cfg(target_os = "linux")]
    fn spawn_fresh_script(path: &Path) -> Child {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match Command::new(path).spawn() {
                Ok(child) => return child,
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("could not spawn {}: {error}", path.display()),
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn external_launch_exit_events_report_status_and_reap_children() {
        for (command_name, script, success, code) in [
            ("fakeok", "#!/bin/sh\nexit 0\n", true, Some(0)),
            ("fakeerr", "#!/bin/sh\nexit 3\n", false, Some(3)),
        ] {
            let directory = tempdir().unwrap();
            let launcher = directory.path().join(command_name);
            fs::write(&launcher, script).unwrap();
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
            let child = spawn_fresh_script(&launcher);
            let launch_id = next_launch_id();
            let expected_id = launch_id.clone();
            let (sender, receiver) = std::sync::mpsc::channel();
            reap_external_child_with_window(
                child,
                launch_id,
                Arc::new(move |event| sender.send(event).unwrap()),
                Duration::from_secs(2),
            );

            let event = receiver.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(event.launch_id, expected_id);
            assert_eq!(event.success, success);
            assert_eq!(event.code, code);
            assert_no_child_processes_named(command_name);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn external_launch_exit_after_report_window_is_suppressed_and_reaped() {
        let directory = tempdir().unwrap();
        let launcher = directory.path().join("fakeslow");
        fs::write(&launcher, "#!/bin/sh\nsleep 0.1\nexit 0\n").unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
        let child = spawn_fresh_script(&launcher);
        let (sender, receiver) = std::sync::mpsc::channel();
        reap_external_child_with_window(
            child,
            next_launch_id(),
            Arc::new(move |event| sender.send(event).unwrap()),
            Duration::from_millis(10),
        );

        assert!(receiver.recv_timeout(Duration::from_millis(300)).is_err());
        assert_no_child_processes_named("fakeslow");
    }

    #[cfg(target_os = "linux")]
    fn assert_no_child_processes_named(name: &str) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let children = own_child_processes_named(name);
            if children.is_empty() {
                return;
            }
            if Instant::now() >= deadline {
                panic!("unreaped test children named {name}: {children:?}");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(target_os = "linux")]
    fn own_child_processes_named(name: &str) -> Vec<(u32, String)> {
        let mut children = Vec::new();
        for task in fs::read_dir("/proc/self/task").unwrap().flatten() {
            let children_file = task.path().join("children");
            let Ok(contents) = fs::read_to_string(children_file) else {
                continue;
            };
            for pid in contents
                .split_ascii_whitespace()
                .filter_map(|pid| pid.parse::<u32>().ok())
            {
                let process = PathBuf::from(format!("/proc/{pid}"));
                let Ok(command_name) = fs::read_to_string(process.join("comm")) else {
                    continue;
                };
                if command_name.trim() != name {
                    continue;
                }
                let state = fs::read_to_string(process.join("stat"))
                    .ok()
                    .and_then(|stat| stat.rsplit_once(") ").map(|(_, rest)| rest.chars().next()))
                    .flatten()
                    .unwrap_or('?');
                children.push((pid, state.to_string()));
            }
        }
        children
    }
}
