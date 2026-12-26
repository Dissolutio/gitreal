use crate::{
    model::{
        BackendError, ChangedPath, CommitDetail, FileDiff, FileDiffSource, GraphPage, GraphRow,
        GraphRowKind, JobAction, JobFinished, JobId, JobStarted, OpenRepo, OperationInfo, RefInfo,
        RefsResponse, RepoChanged, RepoError, Result, StashInfo, WorktreeChanged, WorktreeStatus,
    },
    repo::auto_fetch::{AutoFetchConditions, AutoFetchReason, AutoFetchScheduler},
    repo::branch_ops,
    repo::graph::{LaneLayout, assign_lanes_with_stashes, page_edges},
    repo::jobs::{JobPrecondition, JobQueue, JobSpec},
    repo::remote_ops,
    repo::watcher::{MetadataWatcher, WatchChanges, WatchSignal},
    repo::worktree::read_worktree_status,
};
use gix::bstr::ByteSlice;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

const MAX_PAGE_SIZE: usize = 500;
const MAX_OPEN_REPOS: usize = 16;
const MAX_UPSTREAM_WALK: usize = 10_000;
type UpstreamCache = HashMap<(gix::ObjectId, gix::ObjectId), (usize, usize, bool)>;
type RefFingerprintEntry = (PathBuf, u64, Option<std::time::SystemTime>, bool, bool);
#[derive(Clone, Debug, Eq, PartialEq)]
struct RefFingerprint(Vec<RefFingerprintEntry>);

struct Repository {
    path: PathBuf,
    is_bare: bool,
    state: RwLock<RepositoryState>,
    refresh_lock: Mutex<()>,
    watcher: Mutex<Option<MetadataWatcher>>,
    closed: AtomicBool,
}

struct RepositoryState {
    refs: Vec<RefInfo>,
    stashes: Vec<StashInfo>,
    stash_signature: Option<StashSignature>,
    upstream_cache: UpstreamCache,
    ref_fingerprint: RefFingerprint,
    operation: Option<OperationInfo>,
    conflicted_files: usize,
    stash_conflict: Option<StashConflict>,
    worktree_status: WorktreeStatus,
    snapshot: Option<Arc<Snapshot>>,
    generation: u64,
}

impl RepositoryState {
    fn has_wip(&self) -> bool {
        has_worktree_changes(&self.worktree_status)
    }
}

/// Same condition as the frontend's `hasWorktreeChanges`.
fn has_worktree_changes(status: &WorktreeStatus) -> bool {
    !(status.staged.is_empty()
        && status.unstaged.is_empty()
        && status.untracked.is_empty()
        && status.conflicted.is_empty())
}

struct WorktreeRefresh {
    generation: u64,
    /// Set when the history rows changed (the WIP row appeared or disappeared).
    graph_generation: Option<u64>,
}

fn emit_worktree_refresh(event_sink: &dyn EventSink, repo_id: &str, refresh: WorktreeRefresh) {
    if let Some(generation) = refresh.graph_generation {
        event_sink.repo_changed(RepoChanged {
            repo_id: repo_id.to_owned(),
            generation,
        });
    }
    event_sink.worktree_changed(WorktreeChanged {
        repo_id: repo_id.to_owned(),
        generation: refresh.generation,
    });
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StashConflict {
    stash_oid: Option<String>,
    popped: bool,
}

struct Snapshot {
    rows: Vec<SnapshotRow>,
    parents: Vec<Vec<u32>>,
    ids: HashSet<gix::ObjectId>,
    stash_rows: Vec<(usize, usize)>,
    /// Row 0 is the virtual WIP row, parented on HEAD (no parent when HEAD is unborn).
    has_wip: bool,
    commit_count: usize,
    layout: LaneLayout,
}

struct SnapshotRow {
    id: gix::ObjectId,
    ref_labels: Vec<String>,
    summary: String,
    author: String,
    date: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StashSignature {
    oid: Option<String>,
    log_len: Option<u64>,
    log_modified: Option<std::time::SystemTime>,
}

pub struct Backend {
    repositories: Mutex<HashMap<String, Arc<Repository>>>,
    job_queues: Mutex<HashMap<String, Arc<JobQueue>>>,
    update_installing: Mutex<bool>,
    auto_fetch_scheduler: Arc<Mutex<AutoFetchScheduler>>,
    pending_jobs: Arc<std::sync::atomic::AtomicUsize>,
    next_id: AtomicU64,
    event_sink: Arc<dyn EventSink>,
}

pub trait EventSink: Send + Sync + 'static {
    fn repo_changed(&self, event: RepoChanged);
    fn repo_error(&self, event: RepoError);
    fn job_started(&self, event: JobStarted);
    fn job_finished(&self, event: JobFinished);
    fn worktree_changed(&self, _: WorktreeChanged) {}
}

struct NullEventSink;

impl EventSink for NullEventSink {
    fn repo_changed(&self, _: RepoChanged) {}
    fn repo_error(&self, _: RepoError) {}
    fn job_started(&self, _: JobStarted) {}
    fn job_finished(&self, _: JobFinished) {}
}

impl Default for Backend {
    fn default() -> Self {
        Self::with_event_sink(Arc::new(NullEventSink))
    }
}

impl Backend {
    pub fn with_event_sink(event_sink: Arc<dyn EventSink>) -> Self {
        Self {
            repositories: Mutex::new(HashMap::new()),
            job_queues: Mutex::new(HashMap::new()),
            update_installing: Mutex::new(false),
            auto_fetch_scheduler: Arc::new(Mutex::new(AutoFetchScheduler::default())),
            pending_jobs: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            next_id: AtomicU64::new(0),
            event_sink,
        }
    }

    pub fn open_repo(&self, path: String) -> Result<OpenRepo> {
        let path = Path::new(&path)
            .canonicalize()
            .map_err(|error| BackendError::new("invalid_path", error))?;
        // Open exactly the selected repository, not a parent found by discovery.
        let repo = gix::open(&path).map_err(|error| BackendError::new("not_repository", error))?;
        let mut upstream_cache = UpstreamCache::new();
        let refs = read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut upstream_cache)?;
        let ref_fingerprint = read_ref_fingerprint(&repo)?;
        let stash_signature = read_stash_signature(&repo)?;
        let stashes = read_stashes(&repo)?;
        let (operation, conflicted_files) = read_operation(&repo, &refs)?;
        let is_bare = repo.is_bare();
        let worktree_status = read_worktree_status(&path, is_bare)?;
        let repository = Arc::new(Repository {
            path: path.clone(),
            is_bare,
            state: RwLock::new(RepositoryState {
                refs,
                stashes,
                stash_signature: Some(stash_signature),
                upstream_cache,
                ref_fingerprint,
                operation,
                conflicted_files,
                stash_conflict: None,
                worktree_status,
                snapshot: None,
                generation: 0,
            }),
            refresh_lock: Mutex::new(()),
            watcher: Mutex::new(None),
            closed: AtomicBool::new(false),
        });
        let worktree_status = repository
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
            .worktree_status
            .clone();
        let repo_id = format!("repo-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let event_repo_id = repo_id.clone();
        let weak_repository = Arc::downgrade(&repository);
        let event_sink = Arc::clone(&self.event_sink);
        let watcher = MetadataWatcher::start(&repo, move |signal| {
            if let Some(repository) = weak_repository.upgrade() {
                let (changes, watcher_error) = match signal {
                    WatchSignal::Changed(changes) => (changes, None),
                    WatchSignal::Error(message) => (WatchChanges::ALL, Some(message)),
                };
                let mut watcher_error = watcher_error;
                match repository.refresh(changes) {
                    Ok(Some(generation)) => event_sink.repo_changed(RepoChanged {
                        repo_id: event_repo_id.clone(),
                        generation,
                    }),
                    Ok(None) => {}
                    Err(error) => watcher_error = Some(error.message),
                }
                if changes.status {
                    match repository.refresh_worktree_status() {
                        Ok(Some(refresh)) => {
                            emit_worktree_refresh(&*event_sink, &event_repo_id, refresh)
                        }
                        Ok(None) => {}
                        Err(error) => watcher_error = Some(error.message),
                    }
                }
                if let Some(message) = watcher_error {
                    event_sink.repo_error(RepoError {
                        repo_id: event_repo_id.clone(),
                        message,
                    });
                }
            }
        })
        .map_err(|error| BackendError::new("watcher_error", error))?;
        *repository
            .watcher
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Repository watcher unavailable"))? =
            Some(watcher);
        let mut repositories = self
            .repositories
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
        if repositories.len() >= MAX_OPEN_REPOS {
            return Err(BackendError::new(
                "repository_limit",
                "Close a repository before opening another",
            ));
        }
        repositories.insert(repo_id.clone(), repository);
        Ok(OpenRepo {
            repo_id,
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into(),
            path: path.to_string_lossy().into(),
            worktree_status,
        })
    }

    pub fn close_repo(&self, repo_id: &str) -> Result<()> {
        let mut repositories = self
            .repositories
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
        let mut queues = self
            .job_queues
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Git job queue unavailable"))?;
        if let Some(queue) = queues.remove(repo_id) {
            queue.cancel_queued();
        }
        let repository = repositories.remove(repo_id);
        if let Some(repository) = repository {
            repository.closed.store(true, Ordering::Release);
            repository
                .watcher
                .lock()
                .map_err(|_| BackendError::new("internal_error", "Repository watcher unavailable"))?
                .take();
        }
        Ok(())
    }

    pub fn repo_path(&self, repo_id: &str) -> Result<PathBuf> {
        Ok(self.repository(repo_id)?.path.clone())
    }

    pub fn fetch(&self, repo_id: &str, remote: Option<&str>) -> Result<JobId> {
        let _scheduler = self
            .auto_fetch_scheduler
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Auto-fetch state unavailable"))?;
        let repository = self.repository(repo_id)?;
        let spec = remote_ops::fetch(repository.path.clone(), remote)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn request_auto_fetch(
        &self,
        repo_id: &str,
        _reason: AutoFetchReason,
        enabled: bool,
        interval_minutes: u32,
        window_visible: bool,
    ) -> Result<Option<JobId>> {
        if !enabled || !window_visible {
            return Ok(None);
        }
        let repository = self.repository(repo_id)?;
        let scheduler = self
            .auto_fetch_scheduler
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Auto-fetch state unavailable"))?;
        let (queue_has_fetch, queue_has_operation) = self
            .job_queues
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Git job queue unavailable"))?
            .get(repo_id)
            .map(|queue| {
                (
                    queue.has_pending_fetch(),
                    queue.has_pending_history_operation(),
                )
            })
            .unwrap_or_default();
        let has_remote = gix::open(&repository.path)
            .map_err(BackendError::git)?
            .remote_names()
            .iter()
            .next()
            .is_some();
        let operation_in_progress = queue_has_operation
            || matches!(
                crate::repo::history_ops::detect_operation(&repository.path)?,
                Some("merge" | "rebase" | "cherry-pick" | "revert")
            );
        let now = Instant::now();
        if !scheduler.should_fetch(
            repo_id,
            AutoFetchConditions {
                enabled,
                has_remote,
                fetch_pending: queue_has_fetch,
                operation_in_progress,
                window_visible,
                interval_minutes,
            },
            now,
        ) {
            return Ok(None);
        }
        let mut spec = remote_ops::fetch(repository.path.clone(), None)?;
        spec.background = true;
        self.enqueue_job(repo_id, repository, spec).map(Some)
    }

    pub fn pull(&self, repo_id: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = remote_ops::pull(repository.path.clone())?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn push(&self, repo_id: &str, branch: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let refs = repository
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
            .refs
            .clone();
        let spec = remote_ops::push(repository.path.clone(), branch, &refs)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn force_push(&self, repo_id: &str, branch: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let refs = repository
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
            .refs
            .clone();
        let spec = remote_ops::force_push(repository.path.clone(), branch, &refs)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn publish_github(
        &self,
        repo_id: &str,
        owner: &str,
        name: &str,
        description: &str,
        private: bool,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        crate::github::validate_publish_target(&repository.path, owner, name, description)?;
        let args =
            crate::github::publish_repo_argv(owner, name, description, private, &repository.path);
        let mut spec = JobSpec::new(
            "github-publish",
            "Publish repository to GitHub",
            repository.path.clone(),
            args,
            "Published repository to GitHub",
        )
        .with_program("gh");
        spec.envs = [
            ("GH_PROMPT_DISABLED", "1"),
            ("GH_NO_UPDATE_NOTIFIER", "1"),
            ("NO_COLOR", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value.into()))
        .collect();
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn cancel_job(&self, repo_id: &str, job_id: &str) -> Result<()> {
        let queues = self
            .job_queues
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Git job queue unavailable"))?;
        if queues
            .get(repo_id)
            .is_some_and(|queue| queue.cancel_job(job_id))
        {
            Ok(())
        } else {
            Err(BackendError::new(
                "job_not_running",
                "Git operation is no longer running",
            ))
        }
    }

    pub fn push_remote(&self, repo_id: &str, branch: &str) -> Result<String> {
        let repository = self.repository(repo_id)?;
        let refs = repository
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
            .refs
            .clone();
        remote_ops::push_remote(repository.path.clone(), branch, &refs)
    }

    pub fn checkout_local(&self, repo_id: &str, branch: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let mut spec = branch_ops::checkout_local(repository.path.clone(), branch)?;
        let stashes = repository
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
            .stashes
            .clone();
        if let Some(action) = stash_return_action(&stashes, branch) {
            spec.action_on_success = Some(action);
            if let Some(stash) = stashes
                .iter()
                .find(|stash| stash.branch.as_deref() == Some(branch))
            {
                spec.success_message = format!("You left changes here: {}", stash.message);
            }
        }
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn checkout_remote(&self, repo_id: &str, remote_branch: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let mut spec = branch_ops::checkout_remote(repository.path.clone(), remote_branch)?;
        let local_branch = remote_branch
            .split_once('/')
            .map(|(_, branch)| branch)
            .ok_or_else(|| BackendError::new("invalid_name", "Invalid remote branch"))?;
        let stashes = repository
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
            .stashes
            .clone();
        if let Some(action) = stash_return_action(&stashes, local_branch) {
            spec.action_on_success = Some(action);
            if let Some(stash) = stashes
                .iter()
                .find(|stash| stash.branch.as_deref() == Some(local_branch))
            {
                spec.success_message = format!("You left changes here: {}", stash.message);
            }
        }
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn reset_local_to_remote(
        &self,
        repo_id: &str,
        branch: &str,
        remote_branch: &str,
        expected_local_oid: &str,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = branch_ops::reset_local_to_remote(
            repository.path.clone(),
            branch,
            remote_branch,
            expected_local_oid,
        )?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn reset_and_checkout(
        &self,
        repo_id: &str,
        branch: &str,
        remote_branch: &str,
        expected_local_oid: &str,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = branch_ops::reset_and_checkout(
            repository.path.clone(),
            branch,
            remote_branch,
            expected_local_oid,
        )?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn checkout_commit(&self, repo_id: &str, oid: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = branch_ops::checkout_commit(repository.path.clone(), oid)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn create_branch(
        &self,
        repo_id: &str,
        name: &str,
        at_oid: &str,
        checkout: bool,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = branch_ops::create_branch(repository.path.clone(), name, at_oid, checkout)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn rename_branch(&self, repo_id: &str, old: &str, new: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = branch_ops::rename_branch(repository.path.clone(), old, new)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn delete_local(&self, repo_id: &str, branch: &str, force: bool) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = branch_ops::delete_local(repository.path.clone(), branch, force)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn delete_remote(&self, repo_id: &str, remote: &str, branch: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = branch_ops::delete_remote(repository.path.clone(), remote, branch)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn delete_local_and_remote(
        &self,
        repo_id: &str,
        branch: &str,
        remote: &str,
        remote_branch: &str,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = branch_ops::delete_local_and_remote(
            repository.path.clone(),
            branch,
            remote,
            remote_branch,
        )?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn stash_push(
        &self,
        repo_id: &str,
        include_untracked: bool,
        message: Option<&str>,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = branch_ops::stash_push(repository.path.clone(), include_untracked, message)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn stash_pop(&self, repo_id: &str, oid: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::stash_pop(repository.path.clone(), oid)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn stage_paths(&self, repo_id: &str, paths: &[String]) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::commit_ops::stage_paths(repository.path.clone(), paths)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn stage_all(&self, repo_id: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::commit_ops::stage_all(repository.path.clone());
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn unstage_paths(&self, repo_id: &str, paths: &[String]) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let has_head = !gix::open(&repository.path)
            .map_err(BackendError::git)?
            .head()
            .map_err(BackendError::git)?
            .is_unborn();
        let spec =
            crate::repo::commit_ops::unstage_paths(repository.path.clone(), paths, has_head)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn discard_paths(&self, repo_id: &str, paths: &[String]) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::commit_ops::discard_paths(repository.path.clone(), paths)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn discard_all_unstaged(&self, repo_id: &str, paths: &[String]) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::commit_ops::discard_all_unstaged(repository.path.clone(), paths)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn undo_discard(
        &self,
        repo_id: &str,
        stashes: &[String],
        patches: &[String],
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec =
            crate::repo::commit_ops::undo_discard(repository.path.clone(), stashes, patches)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn unstage_all(&self, repo_id: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let has_head = !gix::open(&repository.path)
            .map_err(BackendError::git)?
            .head()
            .map_err(BackendError::git)?
            .is_unborn();
        let spec = crate::repo::commit_ops::unstage_all(repository.path.clone(), has_head);
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn commit(
        &self,
        repo_id: &str,
        summary: &str,
        description: &str,
        amend: bool,
        allow_amend_pushed: bool,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let state = repository
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
        let current_branch = state
            .refs
            .iter()
            .find(|reference| reference.is_head && reference.kind == "local");
        let amend_pushed = if amend && !allow_amend_pushed {
            state
                .refs
                .iter()
                .find(|reference| reference.is_head && reference.kind == "local")
                .and_then(|branch| branch.upstream.as_ref())
                .and_then(|upstream| {
                    state
                        .refs
                        .iter()
                        .find(|reference| reference.name == *upstream)
                        .map(|reference| reference.full_name.clone())
                })
        } else {
            None
        };
        let branch_name = current_branch.map(|branch| branch.name.clone());
        drop(state);
        let mut spec = crate::repo::commit_ops::commit(
            repository.path.clone(),
            summary,
            description,
            amend,
            amend_pushed,
        )?;
        if let Some(branch) = branch_name {
            spec.success_message = format!("on {branch}");
            spec.action_on_success = Some(crate::model::JobAction {
                kind: "push".into(),
                label: "Push".into(),
                payload: serde_json::json!({ "branch": branch }),
            });
        } else {
            spec.success_message = "changes".into();
        }
        spec.additional_steps
            .push(vec!["rev-parse".into(), "--short".into(), "HEAD".into()]);
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn stash_apply(&self, repo_id: &str, oid: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::stash_apply(repository.path.clone(), oid)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn stash_drop(&self, repo_id: &str, oid: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::stash_drop(repository.path.clone(), oid)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn stash_with_target(
        &self,
        repo_id: &str,
        oid: &str,
        pop: bool,
        message: &str,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::stash_with_target(
            repository.path.clone(),
            oid,
            pop,
            message,
        )?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn stash_and_continue(
        &self,
        repo_id: &str,
        kind: &str,
        target: &str,
        message: &str,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let operation = match kind {
            "pull" => remote_ops::pull(repository.path.clone())?,
            "merge" => {
                crate::repo::history_ops::merge_into_current(repository.path.clone(), target)?
            }
            "rebase" => {
                crate::repo::history_ops::rebase_current_onto(repository.path.clone(), target)?
            }
            "cherry-pick" => {
                crate::repo::history_ops::cherry_pick(repository.path.clone(), target)?
            }
            "cherry-pick-no-commit" => {
                crate::repo::history_ops::cherry_pick_no_commit(repository.path.clone(), target)?
            }
            "revert" => crate::repo::history_ops::revert(repository.path.clone(), target)?,
            "revert-no-commit" => {
                crate::repo::history_ops::revert_no_commit(repository.path.clone(), target)?
            }
            _ => {
                return Err(BackendError::new(
                    "invalid_operation",
                    "Operation cannot be run with a stash",
                ));
            }
        };
        let spec = crate::repo::history_ops::stash_and_continue(
            repository.path.clone(),
            operation,
            message,
        )?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn resolve_conflicts(&self, repo_id: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let (paths, conflict) = {
            let state = repository
                .state
                .read()
                .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
            (
                state
                    .worktree_status
                    .conflicted
                    .iter()
                    .map(|file| file.path.clone())
                    .collect::<Vec<_>>(),
                state.stash_conflict.clone(),
            )
        };
        if paths.is_empty() {
            return Err(BackendError::new(
                "no_conflicts",
                "There are no conflicted files to resolve",
            ));
        }
        let mut args = vec!["add".into(), "--".into()];
        args.extend(paths.into_iter().map(|path| format!(":(literal){path}")));
        let mut spec = JobSpec::new(
            "resolve-conflicts",
            "Mark conflicts resolved",
            repository.path.clone(),
            args,
            "Marked conflicts resolved",
        );
        spec.allow_unmerged_entries = true;
        spec.preconditions.push(JobPrecondition::NoOperation);
        spec.preconditions.push(JobPrecondition::HasUnmergedEntries);
        spec.preconditions.push(JobPrecondition::NoConflictMarkers);
        if let Some(conflict) = conflict.filter(|conflict| conflict.popped)
            && let Some(oid) = conflict.stash_oid
        {
            spec.additional_steps.push(vec![
                "stash".into(),
                "drop".into(),
                crate::repo::jobs::STASH_REF_PLACEHOLDER.into(),
            ]);
            spec.step_labels = vec!["Stage conflicted files".into(), "Drop applied stash".into()];
            spec.stash_oid = Some(oid.clone());
            spec.preconditions
                .push(JobPrecondition::StashOid { expected: oid });
        }
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn undo_conflicts(&self, repo_id: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let mut spec = JobSpec::new(
            "undo-conflicts",
            "Undo conflicted changes",
            repository.path.clone(),
            vec!["reset".into(), "--merge".into()],
            "Undid conflicted changes",
        );
        spec.allow_unmerged_entries = true;
        spec.preconditions.push(JobPrecondition::NoOperation);
        spec.preconditions.push(JobPrecondition::HasUnmergedEntries);
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn merge_into_current(&self, repo_id: &str, source: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::merge_into_current(repository.path.clone(), source)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn rebase_current_onto(&self, repo_id: &str, target: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::rebase_current_onto(repository.path.clone(), target)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn cherry_pick(&self, repo_id: &str, oid: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::cherry_pick(repository.path.clone(), oid)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn cherry_pick_no_commit(&self, repo_id: &str, oid: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::cherry_pick_no_commit(repository.path.clone(), oid)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn revert(&self, repo_id: &str, oid: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::revert(repository.path.clone(), oid)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn revert_no_commit(&self, repo_id: &str, oid: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::revert_no_commit(repository.path.clone(), oid)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn reset_current(
        &self,
        repo_id: &str,
        oid: &str,
        mode: &str,
        expected_head: &str,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::reset_current(
            repository.path.clone(),
            oid,
            mode,
            expected_head,
        )?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn continue_operation(&self, repo_id: &str, kind: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::continue_operation(repository.path.clone(), kind)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn abort_operation(&self, repo_id: &str, kind: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::abort_operation(repository.path.clone(), kind)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn skip_operation(&self, repo_id: &str, kind: &str) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let spec = crate::repo::history_ops::skip_operation(repository.path.clone(), kind)?;
        self.enqueue_job(repo_id, repository, spec)
    }

    pub fn open_in_vscode(
        &self,
        repo_id: &str,
        on_exit: crate::launch::LaunchExitHandler,
    ) -> Result<crate::launch::LaunchStart> {
        let repository = self.repository(repo_id)?;
        crate::repo::history_ops::open_in_vscode(&repository.path, on_exit)
    }

    pub fn stash_and_checkout(
        &self,
        repo_id: &str,
        target_kind: &str,
        target: &str,
    ) -> Result<JobId> {
        let repository = self.repository(repo_id)?;
        let checkout = match target_kind {
            "local" => branch_ops::checkout_local(repository.path.clone(), target)?,
            "remote" => branch_ops::checkout_remote(repository.path.clone(), target)?,
            "commit" => branch_ops::checkout_commit(repository.path.clone(), target)?,
            _ => {
                return Err(BackendError::new(
                    "invalid_checkout_target",
                    "Unknown checkout target",
                ));
            }
        };
        let spec = branch_ops::stash_and_checkout(repository.path.clone(), checkout);
        self.enqueue_job(repo_id, repository, spec)
    }

    fn enqueue_job(
        &self,
        repo_id: &str,
        repository: Arc<Repository>,
        mut spec: JobSpec,
    ) -> Result<JobId> {
        if !spec.allow_unmerged_entries
            && blocked_by_unmerged_entries(&spec.kind)
            && !spec
                .preconditions
                .iter()
                .any(|condition| matches!(condition, JobPrecondition::NoUnmergedEntries))
        {
            spec.preconditions
                .insert(0, JobPrecondition::NoUnmergedEntries);
        }
        let update_installing = self
            .update_installing
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Update state unavailable"))?;
        if *update_installing {
            return Err(BackendError::new(
                "update_in_progress",
                "Wait for the Gitreal update to finish before starting a Git operation.",
            ));
        }
        let queue =
            {
                let repositories = self.repositories.lock().map_err(|_| {
                    BackendError::new("internal_error", "Repository state unavailable")
                })?;
                if !repositories
                    .get(repo_id)
                    .is_some_and(|open| Arc::ptr_eq(open, &repository))
                {
                    return Err(BackendError::new(
                        "unknown_repository",
                        "Repository handle is closed or unknown",
                    ));
                }
                let mut queues = self.job_queues.lock().map_err(|_| {
                    BackendError::new("internal_error", "Git job queue unavailable")
                })?;
                Arc::clone(queues.entry(repo_id.to_owned()).or_insert_with(|| {
                    Arc::new(JobQueue::new_with_pending(
                        repo_id.to_owned(),
                        Arc::clone(&self.event_sink),
                        Arc::clone(&self.pending_jobs),
                    ))
                }))
            };
        let weak_repository = Arc::downgrade(&repository);
        let event_sink = Arc::clone(&self.event_sink);
        let event_repo_id = repo_id.to_owned();
        let is_fetch = spec.kind == "fetch";
        let tracks_stash_conflict = spec.stash_conflict_step.is_some();
        let stash_oid = spec.stash_oid.clone();
        let stash_message = spec.stash_message.clone();
        let stash_popped = spec.stash_popped;
        let stash_conflict_step = spec.stash_conflict_step;
        let auto_fetch_scheduler = Arc::clone(&self.auto_fetch_scheduler);
        queue
            .enqueue(spec, move |completion| {
                if let Some(repository) = weak_repository.upgrade() {
                    match repository.refresh(WatchChanges::ALL) {
                        Ok(Some(generation)) => event_sink.repo_changed(RepoChanged {
                            repo_id: event_repo_id.clone(),
                            generation,
                        }),
                        Ok(None) => {}
                        Err(error) => event_sink.repo_error(RepoError {
                            repo_id: event_repo_id.clone(),
                            message: error.message,
                        }),
                    }
                    if tracks_stash_conflict {
                        let conflict_oid = {
                            let state = repository.state.read();
                            state.ok().and_then(|state| {
                                if completion.success
                                    || Some(completion.failed_step) != stash_conflict_step
                                    || state.conflicted_files == 0
                                    || state.operation.is_some()
                                {
                                    return None;
                                }
                                stash_oid.clone().or_else(|| {
                                    stash_message.as_ref().and_then(|message| {
                                        state
                                            .stashes
                                            .iter()
                                            .find(|stash| stash.message == *message)
                                            .map(|stash| stash.oid.clone())
                                    })
                                })
                            })
                        };
                        let next_conflict = conflict_oid.map(|stash_oid| StashConflict {
                            stash_oid: Some(stash_oid),
                            popped: stash_popped,
                        });
                        if let Ok(mut state) = repository.state.write()
                            && state.stash_conflict != next_conflict
                        {
                            state.stash_conflict = next_conflict;
                            state.generation = state.generation.saturating_add(1);
                            event_sink.repo_changed(RepoChanged {
                                repo_id: event_repo_id.clone(),
                                generation: state.generation,
                            });
                        }
                    }
                    match repository.refresh_worktree_status() {
                        Ok(Some(refresh)) => {
                            emit_worktree_refresh(&*event_sink, &event_repo_id, refresh)
                        }
                        Ok(None) => {}
                        Err(error) => event_sink.repo_error(RepoError {
                            repo_id: event_repo_id.clone(),
                            message: error.message,
                        }),
                    }
                }
                if is_fetch && let Ok(mut scheduler) = auto_fetch_scheduler.lock() {
                    scheduler.record_fetch_attempt(event_repo_id, Instant::now());
                }
            })
            .map_err(|error| BackendError::new("internal_error", error))
    }

    pub fn begin_update_install(&self) -> Result<()> {
        let mut update_installing = self
            .update_installing
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Update state unavailable"))?;
        if *update_installing {
            return Err(BackendError::new(
                "update_in_progress",
                "A Gitreal update is already being installed.",
            ));
        }
        crate::updater::ensure_no_running_jobs(self.pending_jobs.load(Ordering::Acquire) > 0)?;
        *update_installing = true;
        Ok(())
    }

    pub fn end_update_install(&self) {
        if let Ok(mut update_installing) = self.update_installing.lock() {
            *update_installing = false;
        }
    }

    fn repository(&self, id: &str) -> Result<Arc<Repository>> {
        self.repositories
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
            .get(id)
            .cloned()
            .ok_or_else(|| {
                BackendError::new(
                    "unknown_repository",
                    "Repository handle is closed or unknown",
                )
            })
    }

    pub fn get_refs(&self, repo_id: &str) -> Result<RefsResponse> {
        let repository = self.repository(repo_id)?;
        let state = repository
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
        Ok(RefsResponse {
            refs: state.refs.clone(),
            has_remotes: gix::open(&repository.path)
                .map_err(BackendError::git)?
                .remote_names()
                .iter()
                .next()
                .is_some(),
            stashes: state.stashes.clone(),
            operation: state.operation.clone(),
            conflicted_files: state.conflicted_files,
            stash_conflict: state.stash_conflict.is_some(),
            generation: state.generation,
        })
    }

    pub fn get_worktree_status(&self, repo_id: &str) -> Result<WorktreeStatus> {
        let repository = self.repository(repo_id)?;
        if let Some(refresh) = repository.refresh_worktree_status()? {
            emit_worktree_refresh(&*self.event_sink, repo_id, refresh);
        }
        repository
            .state
            .read()
            .map(|state| state.worktree_status.clone())
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))
    }

    pub fn get_file_diff(
        &self,
        repo_id: &str,
        source: FileDiffSource,
        path: &str,
        old_path: Option<&str>,
        force: bool,
    ) -> Result<FileDiff> {
        let repository = self.repository(repo_id)?;
        if let FileDiffSource::Commit { oid } = &source {
            if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(BackendError::new(
                    "invalid_commit_id",
                    "Expected a full hexadecimal object ID",
                ));
            }
            let id = gix::ObjectId::from_hex(oid.as_bytes()).map_err(BackendError::git)?;
            let is_stash = repository
                .state
                .read()
                .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
                .stashes
                .iter()
                .any(|stash| stash.oid == *oid);
            if !is_stash && !repository.snapshot()?.0.ids.contains(&id) {
                return Err(BackendError::new(
                    "unknown_commit",
                    "Commit is not in this repository snapshot",
                ));
            }
        }
        crate::repo::file_diff::read_file_diff(&repository.path, source, path, old_path, force)
    }

    pub fn get_graph_page(&self, repo_id: &str, offset: usize, limit: usize) -> Result<GraphPage> {
        if limit == 0 || limit > MAX_PAGE_SIZE {
            return Err(BackendError::new(
                "invalid_page",
                "Page size must be between 1 and 500",
            ));
        }
        let repository = self.repository(repo_id)?;
        let (snapshot, generation) = repository.snapshot()?;
        let start = offset.min(snapshot.rows.len());
        let end = start.saturating_add(limit).min(snapshot.rows.len());
        Ok(snapshot.graph_page(start, end, generation))
    }

    /// Search complete messages in graph order, including rows not paged into the UI.
    pub fn search_commits(&self, repo_id: &str, query: &str) -> Result<Vec<String>> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let repository = self.repository(repo_id)?;
        let (snapshot, _) = repository.snapshot()?;
        let repo = gix::open(&repository.path).map_err(BackendError::git)?;
        let mut matches = Vec::new();
        for row in &snapshot.rows {
            // Stashes and the virtual working tree are not commits in history.
            if row.id.is_null() || !snapshot.ids.contains(&row.id) {
                continue;
            }
            let commit = repo.find_commit(row.id).map_err(BackendError::git)?;
            let message = commit.message_raw().map_err(BackendError::git)?.to_string();
            if message.to_lowercase().contains(&needle) {
                matches.push(row.id.to_string());
            }
        }
        Ok(matches)
    }

    pub fn row_of(&self, repo_id: &str, commit_id: &str) -> Result<Option<usize>> {
        if !matches!(commit_id.len(), 40 | 64)
            || !commit_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(BackendError::new(
                "invalid_commit_id",
                "Expected a full hexadecimal object ID",
            ));
        }
        let oid = gix::ObjectId::from_hex(commit_id.as_bytes()).map_err(BackendError::git)?;
        let repository = self.repository(repo_id)?;
        let (snapshot, _) = repository.snapshot()?;
        if oid.is_null() {
            return Ok(None);
        }
        Ok(snapshot.rows.iter().position(|row| row.id == oid))
    }

    pub fn get_commit_detail(&self, repo_id: &str, commit_id: &str) -> Result<CommitDetail> {
        if !matches!(commit_id.len(), 40 | 64) || !commit_id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(BackendError::new(
                "invalid_commit_id",
                "Expected a full hexadecimal object ID",
            ));
        }
        let repository = self.repository(repo_id)?;
        let oid = gix::ObjectId::from_hex(commit_id.as_bytes()).map_err(BackendError::git)?;
        let is_stash = repository
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
            .stashes
            .iter()
            .any(|stash| stash.oid == commit_id);
        if !is_stash && !repository.snapshot()?.0.ids.contains(&oid) {
            return Err(BackendError::new(
                "unknown_commit",
                "Commit is not in this repository snapshot",
            ));
        }
        let repo = gix::open(&repository.path).map_err(BackendError::git)?;
        let commit = repo.find_commit(oid).map_err(BackendError::git)?;
        let author = commit.author().map_err(BackendError::git)?;
        let date = author.time().map_err(BackendError::git)?.seconds;
        let message = commit.message_raw().map_err(BackendError::git)?.to_string();
        let parent_ids: Vec<_> = commit.parent_ids().collect();
        let parents: Vec<_> = parent_ids.iter().map(ToString::to_string).collect();
        let tree = commit.tree().map_err(BackendError::git)?;
        let is_shallow_boundary = repo
            .shallow_commits()
            .map_err(BackendError::git)?
            .is_some_and(|ids| ids.contains(&oid));
        let previous = match commit.parent_ids().next().filter(|_| !is_shallow_boundary) {
            Some(id) => repo
                .find_commit(id)
                .map_err(BackendError::git)?
                .tree()
                .map_err(BackendError::git)?,
            None => repo.empty_tree(),
        };
        let mut changes = Vec::new();
        previous
            .changes()
            .map_err(BackendError::git)?
            .options(|options| {
                options.track_path().track_rewrites(None);
            })
            .for_each_to_obtain_tree(&tree, |change| {
                use gix::object::tree::diff::Change;
                let (location, mode, status, old_path) = match change {
                    Change::Addition {
                        location,
                        entry_mode,
                        ..
                    } => (location, entry_mode, "added", None),
                    Change::Deletion {
                        location,
                        entry_mode,
                        ..
                    } => (location, entry_mode, "deleted", None),
                    Change::Modification {
                        location,
                        entry_mode,
                        ..
                    } => (location, entry_mode, "modified", None),
                    Change::Rewrite {
                        location,
                        entry_mode,
                        source_location,
                        ..
                    } => (
                        location,
                        entry_mode,
                        "renamed",
                        Some(source_location.to_string()),
                    ),
                };
                if !mode.is_tree() {
                    changes.push(ChangedPath {
                        path: location.to_string(),
                        status,
                        old_path,
                    });
                }
                Ok(std::ops::ControlFlow::Continue(()))
            })
            .map_err(BackendError::git)?;
        if is_stash && let Some(untracked_id) = parent_ids.get(2) {
            let untracked_tree = repo
                .find_commit(*untracked_id)
                .map_err(BackendError::git)?
                .tree()
                .map_err(BackendError::git)?;
            repo.empty_tree()
                .changes()
                .map_err(BackendError::git)?
                .for_each_to_obtain_tree(&untracked_tree, |change| {
                    use gix::object::tree::diff::Change;
                    if let Change::Addition {
                        location,
                        entry_mode,
                        ..
                    } = change
                        && !entry_mode.is_tree()
                    {
                        changes.push(ChangedPath {
                            path: location.to_string(),
                            status: "added",
                            old_path: None,
                        });
                    }
                    Ok(std::ops::ControlFlow::Continue(()))
                })
                .map_err(BackendError::git)?;
        }
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(CommitDetail {
            commit_id: oid.to_string(),
            summary: message.lines().next().unwrap_or_default().to_string(),
            message,
            author: author.name.to_string(),
            author_email: author.email.to_string(),
            date,
            parents,
            changed_paths: changes,
        })
    }
}

impl Repository {
    fn refresh_worktree_status(&self) -> Result<Option<WorktreeRefresh>> {
        if self.closed.load(Ordering::Acquire) {
            return Ok(None);
        }
        let _refresh = self
            .refresh_lock
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Repository refresh unavailable"))?;
        if self.closed.load(Ordering::Acquire) {
            return Ok(None);
        }
        let mut status = read_worktree_status(&self.path, self.is_bare)?;
        let mut state = self
            .state
            .write()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
        let previous = &state.worktree_status;
        if previous.fingerprint == status.fingerprint && previous.truncated == status.truncated {
            return Ok(None);
        }
        status.generation = previous.generation.saturating_add(1);
        let generation = status.generation;
        // The WIP graph row exists only while the tree is dirty, so a dirty/clean flip
        // changes the history rows; the count of changed files does not.
        let wip_changed = has_worktree_changes(previous) != has_worktree_changes(&status);
        state.worktree_status = status;
        let graph_generation = wip_changed.then(|| {
            state.snapshot = None;
            state.generation = state.generation.saturating_add(1);
            state.generation
        });
        Ok(Some(WorktreeRefresh {
            generation,
            graph_generation,
        }))
    }

    fn snapshot(&self) -> Result<(Arc<Snapshot>, u64)> {
        loop {
            let (refs, stashes, generation, snapshot) = {
                let state = self.state.read().map_err(|_| {
                    BackendError::new("internal_error", "Repository state unavailable")
                })?;
                (
                    state.refs.clone(),
                    state.stashes.clone(),
                    state.generation,
                    state.snapshot.clone(),
                )
            };
            if let Some(snapshot) = snapshot {
                return Ok((snapshot, generation));
            }
            let repo = gix::open(&self.path).map_err(BackendError::git)?;
            // A dirty/clean flip bumps the generation, which the check below notices.
            let has_wip = self
                .state
                .read()
                .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
                .has_wip();
            let snapshot = Arc::new(build_snapshot(&repo, &refs, &stashes, has_wip)?);
            let mut state = self
                .state
                .write()
                .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
            if state.generation == generation && state.refs == refs && state.stashes == stashes {
                let snapshot = state.snapshot.get_or_insert(snapshot).clone();
                return Ok((snapshot, state.generation));
            }
        }
    }

    fn refresh(&self, changes: WatchChanges) -> Result<Option<u64>> {
        if self.closed.load(Ordering::Acquire) {
            return Ok(None);
        }
        let _refresh = self
            .refresh_lock
            .lock()
            .map_err(|_| BackendError::new("internal_error", "Repository refresh unavailable"))?;
        if self.closed.load(Ordering::Acquire) {
            return Ok(None);
        }
        let repo = gix::open(&self.path).map_err(BackendError::git)?;
        let (
            mut refs,
            mut upstream_cache,
            mut ref_fingerprint,
            previous_stashes,
            previous_stash_signature,
        ) = {
            let state = self
                .state
                .read()
                .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
            (
                state.refs.clone(),
                state.upstream_cache.clone(),
                state.ref_fingerprint.clone(),
                state.stashes.clone(),
                state.stash_signature.clone(),
            )
        };
        let should_read_refs =
            changes.refs && (changes.force || read_ref_fingerprint(&repo)? != ref_fingerprint);
        if should_read_refs {
            refs = read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut upstream_cache)?;
            ref_fingerprint = read_ref_fingerprint(&repo)?;
        }
        // One ref lookup and one stat; stash commits are re-read only when they changed.
        let stash_signature = read_stash_signature(&repo)?;
        let stashes = if previous_stash_signature.as_ref() == Some(&stash_signature) {
            previous_stashes
        } else {
            read_stashes(&repo)?
        };
        let (operation, conflicted_files) = if changes.refs || changes.status {
            read_operation(&repo, &refs)?
        } else {
            let state = self
                .state
                .read()
                .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
            (state.operation.clone(), state.conflicted_files)
        };
        let (refs_unchanged, graph_unchanged, status_unchanged, stashes_unchanged) = {
            let state = self
                .state
                .read()
                .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
            (
                state.refs == refs,
                state.refs.len() == refs.len()
                    && state.refs.iter().zip(&refs).all(|(old, new)| {
                        old.full_name == new.full_name
                            && old.kind == new.kind
                            && old.target == new.target
                    }),
                state.operation == operation && state.conflicted_files == conflicted_files,
                state.stashes == stashes,
            )
        };
        if refs_unchanged && status_unchanged && stashes_unchanged && !changes.force {
            // Unchanged refs, status and stashes do not need a new generation or event.
            let mut state = self
                .state
                .write()
                .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
            state.stash_signature = Some(stash_signature);
            if should_read_refs {
                state.upstream_cache = upstream_cache;
                state.ref_fingerprint = ref_fingerprint;
            }
            return Ok(None);
        }
        let has_wip = self
            .state
            .read()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?
            .has_wip();
        let snapshot = (!graph_unchanged || !stashes_unchanged)
            .then(|| build_snapshot(&repo, &refs, &stashes, has_wip))
            .transpose()?;
        let mut state = self
            .state
            .write()
            .map_err(|_| BackendError::new("internal_error", "Repository state unavailable"))?;
        if self.closed.load(Ordering::Acquire) {
            return Ok(None);
        }
        state.refs = refs;
        state.stashes = stashes;
        state.stash_signature = Some(stash_signature);
        state.upstream_cache = upstream_cache;
        state.ref_fingerprint = ref_fingerprint;
        state.operation = operation;
        state.conflicted_files = conflicted_files;
        if conflicted_files == 0 {
            state.stash_conflict = None;
        }
        if let Some(snapshot) = snapshot {
            state.snapshot = Some(Arc::new(snapshot));
        }
        state.generation = state.generation.saturating_add(1);
        Ok(Some(state.generation))
    }
}

fn build_snapshot(
    repo: &gix::Repository,
    refs: &[RefInfo],
    stashes: &[StashInfo],
    has_wip: bool,
) -> Result<Snapshot> {
    let roots: HashSet<_> = refs
        .iter()
        .filter_map(|reference| reference.target.as_ref())
        .chain(stashes.iter().map(|stash| &stash.base_oid))
        .collect();
    let mut roots: Vec<_> = roots
        .iter()
        .map(|id| gix::ObjectId::from_hex(id.as_bytes()).map_err(BackendError::git))
        .collect::<Result<_>>()?;
    roots.sort();
    let mut labels: HashMap<&str, Vec<String>> = HashMap::new();
    for reference in refs {
        if let Some(target) = &reference.target {
            labels
                .entry(target)
                .or_default()
                .push(reference.name.clone());
        }
    }
    let mut raw_rows = Vec::new();
    if !roots.is_empty() {
        for entry in repo
            .rev_walk(roots)
            .sorting(gix::revision::walk::Sorting::TopoOrder)
            .all()
            .map_err(BackendError::git)?
        {
            let entry = entry.map_err(BackendError::git)?;
            let commit = repo.find_commit(entry.id).map_err(BackendError::git)?;
            let author = commit.author().map_err(BackendError::git)?;
            let id = entry.id;
            raw_rows.push((
                entry.parent_ids().map(|id| id.detach()).collect::<Vec<_>>(),
                SnapshotRow {
                    id,
                    ref_labels: labels.remove(id.to_string().as_str()).unwrap_or_default(),
                    summary: commit
                        .message_raw()
                        .map_err(BackendError::git)?
                        .lines()
                        .next()
                        .map(|line| String::from_utf8_lossy(line).into_owned())
                        .unwrap_or_default(),
                    author: author.name.to_string(),
                    date: author.time().map_err(BackendError::git)?.seconds,
                },
            ));
        }
    }
    // The `HEAD` pseudo-ref holds the checked-out commit, attached or detached; it is
    // absent from a ref list only when HEAD is unborn.
    let head = refs
        .iter()
        .find(|reference| reference.kind == "head")
        .and_then(|reference| reference.target.as_ref())
        .map(|id| gix::ObjectId::from_hex(id.as_bytes()).map_err(BackendError::git))
        .transpose()?;
    assemble_snapshot(raw_rows, stashes, head, has_wip)
}

/// Places stash rows and the optional WIP row around the commits and assigns lanes.
fn assemble_snapshot(
    raw_rows: Vec<(Vec<gix::ObjectId>, SnapshotRow)>,
    stashes: &[StashInfo],
    head: Option<gix::ObjectId>,
    has_wip: bool,
) -> Result<Snapshot> {
    let (mut rows, mut parent_ids, ids, mut stash_rows) = insert_stash_rows(raw_rows, stashes)?;
    if has_wip {
        // The WIP row sits above every stash row; it has no object, so it carries the null id.
        rows.insert(
            0,
            SnapshotRow {
                id: gix::ObjectId::null(gix::hash::Kind::Sha1),
                ref_labels: Vec::new(),
                summary: String::new(),
                author: String::new(),
                date: 0,
            },
        );
        parent_ids.insert(0, head.into_iter().collect());
        for (row, _) in &mut stash_rows {
            *row += 1;
        }
    }
    let first_commit_or_stash = usize::from(has_wip);
    let positions: HashMap<_, _> = rows
        .iter()
        .enumerate()
        .skip(first_commit_or_stash)
        .filter(|(index, _)| {
            stash_rows
                .binary_search_by_key(index, |(row, _)| *row)
                .is_err()
        })
        .map(|(index, row)| (row.id, index as u32))
        .collect();
    let mut parents: Vec<Vec<u32>> = parent_ids
        .iter()
        .map(|parent_ids| {
            parent_ids
                .iter()
                .filter_map(|id| positions.get(id).copied())
                .collect()
        })
        .collect();
    let wip_lane = if has_wip {
        // Lay the graph out once with a parentless WIP row, which reserves nothing, to
        // learn the lane HEAD would take. The real layout then keeps the WIP row in that
        // lane so its dashed line runs straight down onto HEAD's dot.
        let head_row = parents[0].first().copied();
        let wip_parents = std::mem::take(&mut parents[0]);
        let lane = head_row.map(|head_row| {
            assign_lanes_with_stashes(&parents, &stash_rows, None).lanes[head_row as usize]
        });
        parents[0] = wip_parents;
        Some(lane.unwrap_or(0))
    } else {
        None
    };
    let layout = assign_lanes_with_stashes(&parents, &stash_rows, wip_lane);
    Ok(Snapshot {
        commit_count: rows.len() - stash_rows.len() - first_commit_or_stash,
        rows,
        parents,
        ids,
        stash_rows,
        has_wip,
        layout,
    })
}

type InsertedStashRows = (
    Vec<SnapshotRow>,
    Vec<Vec<gix::ObjectId>>,
    HashSet<gix::ObjectId>,
    Vec<(usize, usize)>,
);

fn insert_stash_rows(
    commits: Vec<(Vec<gix::ObjectId>, SnapshotRow)>,
    stashes: &[StashInfo],
) -> Result<InsertedStashRows> {
    let commit_positions: HashMap<_, _> = commits
        .iter()
        .enumerate()
        .map(|(index, (_, row))| (row.id, index))
        .collect();
    let ids = commit_positions.keys().copied().collect();
    let mut at_position = vec![Vec::new(); commits.len() + 1];
    for stash in stashes {
        let base_id =
            gix::ObjectId::from_hex(stash.base_oid.as_bytes()).map_err(BackendError::git)?;
        let Some(&base_position) = commit_positions.get(&base_id) else {
            return Err(BackendError::new(
                "invalid_stash",
                "Stash base commit is missing from the graph",
            ));
        };
        let date_position = commits
            .iter()
            .position(|(_, row)| row.date < stash.timestamp)
            .unwrap_or(commits.len());
        at_position[date_position.min(base_position)].push(stash);
    }
    for stashes_at_position in &mut at_position {
        stashes_at_position.sort_by(|left, right| {
            right
                .timestamp
                .cmp(&left.timestamp)
                .then_with(|| left.index.cmp(&right.index))
        });
    }

    let commit_count = commits.len();
    let mut commits = commits.into_iter();
    let mut rows = Vec::with_capacity(commit_count + stashes.len());
    let mut parent_ids = Vec::with_capacity(commit_count + stashes.len());
    let mut stash_rows = Vec::with_capacity(stashes.len());
    for stashes_at_position in &at_position {
        for stash in stashes_at_position {
            let row_index = rows.len();
            let stash_id =
                gix::ObjectId::from_hex(stash.oid.as_bytes()).map_err(BackendError::git)?;
            let base_id =
                gix::ObjectId::from_hex(stash.base_oid.as_bytes()).map_err(BackendError::git)?;
            rows.push(SnapshotRow {
                id: stash_id,
                ref_labels: Vec::new(),
                summary: stash.message.clone(),
                author: "Stash".into(),
                date: stash.timestamp,
            });
            parent_ids.push(vec![base_id]);
            stash_rows.push((row_index, stash.index));
        }
        if let Some((parents, row)) = commits.next() {
            rows.push(row);
            parent_ids.push(parents);
        }
    }
    Ok((rows, parent_ids, ids, stash_rows))
}

impl Snapshot {
    fn graph_page(&self, start: usize, end: usize, generation: u64) -> GraphPage {
        let parent_edges = page_edges(
            &self.parents,
            &self.layout,
            start,
            end,
            &self.stash_rows,
            self.has_wip,
            |index| Arc::from(self.rows[index as usize].id.to_string()),
        );
        let rows = self.rows[start..end]
            .iter()
            .enumerate()
            .zip(parent_edges)
            .map(|((offset, row), parent_edges)| {
                let index = start + offset;
                GraphRow {
                    identity: if self.has_wip && index == 0 {
                        GraphRowKind::Wip
                    } else {
                        match self
                            .stash_rows
                            .binary_search_by_key(&index, |(row, _)| *row)
                        {
                            Ok(stash_index) => GraphRowKind::Stash {
                                stash_oid: row.id.to_string(),
                                index: self.stash_rows[stash_index].1,
                            },
                            Err(_) => GraphRowKind::Commit {
                                commit_id: row.id.to_string(),
                            },
                        }
                    },
                    lane: self.layout.lanes[index] as usize,
                    parent_edges,
                    ref_labels: row.ref_labels.clone(),
                    summary: row.summary.clone(),
                    author: row.author.clone(),
                    date: row.date,
                    parents: self.parents[index]
                        .iter()
                        .map(|parent| self.rows[*parent as usize].id.to_string())
                        .collect(),
                }
            })
            .collect();
        GraphPage {
            rows,
            total: self.rows.len(),
            commit_count: self.commit_count,
            has_wip: self.has_wip,
            max_lane: self.layout.max_lane,
            generation,
        }
    }
}

/// Actions that would build on top of unresolved conflicts. Everything else stays
/// available while files are conflicted: the banner's Continue/Abort/Skip,
/// staging and discarding to resolve them, resets, fetch and push.
fn blocked_by_unmerged_entries(kind: &str) -> bool {
    matches!(
        kind,
        "checkout"
            | "checkout-remote"
            | "checkout-commit"
            | "create-branch"
            | "stash-and-checkout"
            | "reset-and-checkout"
            | "merge"
            | "rebase"
            | "cherry-pick"
            | "cherry-pick-no-commit"
            | "revert"
            | "revert-no-commit"
            | "pull"
            | "stash"
            | "stash-apply"
            | "stash-pop"
            | "commit"
    )
}

#[cfg(test)]
impl Snapshot {
    fn estimated_heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.rows.capacity() * size_of::<SnapshotRow>()
            + self
                .rows
                .iter()
                .map(|row| {
                    row.ref_labels.capacity() * size_of::<String>()
                        + row.ref_labels.iter().map(String::capacity).sum::<usize>()
                        + row.summary.capacity()
                        + row.author.capacity()
                })
                .sum::<usize>()
            + self.parents.capacity() * size_of::<Vec<u32>>()
            + self
                .parents
                .iter()
                .map(|parents| parents.capacity() * size_of::<u32>())
                .sum::<usize>()
            + self.ids.capacity() * (size_of::<gix::ObjectId>() + 1)
            + self.stash_rows.capacity() * size_of::<(usize, usize)>()
            + self.layout.lanes.capacity() * size_of::<u32>()
            + self.layout.checkpoints.capacity() * size_of::<crate::repo::graph::LaneCheckpoint>()
            + self
                .layout
                .checkpoints
                .iter()
                .map(|checkpoint| {
                    checkpoint.lanes.capacity() * size_of::<Option<u32>>()
                        + checkpoint.dotted_lanes.capacity() * size_of::<u8>()
                })
                .sum::<usize>()
    }
}

fn read_ref_fingerprint(repo: &gix::Repository) -> Result<RefFingerprint> {
    let mut paths: Vec<RefFingerprintEntry> = Vec::new();
    let mut ref_directories = vec![repo.git_dir().join("refs"), repo.common_dir().join("refs")];
    ref_directories.sort();
    ref_directories.dedup();
    for directory in ref_directories {
        collect_ref_metadata(&directory, &mut paths)?;
    }
    for path in [
        repo.git_dir().join("HEAD"),
        repo.git_dir().join("config"),
        repo.git_dir().join("config.worktree"),
        repo.git_dir().join("packed-refs"),
        repo.common_dir().join("config"),
        repo.common_dir().join("config.worktree"),
        repo.common_dir().join("packed-refs"),
    ] {
        collect_ref_metadata(&path, &mut paths)?;
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    paths.dedup_by(|a, b| a.0 == b.0);
    Ok(RefFingerprint(paths))
}

fn read_stash_signature(repo: &gix::Repository) -> Result<StashSignature> {
    let oid = repo
        .try_find_reference("refs/stash")
        .map_err(BackendError::git)?
        .and_then(|reference| reference.try_id())
        .map(|id| id.to_string());
    let reflog_path = repo.common_dir().join("logs/refs/stash");
    let metadata = fs::metadata(reflog_path).ok();
    Ok(StashSignature {
        oid,
        log_len: metadata.as_ref().map(std::fs::Metadata::len),
        log_modified: metadata.and_then(|metadata| metadata.modified().ok()),
    })
}

fn read_stashes(repo: &gix::Repository) -> Result<Vec<StashInfo>> {
    let Some(reference) = repo
        .try_find_reference("refs/stash")
        .map_err(BackendError::git)?
    else {
        return Ok(Vec::new());
    };
    let mut log = reference.log_iter();
    let Some(entries) = log.rev().map_err(BackendError::git)? else {
        return Ok(Vec::new());
    };
    entries
        .enumerate()
        .map(|(index, entry)| {
            let entry = entry.map_err(BackendError::git)?;
            let commit = repo.find_commit(entry.new_oid).map_err(BackendError::git)?;
            let base_oid = commit
                .parent_ids()
                .next()
                .ok_or_else(|| BackendError::new("invalid_stash", "Stash has no base commit"))?
                .to_string();
            Ok(StashInfo {
                index,
                oid: entry.new_oid.to_string(),
                message: split_stash_message(&entry.message.to_string()).1,
                branch: split_stash_message(&entry.message.to_string()).0,
                base_oid,
                timestamp: entry.signature.time.seconds,
            })
        })
        .collect()
}

fn collect_ref_metadata(path: &Path, entries: &mut Vec<RefFingerprintEntry>) -> Result<()> {
    let mut pending = vec![path.to_path_buf()];
    while let Some(path) = pending.pop() {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(BackendError::new("git_error", error)),
        };
        let is_dir = metadata.is_dir();
        let is_symlink = metadata.file_type().is_symlink();
        entries.push((
            path.clone(),
            metadata.len(),
            metadata.modified().ok(),
            is_dir,
            is_symlink,
        ));
        if is_dir {
            for entry in fs::read_dir(path).map_err(BackendError::git)? {
                let entry = entry.map_err(BackendError::git)?;
                pending.push(entry.path());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
fn read_refs_with_limit(repo: &gix::Repository, walk_limit: usize) -> Result<Vec<RefInfo>> {
    read_refs_with_cache(repo, walk_limit, &mut UpstreamCache::new())
}

fn read_refs_with_cache(
    repo: &gix::Repository,
    walk_limit: usize,
    upstream_cache: &mut UpstreamCache,
) -> Result<Vec<RefInfo>> {
    #[cfg(test)]
    let ref_iteration_started = std::time::Instant::now();
    let head = repo.head().map_err(BackendError::git)?;
    let head_name = head.referent_name().map(|name| name.as_bstr().to_string());
    let mut refs = Vec::new();
    for reference in repo
        .references()
        .map_err(BackendError::git)?
        .all()
        .map_err(BackendError::git)?
    {
        let mut reference = reference.map_err(BackendError::git)?;
        let full_name = reference.name().as_bstr().to_string();
        let (prefix, kind) = if full_name.starts_with("refs/heads/") {
            ("refs/heads/", "local")
        } else if full_name.starts_with("refs/remotes/") {
            ("refs/remotes/", "remote")
        } else if full_name.starts_with("refs/tags/") {
            ("refs/tags/", "tag")
        } else {
            continue;
        };
        // Tags may intentionally point to blobs/trees, which have no history.
        let peeled = match reference.peel_to_id() {
            Ok(id) => id,
            Err(_) if reference.try_id().is_none() => continue,
            Err(error) => return Err(BackendError::git(error)),
        };
        let object = peeled.object().map_err(BackendError::git)?;
        let target = (object.kind == gix::object::Kind::Commit).then(|| object.id.to_string());
        refs.push(RefInfo {
            name: full_name.trim_start_matches(prefix).into(),
            is_head: head_name.as_ref() == Some(&full_name),
            full_name,
            kind,
            target,
            upstream: None,
            ahead: None,
            behind: None,
            upstream_gone: false,
            truncated: false,
        });
    }
    let target = if head.is_unborn() {
        None
    } else {
        Some(
            repo.head_commit()
                .map_err(BackendError::git)?
                .id
                .to_string(),
        )
    };
    refs.push(RefInfo {
        name: "HEAD".into(),
        full_name: "HEAD".into(),
        kind: "head",
        target,
        is_head: true,
        upstream: None,
        ahead: None,
        behind: None,
        upstream_gone: false,
        truncated: false,
    });
    let config = repo.config_snapshot();
    refs.sort_by(|a, b| a.full_name.cmp(&b.full_name));
    #[cfg(test)]
    let ref_iteration_elapsed = ref_iteration_started.elapsed();
    #[cfg(test)]
    let config_started = std::time::Instant::now();
    #[cfg(test)]
    let mut walk_elapsed = std::time::Duration::ZERO;
    let mut used_cache_keys = HashSet::new();
    for index in 0..refs.len() {
        if refs[index].kind != "local" {
            continue;
        }
        let branch = refs[index].name.as_str();
        let (Some(remote), Some(merge)) = (
            config.string_by("branch", branch, "remote"),
            config.string_by("branch", branch, "merge"),
        ) else {
            continue;
        };
        let remote = remote.to_string();
        let merge = merge.to_string();
        let (default_upstream_ref, upstream_name) =
            if let Some(name) = merge.strip_prefix("refs/heads/") {
                if remote == "." {
                    (merge.clone(), name.to_owned())
                } else {
                    (
                        format!("refs/remotes/{remote}/{name}"),
                        format!("{remote}/{name}"),
                    )
                }
            } else {
                (merge.clone(), merge.clone())
            };
        refs[index].upstream = Some(upstream_name);
        let upstream_ref = if remote == "." {
            Some(default_upstream_ref)
        } else {
            let local_ref = repo
                .find_reference(refs[index].full_name.as_str())
                .map_err(BackendError::git)?;
            repo.branch_remote_tracking_ref_name(local_ref.name(), gix::remote::Direction::Fetch)
                .transpose()
                .map_err(BackendError::git)?
                .map(|name| name.as_bstr().to_string())
        };
        let Some(upstream_ref) = upstream_ref else {
            continue;
        };
        let upstream_index = match refs
            .binary_search_by(|reference| reference.full_name.as_str().cmp(upstream_ref.as_str()))
        {
            Ok(index) => index,
            Err(_) => {
                refs[index].upstream_gone = true;
                continue;
            }
        };
        let Some(local_target) = refs[index].target.as_deref() else {
            continue;
        };
        let Some(upstream_target) = refs[upstream_index].target.as_deref() else {
            continue;
        };
        let local = gix::ObjectId::from_hex(local_target.as_bytes()).map_err(BackendError::git)?;
        let upstream =
            gix::ObjectId::from_hex(upstream_target.as_bytes()).map_err(BackendError::git)?;
        let key = (local, upstream);
        used_cache_keys.insert(key);
        let counts = match upstream_cache.get(&key) {
            Some(counts) => *counts,
            None => {
                #[cfg(test)]
                let walk_started = std::time::Instant::now();
                let counts = ahead_behind(repo, local, upstream, walk_limit)?;
                #[cfg(test)]
                {
                    walk_elapsed += walk_started.elapsed();
                }
                upstream_cache.insert(key, counts);
                counts
            }
        };
        let (ahead, behind, truncated) = counts;
        refs[index].ahead = Some(ahead);
        refs[index].behind = Some(behind);
        refs[index].truncated = truncated;
    }
    upstream_cache.retain(|key, _| used_cache_keys.contains(key));
    refs.sort_by(|a, b| a.full_name.cmp(&b.full_name));
    #[cfg(test)]
    tests::record_read_profile(
        ref_iteration_elapsed,
        config_started.elapsed().saturating_sub(walk_elapsed),
        walk_elapsed,
    );
    Ok(refs)
}

fn ahead_behind(
    repo: &gix::Repository,
    local: gix::ObjectId,
    upstream: gix::ObjectId,
    limit: usize,
) -> Result<(usize, usize, bool)> {
    if local == upstream {
        return Ok((0, 0, false));
    }
    let (ahead, ahead_truncated) = count_exclusive(repo, local, upstream, limit)?;
    let (behind, behind_truncated) = count_exclusive(repo, upstream, local, limit)?;
    let truncated = ahead_truncated || behind_truncated;
    Ok((ahead, behind, truncated))
}

fn count_exclusive(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    hidden: gix::ObjectId,
    limit: usize,
) -> Result<(usize, bool)> {
    #[cfg(test)]
    tests::record_upstream_walk();
    let mut count = 0;
    for entry in repo
        .rev_walk([tip])
        .with_hidden([hidden])
        .sorting(gix::revision::walk::Sorting::BreadthFirst)
        .all()
        .map_err(BackendError::git)?
        .take(limit.saturating_add(1))
    {
        entry.map_err(BackendError::git)?;
        count += 1;
    }
    let truncated = count > limit;
    Ok((count.min(limit), truncated))
}

fn read_operation(
    repo: &gix::Repository,
    refs: &[RefInfo],
) -> Result<(Option<OperationInfo>, usize)> {
    let git_dir = repo.git_dir();
    let rebase_merge = git_dir.join("rebase-merge");
    let rebase_apply = git_dir.join("rebase-apply");
    let operation = if rebase_merge.is_dir() {
        Some(rebase_operation(&rebase_merge, refs, false))
    } else if rebase_apply.is_dir() {
        Some(rebase_operation(&rebase_apply, refs, true))
    } else if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        Some(simple_operation("cherry-pick"))
    } else if git_dir.join("REVERT_HEAD").is_file() {
        Some(simple_operation("revert"))
    } else if git_dir.join("MERGE_HEAD").is_file() {
        Some(simple_operation("merge"))
    } else if git_dir.join("BISECT_LOG").is_file() {
        Some(simple_operation("bisect"))
    } else {
        None
    };
    let index = repo.index_or_empty().map_err(BackendError::git)?;
    let conflicted_files = index
        .entries()
        .iter()
        .filter(|entry| entry.stage_raw() != 0)
        .map(|entry| entry.path(&index).to_vec())
        .collect::<HashSet<_>>()
        .len();
    Ok((operation, conflicted_files))
}

fn split_stash_message(raw: &str) -> (Option<String>, String) {
    let prefix = raw
        .strip_prefix("On ")
        .or_else(|| raw.strip_prefix("WIP on "));
    if let Some((branch, message)) = prefix.and_then(|prefix| prefix.split_once(": ")) {
        return (Some(branch.to_owned()), message.to_owned());
    }
    (None, raw.to_owned())
}

fn stash_return_action(stashes: &[StashInfo], branch: &str) -> Option<JobAction> {
    let stash = stashes
        .iter()
        .find(|stash| stash.branch.as_deref() == Some(branch))?;
    Some(JobAction {
        kind: "pop_stash".into(),
        label: "Pop".into(),
        payload: serde_json::json!({ "oid": stash.oid }),
    })
}

fn simple_operation(kind: &'static str) -> OperationInfo {
    OperationInfo {
        kind,
        head_name: None,
        onto: None,
        step: None,
        total_steps: None,
    }
}

fn rebase_operation(path: &Path, refs: &[RefInfo], apply: bool) -> OperationInfo {
    let read = |name: &str| {
        fs::read_to_string(path.join(name))
            .ok()
            .map(|value| value.trim().to_owned())
    };
    let head_name =
        read("head-name").map(|name| name.strip_prefix("refs/heads/").unwrap_or(&name).to_owned());
    let onto = read("onto").map(|id| {
        refs.iter()
            .filter(|reference| reference.kind == "local")
            .chain(refs.iter().filter(|reference| reference.kind == "remote"))
            .find(|reference| reference.target.as_deref() == Some(id.as_str()))
            .map(|reference| reference.name.clone())
            .unwrap_or(id)
    });
    OperationInfo {
        kind: "rebase",
        head_name,
        onto,
        step: read(if apply { "next" } else { "msgnum" }).and_then(|value| value.parse().ok()),
        total_steps: read(if apply { "last" } else { "end" }).and_then(|value| value.parse().ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        hint::black_box,
        mem::size_of,
        process::Command,
        time::{Duration, Instant},
    };

    #[derive(Default)]
    struct ReadProfile {
        ref_iteration: Duration,
        config_resolution: Duration,
        walks: Duration,
    }

    thread_local! {
        static UPSTREAM_WALK_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static READ_PROFILE: RefCell<ReadProfile> = RefCell::default();
    }

    pub(super) fn record_upstream_walk() {
        UPSTREAM_WALK_COUNT.with(|count| count.set(count.get() + 1));
    }

    fn reset_upstream_walk_count() {
        UPSTREAM_WALK_COUNT.with(|count| count.set(0));
    }

    fn upstream_walk_count() -> usize {
        UPSTREAM_WALK_COUNT.with(std::cell::Cell::get)
    }

    fn reset_read_profile() {
        READ_PROFILE.with(|profile| *profile.borrow_mut() = ReadProfile::default());
    }

    fn read_profile() -> (Duration, Duration, Duration) {
        READ_PROFILE.with(|profile| {
            let profile = profile.borrow();
            (
                profile.ref_iteration,
                profile.config_resolution,
                profile.walks,
            )
        })
    }

    pub(super) fn record_read_profile(
        ref_iteration: Duration,
        config_resolution: Duration,
        walks: Duration,
    ) {
        READ_PROFILE.with(|profile| {
            let mut profile = profile.borrow_mut();
            profile.ref_iteration += ref_iteration;
            profile.config_resolution += config_resolution;
            profile.walks += walks;
        });
    }

    fn git(path: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[test]
    fn search_commits_matches_full_messages_in_history_order() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        git(path, &["init", "-b", "main"]);
        git(path, &["config", "user.name", "Test"]);
        git(path, &["config", "user.email", "test@example.com"]);
        git(
            path,
            &[
                "commit",
                "--allow-empty",
                "-m",
                "First title",
                "-m",
                "Description with NEEDLE and literal [abc].",
            ],
        );
        let first = git(path, &["rev-parse", "HEAD"]);
        git(path, &["commit", "--allow-empty", "-m", "Needle in title"]);
        let second = git(path, &["rev-parse", "HEAD"]);
        let backend = Backend::default();
        let opened = backend.open_repo(path.to_string_lossy().into()).unwrap();
        // Only load the first row; search must still find the older commit.
        backend.get_graph_page(&opened.repo_id, 0, 1).unwrap();
        assert_eq!(
            backend.search_commits(&opened.repo_id, "needle").unwrap(),
            vec![second, first.clone()]
        );
        assert_eq!(
            backend.search_commits(&opened.repo_id, "[abc]").unwrap(),
            vec![first]
        );
        assert!(
            backend
                .search_commits(&opened.repo_id, "missing")
                .unwrap()
                .is_empty()
        );
        assert!(
            backend
                .search_commits(&opened.repo_id, "  ")
                .unwrap()
                .is_empty()
        );
        backend.close_repo(&opened.repo_id).unwrap();
    }

    #[test]
    fn graph_paging_never_recomputes_worktree_status() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("repo");
        fs::create_dir(&path).unwrap();
        git(&path, &["init", "-b", "main"]);
        let backend = Backend::default();
        let opened = backend.open_repo(path.to_string_lossy().into()).unwrap();
        crate::repo::worktree::reset_status_read_count();

        backend.get_graph_page(&opened.repo_id, 0, 20).unwrap();
        assert_eq!(crate::repo::worktree::status_read_count(), 0);

        backend.close_repo(&opened.repo_id).unwrap();
    }

    #[test]
    fn worktree_generation_advances_only_when_status_changes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("repo");
        fs::create_dir(&path).unwrap();
        git(&path, &["init", "-b", "main"]);
        let backend = Backend::default();
        let opened = backend.open_repo(path.to_string_lossy().into()).unwrap();
        assert_eq!(opened.worktree_status.generation, 0);

        fs::write(path.join("new file.txt"), "new").unwrap();
        let changed = backend.get_worktree_status(&opened.repo_id).unwrap();
        assert_eq!(changed.generation, 1);
        assert_eq!(changed.untracked[0].path, "new file.txt");
        let unchanged = backend.get_worktree_status(&opened.repo_id).unwrap();
        assert_eq!(unchanged.generation, 1);

        backend.close_repo(&opened.repo_id).unwrap();
    }

    fn commit_tree(path: &Path, tree: &str, parent: &str, message: &str) -> String {
        git(path, &["commit-tree", tree, "-p", parent, "-m", message])
    }

    fn test_oid(value: usize) -> gix::ObjectId {
        gix::ObjectId::from_hex(format!("{value:040x}").as_bytes()).unwrap()
    }

    fn test_commits(dates: &[i64]) -> Vec<(Vec<gix::ObjectId>, SnapshotRow)> {
        dates
            .iter()
            .enumerate()
            .map(|(index, date)| {
                let id = test_oid(index + 1);
                let parents = (index + 1 < dates.len())
                    .then(|| test_oid(index + 2))
                    .into_iter()
                    .collect();
                (
                    parents,
                    SnapshotRow {
                        id,
                        ref_labels: Vec::new(),
                        summary: format!("commit {}", index + 1),
                        author: "Author".into(),
                        date: *date,
                    },
                )
            })
            .collect()
    }

    fn test_stash(
        index: usize,
        oid: usize,
        base: usize,
        timestamp: i64,
        message: &str,
    ) -> StashInfo {
        StashInfo {
            index,
            oid: test_oid(oid).to_string(),
            message: message.into(),
            branch: None,
            base_oid: test_oid(base).to_string(),
            timestamp,
        }
    }

    fn test_stash_layout(
        rows: &[SnapshotRow],
        parent_ids: &[Vec<gix::ObjectId>],
        stash_rows: &[(usize, usize)],
    ) -> (Vec<Vec<u32>>, LaneLayout) {
        let positions: HashMap<_, _> = rows
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                stash_rows
                    .binary_search_by_key(index, |(row, _)| *row)
                    .is_err()
            })
            .map(|(index, row)| (row.id, index as u32))
            .collect();
        let parents: Vec<_> = parent_ids
            .iter()
            .map(|parents| parents.iter().map(|parent| positions[parent]).collect())
            .collect();
        let layout = assign_lanes_with_stashes(&parents, stash_rows, None);
        (parents, layout)
    }

    #[test]
    fn newest_stash_is_the_topmost_virtual_row() {
        let stashes = [
            test_stash(1, 101, 2, 20, "older"),
            test_stash(0, 100, 2, 30, "newer"),
        ];
        let (rows, _, _, stash_rows) = insert_stash_rows(test_commits(&[10, 0]), &stashes).unwrap();
        assert_eq!(
            stash_rows.iter().map(|(row, _)| *row).collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(
            rows[..2]
                .iter()
                .map(|row| row.summary.as_str())
                .collect::<Vec<_>>(),
            ["newer", "older"]
        );
    }

    #[test]
    fn old_branch_stash_is_placed_by_date_and_dotted_to_its_base() {
        let stash = test_stash(0, 100, 3, 60, "old branch work");
        let (rows, parent_ids, _, stash_rows) =
            insert_stash_rows(test_commits(&[100, 40, 10]), &[stash]).unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row.summary.as_str())
                .collect::<Vec<_>>(),
            ["commit 1", "old branch work", "commit 2", "commit 3"]
        );
        let (parents, layout) = test_stash_layout(&rows, &parent_ids, &stash_rows);
        let stash_row = stash_rows[0].0;
        let base_row = rows.iter().position(|row| row.id == test_oid(3)).unwrap();
        assert_eq!(parents[stash_row], [base_row as u32]);
        let edges = page_edges(
            &parents,
            &layout,
            0,
            rows.len(),
            &stash_rows,
            false,
            |index| Arc::from(rows[index as usize].id.to_string()),
        );
        let base_id = test_oid(3).to_string();
        let mut lane = layout.lanes[stash_row] as usize;
        for row_edges in &edges[stash_row..base_row] {
            let edge = row_edges
                .iter()
                .find(|edge| edge.from_lane == lane && edge.parent_id.as_ref() == base_id)
                .expect("stash lane stays connected to its base");
            assert!(edge.dotted);
            lane = edge.to_lane;
        }
        assert_eq!(lane, layout.lanes[base_row] as usize);
    }

    #[test]
    fn clock_skew_clamps_stash_above_its_base() {
        let stash = test_stash(0, 100, 2, 50, "skewed stash");
        let (rows, parent_ids, _, stash_rows) =
            insert_stash_rows(test_commits(&[100, 200]), &[stash]).unwrap();
        let stash_row = stash_rows[0].0;
        let base_row = rows.iter().position(|row| row.id == test_oid(2)).unwrap();
        assert!(stash_row < base_row);
        assert_eq!(rows[stash_row].summary, "skewed stash");
        assert_eq!(parent_ids[stash_row], [test_oid(2)]);
    }

    #[test]
    fn two_stashes_on_one_base_get_separate_rows_and_connections() {
        let stashes = [
            test_stash(1, 101, 2, 70, "older"),
            test_stash(0, 100, 2, 80, "newer"),
        ];
        let (rows, parent_ids, _, stash_rows) =
            insert_stash_rows(test_commits(&[100, 10]), &stashes).unwrap();
        assert_eq!(stash_rows.len(), 2);
        assert_eq!(stash_rows[1].0, stash_rows[0].0 + 1);
        assert_eq!(rows[stash_rows[0].0].summary, "newer");
        assert_eq!(rows[stash_rows[1].0].summary, "older");
        assert_eq!(parent_ids[stash_rows[0].0], [test_oid(2)]);
        assert_eq!(parent_ids[stash_rows[1].0], [test_oid(2)]);
    }

    #[test]
    fn graph_page_serializes_stash_identity_and_counts_commits_separately() {
        let stash = test_stash(0, 100, 2, 20, "virtual stash");
        let (rows, parent_ids, ids, stash_rows) =
            insert_stash_rows(test_commits(&[10, 0]), &[stash]).unwrap();
        let commit_count = rows.len() - stash_rows.len();
        let (parents, layout) = test_stash_layout(&rows, &parent_ids, &stash_rows);
        let page = Snapshot {
            rows,
            parents,
            ids,
            stash_rows,
            has_wip: false,
            commit_count,
            layout,
        }
        .graph_page(0, 3, 1);
        let serialized = serde_json::to_value(&page.rows[0]).unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.commit_count, 2);
        assert_eq!(serialized["kind"], "stash");
        assert_eq!(serialized["stash_oid"], test_oid(100).to_string());
        assert_eq!(serialized["index"], 0);
        assert!(serialized.get("commit_id").is_none());
    }

    #[derive(Clone)]
    struct LegacyEdge {
        from_lane: usize,
        to_lane: usize,
        parent_id: String,
    }

    /// Commits given as `(oid number, parent oid numbers, date)`, newest first.
    fn topo_commits(commits: &[(usize, &[usize], i64)]) -> Vec<(Vec<gix::ObjectId>, SnapshotRow)> {
        commits
            .iter()
            .map(|(id, parents, date)| {
                (
                    parents.iter().map(|parent| test_oid(*parent)).collect(),
                    SnapshotRow {
                        id: test_oid(*id),
                        ref_labels: Vec::new(),
                        summary: format!("commit {id}"),
                        author: "Author".into(),
                        date: *date,
                    },
                )
            })
            .collect()
    }

    fn wip_snapshot(
        commits: &[(usize, &[usize], i64)],
        stashes: &[StashInfo],
        head: Option<usize>,
        has_wip: bool,
    ) -> GraphPage {
        let snapshot =
            assemble_snapshot(topo_commits(commits), stashes, head.map(test_oid), has_wip).unwrap();
        snapshot.graph_page(0, snapshot.rows.len(), 1)
    }

    /// Lane edges that pass through `row` on the way down to the row below.
    fn lane_edges(row: &GraphRow, parent: usize) -> Vec<&crate::model::GraphEdge> {
        let parent = test_oid(parent).to_string();
        row.parent_edges
            .iter()
            .filter(|edge| edge.parent_id.as_ref() == parent && edge.from_lane == edge.to_lane)
            .collect()
    }

    #[test]
    fn wip_row_sits_above_stashes_and_its_edge_ends_on_head() {
        // Two stashes newer than every commit, both based on HEAD (commit 2).
        let stashes = [
            test_stash(1, 101, 2, 150, "older stash"),
            test_stash(0, 100, 2, 200, "newer stash"),
        ];
        let page = wip_snapshot(
            &[(1, &[2], 100), (2, &[3], 50), (3, &[], 10)],
            &stashes,
            Some(2),
            true,
        );
        let kinds: Vec<_> = page
            .rows
            .iter()
            .map(|row| match row.identity {
                GraphRowKind::Wip => "wip",
                GraphRowKind::Stash { .. } => "stash",
                GraphRowKind::Commit { .. } => "commit",
            })
            .collect();
        assert_eq!(
            kinds,
            ["wip", "stash", "stash", "commit", "commit", "commit"]
        );
        assert_eq!(page.total, 6);
        assert_eq!(page.commit_count, 3);
        assert!(page.has_wip);
        let head_row = &page.rows[4];
        assert_eq!(head_row.commit_id(), Some(test_oid(2).to_string().as_str()));
        let wip = &page.rows[0];
        assert_eq!(wip.parents, [test_oid(2).to_string()]);
        assert_eq!(wip.lane, head_row.lane);
        assert_eq!(wip.parent_edges.len(), 1);
        assert!(wip.parent_edges[0].dashed && !wip.parent_edges[0].dotted);
        assert_eq!(wip.parent_edges[0].to_lane, head_row.lane);
        // The reserved lane stays dashed all the way down, even though the stashes
        // join it; they and the other commit route around it.
        for row in &page.rows[1..4] {
            let reserved = lane_edges(row, 2);
            assert_eq!(reserved.len(), 1, "{:?}", row.parent_edges);
            assert_eq!(reserved[0].from_lane, head_row.lane);
            assert!(reserved[0].dashed && !reserved[0].dotted);
            assert_ne!(row.lane, head_row.lane);
        }
        for stash in &page.rows[1..3] {
            let own = stash
                .parent_edges
                .iter()
                .find(|edge| edge.from_lane == stash.lane)
                .unwrap();
            assert!(own.dotted && !own.dashed);
            assert_eq!(own.to_lane, head_row.lane);
        }
        // Nothing continues past HEAD in its lane except HEAD's own parent.
        assert!(lane_edges(head_row, 2).is_empty());
    }

    #[test]
    fn wip_keeps_head_in_a_non_zero_lane() {
        // main: 1 -> 2 -> 4, feature (checked out): 3 -> 4. Feature takes lane 1.
        let history = [
            (1, &[2][..], 40),
            (2, &[4], 30),
            (3, &[4], 20),
            (4, &[], 10),
        ];
        let without = wip_snapshot(&history, &[], Some(3), false);
        assert_eq!(without.rows[2].lane, 1);

        let page = wip_snapshot(&history, &[], Some(3), true);
        let head_row = &page.rows[3];
        assert_eq!(head_row.commit_id(), Some(test_oid(3).to_string().as_str()));
        assert_eq!(head_row.lane, 1);
        assert_eq!(page.rows[0].lane, 1);
        assert_eq!(page.rows[0].parent_edges[0].to_lane, 1);
        // Everything else keeps the lane it had without the WIP row.
        for (with, without) in page.rows[1..].iter().zip(&without.rows) {
            assert_eq!(with.lane, without.lane);
        }
        for row in &page.rows[1..3] {
            let reserved = lane_edges(row, 3);
            assert_eq!(reserved.len(), 1);
            assert_eq!(reserved[0].from_lane, 1);
            assert!(reserved[0].dashed);
        }
    }

    #[test]
    fn wip_displaces_a_branch_whose_lane_runs_through_head() {
        // HEAD (2) is the parent of the newer commit 1, which would normally share its lane.
        let page = wip_snapshot(&[(1, &[2], 20), (2, &[], 10)], &[], Some(2), true);
        assert_eq!(page.rows[2].lane, page.rows[0].lane);
        assert_ne!(page.rows[1].lane, page.rows[0].lane);
        let own = &page.rows[1].parent_edges;
        assert!(own.iter().any(|edge| {
            edge.from_lane == page.rows[1].lane && edge.to_lane == page.rows[2].lane && !edge.dashed
        }));
    }

    #[test]
    fn wip_on_detached_head_is_parented_on_that_commit() {
        // HEAD (2) is behind the branch tip (1).
        let page = wip_snapshot(&[(1, &[2], 20), (2, &[], 10)], &[], Some(2), true);
        assert!(matches!(page.rows[0].identity, GraphRowKind::Wip));
        assert_eq!(page.rows[0].parents, [test_oid(2).to_string()]);
        assert_eq!(
            page.rows[0].parent_edges[0].parent_id.as_ref(),
            test_oid(2).to_string()
        );
        assert_eq!(page.commit_count, 2);
    }

    #[test]
    fn wip_on_unborn_head_has_no_parent() {
        let page = wip_snapshot(&[], &[], None, true);
        assert_eq!((page.total, page.commit_count), (1, 0));
        let wip = &page.rows[0];
        assert!(matches!(wip.identity, GraphRowKind::Wip));
        assert_eq!(wip.lane, 0);
        assert!(wip.parents.is_empty());
        assert!(wip.parent_edges.is_empty());
        let serialized = serde_json::to_value(wip).unwrap();
        assert_eq!(serialized["kind"], "wip");
        assert!(serialized.get("commit_id").is_none());
    }

    #[test]
    fn clean_tree_has_no_wip_row() {
        let page = wip_snapshot(&[(1, &[2], 20), (2, &[], 10)], &[], Some(1), false);
        assert!(!page.has_wip);
        assert_eq!((page.total, page.commit_count), (2, 2));
        assert!(
            page.rows
                .iter()
                .all(|row| matches!(row.identity, GraphRowKind::Commit { .. }))
        );
        assert!(
            page.rows
                .iter()
                .flat_map(|row| &row.parent_edges)
                .all(|edge| !edge.dashed)
        );
    }

    #[test]
    fn wip_pages_match_the_full_layout_for_every_page_size() {
        let history = [
            (1, &[2][..], 40),
            (2, &[4], 30),
            (3, &[4], 20),
            (4, &[], 10),
        ];
        let stashes = [test_stash(0, 100, 4, 35, "stash")];
        let snapshot =
            assemble_snapshot(topo_commits(&history), &stashes, Some(test_oid(3)), true).unwrap();
        let all = snapshot.graph_page(0, snapshot.rows.len(), 1);
        for size in 1..=snapshot.rows.len() {
            let paged: Vec<_> = (0..snapshot.rows.len())
                .step_by(size)
                .flat_map(|start| {
                    snapshot
                        .graph_page(start, (start + size).min(snapshot.rows.len()), 1)
                        .rows
                })
                .collect();
            for (a, b) in all.rows.iter().zip(&paged) {
                assert_eq!(a.lane, b.lane);
                assert_eq!(a.parent_edges, b.parent_edges);
            }
            assert_eq!(all.rows.len(), paged.len());
        }
    }

    #[derive(Clone)]
    struct LegacyRow {
        commit_id: String,
        lane: usize,
        parent_edges: Vec<LegacyEdge>,
        ref_labels: Vec<String>,
        summary: String,
        author: String,
        date: i64,
        parents: Vec<String>,
    }

    fn synthetic_snapshot() -> Snapshot {
        let branch_count = 200;
        let branch_rows = branch_count * 2;
        let row_count = 20_000;
        let mut rows = Vec::with_capacity(row_count);
        let mut parents = Vec::with_capacity(row_count);
        for index in 0..row_count {
            let id = gix::ObjectId::from_hex(format!("{:040x}", index + 1).as_bytes()).unwrap();
            let row_parents = if index < branch_count {
                vec![(branch_count + index) as u32]
            } else if index < branch_rows {
                vec![(branch_rows + (index - branch_count) * 95) as u32]
            } else if index + 1 < row_count {
                vec![(index + 1) as u32]
            } else {
                Vec::new()
            };
            parents.push(row_parents);
            rows.push(SnapshotRow {
                id,
                ref_labels: if index < branch_count {
                    vec![format!("feature-{index}")]
                } else {
                    Vec::new()
                },
                summary: "synthetic commit".into(),
                author: "Snapshot Test".into(),
                date: index as i64,
            });
        }
        let ids = rows.iter().map(|row| row.id).collect();
        let layout = assign_lanes_with_stashes(&parents, &[], None);
        let commit_count = rows.len();
        Snapshot {
            rows,
            parents,
            ids,
            stash_rows: Vec::new(),
            has_wip: false,
            commit_count,
            layout,
        }
    }

    fn legacy_snapshot(snapshot: &Snapshot) -> Vec<LegacyRow> {
        let mut rows: Vec<_> = snapshot
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| LegacyRow {
                commit_id: row.id.to_string(),
                lane: 0,
                parent_edges: Vec::new(),
                ref_labels: row.ref_labels.clone(),
                summary: row.summary.clone(),
                author: row.author.clone(),
                date: row.date,
                parents: snapshot.parents[index]
                    .iter()
                    .map(|parent| snapshot.rows[*parent as usize].id.to_string())
                    .collect(),
            })
            .collect();
        let mut lanes: Vec<Option<String>> = Vec::new();
        for row in &mut rows {
            let lane = lanes
                .iter()
                .position(|id| id.as_ref() == Some(&row.commit_id))
                .unwrap_or_else(|| {
                    lanes.iter().position(Option::is_none).unwrap_or_else(|| {
                        lanes.push(None);
                        lanes.len() - 1
                    })
                });
            row.lane = lane;
            lanes[lane] = None;
            row.parent_edges = lanes
                .iter()
                .enumerate()
                .filter_map(|(index, id)| {
                    id.as_ref().map(|id| LegacyEdge {
                        from_lane: index,
                        to_lane: index,
                        parent_id: id.clone(),
                    })
                })
                .collect();
            for parent in &row.parents {
                let target = lanes
                    .iter()
                    .position(|id| id.as_ref() == Some(parent))
                    .unwrap_or_else(|| {
                        let target = lanes.iter().position(Option::is_none).unwrap_or_else(|| {
                            lanes.push(None);
                            lanes.len() - 1
                        });
                        lanes[target] = Some(parent.clone());
                        target
                    });
                row.parent_edges.push(LegacyEdge {
                    from_lane: lane,
                    to_lane: target,
                    parent_id: parent.clone(),
                });
            }
            while lanes.last() == Some(&None) {
                lanes.pop();
            }
        }
        rows
    }

    fn legacy_heap_bytes(rows: &[LegacyRow], row_capacity: usize, ids: &HashSet<String>) -> usize {
        row_capacity * size_of::<LegacyRow>()
            + rows
                .iter()
                .map(|row| {
                    let _ = row.date;
                    row.commit_id.capacity()
                        + row.ref_labels.capacity() * size_of::<String>()
                        + row.ref_labels.iter().map(String::capacity).sum::<usize>()
                        + row.summary.capacity()
                        + row.author.capacity()
                        + row.parents.capacity() * size_of::<String>()
                        + row.parents.iter().map(String::capacity).sum::<usize>()
                        + row.parent_edges.capacity() * size_of::<LegacyEdge>()
                        + row
                            .parent_edges
                            .iter()
                            .map(|edge| {
                                let _ = (edge.from_lane, edge.to_lane);
                                edge.parent_id.capacity()
                            })
                            .sum::<usize>()
                })
                .sum::<usize>()
            + ids.capacity() * (size_of::<String>() + 1)
            + ids.iter().map(String::capacity).sum::<usize>()
    }

    #[test]
    fn twenty_thousand_commit_snapshot_stays_compact_with_two_hundred_branches() {
        let snapshot = synthetic_snapshot();
        let old_rows = legacy_snapshot(&snapshot);
        let old_ids: HashSet<_> = old_rows.iter().map(|row| row.commit_id.clone()).collect();
        let old_bytes = legacy_heap_bytes(&old_rows, old_rows.capacity(), &old_ids);
        let new_bytes = snapshot.estimated_heap_bytes();
        const SNAPSHOT_HEAP_LIMIT: usize = 8 * 1024 * 1024;
        assert!(new_bytes < old_bytes);
        assert!(
            new_bytes < SNAPSHOT_HEAP_LIMIT,
            "snapshot used {new_bytes} bytes (8 MiB leaves about 2x headroom over the measured compact snapshot)"
        );
        eprintln!(
            "Synthetic 20k/200 snapshot estimated heap: before {old_bytes} bytes, after {new_bytes} bytes (8 MiB cap; about 2x the compact size and below legacy)"
        );

        let repository = Arc::new(Repository {
            path: PathBuf::new(),
            is_bare: false,
            state: RwLock::new(RepositoryState {
                refs: Vec::new(),
                stashes: Vec::new(),
                stash_signature: None,
                upstream_cache: UpstreamCache::new(),
                ref_fingerprint: RefFingerprint(Vec::new()),
                operation: None,
                conflicted_files: 0,
                stash_conflict: None,
                worktree_status: WorktreeStatus::default(),
                snapshot: Some(Arc::new(snapshot)),
                generation: 0,
            }),
            refresh_lock: Mutex::new(()),
            watcher: Mutex::new(None),
            closed: AtomicBool::new(false),
        });
        let backend = Backend::default();
        backend
            .repositories
            .lock()
            .unwrap()
            .insert("synthetic".into(), repository);
        let iterations = 50;

        let started = Instant::now();
        for _ in 0..iterations {
            black_box(old_rows[..200].to_vec());
        }
        let before = started.elapsed() / iterations;
        let started = Instant::now();
        for _ in 0..iterations {
            black_box(backend.get_graph_page("synthetic", 0, 200).unwrap());
        }
        let after = started.elapsed() / iterations;
        eprintln!(
            "Synthetic 20k/200 get_graph_page(0, 200) average: before {before:?}, after {after:?}"
        );
    }

    #[test]
    fn upstream_counts_truncate_at_the_test_bound() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(path)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test Author"]);
        git(&["config", "user.email", "author@example.test"]);
        fs::write(path.join("tracked.txt"), "0").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "root"]);
        let upstream = git(&["rev-parse", "HEAD"]);
        git(&["update-ref", "refs/remotes/origin/main", &upstream]);
        git(&[
            "config",
            "remote.origin.url",
            "https://example.invalid/repository",
        ]);
        git(&[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ]);
        git(&["config", "branch.main.remote", "origin"]);
        git(&["config", "branch.main.merge", "refs/heads/main"]);
        for index in 1..=4 {
            fs::write(path.join("tracked.txt"), index.to_string()).unwrap();
            git(&["add", "."]);
            git(&["commit", "-m", &format!("commit {index}")]);
        }

        let repo = gix::open(path).unwrap();
        let main = read_refs_with_limit(&repo, 2).unwrap();
        let main = main
            .iter()
            .find(|reference| reference.name == "main")
            .unwrap();
        assert_eq!(main.ahead, Some(2));
        assert_eq!(main.behind, Some(0));
        assert!(main.truncated);
    }

    #[test]
    fn upstream_cache_tracks_moved_and_deleted_refs_and_skips_unchanged_walks() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        git(path, &["init", "-b", "main"]);
        git(path, &["config", "user.name", "Test Author"]);
        git(path, &["config", "user.email", "author@example.test"]);
        fs::write(path.join("tracked.txt"), "root").unwrap();
        git(path, &["add", "."]);
        git(path, &["commit", "-m", "root"]);
        let root = git(path, &["rev-parse", "HEAD"]);
        let tree = git(path, &["rev-parse", "HEAD^{tree}"]);
        git(
            path,
            &[
                "config",
                "remote.origin.url",
                "https://example.invalid/repo",
            ],
        );
        git(
            path,
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/origin/*",
            ],
        );
        git(path, &["config", "branch.main.remote", "origin"]);
        git(path, &["config", "branch.main.merge", "refs/heads/main"]);
        let local_one = commit_tree(path, &tree, &root, "local one");
        let upstream_one = commit_tree(path, &tree, &root, "upstream one");
        git(path, &["update-ref", "refs/heads/main", &local_one]);
        git(
            path,
            &["update-ref", "refs/remotes/origin/main", &upstream_one],
        );

        let mut cache = UpstreamCache::new();
        let repo = gix::open(path).unwrap();
        let initial = read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut cache).unwrap();
        let main = initial
            .iter()
            .find(|reference| reference.name == "main")
            .unwrap();
        assert_eq!((main.ahead, main.behind), (Some(1), Some(1)));
        assert_eq!(upstream_walk_count(), 2);

        reset_upstream_walk_count();
        let repo = gix::open(path).unwrap();
        read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut cache).unwrap();
        assert_eq!(upstream_walk_count(), 0);

        let local_two = commit_tree(path, &tree, &local_one, "local two");
        git(path, &["update-ref", "refs/heads/main", &local_two]);
        reset_upstream_walk_count();
        let repo = gix::open(path).unwrap();
        let moved_local = read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut cache).unwrap();
        let main = moved_local
            .iter()
            .find(|reference| reference.name == "main")
            .unwrap();
        assert_eq!((main.ahead, main.behind), (Some(2), Some(1)));
        assert_eq!(upstream_walk_count(), 2);

        let upstream_two = commit_tree(path, &tree, &upstream_one, "upstream two");
        git(
            path,
            &["update-ref", "refs/remotes/origin/main", &upstream_two],
        );
        reset_upstream_walk_count();
        let repo = gix::open(path).unwrap();
        let moved_upstream = read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut cache).unwrap();
        let main = moved_upstream
            .iter()
            .find(|reference| reference.name == "main")
            .unwrap();
        assert_eq!((main.ahead, main.behind), (Some(2), Some(2)));
        assert_eq!(upstream_walk_count(), 2);

        git(path, &["branch", "-m", "renamed"]);
        reset_upstream_walk_count();
        let repo = gix::open(path).unwrap();
        let renamed_refs = read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut cache).unwrap();
        let renamed_ref = renamed_refs
            .iter()
            .find(|reference| reference.name == "renamed")
            .unwrap();
        assert_eq!((renamed_ref.ahead, renamed_ref.behind), (Some(2), Some(2)));
        assert_eq!(upstream_walk_count(), 0);

        let operation = read_operation(&repo, &renamed_refs).unwrap();
        let ref_fingerprint = read_ref_fingerprint(&repo).unwrap();
        let repository = Repository {
            path: path.to_path_buf(),
            is_bare: repo.is_bare(),
            state: RwLock::new(RepositoryState {
                refs: renamed_refs,
                upstream_cache: cache.clone(),
                ref_fingerprint,
                operation: operation.0,
                conflicted_files: operation.1,
                stash_conflict: None,
                worktree_status: WorktreeStatus::default(),
                stashes: Vec::new(),
                stash_signature: None,
                snapshot: None,
                generation: 0,
            }),
            refresh_lock: Mutex::new(()),
            watcher: Mutex::new(None),
            closed: AtomicBool::new(false),
        };
        reset_upstream_walk_count();
        assert_eq!(
            repository
                .refresh(WatchChanges {
                    refs: true,
                    status: true,
                    force: false,
                })
                .unwrap(),
            None
        );
        assert_eq!(upstream_walk_count(), 0);

        git(path, &["update-ref", "-d", "refs/remotes/origin/main"]);
        reset_upstream_walk_count();
        let repo = gix::open(path).unwrap();
        let deleted = read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut cache).unwrap();
        let renamed_ref = deleted
            .iter()
            .find(|reference| reference.name == "renamed")
            .unwrap();
        assert!(renamed_ref.upstream_gone);
        assert_eq!(renamed_ref.ahead, None);
        assert_eq!(renamed_ref.behind, None);
        assert!(cache.is_empty());
        assert_eq!(upstream_walk_count(), 0);
    }

    #[test]
    fn upstream_cache_synthetic_cold_warm_and_moved_branch_timings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        git(path, &["init", "-b", "seed"]);
        git(path, &["config", "user.name", "Test Author"]);
        git(path, &["config", "user.email", "author@example.test"]);
        fs::write(path.join("tracked.txt"), "root").unwrap();
        git(path, &["add", "."]);
        git(path, &["commit", "-m", "root"]);
        let root = git(path, &["rev-parse", "HEAD"]);
        let tree = git(path, &["rev-parse", "HEAD^{tree}"]);
        git(
            path,
            &[
                "config",
                "remote.upstream.url",
                "https://example.invalid/repo",
            ],
        );
        git(
            path,
            &[
                "config",
                "remote.upstream.fetch",
                "+refs/heads/*:refs/remotes/upstream/*",
            ],
        );
        let mut local_chain = vec![root.clone()];
        let mut upstream_chain = vec![root.clone()];
        for index in 1..=300 {
            local_chain.push(commit_tree(
                path,
                &tree,
                local_chain.last().unwrap(),
                &format!("local {index}"),
            ));
            upstream_chain.push(commit_tree(
                path,
                &tree,
                upstream_chain.last().unwrap(),
                &format!("upstream {index}"),
            ));
        }

        for index in 0..215 {
            let name = format!("remote-{index:03}");
            git(
                path,
                &[
                    "update-ref",
                    &format!("refs/remotes/upstream/{name}"),
                    &root,
                ],
            );
        }
        for index in 0..35 {
            let branch = format!("bench-{index:03}");
            let tracking = format!("tracked-{index:03}");
            let (local_target, upstream_target) = match index {
                0..12 => (&local_chain[265 + index], &root),
                12..23 => (&root, &upstream_chain[265 + index - 12]),
                _ => (&local_chain[265 + index], &upstream_chain[100 + index - 23]),
            };
            git(
                path,
                &["update-ref", &format!("refs/heads/{branch}"), local_target],
            );
            git(
                path,
                &[
                    "update-ref",
                    &format!("refs/remotes/upstream/{tracking}"),
                    upstream_target,
                ],
            );
            git(
                path,
                &["config", &format!("branch.{branch}.remote"), "upstream"],
            );
            git(
                path,
                &[
                    "config",
                    &format!("branch.{branch}.merge"),
                    &format!("refs/heads/{tracking}"),
                ],
            );
        }
        git(path, &["symbolic-ref", "HEAD", "refs/heads/bench-000"]);
        git(path, &["branch", "-D", "seed"]);

        let repo = gix::open(path).unwrap();
        let mut cache = UpstreamCache::new();
        reset_upstream_walk_count();
        reset_read_profile();
        let started = Instant::now();
        let cold_refs = read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut cache).unwrap();
        let cold = started.elapsed();
        let cold_walks = upstream_walk_count();
        let cold_profile = read_profile();
        assert_eq!(
            cold_refs
                .iter()
                .filter(|reference| reference.kind == "local")
                .count(),
            35
        );
        assert_eq!(cache.len(), 35);

        reset_upstream_walk_count();
        let started = Instant::now();
        let uncached_refs =
            read_refs_with_cache(&repo, MAX_UPSTREAM_WALK, &mut UpstreamCache::new()).unwrap();
        let uncached_no_change = started.elapsed();
        let uncached_walks = upstream_walk_count();
        assert_eq!(uncached_refs, cold_refs);
        assert_eq!(uncached_walks, cold_walks);

        let ref_fingerprint = read_ref_fingerprint(&repo).unwrap();
        let operation = read_operation(&repo, &cold_refs).unwrap();
        let repository = Repository {
            path: path.to_path_buf(),
            is_bare: repo.is_bare(),
            state: RwLock::new(RepositoryState {
                refs: cold_refs.clone(),
                upstream_cache: cache.clone(),
                ref_fingerprint,
                operation: operation.0,
                conflicted_files: operation.1,
                stash_conflict: None,
                worktree_status: WorktreeStatus::default(),
                stashes: Vec::new(),
                stash_signature: None,
                snapshot: None,
                generation: 0,
            }),
            refresh_lock: Mutex::new(()),
            watcher: Mutex::new(None),
            closed: AtomicBool::new(false),
        };

        reset_upstream_walk_count();
        let started = Instant::now();
        assert_eq!(
            repository.refresh(WatchChanges::ALL).unwrap(),
            None,
            "unchanged repository refresh must not emit"
        );
        let warm = started.elapsed();
        assert_eq!(upstream_walk_count(), 0);

        git(
            path,
            &["update-ref", "refs/heads/bench-000", &local_chain[264]],
        );
        reset_upstream_walk_count();
        reset_read_profile();
        let mut moved_cache = repository.state.read().unwrap().upstream_cache.clone();
        let started = Instant::now();
        let moved_refs = read_refs_with_cache(
            &gix::open(path).unwrap(),
            MAX_UPSTREAM_WALK,
            &mut moved_cache,
        )
        .unwrap();
        let moved_read_refs = started.elapsed();
        let moved_read_walks = upstream_walk_count();
        let moved_profile = read_profile();
        assert_eq!(moved_read_walks, 2);
        let moved_branch = moved_refs
            .iter()
            .find(|reference| reference.name == "bench-000")
            .unwrap();
        assert_eq!(
            (moved_branch.ahead, moved_branch.behind),
            (Some(264), Some(0))
        );

        reset_upstream_walk_count();
        let started = Instant::now();
        assert!(repository.refresh(WatchChanges::ALL).unwrap().is_some());
        let moved_refresh = started.elapsed();
        let moved_walks = upstream_walk_count();
        let moved_refs = repository.state.read().unwrap().refs.clone();
        assert_eq!(moved_walks, 2);
        let moved_branch = moved_refs
            .iter()
            .find(|reference| reference.name == "bench-000")
            .unwrap();
        assert_eq!(
            (moved_branch.ahead, moved_branch.behind),
            (Some(264), Some(0))
        );
        assert_eq!(repository.state.read().unwrap().upstream_cache.len(), 35);
        assert_ne!(moved_refs, cold_refs);

        let cpu = fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|contents| {
                contents
                    .lines()
                    .find_map(|line| line.strip_prefix("model name\t: "))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "unknown".into());
        eprintln!(
            "Synthetic 250 remote/35 local upstream refs ({cpu}): cold read_refs {cold:?}; uncached no-change read_refs {uncached_no_change:?} ({uncached_walks} walks); cached warm no-change refresh {warm:?} (0 walks); one branch moved read_refs {moved_read_refs:?} ({moved_read_walks} walks), full moved refresh {moved_refresh:?} ({moved_walks} walks); cold phases ref iteration/config resolution/walks {:?}/{:?}/{:?}, moved read_refs phases {:?}/{:?}/{:?}",
            cold_profile.0,
            cold_profile.1,
            cold_profile.2,
            moved_profile.0,
            moved_profile.1,
            moved_profile.2,
        );
    }
}
