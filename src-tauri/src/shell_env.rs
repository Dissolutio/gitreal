use std::{
    collections::HashMap,
    env,
    ffi::{OsStr, OsString},
    io::Read,
    os::unix::ffi::OsStringExt,
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc,
    sync::{Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
const SPAWN_WAIT: Duration = Duration::from_secs(2);
const SHELL_START_ERROR: &str = "could not start shell";
const START_MARKER: &[u8] = b"\0__GITREAL_ENV_START__\0";
const END_MARKER: &[u8] = b"\0__GITREAL_ENV_END__\0";
const PRINT_ENVIRONMENT: &str =
    "printf '\\0__GITREAL_ENV_START__\\0'; env -0; printf '\\0__GITREAL_ENV_END__\\0'";

pub(crate) type Environment = HashMap<OsString, OsString>;

#[derive(Clone)]
pub(crate) struct UserEnvironment(Environment);

impl UserEnvironment {
    pub(crate) fn from_map(environment: Environment) -> Self {
        Self(environment)
    }

    pub(crate) fn path(&self) -> Option<&OsStr> {
        self.0.get(OsStr::new("PATH")).map(OsString::as_os_str)
    }

    pub(crate) fn shell(&self) -> Option<&OsStr> {
        self.0
            .get(OsStr::new("SHELL"))
            .filter(|shell| !shell.is_empty())
            .map(OsString::as_os_str)
    }
}

struct ResolutionState {
    environment: Option<UserEnvironment>,
    resolving: bool,
}

struct ShellEnvironment {
    fallback: UserEnvironment,
    shell: OsString,
    appimage_context: Environment,
    state: Mutex<ResolutionState>,
    changed: Condvar,
}

static SHELL_ENVIRONMENT: OnceLock<ShellEnvironment> = OnceLock::new();

fn process_environment() -> Environment {
    env::vars_os().collect()
}

fn shell_environment() -> &'static ShellEnvironment {
    SHELL_ENVIRONMENT.get_or_init(|| {
        let mut fallback = process_environment();
        let appimage_context = fallback
            .get(OsStr::new("APPDIR"))
            .cloned()
            .map(|app_dir| [(OsString::from("APPDIR"), app_dir)].into_iter().collect())
            .unwrap_or_default();
        sanitize_appimage_environment(&mut fallback, &appimage_context);
        let shell = fallback
            .get(OsStr::new("SHELL"))
            .filter(|shell| !shell.is_empty())
            .cloned()
            .unwrap_or_else(|| OsString::from("/bin/bash"));
        ShellEnvironment {
            fallback: UserEnvironment(fallback),
            shell,
            appimage_context,
            state: Mutex::new(ResolutionState {
                environment: None,
                resolving: false,
            }),
            changed: Condvar::new(),
        }
    })
}

pub fn initialize() {
    start_resolution(false);
}

pub fn reload() {
    start_resolution(true);
}

fn start_resolution(reload: bool) {
    let manager = shell_environment();
    let Ok(mut state) = manager.state.lock() else {
        eprintln!("Gitreal could not access its shell environment cache");
        return;
    };
    if state.resolving {
        return;
    }
    if reload {
        state.environment = None;
    } else if state.environment.is_some() {
        return;
    }
    state.resolving = true;
    drop(state);

    let shell = manager.shell.clone();
    let fallback = manager.fallback.clone();
    let appimage_context = manager.appimage_context.clone();
    let thread = thread::Builder::new()
        .name("shell-environment".into())
        .spawn(move || {
            let result = resolve_environment_with_context(
                &shell,
                &fallback.0,
                &appimage_context,
                RESOLVE_TIMEOUT,
            )
            .map(UserEnvironment::from_map);
            let manager = shell_environment();
            if let Ok(mut state) = manager.state.lock() {
                state.resolving = false;
                state.environment = result.ok();
                if state.environment.is_none() {
                    eprintln!(
                        "Gitreal could not resolve the user's shell environment; using its current environment"
                    );
                }
                manager.changed.notify_all();
            } else {
                eprintln!("Gitreal could not update its shell environment cache");
            }
        });
    if thread.is_err() {
        if let Ok(mut state) = manager.state.lock() {
            state.resolving = false;
            state.environment = None;
            manager.changed.notify_all();
        }
        eprintln!(
            "Gitreal could not start shell environment resolution; using its current environment"
        );
    }
}

fn current_environment() -> UserEnvironment {
    let manager = shell_environment();
    let Ok(mut state) = manager.state.lock() else {
        return manager.fallback.clone();
    };
    if let Some(environment) = &state.environment {
        return environment.clone();
    }
    let deadline = Instant::now() + SPAWN_WAIT;
    while state.resolving {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let Ok((updated, timeout)) = manager.changed.wait_timeout(state, remaining) else {
            return manager.fallback.clone();
        };
        state = updated;
        if let Some(environment) = &state.environment {
            return environment.clone();
        }
        if timeout.timed_out() {
            break;
        }
    }
    manager.fallback.clone()
}

pub fn apply_user_env(command: &mut Command) {
    apply_user_env_from(command, &resolved_environment());
}

pub(crate) fn apply_user_env_from(command: &mut Command, environment: &UserEnvironment) {
    command.env_clear().envs(environment.0.iter());
}

pub(crate) fn resolved_environment() -> UserEnvironment {
    current_environment()
}

pub(crate) fn user_path() -> Option<OsString> {
    resolved_environment().path().map(OsStr::to_os_string)
}

pub(crate) fn apply_git_overrides(command: &mut Command, set_editor: bool) {
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ASKPASS");
    if set_editor {
        command.env("GIT_EDITOR", "true");
    }
}

/// Test entry point for shells that were just written to disk. Tests run in
/// parallel, so another thread's fork can briefly inherit the script's write
/// descriptor, making exec fail with ETXTBSY ("Text file busy"); retry a failed
/// start for a moment. Every other result is returned as is.
#[cfg(test)]
pub(crate) fn resolve_environment(
    shell: &OsStr,
    base: &Environment,
    timeout: Duration,
) -> Result<Environment, String> {
    for _ in 0..5 {
        match resolve_environment_with_context(shell, base, base, timeout) {
            Err(error) if error == SHELL_START_ERROR => thread::sleep(Duration::from_millis(20)),
            result => return result,
        }
    }
    resolve_environment_with_context(shell, base, base, timeout)
}

fn resolve_environment_with_context(
    shell: &OsStr,
    base: &Environment,
    appimage_context: &Environment,
    timeout: Duration,
) -> Result<Environment, String> {
    let mut command = Command::new(shell);
    command
        .args(["-l", "-i", "-c", PRINT_ENVIRONMENT])
        .env_clear()
        .envs(base.iter())
        .env("SHELL", shell)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = command.spawn().map_err(|_| SHELL_START_ERROR)?;
    let Some(stdout) = child.stdout.take() else {
        terminate_shell(&mut child);
        return Err("could not capture shell output".into());
    };
    let (reader_sender, reader_receiver) = mpsc::sync_channel(1);
    let reader = match thread::Builder::new()
        .name("shell-environment-output".into())
        .spawn(move || {
            let mut output = Vec::new();
            let result = stdout
                .take(1024 * 1024)
                .read_to_end(&mut output)
                .map(|_| output);
            let _ = reader_sender.send(result);
        }) {
        Ok(reader) => reader,
        Err(_) => {
            terminate_shell(&mut child);
            return Err("could not start shell output reader".into());
        }
    };

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    terminate_shell(&mut child);
                    let _ = reader.join();
                    return Err("shell exited unsuccessfully".into());
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                let output = match reader_receiver.recv_timeout(remaining) {
                    Ok(Ok(output)) => output,
                    _ => {
                        terminate_shell(&mut child);
                        let _ = reader.join();
                        return Err("shell output did not close before timeout".into());
                    }
                };
                let _ = reader.join();
                let mut environment =
                    parse_environment_output(&output).ok_or("shell output was malformed")?;
                sanitize_appimage_environment(&mut environment, appimage_context);
                return Ok(environment);
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                terminate_shell(&mut child);
                let _ = reader.join();
                return Err("shell resolution timed out".into());
            }
            Err(_) => {
                terminate_shell(&mut child);
                let _ = reader.join();
                return Err("could not wait for shell".into());
            }
        }
    }
}

fn terminate_shell(child: &mut Child) {
    let process_group = -(child.id() as i32);
    unsafe {
        libc::kill(process_group, libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn parse_environment_output(output: &[u8]) -> Option<Environment> {
    let start = output
        .windows(START_MARKER.len())
        .position(|window| window == START_MARKER)?
        + START_MARKER.len();
    let end = output[start..]
        .windows(END_MARKER.len())
        .position(|window| window == END_MARKER)?
        + start;
    let mut environment = Environment::new();
    for entry in output[start..end].split(|byte| *byte == 0) {
        let Some(separator) = entry.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        if separator == 0 {
            continue;
        }
        environment.insert(
            OsString::from_vec(entry[..separator].to_vec()),
            OsString::from_vec(entry[separator + 1..].to_vec()),
        );
    }
    Some(environment)
}

fn sanitize_appimage_environment(environment: &mut Environment, base: &Environment) {
    for key in ["APPIMAGE", "APPDIR", "OWD", "ARGV0"] {
        environment.remove(OsStr::new(key));
    }
    let Some(app_dir) = base.get(OsStr::new("APPDIR")).map(std::path::PathBuf::from) else {
        return;
    };

    for key in ["LD_LIBRARY_PATH", "GTK_PATH", "GIO_EXTRA_MODULES"] {
        let Some(value) = environment.get(OsStr::new(key)).cloned() else {
            continue;
        };
        let paths = env::split_paths(&value)
            .filter(|path| !path.starts_with(&app_dir))
            .collect::<Vec<_>>();
        match env::join_paths(paths) {
            Ok(value) if !value.is_empty() => {
                environment.insert(OsString::from(key), value);
            }
            _ => {
                environment.remove(OsStr::new(key));
            }
        }
    }

    environment.retain(|key, value| {
        let Some(name) = key.to_str() else {
            return true;
        };
        if !(name.starts_with("GDK_PIXBUF_")
            || name.starts_with("GIO_")
            || name.starts_with("GTK_"))
        {
            return true;
        }
        !std::path::Path::new(value).starts_with(&app_dir)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, process::Stdio};
    use tempfile::tempdir;

    fn environment(entries: &[(&str, &str)]) -> Environment {
        entries
            .iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value)))
            .collect()
    }

    fn shell_script(contents: &str) -> (tempfile::TempDir, OsString) {
        let directory = tempdir().unwrap();
        let path = directory.path().join("shell");
        fs::write(&path, contents).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        (directory, path.into_os_string())
    }

    #[test]
    fn parses_marker_delimited_environment_ignoring_startup_noise() {
        let output = b"motd\n\0__GITREAL_ENV_START__\0PATH=/fake/bin\0FOO=bar=baz\0__GITREAL_ENV_END__\0prompt";
        let parsed = parse_environment_output(output).unwrap();
        assert_eq!(parsed.get(OsStr::new("PATH")).unwrap(), "/fake/bin");
        assert_eq!(parsed.get(OsStr::new("FOO")).unwrap(), "bar=baz");
        assert!(parse_environment_output(b"no markers").is_none());
    }

    #[test]
    fn shell_environment_reaches_child_without_process_environment_mutation() {
        let (directory, shell) = shell_script(
            "#!/bin/bash\nprintf 'startup noise\\n'\nexport PATH=\"${0%/*}/fake-bin:$PATH\" FOO=bar\nexec /bin/bash --noprofile --norc -c \"$4\"\n",
        );
        let fake_bin = directory.path().join("fake-bin");
        fs::create_dir(&fake_bin).unwrap();
        let base = environment(&[("PATH", "/usr/bin:/bin"), ("SHELL", "/bin/bash")]);
        let resolved = resolve_environment(&shell, &base, Duration::from_secs(2)).unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("printf '%s\\n%s' \"$PATH\" \"$FOO\"")
            .stdout(Stdio::piped());
        apply_user_env_from(&mut command, &UserEnvironment(resolved));
        let output = command.output().unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        let mut lines = output.lines();
        let expected_path = format!("{}:/usr/bin:/bin", fake_bin.display());
        assert_eq!(lines.next(), Some(expected_path.as_str()));
        assert_eq!(lines.next(), Some("bar"));
    }

    #[test]
    fn timeout_kills_shell_process_group_and_uses_fallback_environment() {
        let (directory, shell) =
            shell_script("#!/bin/sh\nsleep 30 &\necho $! > \"$PID_FILE\"\nwait\n");
        let pid_file = directory.path().join("child-pid");
        let mut base = environment(&[("PATH", "/usr/bin:/bin")]);
        base.insert(
            OsString::from("PID_FILE"),
            pid_file.as_os_str().to_os_string(),
        );
        let started = Instant::now();
        let result = resolve_environment(&shell, &base, Duration::from_millis(100));
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        let pid: u32 = fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while std::path::Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        assert_eq!(base.get(OsStr::new("PATH")).unwrap(), "/usr/bin:/bin");
        let fallback = UserEnvironment::from_map(base.clone());
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg("printf '%s' \"$PATH\"");
        apply_user_env_from(&mut command, &fallback);
        let output = command.output().unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "/usr/bin:/bin");
    }

    #[test]
    fn git_overrides_win_and_appimage_paths_are_removed() {
        let base = environment(&[("APPDIR", "/tmp/.mount_gitreal")]);
        let mut child_environment = environment(&[
            ("APPIMAGE", "/tmp/Gitreal.AppImage"),
            ("APPDIR", "/tmp/.mount_gitreal"),
            ("OWD", "/tmp"),
            ("ARGV0", "gitreal"),
            ("LD_LIBRARY_PATH", "/tmp/.mount_gitreal/usr/lib:/usr/lib"),
            (
                "GDK_PIXBUF_MODULE_FILE",
                "/tmp/.mount_gitreal/modules.cache",
            ),
            (
                "GIO_EXTRA_MODULES",
                "/tmp/.mount_gitreal/usr/lib/gio/modules:/usr/lib/gio",
            ),
            ("GTK_THEME", "Adwaita"),
            ("GIT_TERMINAL_PROMPT", "1"),
            ("GIT_EDITOR", "false"),
            ("GIT_ASKPASS", "/tmp/askpass"),
        ]);
        sanitize_appimage_environment(&mut child_environment, &base);
        assert!(!child_environment.contains_key(OsStr::new("APPIMAGE")));
        assert!(!child_environment.contains_key(OsStr::new("APPDIR")));
        assert!(!child_environment.contains_key(OsStr::new("OWD")));
        assert!(!child_environment.contains_key(OsStr::new("ARGV0")));
        assert_eq!(
            child_environment
                .get(OsStr::new("LD_LIBRARY_PATH"))
                .unwrap(),
            "/usr/lib"
        );
        assert!(!child_environment.contains_key(OsStr::new("GDK_PIXBUF_MODULE_FILE")));
        assert_eq!(
            child_environment
                .get(OsStr::new("GIO_EXTRA_MODULES"))
                .unwrap(),
            "/usr/lib/gio"
        );
        assert_eq!(
            child_environment.get(OsStr::new("GTK_THEME")).unwrap(),
            "Adwaita"
        );

        let mut command = Command::new("/bin/true");
        apply_user_env_from(&mut command, &UserEnvironment(child_environment));
        apply_git_overrides(&mut command, true);
        assert_eq!(
            command
                .get_envs()
                .find(|(key, _)| *key == OsStr::new("GIT_TERMINAL_PROMPT"))
                .and_then(|(_, value)| value),
            Some(OsStr::new("0"))
        );
        assert_eq!(
            command
                .get_envs()
                .find(|(key, _)| *key == OsStr::new("GIT_EDITOR"))
                .and_then(|(_, value)| value),
            Some(OsStr::new("true"))
        );
        assert!(
            command
                .get_envs()
                .all(|(key, _)| key != OsStr::new("GIT_ASKPASS"))
        );
    }
}
