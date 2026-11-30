use crate::model::{BackendError, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use std::{
    collections::HashMap,
    io::{Read, Write},
    path::PathBuf,
    process::{Child as ProcessChild, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::ipc::Channel;
use url::Url;

const INITIAL_COLS: u16 = 80;
const INITIAL_ROWS: u16 = 24;
const MAX_COLS: u16 = 500;
const MAX_ROWS: u16 = 200;
const OUTPUT_BATCH_BYTES: usize = 64 * 1024;
const OUTPUT_FLUSH_INTERVAL: Duration = Duration::from_millis(16);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
static NEXT_TERMINAL_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Serialize)]
pub struct TerminalOutput {
    pub data: Vec<u8>,
    pub exit_status: Option<i32>,
    pub error: Option<String>,
}

type OutputCallback = Arc<dyn Fn(TerminalOutput) + Send + Sync>;

#[derive(Default)]
struct TerminalOpenOptions {
    launch: bool,
    #[cfg(test)]
    deterministic_shell: bool,
}

impl TerminalOpenOptions {
    fn launch() -> Self {
        #[cfg(test)]
        {
            Self {
                launch: true,
                deterministic_shell: false,
            }
        }
        #[cfg(not(test))]
        {
            Self { launch: true }
        }
    }

    #[cfg(test)]
    fn deterministic_shell() -> Self {
        Self {
            launch: false,
            deterministic_shell: true,
        }
    }
}

struct TerminalSession {
    id: String,
    repo_id: String,
    process_group: Option<libc::pid_t>,
    writer: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    running: AtomicBool,
    launch: bool,
}

#[derive(Default)]
pub struct TerminalManager {
    sessions: Mutex<HashMap<String, Arc<TerminalSession>>>,
}

impl TerminalManager {
    pub fn open(
        &self,
        repo_id: String,
        cwd: PathBuf,
        on_output: Channel<TerminalOutput>,
    ) -> Result<String> {
        self.open_with_callback(
            repo_id,
            cwd,
            None,
            TerminalOpenOptions::default(),
            Arc::new(move |output| {
                if let Err(error) = on_output.send(output) {
                    eprintln!("Gitreal could not send terminal output: {error}");
                }
            }),
        )
    }

    pub fn launch(
        &self,
        repo_id: String,
        cwd: PathBuf,
        command: String,
        on_output: Channel<TerminalOutput>,
    ) -> Result<String> {
        let mut sessions = self.lock_sessions()?;
        if let Some(session) = sessions.values().find(|session| {
            session.repo_id == repo_id && session.launch && session.running.load(Ordering::Acquire)
        }) {
            return Ok(session.id.clone());
        }
        let id = self.open_with_callback_locked(
            &mut sessions,
            repo_id,
            cwd,
            Some(command),
            TerminalOpenOptions::launch(),
            Arc::new(move |output| {
                if let Err(error) = on_output.send(output) {
                    eprintln!("Gitreal could not send terminal output: {error}");
                }
            }),
        )?;
        Ok(id)
    }

    pub fn restart_launch(
        &self,
        terminal_id: &str,
        repo_id: String,
        cwd: PathBuf,
        command: String,
        on_output: Channel<TerminalOutput>,
    ) -> Result<String> {
        let session = self.session(terminal_id)?;
        if session.repo_id != repo_id || !session.launch {
            return Err(BackendError::new(
                "invalid_terminal_restart",
                "Only this repository's launch terminal can be restarted",
            ));
        }
        session.write(&[3])?;
        thread::sleep(Duration::from_millis(50));
        session.write(b"exit\n")?;
        terminate_after_interrupt(&session)?;
        let callback = Arc::new(move |output| {
            if let Err(error) = on_output.send(output) {
                eprintln!("Gitreal could not send terminal output: {error}");
            }
        });
        let mut sessions = self.lock_sessions()?;
        sessions.remove(terminal_id);
        self.open_with_callback_locked(
            &mut sessions,
            repo_id,
            cwd,
            Some(command),
            TerminalOpenOptions::launch(),
            callback,
        )
    }

    fn open_with_callback(
        &self,
        repo_id: String,
        cwd: PathBuf,
        command: Option<String>,
        options: TerminalOpenOptions,
        on_output: OutputCallback,
    ) -> Result<String> {
        let mut sessions = self.lock_sessions()?;
        self.open_with_callback_locked(&mut sessions, repo_id, cwd, command, options, on_output)
    }

    fn open_with_callback_locked(
        &self,
        sessions: &mut HashMap<String, Arc<TerminalSession>>,
        repo_id: String,
        cwd: PathBuf,
        command: Option<String>,
        options: TerminalOpenOptions,
        on_output: OutputCallback,
    ) -> Result<String> {
        #[cfg(test)]
        let deterministic_shell = options.deterministic_shell;
        #[cfg(not(test))]
        let deterministic_shell = false;
        #[cfg(not(test))]
        let _ = options;
        let (shell, shell_args) = if deterministic_shell {
            if PathBuf::from("/bin/bash").is_file() {
                ("/bin/bash".to_owned(), &["--noprofile", "--norc"][..])
            } else {
                ("/bin/sh".to_owned(), &[][..])
            }
        } else {
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|shell| !shell.trim().is_empty())
                .unwrap_or_else(|| "/bin/bash".into());
            (shell, &["-l"][..])
        };
        let mut builder = CommandBuilder::new(shell.clone());
        builder.args(shell_args);
        if deterministic_shell {
            builder.env("SHELL", shell);
            builder.env("ENV", "");
        }
        builder.cwd(cwd);
        builder.env("TERM", "xterm-256color");
        builder.env("COLORTERM", "truecolor");

        let pair = native_pty_system()
            .openpty(PtySize {
                rows: INITIAL_ROWS,
                cols: INITIAL_COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| BackendError::new("terminal_error", error))?;
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| BackendError::new("terminal_error", error))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|error| BackendError::new("terminal_error", error))?;
        let child = pair
            .slave
            .spawn_command(builder)
            .map_err(|error| BackendError::new("terminal_error", error))?;
        let process_group = pair
            .master
            .process_group_leader()
            .or_else(|| child.process_id().map(|pid| pid as libc::pid_t));
        let id = format!(
            "terminal-{}",
            NEXT_TERMINAL_ID.fetch_add(1, Ordering::Relaxed)
        );
        let session = Arc::new(TerminalSession {
            id: id.clone(),
            repo_id,
            process_group,
            writer: Mutex::new(writer),
            master: Mutex::new(pair.master),
            child: Mutex::new(child),
            running: AtomicBool::new(true),
            launch: options.launch,
        });
        sessions.insert(id.clone(), Arc::clone(&session));
        let (output_sender, output_receiver) = mpsc::sync_channel(64);

        let output_session = Arc::clone(&session);
        if let Err(error) = thread::Builder::new()
            .name(format!("terminal-output-{}", id))
            .spawn(move || {
                forward_output(output_session, output_receiver, on_output);
            })
        {
            sessions.remove(&id);
            log_cleanup_failure(terminate_session(&session));
            return Err(BackendError::new("terminal_error", error));
        }

        if let Err(error) = thread::Builder::new()
            .name(format!("terminal-reader-{}", id))
            .spawn(move || read_pty(reader, output_sender))
        {
            sessions.remove(&id);
            log_cleanup_failure(terminate_session(&session));
            return Err(BackendError::new("terminal_error", error));
        }

        if let Some(command) = command {
            let input = launch_command_input(&command);
            if let Err(error) = session.write(&input) {
                sessions.remove(&id);
                log_cleanup_failure(terminate_session(&session));
                return Err(error);
            }
        }
        Ok(id)
    }

    pub fn write(&self, terminal_id: &str, data: &[u8]) -> Result<()> {
        if data.len() > OUTPUT_BATCH_BYTES {
            return Err(BackendError::new(
                "terminal_input_too_large",
                "Terminal input must be 64 KB or smaller",
            ));
        }
        self.session(terminal_id)?.write(data)
    }

    pub fn resize(&self, terminal_id: &str, cols: u16, rows: u16) -> Result<()> {
        if cols == 0 || rows == 0 || cols > MAX_COLS || rows > MAX_ROWS {
            return Err(BackendError::new(
                "invalid_terminal_size",
                "Terminal dimensions are outside the supported range",
            ));
        }
        let session = self.session(terminal_id)?;
        session
            .master
            .lock()
            .map_err(|_| BackendError::new("terminal_error", "Terminal state unavailable"))?
            .resize(PtySize {
                cols,
                rows,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| BackendError::new("terminal_error", error))
    }

    pub fn close(&self, terminal_id: &str) -> Result<()> {
        let session = self
            .lock_sessions()?
            .remove(terminal_id)
            .ok_or_else(unknown_terminal)?;
        terminate_session(&session)
    }

    pub fn close_repo(&self, repo_id: &str) -> Result<()> {
        let sessions = {
            let mut active = self.lock_sessions()?;
            let ids: Vec<_> = active
                .iter()
                .filter(|(_, session)| session.repo_id == repo_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| active.remove(&id))
                .collect::<Vec<_>>()
        };
        let mut first_error = None;
        for session in sessions {
            if let Err(error) = terminate_session(&session)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub fn close_all(&self) -> Result<()> {
        let sessions = {
            let mut active = self.lock_sessions()?;
            active
                .drain()
                .map(|(_, session)| session)
                .collect::<Vec<_>>()
        };
        let mut first_error = None;
        for session in sessions {
            if let Err(error) = terminate_session(&session)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn session(&self, terminal_id: &str) -> Result<Arc<TerminalSession>> {
        self.lock_sessions()?
            .get(terminal_id)
            .cloned()
            .ok_or_else(unknown_terminal)
    }

    fn lock_sessions(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<String, Arc<TerminalSession>>>> {
        self.sessions
            .lock()
            .map_err(|_| BackendError::new("terminal_error", "Terminal state unavailable"))
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        if let Err(error) = self.close_all() {
            eprintln!("Gitreal could not close terminals: {}", error.message);
        }
    }
}

impl TerminalSession {
    fn write(&self, data: &[u8]) -> Result<()> {
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| BackendError::new("terminal_error", "Terminal input unavailable"))?;
        writer
            .write_all(data)
            .and_then(|()| writer.flush())
            .map_err(|error| BackendError::new("terminal_error", error))
    }
}

fn read_pty(mut reader: Box<dyn Read + Send>, sender: mpsc::SyncSender<Option<Vec<u8>>>) {
    let mut buffer = vec![0_u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => {
                let _ = sender.send(None);
                break;
            }
            Ok(size) => {
                if sender.send(Some(buffer[..size].to_vec())).is_err() {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                let _ = sender.send(Some(
                    format!("\r\nTerminal read error: {error}\r\n").into_bytes(),
                ));
                let _ = sender.send(None);
                break;
            }
        }
    }
}

fn forward_output(
    session: Arc<TerminalSession>,
    receiver: mpsc::Receiver<Option<Vec<u8>>>,
    on_output: OutputCallback,
) {
    let mut batch = Vec::with_capacity(OUTPUT_BATCH_BYTES);
    loop {
        match receiver.recv_timeout(OUTPUT_FLUSH_INTERVAL) {
            Ok(Some(data)) => {
                batch.extend_from_slice(&data);
                if batch.len() >= OUTPUT_BATCH_BYTES {
                    send_output(&on_output, std::mem::take(&mut batch), None, None);
                    batch.reserve(OUTPUT_BATCH_BYTES);
                }
            }
            Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                if !batch.is_empty() {
                    send_output(&on_output, std::mem::take(&mut batch), None, None);
                }
                session.running.store(false, Ordering::Release);
                match session.child.lock() {
                    Ok(mut child) => match child.wait() {
                        Ok(status) => send_output(
                            &on_output,
                            Vec::new(),
                            Some(status.exit_code() as i32),
                            None,
                        ),
                        Err(error) => send_output(
                            &on_output,
                            Vec::new(),
                            None,
                            Some(format!("Could not reap terminal shell: {error}")),
                        ),
                    },
                    Err(_) => send_output(
                        &on_output,
                        Vec::new(),
                        None,
                        Some("Terminal process state is unavailable".into()),
                    ),
                }
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) if !batch.is_empty() => {
                send_output(&on_output, std::mem::take(&mut batch), None, None);
                batch.reserve(OUTPUT_BATCH_BYTES);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn send_output(
    callback: &OutputCallback,
    data: Vec<u8>,
    exit_status: Option<i32>,
    error: Option<String>,
) {
    callback(TerminalOutput {
        data,
        exit_status,
        error,
    });
}

fn terminate_session(session: &TerminalSession) -> Result<()> {
    let mut first_error = signal_session(session, libc::SIGTERM).err();
    let mut child = session
        .child
        .lock()
        .map_err(|_| BackendError::new("terminal_error", "Terminal process unavailable"))?;
    let deadline = Instant::now() + CLOSE_TIMEOUT;
    let mut leader_exited = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                leader_exited = true;
            }
            Ok(None) => {}
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
                break;
            }
        }
        if session_process_groups(session).is_empty() {
            session.running.store(false, Ordering::Release);
            return first_error.map_or(Ok(()), |error| {
                Err(BackendError::new("terminal_error", error))
            });
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    if let Err(error) = signal_session(session, libc::SIGKILL)
        && first_error.is_none()
    {
        first_error = Some(error);
    }
    if !leader_exited
        && let Err(error) = child.kill()
        && first_error.is_none()
    {
        first_error = Some(error);
    }
    if let Err(error) = child.wait()
        && first_error.is_none()
    {
        first_error = Some(error);
    }
    let reap_deadline = Instant::now() + CLOSE_TIMEOUT;
    while !session_process_groups(session).is_empty() && Instant::now() < reap_deadline {
        if let Err(error) = signal_session(session, libc::SIGKILL)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        thread::sleep(Duration::from_millis(20));
    }
    session.running.store(false, Ordering::Release);
    if !session_process_groups(session).is_empty() && first_error.is_none() {
        first_error = Some(std::io::Error::other(
            "Terminal process group did not exit after SIGKILL",
        ));
    }
    first_error.map_or(Ok(()), |error| {
        Err(BackendError::new("terminal_error", error))
    })
}

fn terminate_after_interrupt(session: &TerminalSession) -> Result<()> {
    let mut child = session
        .child
        .lock()
        .map_err(|_| BackendError::new("terminal_error", "Terminal process unavailable"))?;
    let deadline = Instant::now() + CLOSE_TIMEOUT;
    let mut leader_exited = false;
    loop {
        if child
            .try_wait()
            .map_err(|error| BackendError::new("terminal_error", error))?
            .is_some()
        {
            leader_exited = true;
        }
        if session_process_groups(session).is_empty() {
            session.running.store(false, Ordering::Release);
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    signal_session(session, libc::SIGKILL)
        .map_err(|error| BackendError::new("terminal_error", error))?;
    if !leader_exited {
        let _ = child.kill();
    }
    child
        .wait()
        .map_err(|error| BackendError::new("terminal_error", error))?;
    let reap_deadline = Instant::now() + CLOSE_TIMEOUT;
    while !session_process_groups(session).is_empty() && Instant::now() < reap_deadline {
        signal_session(session, libc::SIGKILL)
            .map_err(|error| BackendError::new("terminal_error", error))?;
        thread::sleep(Duration::from_millis(20));
    }
    if !session_process_groups(session).is_empty() {
        return Err(BackendError::new(
            "terminal_error",
            "Terminal process group did not exit after SIGKILL",
        ));
    }
    session.running.store(false, Ordering::Release);
    Ok(())
}

fn session_process_groups(session: &TerminalSession) -> Vec<libc::pid_t> {
    let Some(process_id) = session.process_group else {
        return Vec::new();
    };
    #[cfg(target_os = "linux")]
    {
        let groups: std::collections::BTreeSet<_> = session_process_info(process_id)
            .into_iter()
            .map(|(_, group)| group)
            .collect();
        if groups.is_empty() && std::path::Path::new(&format!("/proc/{process_id}")).exists() {
            return vec![process_id];
        }
        groups.into_iter().collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        vec![process_id]
    }
}

#[cfg(target_os = "linux")]
fn session_process_info(process_id: libc::pid_t) -> Vec<(libc::pid_t, libc::pid_t)> {
    let mut processes = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return processes;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<libc::pid_t>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, fields)) = stat.rsplit_once(") ") else {
            continue;
        };
        let mut fields = fields.split_whitespace();
        let _state = fields.next();
        let _parent = fields.next();
        let Some(group) = fields
            .next()
            .and_then(|value| value.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        let Some(session_id) = fields
            .next()
            .and_then(|value| value.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        if session_id == process_id {
            processes.push((pid, group));
        }
    }
    processes
}

#[cfg(all(test, target_os = "linux"))]
fn session_process_ids(process_id: libc::pid_t) -> Vec<libc::pid_t> {
    session_process_info(process_id)
        .into_iter()
        .map(|(pid, _)| pid)
        .collect()
}

fn signal_session(session: &TerminalSession, signal: libc::c_int) -> std::io::Result<()> {
    let mut first_error = None;
    for process_group in session_process_groups(session) {
        if let Err(error) = signal_process_group(process_group, signal)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn signal_process_group(process_group: libc::pid_t, signal: libc::c_int) -> std::io::Result<()> {
    let result = unsafe { libc::kill(-process_group, signal) };
    if result == -1 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    Ok(())
}

pub fn launch_command_input(command: &str) -> Vec<u8> {
    let mut input = command.as_bytes().to_vec();
    input.push(b'\n');
    input
}

pub fn open_url(url: &str) -> Result<()> {
    let parsed = validate_http_url(url)?;
    let child = Command::new("xdg-open")
        .arg(parsed.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| BackendError::new("opener_unavailable", error))?;
    reap_child(child);
    Ok(())
}

fn validate_http_url(url: &str) -> Result<Url> {
    let parsed = Url::parse(url)
        .map_err(|error| BackendError::new("invalid_url", format!("Invalid URL: {error}")))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(BackendError::new(
            "invalid_url",
            "Only HTTP and HTTPS URLs without embedded credentials can be opened",
        ));
    }
    Ok(parsed)
}

fn reap_child(child: ProcessChild) {
    let child = Arc::new(Mutex::new(Some(child)));
    let reaper = Arc::clone(&child);
    if let Err(error) = thread::Builder::new()
        .name("gitreal-url-opener-reaper".into())
        .spawn(move || reap_child_in_thread(reaper))
    {
        eprintln!("Gitreal could not start URL opener reaper: {error}");
        reap_child_in_thread(child);
    }
}

fn reap_child_in_thread(child: Arc<Mutex<Option<ProcessChild>>>) {
    if let Some(mut child) = child.lock().ok().and_then(|mut child| child.take())
        && let Err(error) = child.wait()
    {
        eprintln!("Gitreal could not reap child process: {error}");
    }
}

fn log_cleanup_failure(result: Result<()>) {
    if let Err(error) = result {
        eprintln!(
            "Gitreal could not clean up terminal process: {}",
            error.message
        );
    }
}

fn unknown_terminal() -> BackendError {
    BackendError::new("unknown_terminal", "Terminal session does not exist")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};
    use tempfile::tempdir;

    #[test]
    fn launch_input_is_exact_saved_command_followed_by_newline() {
        assert_eq!(
            launch_command_input("pnpm dev -- --host 0.0.0.0"),
            b"pnpm dev -- --host 0.0.0.0\n"
        );
    }

    #[test]
    fn accepts_only_http_and_https_urls_without_credentials() {
        for url in [
            "https://example.com/path",
            "http://localhost:5173/",
            "http://127.0.0.1:8080",
        ] {
            assert!(validate_http_url(url).is_ok(), "{url}");
        }
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://user:secret@example.com/",
            "https://example.com:bad/",
            "not a URL",
        ] {
            assert!(validate_http_url(url).is_err(), "{url}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pty_lifecycle_streams_output_resizes_and_reaps_process_group() {
        let directory = tempdir().unwrap();
        let manager = TerminalManager::default();
        let (sender, receiver) = mpsc::channel();
        let output = Arc::new(move |event: TerminalOutput| {
            let _ = sender.send(event);
        });
        let id = manager
            .open_with_callback(
                "repo-1".into(),
                directory.path().to_path_buf(),
                None,
                TerminalOpenOptions::deterministic_shell(),
                output,
            )
            .unwrap();
        let session = manager.session(&id).unwrap();
        let process_group = session.process_group.unwrap();
        manager.write(&id, b"echo \"ready-$((40+2))\"\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut received = Vec::new();
        while !String::from_utf8_lossy(&received).contains("ready-42") && Instant::now() < deadline
        {
            if let Ok(event) = receiver.recv_timeout(Duration::from_millis(100)) {
                received.extend(event.data);
            }
        }
        assert!(
            String::from_utf8_lossy(&received).contains("ready-42"),
            "shell did not execute the readiness command"
        );
        manager.resize(&id, 100, 30).unwrap();
        manager.write(&id, b"sleep 100\n").unwrap();
        let child_deadline = Instant::now() + Duration::from_secs(10);
        while session_process_ids(process_group).len() < 2 && Instant::now() < child_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            session_process_ids(process_group).len() >= 2,
            "expected the shell and its running child in the PTY session"
        );
        manager.close(&id).unwrap();

        let pid = process_group as u32;
        let process = PathBuf::from(format!("/proc/{pid}"));
        let reap_deadline = Instant::now() + Duration::from_secs(3);
        while !session_process_ids(process_group).is_empty() && Instant::now() < reap_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            session_process_ids(process_group).is_empty(),
            "shell, child processes, or zombies remain after terminal close"
        );
        assert!(
            !process.exists(),
            "shell process remains after terminal close"
        );
    }

    #[test]
    fn unknown_terminal_ids_are_rejected() {
        assert_eq!(
            TerminalManager::default()
                .write("terminal-missing", b"hello")
                .unwrap_err()
                .code,
            "unknown_terminal"
        );
    }
}
