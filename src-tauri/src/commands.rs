use crate::cli::{self, CliAction};
use crate::config::{AppConfig, ConfigManager, ConfigProfile};
use crate::model::{
    BackendError, CommitDetail, FileDiff, FileDiffSource, GraphPage, JobFinished, JobId,
    JobStarted, OpenRepo, RefsResponse, RepoChanged, RepoError, Result, WorktreeChanged,
    WorktreeStatus,
};
use crate::repo::auto_fetch::AutoFetchReason;
use crate::repo::reader::{Backend, EventSink};
use crate::terminal::{TerminalManager, TerminalOutput};
use crate::updater::{self, UpdateInfo, UpdateProgress};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::AtomicBool,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Emitter, Manager, State, WindowEvent,
    ipc::Channel,
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};
use tokio::sync::watch;

static GLOBAL_JOB_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static GLOBAL_JOB_CANCELLATIONS: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> =
    OnceLock::new();
static NEXT_GLOBAL_JOB_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, serde::Serialize)]
struct JobProgress {
    job_id: String,
    percent: u8,
}

fn global_job<T>(
    app: &AppHandle,
    kind: &str,
    label: &str,
    work: impl FnOnce(&AtomicBool, &str) -> Result<T>,
) -> Result<T> {
    let _guard = GLOBAL_JOB_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| BackendError::new("job_queue", "GitHub job queue is unavailable"))?;
    let job_id = format!(
        "github-{}",
        NEXT_GLOBAL_JOB_ID.fetch_add(1, Ordering::Relaxed)
    );
    let repo_id = "global".to_owned();
    let cancelled = Arc::new(AtomicBool::new(false));
    GLOBAL_JOB_CANCELLATIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|_| BackendError::new("job_queue", "GitHub job queue is unavailable"))?
        .insert(job_id.clone(), Arc::clone(&cancelled));
    let _ = app.emit(
        "job-started",
        JobStarted {
            job_id: job_id.clone(),
            repo_id: repo_id.clone(),
            kind: kind.into(),
            label: label.into(),
            background: false,
        },
    );
    let result = work(&cancelled, &job_id);
    if let Some(jobs) = GLOBAL_JOB_CANCELLATIONS.get()
        && let Ok(mut jobs) = jobs.lock()
    {
        jobs.remove(&job_id);
    }
    let (ok, message) = match &result {
        Ok(_) => (true, label.to_owned()),
        Err(error) => (false, crate::repo::jobs::redact_credentials(&error.message)),
    };
    let _ = app.emit(
        "job-finished",
        JobFinished {
            job_id,
            repo_id,
            kind: kind.into(),
            label: label.into(),
            ok,
            message: crate::repo::jobs::redact_credentials(&message),
            stderr_tail: String::new(),
            action: None,
            background: false,
        },
    );
    result
}

fn emit_job_progress(app: &AppHandle, job_id: &str, percent: u8) {
    let _ = app.emit(
        "job-progress",
        JobProgress {
            job_id: job_id.to_owned(),
            percent,
        },
    );
}

#[derive(Default)]
struct PendingOpenPaths(Mutex<PendingOpenState>);

#[derive(Default)]
struct PendingOpenState {
    frontend_ready: bool,
    paths: Vec<String>,
}

#[derive(Default)]
struct TrayState(Mutex<Option<(TrayIcon<tauri::Wry>, Menu<tauri::Wry>)>>);

struct UpdateSchedule(watch::Sender<bool>);

#[derive(Clone, serde::Serialize)]
struct OpenPathEvent {
    path: String,
}

struct TauriEventSink(AppHandle);

fn launch_exit_handler(app: AppHandle) -> crate::launch::LaunchExitHandler {
    Arc::new(move |event| {
        if let Err(error) = app.emit("external-launch-exited", event) {
            eprintln!("Gitreal could not report external launch exit: {error}");
        }
    })
}

impl EventSink for TauriEventSink {
    fn repo_changed(&self, event: RepoChanged) {
        let _ = self.0.emit("repo-changed", event);
    }

    fn repo_error(&self, event: RepoError) {
        let _ = self.0.emit("repo-error", event);
    }

    fn job_started(&self, event: JobStarted) {
        let _ = self.0.emit("job-started", event);
    }

    fn job_finished(&self, event: JobFinished) {
        let _ = self.0.emit("job-finished", event);
    }

    fn worktree_changed(&self, event: WorktreeChanged) {
        let _ = self.0.emit("worktree-changed", event);
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| BackendError::new("internal_error", error))?
}

#[tauri::command]
async fn open_repo(backend: State<'_, Arc<Backend>>, path: String) -> Result<OpenRepo> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.open_repo(path)).await
}

#[tauri::command]
async fn close_repo(
    backend: State<'_, Arc<Backend>>,
    terminals: State<'_, Arc<TerminalManager>>,
    repo_id: String,
) -> Result<()> {
    let backend = Arc::clone(&backend);
    let backend_repo_id = repo_id.clone();
    blocking(move || backend.close_repo(&backend_repo_id)).await?;
    let terminals = Arc::clone(&terminals);
    blocking(move || terminals.close_repo(&repo_id)).await
}

#[tauri::command]
async fn get_refs(backend: State<'_, Arc<Backend>>, repo_id: String) -> Result<RefsResponse> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.get_refs(&repo_id)).await
}

#[tauri::command]
async fn get_worktree_status(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
) -> Result<WorktreeStatus> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.get_worktree_status(&repo_id)).await
}

#[tauri::command]
async fn stage_paths(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    paths: Vec<String>,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.stage_paths(&repo_id, &paths)).await
}

#[tauri::command]
async fn stage_all(backend: State<'_, Arc<Backend>>, repo_id: String) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.stage_all(&repo_id)).await
}

#[tauri::command]
async fn unstage_paths(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    paths: Vec<String>,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.unstage_paths(&repo_id, &paths)).await
}

#[tauri::command]
async fn discard_paths(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    paths: Vec<String>,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.discard_paths(&repo_id, &paths)).await
}

#[tauri::command]
async fn discard_all_unstaged(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    paths: Vec<String>,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.discard_all_unstaged(&repo_id, &paths)).await
}

#[tauri::command]
async fn undo_discard(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    stashes: Vec<String>,
    patches: Vec<String>,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.undo_discard(&repo_id, &stashes, &patches)).await
}

#[tauri::command]
async fn unstage_all(backend: State<'_, Arc<Backend>>, repo_id: String) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.unstage_all(&repo_id)).await
}

#[tauri::command]
async fn commit_changes(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    summary: String,
    description: String,
    amend: bool,
    allow_amend_pushed: bool,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.commit(&repo_id, &summary, &description, amend, allow_amend_pushed))
        .await
}

#[tauri::command]
async fn get_graph_page(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    offset: usize,
    limit: usize,
) -> Result<GraphPage> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.get_graph_page(&repo_id, offset, limit)).await
}

#[tauri::command]
async fn search_commits(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    query: String,
) -> Result<Vec<String>> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.search_commits(&repo_id, &query)).await
}

#[tauri::command]
async fn row_of(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    commit_id: String,
) -> Result<Option<usize>> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.row_of(&repo_id, &commit_id)).await
}

#[tauri::command]
async fn get_commit_detail(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    commit_id: String,
) -> Result<CommitDetail> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.get_commit_detail(&repo_id, &commit_id)).await
}

#[tauri::command]
async fn get_file_diff(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    source: FileDiffSource,
    path: String,
    old_path: Option<String>,
    force: bool,
) -> Result<FileDiff> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.get_file_diff(&repo_id, source, &path, old_path.as_deref(), force))
        .await
}

#[tauri::command]
async fn fetch(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    remote: Option<String>,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.fetch(&repo_id, remote.as_deref())).await
}

#[tauri::command]
async fn request_auto_fetch(
    app: AppHandle,
    backend: State<'_, Arc<Backend>>,
    config: State<'_, Arc<ConfigManager>>,
    repo_id: String,
    reason: AutoFetchReason,
) -> Result<Option<JobId>> {
    let backend = Arc::clone(&backend);
    let config = Arc::clone(&config);
    let visible = app
        .get_webview_window("main")
        .and_then(|window| window.is_visible().ok())
        .unwrap_or(false);
    blocking(move || {
        let config = config.get_config()?;
        backend.request_auto_fetch(
            &repo_id,
            reason,
            config.auto_fetch,
            config.auto_fetch_interval_minutes,
            visible,
        )
    })
    .await
}

#[tauri::command]
async fn pull(backend: State<'_, Arc<Backend>>, repo_id: String) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.pull(&repo_id)).await
}

#[tauri::command]
async fn push(backend: State<'_, Arc<Backend>>, repo_id: String, branch: String) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.push(&repo_id, &branch)).await
}

#[tauri::command]
async fn force_push(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    branch: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.force_push(&repo_id, &branch)).await
}

#[tauri::command]
async fn get_push_remote(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    branch: String,
) -> Result<String> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.push_remote(&repo_id, &branch)).await
}

#[tauri::command]
async fn checkout_local(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    branch: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.checkout_local(&repo_id, &branch)).await
}

#[tauri::command]
async fn checkout_remote(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    remote_branch: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.checkout_remote(&repo_id, &remote_branch)).await
}

#[tauri::command]
async fn reset_local_to_remote(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    branch: String,
    remote_branch: String,
    expected_local_oid: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || {
        backend.reset_local_to_remote(&repo_id, &branch, &remote_branch, &expected_local_oid)
    })
    .await
}

#[tauri::command]
async fn reset_and_checkout(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    branch: String,
    remote_branch: String,
    expected_local_oid: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || {
        backend.reset_and_checkout(&repo_id, &branch, &remote_branch, &expected_local_oid)
    })
    .await
}

#[tauri::command]
async fn checkout_commit(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    oid: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.checkout_commit(&repo_id, &oid)).await
}

#[tauri::command]
async fn create_branch(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    name: String,
    at_oid: String,
    checkout: bool,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.create_branch(&repo_id, &name, &at_oid, checkout)).await
}

#[tauri::command]
async fn rename_branch(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    old: String,
    new: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.rename_branch(&repo_id, &old, &new)).await
}

#[tauri::command]
async fn delete_local(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    branch: String,
    force: bool,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.delete_local(&repo_id, &branch, force)).await
}

#[tauri::command]
async fn delete_remote(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    remote: String,
    branch: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.delete_remote(&repo_id, &remote, &branch)).await
}

#[tauri::command]
async fn delete_local_and_remote(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    branch: String,
    remote: String,
    remote_branch: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.delete_local_and_remote(&repo_id, &branch, &remote, &remote_branch))
        .await
}

#[tauri::command]
async fn stash_push(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    include_untracked: bool,
    message: Option<String>,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.stash_push(&repo_id, include_untracked, message.as_deref())).await
}

#[tauri::command]
async fn stash_pop(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    oid: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.stash_pop(&repo_id, &oid)).await
}

#[tauri::command]
async fn stash_apply(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    oid: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.stash_apply(&repo_id, &oid)).await
}

#[tauri::command]
async fn stash_drop(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    oid: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.stash_drop(&repo_id, &oid)).await
}

#[tauri::command]
async fn stash_with_target(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    oid: String,
    pop: bool,
    message: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.stash_with_target(&repo_id, &oid, pop, &message)).await
}

#[tauri::command]
async fn stash_and_continue(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    kind: String,
    target: String,
    message: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.stash_and_continue(&repo_id, &kind, &target, &message)).await
}

#[tauri::command]
async fn resolve_conflicts(backend: State<'_, Arc<Backend>>, repo_id: String) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.resolve_conflicts(&repo_id)).await
}

#[tauri::command]
async fn undo_conflicts(backend: State<'_, Arc<Backend>>, repo_id: String) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.undo_conflicts(&repo_id)).await
}

#[tauri::command]
async fn merge_into_current(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    source: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.merge_into_current(&repo_id, &source)).await
}

#[tauri::command]
async fn rebase_current_onto(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    target: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.rebase_current_onto(&repo_id, &target)).await
}

#[tauri::command]
async fn cherry_pick(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    oid: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.cherry_pick(&repo_id, &oid)).await
}

#[tauri::command]
async fn cherry_pick_no_commit(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    oid: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.cherry_pick_no_commit(&repo_id, &oid)).await
}

#[tauri::command]
async fn revert(backend: State<'_, Arc<Backend>>, repo_id: String, oid: String) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.revert(&repo_id, &oid)).await
}

#[tauri::command]
async fn revert_no_commit(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    oid: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.revert_no_commit(&repo_id, &oid)).await
}

#[tauri::command]
async fn reset_current(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    oid: String,
    mode: String,
    expected_head: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.reset_current(&repo_id, &oid, &mode, &expected_head)).await
}

#[tauri::command]
async fn continue_operation(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    kind: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.continue_operation(&repo_id, &kind)).await
}

#[tauri::command]
async fn abort_operation(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    kind: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.abort_operation(&repo_id, &kind)).await
}

#[tauri::command]
async fn skip_operation(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    kind: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.skip_operation(&repo_id, &kind)).await
}

#[tauri::command]
async fn open_in_vscode(
    app: AppHandle,
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
) -> Result<crate::launch::LaunchStart> {
    let backend = Arc::clone(&backend);
    let on_exit = launch_exit_handler(app);
    blocking(move || backend.open_in_vscode(&repo_id, on_exit)).await
}

#[tauri::command]
async fn stash_and_checkout(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    target_kind: String,
    target: String,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.stash_and_checkout(&repo_id, &target_kind, &target)).await
}

#[tauri::command]
async fn get_config(config: State<'_, Arc<ConfigManager>>) -> Result<AppConfig> {
    let config = Arc::clone(&config);
    blocking(move || config.get_config()).await
}

#[tauri::command]
async fn github_status() -> Result<crate::github::GithubStatus> {
    blocking(|| Ok(crate::github::github_status())).await
}

#[tauri::command]
async fn cancel_github_job(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    job_id: String,
) -> Result<()> {
    if repo_id == "global" {
        let jobs = GLOBAL_JOB_CANCELLATIONS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .map_err(|_| BackendError::new("job_queue", "GitHub job queue is unavailable"))?;
        let cancelled = jobs.get(&job_id).ok_or_else(|| {
            BackendError::new("job_not_running", "GitHub job is no longer running")
        })?;
        cancelled.store(true, Ordering::Release);
        Ok(())
    } else {
        let backend = Arc::clone(&backend);
        blocking(move || backend.cancel_job(&repo_id, &job_id)).await
    }
}

#[tauri::command]
async fn github_git_protocol() -> Result<String> {
    blocking(|| Ok(crate::github::git_protocol())).await
}

#[tauri::command]
async fn github_repositories() -> Result<crate::github::GithubRepoList> {
    blocking(crate::github::list_repositories).await
}

#[tauri::command]
async fn github_choices() -> Result<crate::github::GithubChoices> {
    blocking(crate::github::get_choices).await
}

#[tauri::command]
async fn github_clone_destination(
    config: State<'_, Arc<ConfigManager>>,
    directory_name: String,
    url: String,
) -> Result<crate::github::CloneDestination> {
    let config = Arc::clone(&config);
    blocking(move || {
        let projects_dir = config.get_config()?.projects_dir;
        crate::github::clone_destination(Path::new(&projects_dir), &directory_name, &url)
    })
    .await
}

#[tauri::command]
async fn known_repo_remote_urls(
    config: State<'_, Arc<ConfigManager>>,
) -> Result<std::collections::HashMap<String, Vec<String>>> {
    let config = Arc::clone(&config);
    blocking(move || {
        let config = config.get_config()?;
        let mut remotes = std::collections::HashMap::new();
        for known in config.repos {
            let Ok(repo) = gix::open(&known.path) else {
                continue;
            };
            let snapshot = repo.config_snapshot();
            let urls = repo
                .remote_names()
                .iter()
                .filter_map(|remote| {
                    let name = remote.to_string();
                    snapshot
                        .string_by("remote", &name, "url")
                        .map(|url| url.to_string())
                })
                .collect::<Vec<_>>();
            remotes.insert(known.path, urls);
        }
        Ok(remotes)
    })
    .await
}

#[tauri::command]
async fn set_projects_dir(
    config: State<'_, Arc<ConfigManager>>,
    projects_dir: String,
) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.set_projects_dir(projects_dir)).await
}

#[tauri::command]
async fn ensure_projects_dir(
    config: State<'_, Arc<ConfigManager>>,
    confirmed: bool,
) -> Result<String> {
    let config = Arc::clone(&config);
    blocking(move || {
        let config_values = config.get_config()?;
        let projects_dir = Path::new(&config_values.projects_dir).to_path_buf();
        if !projects_dir.exists() {
            if !confirmed {
                return Err(BackendError::new(
                    "confirmation_required",
                    "Confirm creation of the projects folder first",
                ));
            }
            std::fs::create_dir_all(&projects_dir)
                .map_err(|error| BackendError::new("projects_dir", error))?;
        }
        let canonical = projects_dir
            .canonicalize()
            .map_err(|error| BackendError::new("projects_dir", error))?;
        Ok(canonical.to_string_lossy().into_owned())
    })
    .await
}

#[tauri::command]
async fn clone_github_repository(
    app: AppHandle,
    config: State<'_, Arc<ConfigManager>>,
    url: String,
    directory_name: String,
) -> Result<String> {
    let config = Arc::clone(&config);
    blocking(move || {
        global_job(
            &app,
            "github-clone",
            "Clone repository",
            |cancelled, job_id| {
                if !crate::github::valid_repository_name(&directory_name) {
                    return Err(BackendError::new(
                        "invalid_repo_name",
                        "Choose a valid repository folder name",
                    ));
                }
                let config_values = config.get_config()?;
                let root = Path::new(&config_values.projects_dir)
                    .canonicalize()
                    .map_err(|error| BackendError::new("projects_dir", error))?;
                let destination = root.join(&directory_name);
                if destination.exists() {
                    return Err(BackendError::new(
                        "destination_exists",
                        "The destination already exists",
                    ));
                }
                crate::github::clone_repository_with(
                    &url,
                    &destination,
                    Some(cancelled),
                    |percent| emit_job_progress(&app, job_id, percent),
                )?;
                config.add_known_repo(destination.to_string_lossy().into_owned())?;
                Ok(destination.to_string_lossy().into_owned())
            },
        )
    })
    .await
}

#[tauri::command]
async fn create_and_clone_github_repository(
    app: AppHandle,
    config: State<'_, Arc<ConfigManager>>,
    request: crate::github::GithubCreateRequest,
) -> Result<String> {
    let config = Arc::clone(&config);
    blocking(move || {
        global_job(
            &app,
            "github-create",
            "Create and clone repository",
            |cancelled, job_id| {
                let config_values = config.get_config()?;
                let root = Path::new(&config_values.projects_dir)
                    .canonicalize()
                    .map_err(|error| BackendError::new("projects_dir", error))?;
                if !crate::github::valid_repository_name(&request.directory_name) {
                    return Err(BackendError::new(
                        "invalid_repo_name",
                        "Choose a valid repository folder name",
                    ));
                }
                let destination = root.join(&request.directory_name);
                if destination.exists() {
                    return Err(BackendError::new(
                        "destination_exists",
                        "The destination already exists",
                    ));
                }
                crate::github::create_github_repo_with(&request, Some(cancelled), |percent| {
                    emit_job_progress(&app, job_id, percent)
                })?;
                let url = if crate::github::git_protocol() == "ssh" {
                    format!("git@github.com:{}/{}.git", request.owner, request.name)
                } else {
                    format!("https://github.com/{}/{}.git", request.owner, request.name)
                };
                if let Err(error) = crate::github::clone_repository_with(
                    &url,
                    &destination,
                    Some(cancelled),
                    |percent| emit_job_progress(&app, job_id, percent),
                ) {
                    return Err(BackendError::new(
                        "created_clone_failed",
                        format!(
                            "The GitHub repository was created, but cloning failed: {}",
                            crate::repo::jobs::redact_credentials(&error.message)
                        ),
                    ));
                }
                config.add_known_repo(destination.to_string_lossy().into_owned())?;
                Ok(destination.to_string_lossy().into_owned())
            },
        )
    })
    .await
}

#[tauri::command]
async fn publish_to_github(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
    owner: String,
    name: String,
    description: String,
    private: bool,
) -> Result<JobId> {
    let backend = Arc::clone(&backend);
    blocking(move || backend.publish_github(&repo_id, &owner, &name, &description, private)).await
}

#[tauri::command]
async fn list_pull_requests(force: bool) -> Result<crate::pulls::PullList> {
    blocking(move || crate::pulls::list_pull_requests(force)).await
}

#[tauri::command]
async fn pull_request_details(
    target: crate::pulls::PullTarget,
    head_sha: String,
    with_runs: bool,
) -> Result<crate::pulls::PullDetails> {
    blocking(move || crate::pulls::pull_request_details(&target, &head_sha, with_runs)).await
}

#[tauri::command]
async fn merge_pull_request(
    target: crate::pulls::PullTarget,
    method: crate::pulls::MergeMethod,
    head_sha: String,
    delete_branch: bool,
) -> Result<()> {
    blocking(move || crate::pulls::merge_pull_request(&target, method, &head_sha, delete_branch))
        .await
}

#[tauri::command]
async fn approve_pull_request_runs(
    target: crate::pulls::PullTarget,
    run_ids: Vec<u64>,
) -> Result<()> {
    blocking(move || crate::pulls::approve_pull_request_runs(&target, &run_ids)).await
}

#[tauri::command]
async fn close_pull_request(target: crate::pulls::PullTarget) -> Result<()> {
    blocking(move || crate::pulls::close_pull_request(&target)).await
}

#[tauri::command]
async fn known_github_repos(
    config: State<'_, Arc<ConfigManager>>,
) -> Result<Vec<crate::pulls::LocalGithubRepo>> {
    let config = Arc::clone(&config);
    blocking(move || {
        let config = config.get_config()?;
        Ok(crate::pulls::local_github_repos(
            config
                .tabs
                .into_iter()
                .map(|tab| tab.path)
                .chain(config.repos.into_iter().map(|repo| repo.path)),
        ))
    })
    .await
}

#[tauri::command]
fn open_github_url(url: String) -> Result<()> {
    crate::pulls::validate_github_url(&url)?;
    crate::terminal::open_url(&url)
}

#[tauri::command]
async fn set_pulls_open_repos_only(
    config: State<'_, Arc<ConfigManager>>,
    enabled: bool,
) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.set_pulls_open_repos_only(enabled)).await
}

#[tauri::command]
async fn set_diff_highlighting(config: State<'_, Arc<ConfigManager>>, enabled: bool) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.set_diff_highlighting(enabled)).await
}

#[tauri::command]
async fn set_column_widths(
    config: State<'_, Arc<ConfigManager>>,
    sidebar_width: u32,
    details_width: u32,
) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.set_column_widths(sidebar_width, details_width)).await
}

#[tauri::command]
async fn set_refs_width(config: State<'_, Arc<ConfigManager>>, refs_width: u32) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.set_refs_width(refs_width)).await
}

#[tauri::command]
async fn set_graph_width(config: State<'_, Arc<ConfigManager>>, graph_width: u32) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.set_graph_width(graph_width)).await
}

#[tauri::command]
async fn get_launch_suggestion(
    backend: State<'_, Arc<Backend>>,
    repo_id: String,
) -> Result<Option<crate::launch::LaunchSuggestion>> {
    let backend = Arc::clone(&backend);
    blocking(move || {
        let path = backend.repo_path(&repo_id)?;
        crate::launch::detect_at(&path)
    })
    .await
}

#[tauri::command]
async fn set_launch_command(
    backend: State<'_, Arc<Backend>>,
    config: State<'_, Arc<ConfigManager>>,
    repo_id: String,
    command: String,
) -> Result<()> {
    let backend = Arc::clone(&backend);
    let config = Arc::clone(&config);
    blocking(move || {
        let path = backend.repo_path(&repo_id)?;
        config.set_launch_command(path.to_string_lossy().into_owned(), command)
    })
    .await
}

#[tauri::command]
async fn reset_launch_command(
    backend: State<'_, Arc<Backend>>,
    config: State<'_, Arc<ConfigManager>>,
    repo_id: String,
) -> Result<()> {
    let backend = Arc::clone(&backend);
    let config = Arc::clone(&config);
    blocking(move || {
        let path = backend.repo_path(&repo_id)?;
        config.reset_launch_command(path.to_string_lossy().into_owned())
    })
    .await
}

#[tauri::command]
async fn launch_repo(
    app: AppHandle,
    backend: State<'_, Arc<Backend>>,
    config: State<'_, Arc<ConfigManager>>,
    repo_id: String,
) -> Result<crate::launch::LaunchStart> {
    let backend = Arc::clone(&backend);
    let config = Arc::clone(&config);
    let on_exit = launch_exit_handler(app);
    blocking(move || {
        let path = backend.repo_path(&repo_id)?;
        let app_config = config.get_config()?;
        let key = path.to_string_lossy();
        let command = app_config
            .launch_commands
            .get(key.as_ref())
            .ok_or_else(|| {
                BackendError::new(
                    "launch_not_configured",
                    "Set up a launch command before launching this repository",
                )
            })?;
        if let Some(terminal) = app_config.external_terminal.as_deref() {
            crate::launch::launch_external_repo(&path, command, Some(terminal), on_exit)
        } else {
            crate::launch::launch_external_repo_fallback(
                &path,
                command,
                app_config.launch_terminal.as_deref(),
                on_exit,
            )
        }
    })
    .await
}

#[tauri::command]
async fn terminal_open(
    backend: State<'_, Arc<Backend>>,
    terminals: State<'_, Arc<TerminalManager>>,
    repo_id: String,
    on_output: Channel<TerminalOutput>,
) -> Result<String> {
    let backend = Arc::clone(&backend);
    let terminals = Arc::clone(&terminals);
    blocking(move || {
        let cwd = backend.repo_path(&repo_id)?;
        terminals.open(repo_id, cwd, on_output)
    })
    .await
}

#[tauri::command]
async fn terminal_launch(
    backend: State<'_, Arc<Backend>>,
    config: State<'_, Arc<ConfigManager>>,
    terminals: State<'_, Arc<TerminalManager>>,
    repo_id: String,
    on_output: Channel<TerminalOutput>,
) -> Result<String> {
    let backend = Arc::clone(&backend);
    let config = Arc::clone(&config);
    let terminals = Arc::clone(&terminals);
    blocking(move || {
        let cwd = backend.repo_path(&repo_id)?;
        let app_config = config.get_config()?;
        let key = cwd.to_string_lossy();
        let command = app_config
            .launch_commands
            .get(key.as_ref())
            .cloned()
            .ok_or_else(|| {
                BackendError::new(
                    "launch_not_configured",
                    "Set up a launch command before launching this repository",
                )
            })?;
        terminals.launch(repo_id, cwd, command, on_output)
    })
    .await
}

#[tauri::command]
async fn terminal_restart_launch(
    backend: State<'_, Arc<Backend>>,
    config: State<'_, Arc<ConfigManager>>,
    terminals: State<'_, Arc<TerminalManager>>,
    repo_id: String,
    terminal_id: String,
    on_output: Channel<TerminalOutput>,
) -> Result<String> {
    let backend = Arc::clone(&backend);
    let config = Arc::clone(&config);
    let terminals = Arc::clone(&terminals);
    blocking(move || {
        let cwd = backend.repo_path(&repo_id)?;
        let app_config = config.get_config()?;
        let key = cwd.to_string_lossy();
        let command = app_config
            .launch_commands
            .get(key.as_ref())
            .cloned()
            .ok_or_else(|| {
                BackendError::new(
                    "launch_not_configured",
                    "Set up a launch command before launching this repository",
                )
            })?;
        terminals.restart_launch(&terminal_id, repo_id, cwd, command, on_output)
    })
    .await
}

#[tauri::command]
async fn terminal_write(
    terminals: State<'_, Arc<TerminalManager>>,
    terminal_id: String,
    data: Vec<u8>,
) -> Result<()> {
    let terminals = Arc::clone(&terminals);
    blocking(move || terminals.write(&terminal_id, &data)).await
}

#[tauri::command]
async fn terminal_resize(
    terminals: State<'_, Arc<TerminalManager>>,
    terminal_id: String,
    cols: u16,
    rows: u16,
) -> Result<()> {
    let terminals = Arc::clone(&terminals);
    blocking(move || terminals.resize(&terminal_id, cols, rows)).await
}

#[tauri::command]
async fn terminal_close(
    terminals: State<'_, Arc<TerminalManager>>,
    terminal_id: String,
) -> Result<()> {
    let terminals = Arc::clone(&terminals);
    blocking(move || terminals.close(&terminal_id)).await
}

#[tauri::command]
async fn open_external_terminal(
    app: AppHandle,
    backend: State<'_, Arc<Backend>>,
    config: State<'_, Arc<ConfigManager>>,
    repo_id: String,
) -> Result<crate::launch::LaunchStart> {
    let backend = Arc::clone(&backend);
    let config = Arc::clone(&config);
    let on_exit = launch_exit_handler(app);
    blocking(move || {
        let cwd = backend.repo_path(&repo_id)?;
        let app_config = config.get_config()?;
        if let Some(terminal) = app_config.external_terminal.as_deref() {
            crate::launch::open_external_terminal(&cwd, Some(terminal), on_exit)
        } else {
            crate::launch::open_external_terminal_fallback(
                &cwd,
                app_config.launch_terminal.as_deref(),
                on_exit,
            )
        }
    })
    .await
}

#[tauri::command]
async fn get_external_terminals() -> Vec<String> {
    crate::launch::detected_terminals(crate::shell_env::user_path().as_deref())
}

#[tauri::command]
async fn set_launch_mode(
    backend: State<'_, Arc<Backend>>,
    config: State<'_, Arc<ConfigManager>>,
    repo_id: String,
    mode: String,
) -> Result<()> {
    let backend = Arc::clone(&backend);
    let config = Arc::clone(&config);
    blocking(move || {
        let path = backend.repo_path(&repo_id)?;
        config.set_launch_mode(path.to_string_lossy().into_owned(), mode)
    })
    .await
}

#[tauri::command]
async fn set_external_terminal(
    config: State<'_, Arc<ConfigManager>>,
    terminal: Option<String>,
) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.set_external_terminal(terminal)).await
}

#[tauri::command]
async fn set_external_terminal_emoji(
    config: State<'_, Arc<ConfigManager>>,
    emoji: Option<String>,
) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.set_external_terminal_emoji(emoji)).await
}

#[tauri::command]
fn open_url(url: String) -> Result<()> {
    crate::terminal::open_url(&url)
}

#[tauri::command]
async fn check_for_update(app: AppHandle) -> Result<Option<UpdateInfo>> {
    updater::check_and_emit(&app).await
}

#[tauri::command]
async fn install_update_and_restart(
    app: AppHandle,
    backend: State<'_, Arc<Backend>>,
) -> Result<()> {
    let install_kind = updater::current_install_kind();
    if !updater::can_install(install_kind) {
        return Err(crate::model::BackendError::new(
            "unsupported_installer",
            "In-app installation is available only for AppImage and Debian package installs.",
        ));
    }
    let backend = Arc::clone(&backend);
    backend.begin_update_install()?;
    let result = async {
        let update = updater::check_update_for_install_kind(&app, install_kind)
            .await?
            .ok_or_else(|| {
                crate::model::BackendError::new("updater_error", "No update is available.")
            })?;
        let progress_app = app.clone();
        let mut downloaded = 0_u64;
        let bytes = update
            .download(
                move |chunk, total| {
                    downloaded += chunk as u64;
                    let _ =
                        progress_app.emit("update-progress", UpdateProgress { downloaded, total });
                },
                || {},
            )
            .await
            .map_err(updater::updater_error)?;
        if install_kind == updater::InstallKind::Deb {
            let _ = app.emit("update-waiting-for-password", ());
        }
        tauri::async_runtime::spawn_blocking(move || update.install(bytes))
            .await
            .map_err(updater::updater_error)?
            .map_err(updater::updater_error)?;
        Ok(())
    }
    .await;
    backend.end_update_install();
    if let Err(error) = result {
        updater::emit_error(&app, &error);
        return Err(error);
    }
    app.restart();
}

#[tauri::command]
fn open_release_page() -> Result<()> {
    crate::repo::history_ops::open_release_page()
}

#[tauri::command]
fn frontend_ready(app: AppHandle, pending: State<'_, PendingOpenPaths>) {
    let paths = match pending.0.lock() {
        Ok(mut state) => {
            state.frontend_ready = true;
            std::mem::take(&mut state.paths)
        }
        Err(error) => {
            eprintln!("Gitreal could not deliver pending open requests: {error}");
            return;
        }
    };
    for path in paths {
        emit_open_path(&app, path);
    }
}

#[tauri::command]
async fn set_open_tabs(
    app: AppHandle,
    config: State<'_, Arc<ConfigManager>>,
    paths: Vec<String>,
    active: Option<String>,
) -> Result<()> {
    let manager = Arc::clone(&config);
    let menu_paths = paths.clone();
    blocking(move || manager.set_open_tabs(paths, active)).await?;
    let autostart = config.get_config()?.start_at_login;
    refresh_tray_menu(
        &app,
        &menu_paths,
        autostart,
        config.get_config()?.check_for_updates,
    );
    Ok(())
}

#[tauri::command]
async fn add_known_repo(config: State<'_, Arc<ConfigManager>>, path: String) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.add_known_repo(path)).await
}

#[tauri::command]
async fn remove_known_repo(config: State<'_, Arc<ConfigManager>>, path: String) -> Result<()> {
    let config = Arc::clone(&config);
    blocking(move || config.remove_known_repo(path)).await
}

#[tauri::command]
async fn set_start_at_login(
    app: AppHandle,
    config: State<'_, Arc<ConfigManager>>,
    enabled: bool,
) -> Result<()> {
    let manager = Arc::clone(&config);
    blocking(move || manager.set_start_at_login(enabled)).await?;
    let updated = config.get_config()?;
    refresh_tray_menu(
        &app,
        &updated
            .tabs
            .iter()
            .map(|tab| tab.path.clone())
            .collect::<Vec<_>>(),
        updated.start_at_login,
        updated.check_for_updates,
    );
    Ok(())
}

#[tauri::command]
async fn set_check_for_updates(
    app: AppHandle,
    config: State<'_, Arc<ConfigManager>>,
    enabled: bool,
) -> Result<()> {
    let manager = Arc::clone(&config);
    blocking(move || manager.set_check_for_updates(enabled)).await?;
    let updated = config.get_config()?;
    if let Some(schedule) = app.try_state::<UpdateSchedule>() {
        let _ = schedule.0.send(updated.check_for_updates);
    }
    refresh_tray_menu(
        &app,
        &updated
            .tabs
            .iter()
            .map(|tab| tab.path.clone())
            .collect::<Vec<_>>(),
        updated.start_at_login,
        updated.check_for_updates,
    );
    Ok(())
}

#[tauri::command]
async fn set_auto_fetch(
    app: AppHandle,
    config: State<'_, Arc<ConfigManager>>,
    enabled: bool,
) -> Result<()> {
    let manager = Arc::clone(&config);
    blocking(move || manager.set_auto_fetch(enabled)).await?;
    let updated = config.get_config()?;
    refresh_tray_menu(
        &app,
        &updated
            .tabs
            .iter()
            .map(|tab| tab.path.clone())
            .collect::<Vec<_>>(),
        updated.start_at_login,
        updated.check_for_updates,
    );
    Ok(())
}

#[tauri::command]
async fn set_confirm_discard_single(
    config: State<'_, Arc<ConfigManager>>,
    enabled: bool,
) -> Result<()> {
    let manager = Arc::clone(&config);
    blocking(move || manager.set_confirm_discard_single(enabled)).await
}

#[tauri::command]
async fn set_auto_fetch_interval_minutes(
    config: State<'_, Arc<ConfigManager>>,
    minutes: u32,
) -> Result<()> {
    let manager = Arc::clone(&config);
    blocking(move || manager.set_auto_fetch_interval_minutes(minutes)).await
}

#[tauri::command]
fn get_window_visibility(app: AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|window| window.is_visible().ok())
        .unwrap_or(false)
}

#[tauri::command]
async fn quit_app(app: AppHandle, terminals: State<'_, Arc<TerminalManager>>) -> Result<()> {
    let terminals = Arc::clone(&terminals);
    blocking(move || terminals.close_all()).await?;
    app.exit(0);
    Ok(())
}

fn emit_open_path(app: &AppHandle, path: String) {
    if let Err(error) = app.emit("open-path", OpenPathEvent { path }) {
        eprintln!("Gitreal could not deliver an open request: {error}");
    }
}

fn queue_open_path(app: &AppHandle, path: String) {
    if let Some(pending) = app.try_state::<PendingOpenPaths>() {
        match pending.0.lock() {
            Ok(mut state) if !state.frontend_ready => {
                state.paths.push(path);
                return;
            }
            Ok(_) => {}
            Err(error) => eprintln!("Gitreal could not queue an open request: {error}"),
        }
    }
    emit_open_path(app, path);
}

fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        let _ = app.emit("window-visibility", true);
    }
}

fn hide_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
        let _ = app.emit("window-visibility", false);
    }
}

fn toggle_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false) {
            hide_window(app);
        } else {
            show_window(app);
        }
    }
}

fn open_requested_path(app: &AppHandle, path: Option<&Path>, cwd: &Path) {
    match cli::discover_worktree(path, cwd) {
        Ok(path) => {
            show_window(app);
            queue_open_path(app, path.to_string_lossy().into_owned());
        }
        Err(error) => {
            eprintln!("gitreal open: {}", error.message);
            show_window(app);
        }
    }
}

fn handle_cli_action(app: &AppHandle, action: CliAction, cwd: &Path) {
    match action {
        CliAction::Show => show_window(app),
        CliAction::Open(path) => open_requested_path(app, path.as_deref(), cwd),
        CliAction::Toggle => toggle_window(app),
        CliAction::Hidden => {}
        // Answered by `run` before the app is built.
        CliAction::Help | CliAction::Version => {}
    }
}

fn populate_tray_menu(
    app: &AppHandle,
    menu: &Menu<tauri::Wry>,
    paths: &[String],
    start_at_login: bool,
    check_for_updates: bool,
    auto_fetch: bool,
) -> tauri::Result<()> {
    while menu.remove_at(0)?.is_some() {}
    let heading = MenuItem::with_id(app, "open-tabs", "Open tabs", false, None::<&str>)?;
    menu.append(&heading)?;
    for path in paths {
        let name = Path::new(path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let item = MenuItem::with_id(app, format!("tab:{path}"), name, true, None::<&str>)?;
        menu.append(&item)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    let toggle = MenuItem::with_id(app, "toggle", "Toggle window", true, None::<&str>)?;
    menu.append(&toggle)?;
    let show = MenuItem::with_id(app, "show", "Show", true, None::<&str>)?;
    menu.append(&show)?;
    let reload_shell_env = MenuItem::with_id(
        app,
        "reload-shell-env",
        "Reload shell environment",
        true,
        None::<&str>,
    )?;
    menu.append(&reload_shell_env)?;
    let check_updates = MenuItem::with_id(
        app,
        "check-updates",
        "Check for updates",
        true,
        None::<&str>,
    )?;
    menu.append(&check_updates)?;
    let autostart = CheckMenuItem::with_id(
        app,
        "autostart",
        "Start at login",
        true,
        start_at_login,
        None::<&str>,
    )?;
    menu.append(&autostart)?;
    let update_checks = CheckMenuItem::with_id(
        app,
        "auto-updates",
        "Check for updates automatically",
        true,
        check_for_updates,
        None::<&str>,
    )?;
    menu.append(&update_checks)?;
    let auto_fetch_item = CheckMenuItem::with_id(
        app,
        "auto-fetch",
        "Auto-fetch",
        true,
        auto_fetch,
        None::<&str>,
    )?;
    menu.append(&auto_fetch_item)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    menu.append(&quit)?;
    Ok(())
}

fn refresh_tray_menu(
    app: &AppHandle,
    paths: &[String],
    start_at_login: bool,
    check_for_updates: bool,
) {
    let Some(state) = app.try_state::<TrayState>() else {
        return;
    };
    let Ok(guard) = state.0.lock() else {
        eprintln!("Gitreal tray menu is unavailable");
        return;
    };
    if let Some((_, menu)) = guard.as_ref()
        && let Err(error) = populate_tray_menu(
            app,
            menu,
            paths,
            start_at_login,
            check_for_updates,
            app.try_state::<Arc<ConfigManager>>()
                .and_then(|config| config.get_config().ok())
                .is_none_or(|config| config.auto_fetch),
        )
    {
        eprintln!("Gitreal could not update the tray menu: {error}");
    }
}

fn initialize_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let config = match app.state::<Arc<ConfigManager>>().get_config() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("Gitreal could not load tray settings: {error}");
            AppConfig::default()
        }
    };
    let menu = Menu::new(app)?;
    populate_tray_menu(
        app,
        &menu,
        &config
            .tabs
            .iter()
            .map(|tab| tab.path.clone())
            .collect::<Vec<_>>(),
        config.start_at_login,
        config.check_for_updates,
        config.auto_fetch,
    )?;
    let mut builder = TrayIconBuilder::new()
        .tooltip(ConfigProfile::current().display_name())
        .title(ConfigProfile::current().display_name())
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            match id {
                "toggle" => toggle_window(app),
                "show" => show_window(app),
                "reload-shell-env" => crate::shell_env::reload(),
                "quit" => app.exit(0),
                "check-updates" => {
                    let app = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = updater::check_and_emit(&app).await;
                    });
                }
                "autostart" => {
                    if let Some(config) = app.try_state::<Arc<ConfigManager>>() {
                        match config.get_config() {
                            Ok(current) => {
                                if let Err(error) =
                                    config.set_start_at_login(!current.start_at_login)
                                {
                                    eprintln!("Gitreal could not update autostart: {error}");
                                } else if let Ok(updated) = config.get_config() {
                                    refresh_tray_menu(
                                        app,
                                        &updated
                                            .tabs
                                            .iter()
                                            .map(|tab| tab.path.clone())
                                            .collect::<Vec<_>>(),
                                        updated.start_at_login,
                                        updated.check_for_updates,
                                    );
                                }
                            }
                            Err(error) => {
                                eprintln!("Gitreal could not read autostart setting: {error}")
                            }
                        }
                    }
                }
                "auto-updates" => {
                    if let Some(config) = app.try_state::<Arc<ConfigManager>>() {
                        match config.get_config() {
                            Ok(current) => {
                                let enabled = !current.check_for_updates;
                                if let Err(error) = config.set_check_for_updates(enabled) {
                                    eprintln!("Gitreal could not update update checks: {error}");
                                } else if let Ok(updated) = config.get_config() {
                                    if let Some(schedule) = app.try_state::<UpdateSchedule>() {
                                        let _ = schedule.0.send(updated.check_for_updates);
                                    }
                                    refresh_tray_menu(
                                        app,
                                        &updated
                                            .tabs
                                            .iter()
                                            .map(|tab| tab.path.clone())
                                            .collect::<Vec<_>>(),
                                        updated.start_at_login,
                                        updated.check_for_updates,
                                    );
                                }
                            }
                            Err(error) => {
                                eprintln!("Gitreal could not read update-check setting: {error}")
                            }
                        }
                    }
                }
                "auto-fetch" => {
                    if let Some(config) = app.try_state::<Arc<ConfigManager>>() {
                        match config.get_config() {
                            Ok(current) => {
                                if let Err(error) = config.set_auto_fetch(!current.auto_fetch) {
                                    eprintln!("Gitreal could not update auto-fetch: {error}");
                                } else if let Ok(updated) = config.get_config() {
                                    refresh_tray_menu(
                                        app,
                                        &updated
                                            .tabs
                                            .iter()
                                            .map(|tab| tab.path.clone())
                                            .collect::<Vec<_>>(),
                                        updated.start_at_login,
                                        updated.check_for_updates,
                                    );
                                }
                            }
                            Err(error) => {
                                eprintln!("Gitreal could not read auto-fetch setting: {error}")
                            }
                        }
                    }
                }
                _ => {
                    if let Some(path) = id.strip_prefix("tab:") {
                        open_requested_path(app, Some(Path::new(path)), Path::new(path));
                    }
                }
            }
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                toggle_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let icon = builder.build(app)?;
    let state = app.state::<TrayState>();
    if let Ok(mut state) = state.0.lock() {
        *state = Some((icon, menu));
    } else {
        eprintln!("Gitreal could not store its tray icon");
    }
    Ok(())
}

fn start_update_scheduler(app: AppHandle, mut enabled: watch::Receiver<bool>) {
    if cfg!(debug_assertions) || !updater::updater_configured() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let start = Instant::now();
        let mut last_check = None;
        loop {
            if !*enabled.borrow() {
                if enabled.changed().await.is_err() {
                    break;
                }
                continue;
            }
            let now = start.elapsed();
            let next =
                updater::next_check_time(Duration::ZERO, last_check, now, true).unwrap_or(now);
            match tokio::time::timeout(next.saturating_sub(now), enabled.changed()).await {
                Ok(Ok(())) => continue,
                Ok(Err(_)) => break,
                Err(_) => {
                    if *enabled.borrow() {
                        let _ = updater::check_and_emit(&app).await;
                        last_check = Some(start.elapsed());
                    }
                }
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let argv = std::env::args().collect::<Vec<_>>();
    let context = tauri::generate_context!();
    // Answer and exit here, before GTK starts and before the single-instance
    // plugin can forward the arguments to a running app.
    let startup_action = match cli::parse_argv(&argv) {
        Ok(CliAction::Help) => {
            println!("{}", cli::usage());
            std::process::exit(0);
        }
        Ok(CliAction::Version) => {
            // The Tauri config version, which is the release version.
            println!("gitreal {}", context.package_info().version);
            std::process::exit(0);
        }
        Ok(action) => action,
        Err(error) => {
            eprintln!("gitreal: {}\n{}", error.message, cli::usage());
            std::process::exit(2);
        }
    };
    let startup_cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(
            |app, args, cwd| match cli::parse_argv(&args) {
                Ok(action) => handle_cli_action(app, action, Path::new(&cwd)),
                Err(error) => {
                    eprintln!("gitreal: {}", error.message);
                    show_window(app);
                }
            },
        ))
        .setup(move |app| {
            crate::shell_env::initialize();
            app.manage(Arc::new(Backend::with_event_sink(Arc::new(
                TauriEventSink(app.handle().clone()),
            ))));
            app.manage(Arc::new(ConfigManager::default()));
            app.manage(Arc::new(TerminalManager::default()));
            app.manage(PendingOpenPaths::default());
            app.manage(TrayState::default());
            let updates_enabled = app
                .state::<Arc<ConfigManager>>()
                .get_config()
                .map(|config| config.check_for_updates)
                .unwrap_or(true);
            let (updates_sender, updates_receiver) = watch::channel(updates_enabled);
            app.manage(UpdateSchedule(updates_sender));
            if let Err(error) = initialize_tray(app.handle()) {
                eprintln!("Gitreal could not create a tray icon: {error}");
            }
            start_update_scheduler(app.handle().clone(), updates_receiver);
            handle_cli_action(app.handle(), startup_action, &startup_cwd);
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main"
                && let WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                hide_window(window.app_handle());
            }
        })
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            open_repo,
            close_repo,
            terminal_open,
            terminal_launch,
            terminal_restart_launch,
            terminal_write,
            terminal_resize,
            terminal_close,
            open_url,
            open_external_terminal,
            get_external_terminals,
            set_launch_mode,
            set_external_terminal,
            set_external_terminal_emoji,
            get_refs,
            get_worktree_status,
            stage_paths,
            stage_all,
            unstage_paths,
            unstage_all,
            discard_paths,
            discard_all_unstaged,
            undo_discard,
            commit_changes,
            get_graph_page,
            row_of,
            search_commits,
            get_commit_detail,
            get_file_diff,
            fetch,
            request_auto_fetch,
            pull,
            push,
            force_push,
            get_push_remote,
            checkout_local,
            checkout_remote,
            reset_local_to_remote,
            reset_and_checkout,
            checkout_commit,
            create_branch,
            rename_branch,
            delete_local,
            delete_remote,
            delete_local_and_remote,
            stash_push,
            stash_pop,
            stash_apply,
            stash_drop,
            stash_with_target,
            stash_and_continue,
            resolve_conflicts,
            undo_conflicts,
            merge_into_current,
            rebase_current_onto,
            cherry_pick,
            cherry_pick_no_commit,
            revert,
            revert_no_commit,
            reset_current,
            continue_operation,
            abort_operation,
            skip_operation,
            open_in_vscode,
            stash_and_checkout,
            get_config,
            github_status,
            cancel_github_job,
            github_git_protocol,
            github_repositories,
            github_choices,
            github_clone_destination,
            known_repo_remote_urls,
            set_projects_dir,
            ensure_projects_dir,
            clone_github_repository,
            create_and_clone_github_repository,
            publish_to_github,
            list_pull_requests,
            pull_request_details,
            merge_pull_request,
            approve_pull_request_runs,
            close_pull_request,
            known_github_repos,
            open_github_url,
            set_pulls_open_repos_only,
            set_diff_highlighting,
            set_column_widths,
            set_refs_width,
            set_graph_width,
            get_launch_suggestion,
            set_launch_command,
            reset_launch_command,
            launch_repo,
            check_for_update,
            install_update_and_restart,
            open_release_page,
            frontend_ready,
            set_open_tabs,
            add_known_repo,
            remove_known_repo,
            set_start_at_login,
            set_check_for_updates,
            set_auto_fetch,
            set_confirm_discard_single,
            set_auto_fetch_interval_minutes,
            get_window_visibility,
            quit_app
        ])
        .build(context)
        .expect("error while building Gitreal")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit)
                && let Some(terminals) = app.try_state::<Arc<TerminalManager>>()
                && let Err(error) = terminals.close_all()
            {
                eprintln!(
                    "Gitreal could not close terminals at exit: {}",
                    error.message
                );
            }
        });
}
