use crate::model::{JobAction, JobFinished, JobId, JobStarted};
use crate::repo::reader::EventSink;
use std::{
    ffi::OsString,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub const JOB_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub const STASH_REF_PLACEHOLDER: &str = "__GITREAL_STASH_REF__";
pub const CREATED_STASH_REF_PLACEHOLDER: &str = "__GITREAL_CREATED_STASH_REF__";
static NEXT_JOB_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_DISCARD_BACKUP_ID: AtomicU64 = AtomicU64::new(1);

pub struct JobSpec {
    pub kind: String,
    pub label: String,
    pub cwd: PathBuf,
    pub args: Vec<String>,
    pub additional_steps: Vec<Vec<String>>,
    pub rollback_steps: Vec<Vec<String>>,
    pub step_labels: Vec<String>,
    pub preconditions: Vec<JobPrecondition>,
    pub action_on_failure: Option<JobAction>,
    pub action_on_success: Option<JobAction>,
    pub discard: Option<DiscardRequest>,
    pub undo_discard: Option<UndoDiscardRequest>,
    pub envs: Vec<(OsString, OsString)>,
    pub success_message: String,
    pub timeout: Duration,
    pub background: bool,
    pub stash_oid: Option<String>,
    pub stash_popped: bool,
    pub stash_message: Option<String>,
    pub capture_stash: bool,
    pub stash_conflict_step: Option<usize>,
    pub allow_unmerged_entries: bool,
    program: OsString,
}

#[derive(Clone, Copy)]
pub struct JobCompletion {
    pub success: bool,
    pub failed_step: usize,
}

pub struct DiscardRequest {
    pub paths: Option<Vec<String>>,
    pub all: bool,
}

pub struct UndoDiscardRequest {
    pub stashes: Vec<String>,
    pub patches: Vec<String>,
}

pub enum JobPrecondition {
    BranchOid { branch: String, expected: String },
    CurrentBranch { branch: String },
    WorkingTreeClean,
    WorkingTreeDirty,
    NoUnmergedEntries,
    HasUnmergedEntries,
    NoConflictMarkers,
    NoStagedConflictMarkers,
    HeadOid { expected: String },
    NoOperation,
    OperationIs { kind: String },
    StashOid { expected: String },
    HeadNotPushed { upstream: String },
}

impl JobSpec {
    pub fn new(
        kind: impl Into<String>,
        label: impl Into<String>,
        cwd: PathBuf,
        args: Vec<String>,
        success_message: impl Into<String>,
    ) -> Self {
        Self {
            kind: kind.into(),
            label: label.into(),
            cwd,
            args,
            additional_steps: Vec::new(),
            rollback_steps: Vec::new(),
            step_labels: Vec::new(),
            preconditions: Vec::new(),
            action_on_failure: None,
            action_on_success: None,
            discard: None,
            undo_discard: None,
            envs: Vec::new(),
            success_message: success_message.into(),
            timeout: JOB_TIMEOUT,
            background: false,
            stash_oid: None,
            stash_popped: false,
            stash_message: None,
            capture_stash: false,
            stash_conflict_step: None,
            allow_unmerged_entries: false,
            program: OsString::from("git"),
        }
    }

    pub fn with_program(mut self, program: impl Into<OsString>) -> Self {
        self.program = program.into();
        self
    }
}

enum QueueMessage {
    Run {
        id: JobId,
        spec: JobSpec,
        cancelled: Arc<AtomicBool>,
        after_job: Box<dyn FnOnce(JobCompletion) + Send>,
    },
}

pub struct JobQueue {
    sender: mpsc::Sender<QueueMessage>,
    cancelled: Arc<AtomicBool>,
    cancellations: Arc<std::sync::Mutex<std::collections::HashMap<JobId, Arc<AtomicBool>>>>,
    pending: Arc<std::sync::atomic::AtomicUsize>,
    pending_fetches: Arc<std::sync::atomic::AtomicUsize>,
    pending_history_operations: Arc<std::sync::atomic::AtomicUsize>,
    all_pending: Arc<std::sync::atomic::AtomicUsize>,
}

struct PendingJob {
    pending: Arc<std::sync::atomic::AtomicUsize>,
    pending_fetches: Arc<std::sync::atomic::AtomicUsize>,
    pending_history_operations: Arc<std::sync::atomic::AtomicUsize>,
    all_pending: Arc<std::sync::atomic::AtomicUsize>,
    is_fetch: bool,
    is_history_operation: bool,
}

impl Drop for PendingJob {
    fn drop(&mut self) {
        self.pending.fetch_sub(1, Ordering::AcqRel);
        if self.is_fetch {
            self.pending_fetches.fetch_sub(1, Ordering::AcqRel);
        }
        if self.is_history_operation {
            self.pending_history_operations
                .fetch_sub(1, Ordering::AcqRel);
        }
        self.all_pending.fetch_sub(1, Ordering::AcqRel);
    }
}

impl JobQueue {
    pub fn new(repo_id: String, event_sink: Arc<dyn EventSink>) -> Self {
        Self::new_with_pending(
            repo_id,
            event_sink,
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        )
    }

    pub fn new_with_pending(
        repo_id: String,
        event_sink: Arc<dyn EventSink>,
        all_pending: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Self {
        Self::new_with_environment(repo_id, event_sink, all_pending, None)
    }

    #[cfg(test)]
    pub(crate) fn new_with_user_environment(
        repo_id: String,
        event_sink: Arc<dyn EventSink>,
        user_environment: crate::shell_env::UserEnvironment,
    ) -> Self {
        Self::new_with_environment(
            repo_id,
            event_sink,
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            Some(user_environment),
        )
    }

    fn new_with_environment(
        repo_id: String,
        event_sink: Arc<dyn EventSink>,
        all_pending: Arc<std::sync::atomic::AtomicUsize>,
        user_environment: Option<crate::shell_env::UserEnvironment>,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let cancellations = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let worker_cancellations = Arc::clone(&cancellations);
        let pending = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_pending = Arc::clone(&pending);
        let pending_fetches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_pending_fetches = Arc::clone(&pending_fetches);
        let pending_history_operations = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_pending_history_operations = Arc::clone(&pending_history_operations);
        let worker_all_pending = Arc::clone(&all_pending);
        let worker_repo_id = repo_id.clone();
        thread::Builder::new()
            .name(format!("git-jobs-{repo_id}"))
            .spawn(move || {
                while let Ok(QueueMessage::Run {
                    id,
                    spec,
                    cancelled: job_cancelled,
                    after_job,
                }) = receiver.recv()
                {
                    let _pending_job = PendingJob {
                        pending: Arc::clone(&worker_pending),
                        pending_fetches: Arc::clone(&worker_pending_fetches),
                        pending_history_operations: Arc::clone(&worker_pending_history_operations),
                        all_pending: Arc::clone(&worker_all_pending),
                        is_fetch: spec.kind == "fetch",
                        is_history_operation: is_operation_in_progress(&spec.kind),
                    };
                    if worker_cancelled.load(Ordering::Acquire) {
                        if let Ok(mut jobs) = worker_cancellations.lock() {
                            jobs.remove(&id);
                        }
                        event_sink.job_finished(JobFinished {
                            job_id: id.clone(),
                            repo_id: worker_repo_id.clone(),
                            kind: spec.kind,
                            label: spec.label,
                            ok: false,
                            message: "Job cancelled because the repository was closed".into(),
                            stderr_tail: String::new(),
                            action: None,
                            background: spec.background,
                        });
                        continue;
                    }

                    event_sink.job_started(JobStarted {
                        job_id: id.clone(),
                        repo_id: worker_repo_id.clone(),
                        kind: spec.kind.clone(),
                        label: spec.label.clone(),
                        background: spec.background,
                    });
                    let result = match (&spec.discard, &spec.undo_discard) {
                        (Some(discard), _) => {
                            run_discard(&spec, discard, user_environment.as_ref(), &job_cancelled)
                        }
                        (_, Some(undo)) => {
                            run_undo_discard(&spec, undo, user_environment.as_ref(), &job_cancelled)
                        }
                        _ => run_git(&spec, user_environment.as_ref(), &job_cancelled),
                    };
                    let completion = match &result {
                        Ok(output) => JobCompletion {
                            success: output.success,
                            failed_step: output.failed_step,
                        },
                        Err(_) => JobCompletion {
                            success: false,
                            failed_step: 0,
                        },
                    };
                    after_job(completion);
                    let (ok, message, stderr_tail, action) = match result {
                        Ok(output) if output.success => {
                            let message = if let Some(message) = output.success_message {
                                message
                            } else if spec.kind == "commit" {
                                let hash = output.stdout.trim();
                                if hash.is_empty() {
                                    "Committed changes".to_owned()
                                } else {
                                    format!("Committed {hash} {}", spec.success_message)
                                }
                            } else {
                                spec.success_message
                            };
                            (
                                true,
                                message,
                                output.stderr_tail,
                                output.action.or_else(|| spec.action_on_success.clone()),
                            )
                        }
                        Ok(output) => {
                            let diagnostic = format!("{}\n{}", output.stdout, output.stderr);
                            let stderr_tail = output_tail(&diagnostic);
                            let conflicts = if is_history_operation(&spec.kind)
                                || spec.stash_oid.is_some()
                                || spec.capture_stash
                            {
                                conflicted_file_count(&spec, user_environment.as_ref())
                            } else {
                                0
                            };
                            if conflicts > 0 {
                                let detected_operation =
                                    crate::repo::history_ops::detect_operation(&spec.cwd)
                                        .ok()
                                        .flatten();
                                let operation = match detected_operation {
                                        Some("rebase") => "Rebase",
                                        Some("merge") => "Merge",
                                        Some("cherry-pick") => "Cherry-pick",
                                        Some("revert") => "Revert",
                                        _ => "Git operation",
                                    };
                                let noun = if conflicts == 1 {
                                    "conflicted file"
                                } else {
                                    "conflicted files"
                                };
                                let action = JobAction {
                                    kind: "open_in_vscode".into(),
                                    label: "Open in VSCode".into(),
                                    payload: serde_json::json!({}),
                                };
                                let message = if spec.capture_stash && output.failed_step == 1 {
                                    format!(
                                        "{operation} stopped: {conflicts} {noun}. Your changes are saved in stash '{}'",
                                        spec.stash_message.as_deref().unwrap_or("Before operation")
                                    )
                                } else if spec.stash_oid.is_some() || spec.capture_stash {
                                    format!("Stash didn't apply cleanly: {conflicts} {noun}")
                                } else if spec.kind == "cherry-pick-no-commit"
                                        && detected_operation.is_none()
                                {
                                    // Git leaves unmerged index entries but no CHERRY_PICK_HEAD
                                    // for `cherry-pick --no-commit`; a conflicted
                                    // `revert --no-commit` does write REVERT_HEAD.
                                    format!(
                                        "Cherry-pick left {conflicts} {noun}; resolve them in WIP"
                                    )
                                } else {
                                    format!("{operation} stopped: {conflicts} {noun}")
                                };
                                (
                                    false,
                                    message,
                                    stderr_tail,
                                    Some(action),
                                )
                            } else {
                                let step = spec
                                    .step_labels
                                    .get(output.failed_step)
                                    .cloned()
                                    .unwrap_or_else(|| spec.label.clone());
                                let message =
                                    friendly_failure(&spec, &diagnostic, output.timed_out);
                                let message = if spec.step_labels.len() > 1 {
                                    format!("{step} failed: {message}")
                                } else {
                                    message
                                };
                                let action = output.action.or_else(|| {
                                    spec.action_on_failure.clone().filter(|action| {
                                        (action.kind == "stash_and_retry"
                                            && is_local_changes_failure(&diagnostic))
                                            || (action.kind == "force_delete"
                                                && diagnostic
                                                    .to_ascii_lowercase()
                                                    .contains("not fully merged"))
                                    })
                                }).or_else(|| {
                                    (spec.kind == "push"
                                        && message == "Push rejected: remote has new commits")
                                        .then(|| JobAction {
                                            kind: "pull_after_push_rejection".into(),
                                            label: "Pull and fast-forward".into(),
                                            payload: serde_json::json!({}),
                                        })
                                });
                                (false, message, stderr_tail, action)
                            }
                        }
                        Err(error) => (false, error, String::new(), None),
                    };
                    let message = redact_credentials(&message);
                    let stderr_tail = redact_credentials(&stderr_tail);
                    if let Ok(mut jobs) = worker_cancellations.lock() {
                        jobs.remove(&id);
                    }
                    event_sink.job_finished(JobFinished {
                        job_id: id.clone(),
                        repo_id: worker_repo_id.clone(),
                        kind: spec.kind,
                        label: spec.label,
                        ok,
                        message,
                        stderr_tail,
                        action,
                        background: spec.background,
                    });
                }
            })
            .expect("failed to start Git job worker");
        Self {
            sender,
            cancelled,
            cancellations,
            pending,
            pending_fetches,
            pending_history_operations,
            all_pending,
        }
    }

    pub fn enqueue(
        &self,
        spec: JobSpec,
        after_job: impl FnOnce(JobCompletion) + Send + 'static,
    ) -> std::io::Result<JobId> {
        let id = format!("job-{}", NEXT_JOB_ID.fetch_add(1, Ordering::Relaxed));
        let job_cancelled = Arc::new(AtomicBool::new(false));
        if let Ok(mut jobs) = self.cancellations.lock() {
            jobs.insert(id.clone(), Arc::clone(&job_cancelled));
        } else {
            return Err(std::io::Error::other(
                "Git job cancellation state unavailable",
            ));
        }
        self.pending.fetch_add(1, Ordering::AcqRel);
        let is_fetch = spec.kind == "fetch";
        if is_fetch {
            self.pending_fetches.fetch_add(1, Ordering::AcqRel);
        }
        let is_history_operation = is_operation_in_progress(&spec.kind);
        if is_history_operation {
            self.pending_history_operations
                .fetch_add(1, Ordering::AcqRel);
        }
        self.all_pending.fetch_add(1, Ordering::AcqRel);
        self.sender
            .send(QueueMessage::Run {
                id: id.clone(),
                spec,
                cancelled: job_cancelled,
                after_job: Box::new(after_job),
            })
            .map_err(|error| {
                if let Ok(mut jobs) = self.cancellations.lock() {
                    jobs.remove(&id);
                }
                self.pending.fetch_sub(1, Ordering::AcqRel);
                if is_fetch {
                    self.pending_fetches.fetch_sub(1, Ordering::AcqRel);
                }
                if is_history_operation {
                    self.pending_history_operations
                        .fetch_sub(1, Ordering::AcqRel);
                }
                self.all_pending.fetch_sub(1, Ordering::AcqRel);
                std::io::Error::other(error.to_string())
            })?;
        Ok(id)
    }

    pub fn is_busy(&self) -> bool {
        self.pending.load(Ordering::Acquire) > 0
    }

    pub fn has_pending_fetch(&self) -> bool {
        self.pending_fetches.load(Ordering::Acquire) > 0
    }

    pub fn has_pending_history_operation(&self) -> bool {
        self.pending_history_operations.load(Ordering::Acquire) > 0
    }

    pub fn cancel_queued(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn cancel_job(&self, job_id: &str) -> bool {
        let Ok(jobs) = self.cancellations.lock() else {
            return false;
        };
        let Some(cancelled) = jobs.get(job_id) else {
            return false;
        };
        cancelled.store(true, Ordering::Release);
        true
    }
}

struct GitOutput {
    success: bool,
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    stderr_tail: String,
    timed_out: bool,
    failed_step: usize,
    action: Option<JobAction>,
    success_message: Option<String>,
}

fn run_git(
    spec: &JobSpec,
    user_environment: Option<&crate::shell_env::UserEnvironment>,
    cancelled: &AtomicBool,
) -> Result<GitOutput, String> {
    for precondition in &spec.preconditions {
        match precondition {
            JobPrecondition::NoUnmergedEntries | JobPrecondition::HasUnmergedEntries => {
                let paths = unmerged_paths(spec, user_environment, cancelled)?;
                let failed = match precondition {
                    JobPrecondition::NoUnmergedEntries => !paths.is_empty(),
                    JobPrecondition::HasUnmergedEntries => paths.is_empty(),
                    _ => unreachable!(),
                };
                if failed {
                    let message = if matches!(precondition, JobPrecondition::NoUnmergedEntries) {
                        format!(
                            "Resolve or undo the {} conflicted file{} first",
                            paths.len(),
                            if paths.len() == 1 { "" } else { "s" }
                        )
                    } else {
                        "There are no conflicted files to resolve".into()
                    };
                    let mut output = precondition_failure(message, None);
                    if matches!(precondition, JobPrecondition::NoUnmergedEntries) {
                        output.action = Some(JobAction {
                            kind: "focus_conflict_banner".into(),
                            label: "Show conflicts".into(),
                            payload: serde_json::json!({}),
                        });
                    }
                    return Ok(output);
                }
                continue;
            }
            JobPrecondition::NoConflictMarkers => {
                let paths = unmerged_paths(spec, user_environment, cancelled)?;
                let markers = conflict_marker_lines(&spec.cwd, &paths);
                if !markers.is_empty() {
                    return Ok(precondition_failure(
                        format!(
                            "Remove conflict markers before marking resolved:\n{}",
                            markers.join("\n")
                        ),
                        None,
                    ));
                }
                continue;
            }
            JobPrecondition::NoStagedConflictMarkers => {
                let result = run_git_args(
                    &spec.program,
                    &spec.cwd,
                    &["diff".into(), "--cached".into(), "--check".into()],
                    spec.timeout,
                    &spec.envs,
                    user_environment,
                    Some(cancelled),
                )?;
                let diagnostic = format!("{}\n{}", result.stdout, result.stderr);
                let markers = staged_conflict_marker_lines(&diagnostic);
                if !markers.is_empty() {
                    return Ok(precondition_failure(
                        format!(
                            "Remove leftover conflict markers before committing:\n{}",
                            markers.join("\n")
                        ),
                        result.exit_code,
                    ));
                }
                if !result.success
                    && diagnostic
                        .lines()
                        .any(|line| line.starts_with("fatal:") || line.starts_with("error:"))
                {
                    return Ok(precondition_failure(
                        "Could not check staged changes for conflict markers".into(),
                        result.exit_code,
                    ));
                }
                continue;
            }
            JobPrecondition::StashOid { expected } => {
                if resolve_stash_ref(spec, expected, user_environment, cancelled)?.is_none() {
                    return Ok(precondition_failure(
                        "That stash changed; refresh".into(),
                        None,
                    ));
                }
                continue;
            }
            _ => {}
        }
        let metadata_failure = match precondition {
            JobPrecondition::NoOperation => crate::repo::history_ops::detect_operation(&spec.cwd)
                .map_err(|error| error.message)?
                .map(|kind| format!("{kind} is already in progress")),
            JobPrecondition::OperationIs { kind } => {
                let actual = crate::repo::history_ops::detect_operation(&spec.cwd)
                    .map_err(|error| error.message)?;
                (actual != Some(kind.as_str()))
                    .then(|| "The Git operation is no longer in progress".to_owned())
            }
            _ => None,
        };
        if let Some(message) = metadata_failure {
            return Ok(precondition_failure(message, None));
        }
        if let JobPrecondition::HeadNotPushed { upstream } = precondition {
            let args = vec![
                "merge-base".into(),
                "--is-ancestor".into(),
                "HEAD".into(),
                upstream.clone(),
            ];
            let result = run_git_args(
                &spec.program,
                &spec.cwd,
                &args,
                spec.timeout,
                &spec.envs,
                user_environment,
                Some(cancelled),
            )?;
            if result.success {
                return Ok(precondition_failure(
                    format!(
                        "This commit is already on {}; amending will require a force push",
                        upstream.strip_prefix("refs/remotes/").unwrap_or(upstream)
                    ),
                    result.exit_code,
                ));
            }
            if result.exit_code != Some(1) {
                return Ok(precondition_failure(
                    "Could not verify whether this commit is already pushed".into(),
                    result.exit_code,
                ));
            }
            continue;
        }
        let (args, expected) = match precondition {
            JobPrecondition::BranchOid { branch, expected } => (
                vec!["rev-parse".into(), format!("refs/heads/{branch}")],
                Some(expected.clone()),
            ),
            JobPrecondition::CurrentBranch { branch } => (
                vec!["symbolic-ref".into(), "--quiet".into(), "HEAD".into()],
                Some(format!("refs/heads/{branch}")),
            ),
            JobPrecondition::WorkingTreeClean => (
                vec![
                    "-c".into(),
                    "core.fsmonitor=false".into(),
                    "status".into(),
                    "--porcelain".into(),
                ],
                Some(String::new()),
            ),
            JobPrecondition::WorkingTreeDirty => (
                vec![
                    "-c".into(),
                    "core.fsmonitor=false".into(),
                    "status".into(),
                    "--porcelain".into(),
                ],
                None,
            ),
            JobPrecondition::HeadOid { expected } => (
                vec!["rev-parse".into(), "HEAD".into()],
                Some(expected.clone()),
            ),
            JobPrecondition::NoOperation
            | JobPrecondition::OperationIs { .. }
            | JobPrecondition::NoUnmergedEntries
            | JobPrecondition::HasUnmergedEntries
            | JobPrecondition::NoConflictMarkers
            | JobPrecondition::NoStagedConflictMarkers
            | JobPrecondition::StashOid { .. }
            | JobPrecondition::HeadNotPushed { .. } => continue,
        };
        let result = run_git_args(
            &spec.program,
            &spec.cwd,
            &args,
            spec.timeout,
            &spec.envs,
            user_environment,
            Some(cancelled),
        )?;
        let actual = result.stdout.trim_end();
        let satisfied = match precondition {
            JobPrecondition::WorkingTreeClean => result.success && actual.is_empty(),
            JobPrecondition::WorkingTreeDirty => result.success && !actual.is_empty(),
            _ => result.success && expected.as_deref() == Some(actual.trim()),
        };
        if !satisfied {
            let message = match precondition {
                JobPrecondition::BranchOid { .. } => {
                    "Local branch changed since the operation was requested".into()
                }
                JobPrecondition::CurrentBranch { .. } => {
                    "The checked-out branch changed since the operation was requested".into()
                }
                JobPrecondition::WorkingTreeClean => "The working tree is not clean".into(),
                JobPrecondition::WorkingTreeDirty => {
                    "The working tree is clean; refresh and retry".into()
                }
                JobPrecondition::HeadOid { .. } => {
                    "HEAD changed since the operation was requested".into()
                }
                JobPrecondition::NoOperation
                | JobPrecondition::OperationIs { .. }
                | JobPrecondition::NoUnmergedEntries
                | JobPrecondition::HasUnmergedEntries
                | JobPrecondition::NoConflictMarkers
                | JobPrecondition::NoStagedConflictMarkers
                | JobPrecondition::StashOid { .. }
                | JobPrecondition::HeadNotPushed { .. } => {
                    unreachable!()
                }
            };
            return Ok(precondition_failure(message, result.exit_code));
        }
    }

    let mut steps = Vec::with_capacity(spec.additional_steps.len() + 1);
    steps.push(spec.args.clone());
    steps.extend(spec.additional_steps.iter().cloned());
    let mut last_output = None;
    let mut created_stash_oid = None;
    for (index, args) in steps.iter().enumerate() {
        let previous_stash_oid = if spec.capture_stash && index == 0 {
            stash_head_oid(spec, user_environment, cancelled)?
        } else {
            None
        };
        let mut resolved_args = args.clone();
        for argument in &mut resolved_args {
            if argument == STASH_REF_PLACEHOLDER {
                let expected = spec
                    .stash_oid
                    .as_deref()
                    .ok_or_else(|| "That stash changed; refresh".to_owned())?;
                *argument = resolve_stash_ref(spec, expected, user_environment, cancelled)?
                    .ok_or_else(|| "That stash changed; refresh".to_owned())?;
            } else if argument == CREATED_STASH_REF_PLACEHOLDER {
                let expected = created_stash_oid.as_deref().ok_or_else(|| {
                    "The saved changes could not be found in the stash list".to_owned()
                })?;
                *argument = resolve_stash_ref(spec, expected, user_environment, cancelled)?
                    .ok_or_else(|| {
                        "The saved changes could not be found in the stash list".to_owned()
                    })?;
            }
        }
        let output = run_git_args(
            &spec.program,
            &spec.cwd,
            &resolved_args,
            spec.timeout,
            &spec.envs,
            user_environment,
            Some(cancelled),
        )?;
        if !output.success {
            let mut output = output;
            if index > 0 {
                for rollback_args in &spec.rollback_steps {
                    match run_git_args(
                        &spec.program,
                        &spec.cwd,
                        rollback_args,
                        spec.timeout,
                        &spec.envs,
                        user_environment,
                        Some(cancelled),
                    ) {
                        Ok(rollback) if rollback.success => {}
                        Ok(rollback) => {
                            let detail = rollback
                                .stderr
                                .lines()
                                .rev()
                                .find(|line| !line.trim().is_empty())
                                .unwrap_or("unknown error");
                            output.stderr.push_str(&format!(
                                "\nRollback failed; the remote branch may still be deleted: {detail}"
                            ));
                            output.stderr_tail = output
                                .stderr
                                .lines()
                                .rev()
                                .take(20)
                                .collect::<Vec<_>>()
                                .into_iter()
                                .rev()
                                .collect::<Vec<_>>()
                                .join("\n");
                            break;
                        }
                        Err(error) => {
                            output.stderr.push_str(&format!(
                                "\nRollback failed; the remote branch may still be deleted: {error}"
                            ));
                            output.stderr_tail = output
                                .stderr
                                .lines()
                                .rev()
                                .take(20)
                                .collect::<Vec<_>>()
                                .into_iter()
                                .rev()
                                .collect::<Vec<_>>()
                                .join("\n");
                            break;
                        }
                    }
                }
            }
            return Ok(GitOutput {
                failed_step: index,
                action: None,
                success_message: None,
                ..output
            });
        }
        if spec.capture_stash && index == 0 {
            let current_stash_oid = stash_head_oid(spec, user_environment, cancelled)?;
            if current_stash_oid == previous_stash_oid {
                return Ok(precondition_failure(
                    "Git did not save the working tree in a stash".into(),
                    Some(1),
                ));
            }
            created_stash_oid = current_stash_oid;
        }
        last_output = Some(output);
    }
    Ok(last_output.unwrap_or(GitOutput {
        success: true,
        exit_code: Some(0),
        stdout: String::new(),
        stderr: String::new(),
        stderr_tail: String::new(),
        timed_out: false,
        failed_step: 0,
        action: None,
        success_message: None,
    }))
}

fn run_discard(
    spec: &JobSpec,
    discard: &DiscardRequest,
    user_environment: Option<&crate::shell_env::UserEnvironment>,
    cancelled: &AtomicBool,
) -> Result<GitOutput, String> {
    let status = crate::repo::worktree::read_worktree_status(&spec.cwd, false)
        .map_err(|error| error.message)?;
    let requested = discard.paths.clone().unwrap_or_else(|| {
        status
            .unstaged
            .iter()
            .chain(status.untracked.iter())
            .map(|file| file.path.clone())
            .collect()
    });
    let mut tracked = Vec::new();
    let mut renamed = Vec::new();
    let mut untracked = Vec::new();
    let mut skipped = Vec::new();
    if discard.all && status.truncated {
        skipped.push(
            "additional changes beyond the 5,000-entry status limit were not included".into(),
        );
    }
    for path in requested {
        if status.conflicted.iter().any(|file| file.path == path) {
            skipped.push(format!("{path} (conflicted)"));
        } else if status.untracked.iter().any(|file| file.path == path) {
            untracked.push(path);
        } else if let Some(file) = status.unstaged.iter().find(|file| file.path == path) {
            if matches!(file.kind.as_str(), "modified" | "deleted" | "typechange") {
                tracked.push(path);
            } else if file.kind == "renamed" {
                renamed.push(path);
            } else {
                skipped.push(format!("{path} (unsupported change state)"));
            }
        } else {
            skipped.push(format!("{path} (no longer unstaged)"));
        }
    }
    tracked.sort();
    tracked.dedup();
    renamed.sort();
    renamed.dedup();
    untracked.sort();
    untracked.dedup();
    if tracked.is_empty() && renamed.is_empty() && untracked.is_empty() {
        return Ok(precondition_failure(
            format!("Nothing discarded. Skipped: {}", skipped.join(", ")),
            None,
        ));
    }

    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let count = tracked.len() + renamed.len() + untracked.len();
    let noun = if count == 1 { "file" } else { "files" };
    let message = format!("gitreal: discarded {count} {noun} {timestamp}");
    let mut stashes = Vec::new();
    let mut patches = Vec::new();
    let mut discarded_count = 0;
    let mut discarded_paths = Vec::new();
    if !tracked.is_empty() {
        match stash_group(
            spec,
            &tracked,
            &["--keep-index"],
            &message,
            user_environment,
            cancelled,
        ) {
            Ok(Some(oid)) => {
                stashes.push(oid);
                discarded_count += tracked.len();
                discarded_paths.extend(tracked.iter().cloned());
            }
            Ok(None) => skipped.extend(
                tracked
                    .iter()
                    .map(|path| format!("{path} (no longer changed)")),
            ),
            Err(_) => skipped.extend(
                tracked
                    .iter()
                    .map(|path| format!("{path} (Git could not save a backup)")),
            ),
        }
    }
    if !renamed.is_empty() {
        match patch_group(spec, &renamed, user_environment, cancelled) {
            Ok(Some(patch)) => {
                patches.push(patch);
                discarded_count += renamed.len();
                discarded_paths.extend(renamed.iter().cloned());
            }
            Ok(None) => skipped.extend(
                renamed
                    .iter()
                    .map(|path| format!("{path} (no longer changed)")),
            ),
            Err(_) => skipped.extend(
                renamed
                    .iter()
                    .map(|path| format!("{path} (Git could not save a backup)")),
            ),
        }
    }
    if !untracked.is_empty() {
        match stash_group(
            spec,
            &untracked,
            &["--include-untracked"],
            &message,
            user_environment,
            cancelled,
        ) {
            Ok(Some(oid)) => {
                stashes.push(oid);
                discarded_count += untracked.len();
                discarded_paths.extend(untracked.iter().cloned());
            }
            Ok(None) => skipped.extend(
                untracked
                    .iter()
                    .map(|path| format!("{path} (no longer untracked)")),
            ),
            Err(_) => skipped.extend(
                untracked
                    .iter()
                    .map(|path| format!("{path} (Git could not save a backup)")),
            ),
        }
    }
    if stashes.is_empty() && patches.is_empty() {
        return Ok(precondition_failure(
            format!(
                "Nothing discarded. Paths changed state before discard: {}",
                skipped.join(", ")
            ),
            None,
        ));
    }
    let discarded_noun = if discarded_count == 1 {
        "file"
    } else {
        "files"
    };
    let mut success_message = format!("Discarded {discarded_count} {discarded_noun}");
    if !skipped.is_empty() {
        success_message.push_str(&format!(". Skipped: {}", skipped.join(", ")));
    }
    Ok(GitOutput {
        success: true,
        exit_code: Some(0),
        stdout: String::new(),
        stderr: String::new(),
        stderr_tail: String::new(),
        timed_out: false,
        failed_step: 0,
        action: Some(JobAction {
            kind: "undo_discard".into(),
            label: "Undo".into(),
            payload: serde_json::json!({
                "stashes": stashes,
                "patches": patches,
                "paths": discarded_paths
            }),
        }),
        success_message: Some(success_message),
    })
}

fn patch_group(
    spec: &JobSpec,
    paths: &[String],
    user_environment: Option<&crate::shell_env::UserEnvironment>,
    cancelled: &AtomicBool,
) -> Result<Option<String>, String> {
    let mut diff_args = vec![
        "--literal-pathspecs".into(),
        "diff".into(),
        "--binary".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
        "--".into(),
    ];
    diff_args.extend(paths.iter().cloned());
    let diff = run_git_args(
        &spec.program,
        &spec.cwd,
        &diff_args,
        spec.timeout,
        &spec.envs,
        user_environment,
        Some(cancelled),
    )?;
    if !diff.success {
        return Err(diff.stderr_tail);
    }
    if diff.stdout.is_empty() {
        return Ok(None);
    }
    let repository = gix::open(&spec.cwd).map_err(|error| error.to_string())?;
    let backup_dir = repository.git_dir().join("gitreal").join("discarded");
    fs::create_dir_all(&backup_dir).map_err(|error| error.to_string())?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = format!(
        "{timestamp:x}{:x}",
        NEXT_DISCARD_BACKUP_ID.fetch_add(1, Ordering::Relaxed)
    );
    let backup_path = backup_dir.join(format!("{id}.patch"));
    let mut backup = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&backup_path)
        .map_err(|error| error.to_string())?;
    backup
        .write_all(diff.stdout.as_bytes())
        .map_err(|error| error.to_string())?;
    let mut restore_args = vec![
        "--literal-pathspecs".into(),
        "restore".into(),
        "--worktree".into(),
        "--".into(),
    ];
    restore_args.extend(paths.iter().cloned());
    let restore = run_git_args(
        &spec.program,
        &spec.cwd,
        &restore_args,
        spec.timeout,
        &spec.envs,
        user_environment,
        Some(cancelled),
    )?;
    if !restore.success {
        let _ = fs::remove_file(backup_path);
        return Err(restore.stderr_tail);
    }
    Ok(Some(id))
}

fn run_undo_discard(
    spec: &JobSpec,
    undo: &UndoDiscardRequest,
    user_environment: Option<&crate::shell_env::UserEnvironment>,
    cancelled: &AtomicBool,
) -> Result<GitOutput, String> {
    let mut step = 0;
    let mut last_output = None;
    for stash in &undo.stashes {
        let output = run_git_args(
            &spec.program,
            &spec.cwd,
            &["stash".into(), "apply".into(), stash.clone()],
            spec.timeout,
            &spec.envs,
            user_environment,
            Some(cancelled),
        )?;
        if !output.success {
            return Ok(GitOutput {
                failed_step: step,
                action: None,
                success_message: None,
                ..output
            });
        }
        last_output = Some(output);
        step += 1;
    }
    if !undo.patches.is_empty() {
        let repository = gix::open(&spec.cwd).map_err(|error| error.to_string())?;
        for patch in &undo.patches {
            let patch_path = repository
                .git_dir()
                .join("gitreal")
                .join("discarded")
                .join(format!("{patch}.patch"));
            let output = run_git_args(
                &spec.program,
                &spec.cwd,
                &[
                    "apply".into(),
                    "--binary".into(),
                    "--".into(),
                    patch_path.to_string_lossy().into_owned(),
                ],
                spec.timeout,
                &spec.envs,
                user_environment,
                Some(cancelled),
            )?;
            if !output.success {
                return Ok(GitOutput {
                    failed_step: step,
                    action: None,
                    success_message: None,
                    ..output
                });
            }
            last_output = Some(output);
            step += 1;
        }
    }
    Ok(last_output.unwrap_or(GitOutput {
        success: true,
        exit_code: Some(0),
        stdout: String::new(),
        stderr: String::new(),
        stderr_tail: String::new(),
        timed_out: false,
        failed_step: 0,
        action: None,
        success_message: None,
    }))
}

fn stash_group(
    spec: &JobSpec,
    paths: &[String],
    options: &[&str],
    message: &str,
    user_environment: Option<&crate::shell_env::UserEnvironment>,
    cancelled: &AtomicBool,
) -> Result<Option<String>, String> {
    let previous_output = run_git_args(
        &spec.program,
        &spec.cwd,
        &["rev-parse".into(), "--verify".into(), "refs/stash".into()],
        spec.timeout,
        &spec.envs,
        user_environment,
        Some(cancelled),
    )?;
    let previous = previous_output
        .success
        .then(|| previous_output.stdout.trim().to_owned());
    let mut args = vec!["--literal-pathspecs".into(), "stash".into(), "push".into()];
    args.extend(options.iter().map(|option| (*option).to_owned()));
    args.extend(["-m".into(), message.into(), "--".into()]);
    args.extend(paths.iter().cloned());
    let result = run_git_args(
        &spec.program,
        &spec.cwd,
        &args,
        spec.timeout,
        &spec.envs,
        user_environment,
        Some(cancelled),
    )?;
    if !result.success {
        return Err(result.stderr_tail);
    }
    let current = run_git_args(
        &spec.program,
        &spec.cwd,
        &["rev-parse".into(), "--verify".into(), "refs/stash".into()],
        spec.timeout,
        &spec.envs,
        user_environment,
        Some(cancelled),
    )?;
    if !current.success {
        return Ok(None);
    }
    let oid = current.stdout.trim().to_owned();
    Ok((Some(oid.clone()) != previous).then_some(oid))
}

fn precondition_failure(message: String, exit_code: Option<i32>) -> GitOutput {
    GitOutput {
        success: false,
        exit_code,
        stderr: message,
        stderr_tail: String::new(),
        stdout: String::new(),
        timed_out: false,
        failed_step: 0,
        action: None,
        success_message: None,
    }
}

fn unmerged_paths(
    spec: &JobSpec,
    user_environment: Option<&crate::shell_env::UserEnvironment>,
    cancelled: &AtomicBool,
) -> Result<Vec<String>, String> {
    let output = run_git_args(
        &spec.program,
        &spec.cwd,
        &[
            "diff".into(),
            "--name-only".into(),
            "--diff-filter=U".into(),
            "-z".into(),
        ],
        spec.timeout,
        &spec.envs,
        user_environment,
        Some(cancelled),
    )?;
    if !output.success {
        return Err(output.stderr);
    }
    Ok(output
        .stdout
        .as_bytes()
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

fn resolve_stash_ref(
    spec: &JobSpec,
    expected_oid: &str,
    user_environment: Option<&crate::shell_env::UserEnvironment>,
    cancelled: &AtomicBool,
) -> Result<Option<String>, String> {
    let output = run_git_args(
        &spec.program,
        &spec.cwd,
        &["stash".into(), "list".into(), "--format=%H".into()],
        spec.timeout,
        &spec.envs,
        user_environment,
        Some(cancelled),
    )?;
    if !output.success {
        return Err(output.stderr);
    }
    Ok(output
        .stdout
        .lines()
        .position(|oid| oid.eq_ignore_ascii_case(expected_oid))
        .map(|index| format!("stash@{{{index}}}")))
}

fn stash_head_oid(
    spec: &JobSpec,
    user_environment: Option<&crate::shell_env::UserEnvironment>,
    cancelled: &AtomicBool,
) -> Result<Option<String>, String> {
    let output = run_git_args(
        &spec.program,
        &spec.cwd,
        &["rev-parse".into(), "--verify".into(), "refs/stash".into()],
        spec.timeout,
        &spec.envs,
        user_environment,
        Some(cancelled),
    )?;
    Ok(output.success.then(|| output.stdout.trim().to_owned()))
}

fn conflict_marker_lines(cwd: &Path, paths: &[String]) -> Vec<String> {
    let mut markers = Vec::new();
    for path in paths {
        let full_path = cwd.join(path);
        if !matches!(
            fs::symlink_metadata(&full_path).map(|metadata| metadata.file_type().is_file()),
            Ok(true)
        ) {
            continue;
        }
        let Ok(contents) = fs::read(full_path) else {
            continue;
        };
        for (index, line) in contents.split(|byte| *byte == b'\n').enumerate() {
            if line.starts_with(b"<<<<<<<")
                || line.starts_with(b"=======")
                || line.starts_with(b">>>>>>>")
            {
                markers.push(format!("{path}:{}", index + 1));
            }
        }
    }
    markers
}

fn staged_conflict_marker_lines(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let location = line.strip_suffix(": leftover conflict marker")?;
            let (path, line_number) = location.rsplit_once(':')?;
            (!path.is_empty() && line_number.parse::<usize>().is_ok())
                .then(|| format!("{path}:{line_number}"))
        })
        .collect()
}

fn output_tail(output: &str) -> String {
    output
        .lines()
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_history_operation(kind: &str) -> bool {
    matches!(
        kind,
        "pull"
            | "merge"
            | "rebase"
            | "cherry-pick"
            | "revert"
            | "cherry-pick-no-commit"
            | "revert-no-commit"
            | "continue-operation"
            | "skip-operation"
    )
}

fn is_operation_in_progress(kind: &str) -> bool {
    matches!(
        kind,
        "merge"
            | "rebase"
            | "cherry-pick"
            | "revert"
            | "cherry-pick-no-commit"
            | "revert-no-commit"
            | "continue-operation"
            | "abort-operation"
            | "skip-operation"
    )
}

fn conflicted_file_count(
    spec: &JobSpec,
    user_environment: Option<&crate::shell_env::UserEnvironment>,
) -> usize {
    let args = ["diff", "--name-only", "--diff-filter=U", "-z"].map(str::to_owned);
    run_git_args(
        &spec.program,
        &spec.cwd,
        &args,
        spec.timeout,
        &spec.envs,
        user_environment,
        None,
    )
    .ok()
    .filter(|output| output.success)
    .map(|output| {
        output
            .stdout
            .as_bytes()
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .count()
    })
    .unwrap_or(0)
}

fn run_git_args(
    program: &OsString,
    cwd: &PathBuf,
    args: &[String],
    timeout: Duration,
    envs: &[(OsString, OsString)],
    user_environment: Option<&crate::shell_env::UserEnvironment>,
    cancelled: Option<&AtomicBool>,
) -> Result<GitOutput, String> {
    let mut command = Command::new(program);
    if let Some(user_environment) = user_environment {
        crate::shell_env::apply_user_env_from(&mut command, user_environment);
    } else {
        crate::shell_env::apply_user_env(&mut command);
    }
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.envs(envs.iter().cloned());
    crate::shell_env::apply_git_overrides(
        &mut command,
        envs.iter()
            .any(|(key, value)| key == "GIT_EDITOR" && value == "true"),
    );
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start Git: {error}"))?;

    let Some(mut stdout) = child.stdout.take() else {
        terminate_child(&mut child);
        return Err("Could not capture Git output".to_owned());
    };
    let Some(mut stderr) = child.stderr.take() else {
        terminate_child(&mut child);
        return Err("Could not capture Git errors".to_owned());
    };
    let (output_sender, output_receiver) = mpsc::channel();
    let stdout_sender = output_sender.clone();
    let stdout_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        let _ = stdout_sender.send((true, bytes));
    });
    let stderr_sender = output_sender.clone();
    let stderr_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        let _ = stderr_sender.send((false, bytes));
    });
    drop(output_sender);

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut was_cancelled = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None)
                if Instant::now() < deadline
                    && !cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) =>
            {
                thread::sleep(Duration::from_millis(25))
            }
            Ok(None) => {
                was_cancelled = cancelled.is_some_and(|flag| flag.load(Ordering::Acquire));
                timed_out = !was_cancelled;
                terminate_child(&mut child);
                break child
                    .wait()
                    .map_err(|error| format!("Could not stop Git: {error}"))?;
            }
            Err(error) => {
                terminate_child(&mut child);
                return Err(format!("Could not wait for Git: {error}"));
            }
        }
    };

    let mut captured_stdout = None;
    let mut captured_stderr = None;
    let output_deadline = if timed_out || was_cancelled {
        Instant::now() + Duration::from_millis(250)
    } else {
        deadline
    };
    while captured_stdout.is_none() || captured_stderr.is_none() {
        let remaining = output_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            timed_out = true;
            terminate_child(&mut child);
            break;
        }
        match output_receiver.recv_timeout(remaining) {
            Ok((true, output)) => captured_stdout = Some(output),
            Ok((false, output)) => captured_stderr = Some(output),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                timed_out = true;
                terminate_child(&mut child);
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if captured_stdout.is_some() && captured_stderr.is_some() {
        stdout_reader
            .join()
            .map_err(|_| "Git output reader stopped unexpectedly".to_owned())?;
        stderr_reader
            .join()
            .map_err(|_| "Git error reader stopped unexpectedly".to_owned())?;
    }
    let captured_stdout = captured_stdout.unwrap_or_default();
    let stderr = captured_stderr.unwrap_or_default();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    let stderr = if was_cancelled {
        format!("Job cancelled\n{stderr}")
    } else {
        stderr
    };
    let stderr_tail = stderr
        .lines()
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    Ok(GitOutput {
        success: status.success() && !timed_out && !was_cancelled,
        exit_code: status.code(),
        stdout: String::from_utf8_lossy(&captured_stdout).into_owned(),
        stderr,
        stderr_tail,
        timed_out,
        failed_step: 0,
        action: None,
        success_message: None,
    })
}

fn is_local_changes_failure(stderr: &str) -> bool {
    let text = stderr.to_ascii_lowercase();
    text.contains("local changes") || text.contains("would be overwritten")
}

fn terminate_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let _ = unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn redact_credentials(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut redacted = String::with_capacity(text.len());
    let mut cursor = 0;

    while cursor < bytes.len() {
        let start = cursor;
        if bytes[cursor].is_ascii_alphabetic() {
            let mut scheme_end = cursor + 1;
            while scheme_end < bytes.len()
                && (bytes[scheme_end].is_ascii_alphanumeric()
                    || matches!(bytes[scheme_end], b'+' | b'.' | b'-'))
            {
                scheme_end += 1;
            }
            if bytes.get(scheme_end..scheme_end + 3) == Some(b"://") {
                let authority_start = scheme_end + 3;
                let mut authority_end = authority_start;
                while authority_end < bytes.len()
                    && !matches!(
                        bytes[authority_end],
                        b'/' | b'?'
                            | b'#'
                            | b' '
                            | b'\t'
                            | b'\n'
                            | b'\r'
                            | b'"'
                            | b'\''
                            | b'<'
                            | b'>'
                    )
                {
                    authority_end += 1;
                }
                if let Some(at) = text[authority_start..authority_end].rfind('@') {
                    let host_start = authority_start + at + 1;
                    if host_start < authority_end {
                        redacted.push_str(&text[start..authority_start]);
                        redacted.push_str("***@");
                        redacted.push_str(&text[host_start..authority_end]);
                        cursor = authority_end;
                        continue;
                    }
                }
            }
        }
        let character = text[cursor..]
            .chars()
            .next()
            .expect("cursor is within text");
        redacted.push(character);
        cursor += character.len_utf8();
    }

    redacted
}

fn friendly_failure(spec: &JobSpec, stderr: &str, timed_out: bool) -> String {
    if timed_out {
        return "Git operation timed out".into();
    }
    let text = stderr.to_ascii_lowercase();
    if spec.kind == "commit"
        && (text.contains("nothing to commit") || text.contains("nothing added to commit"))
    {
        "Nothing staged to commit".into()
    } else if spec.kind == "commit"
        && (text.contains("please tell me who you are")
            || text.contains("unable to auto-detect email address")
            || text.contains("user.name")
            || text.contains("user.email"))
    {
        "Git author identity is not configured; set user.name and user.email".into()
    } else if spec.kind == "commit"
        && (text.contains("hook declined")
            || text.contains("hook rejected")
            || text.contains("pre-commit hook")
            || text.contains("hook"))
    {
        "Commit hook rejected the commit; see details for hook output".into()
    } else if spec.kind == "commit"
        && (text.contains("gpg failed")
            || text.contains("signing failed")
            || text.contains("failed to sign")
            || text.contains("ssh signing"))
    {
        "Commit signing failed; check your signing configuration".into()
    } else if matches!(
        spec.kind.as_str(),
        "checkout" | "checkout-remote" | "checkout-commit"
    ) && is_local_changes_failure(stderr)
    {
        "Checkout blocked by local changes; stash them to continue".into()
    } else if text.contains("authentication failed")
        || text.contains("could not read username")
        || text.contains("permission denied (publickey)")
        || text.contains("invalid username or password")
    {
        "Authentication failed; check your Git credentials".into()
    } else if spec.kind == "pull"
        && (text.contains("not possible to fast-forward")
            || text.contains("divergent branches")
            || text.contains("have diverged"))
    {
        "Branch has diverged from upstream; merge or rebase instead".into()
    } else if spec.kind == "force-push"
        && (text.contains("stale info") || text.contains("force-with-lease"))
    {
        "Force push rejected: remote changed since Gitreal last read it".into()
    } else if text.contains("non-fast-forward")
        || text.contains("[rejected]")
        || text.contains("fetch first")
    {
        "Push rejected: remote has new commits".into()
    } else if text.contains("no upstream")
        || text.contains("no tracking information")
        || text.contains("has no upstream branch")
    {
        "No upstream configured for this branch".into()
    } else if text.contains("network is unreachable")
        || text.contains("could not resolve host")
        || text.contains("failed to connect")
        || text.contains("connection refused")
    {
        "Network unreachable; check your connection and remote".into()
    } else if spec
        .preconditions
        .iter()
        .any(|condition| matches!(condition, JobPrecondition::WorkingTreeClean))
        && text.contains("working tree is not clean")
    {
        if spec.kind == "rebase" {
            "Rebase refused: the working tree is not clean; stash changes first".into()
        } else {
            "Reset refused: the working tree is not clean".into()
        }
    } else {
        stderr
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("Git operation failed")
            .trim()
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{JobFinished, JobStarted, RepoChanged, RepoError};
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        sync::mpsc::{self, Receiver},
    };

    enum RecordedJobEvent {
        Started(JobStarted),
        Finished(JobFinished),
    }

    struct Recorder(mpsc::Sender<RecordedJobEvent>);

    impl EventSink for Recorder {
        fn repo_changed(&self, _: RepoChanged) {}
        fn repo_error(&self, _: RepoError) {}
        fn job_started(&self, event: JobStarted) {
            let _ = self.0.send(RecordedJobEvent::Started(event));
        }
        fn job_finished(&self, event: JobFinished) {
            let _ = self.0.send(RecordedJobEvent::Finished(event));
        }
    }

    fn sink() -> (Arc<dyn EventSink>, Receiver<RecordedJobEvent>) {
        let (sender, receiver) = mpsc::channel();
        (Arc::new(Recorder(sender)), receiver)
    }

    fn slow_spec(delay: &str) -> JobSpec {
        let mut spec = JobSpec::new(
            "test",
            "Test job",
            std::env::current_dir().unwrap(),
            vec!["-c".into(), format!("exec sleep {delay}")],
            "Done",
        );
        spec.program = OsString::from("sh");
        spec.timeout = Duration::from_secs(3);
        spec
    }

    fn receive_finished(receiver: &Receiver<RecordedJobEvent>) -> JobFinished {
        loop {
            match receiver.recv_timeout(Duration::from_secs(5)).unwrap() {
                RecordedJobEvent::Finished(event) => return event,
                RecordedJobEvent::Started(_) => {}
            }
        }
    }

    #[test]
    fn commit_hook_uses_the_resolved_shell_path() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("repo");
        fs::create_dir(&path).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(&path)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--quiet"]);
        git(&["config", "user.name", "Shell Environment Test"]);
        git(&["config", "user.email", "shell-env@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        fs::write(path.join("tracked.txt"), "content").unwrap();
        git(&["add", "tracked.txt"]);

        let fake_bin = directory.path().join("fake-bin");
        fs::create_dir(&fake_bin).unwrap();
        let marker = directory.path().join("hook-ran");
        let command = fake_bin.join("shell-only-command");
        fs::write(
            &command,
            format!(
                "#!/bin/sh\n[ \"$FOO\" = bar ] || exit 1\nprintf ran > '{}'\n",
                marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&command, fs::Permissions::from_mode(0o755)).unwrap();
        let hook = path.join(".git/hooks/pre-commit");
        fs::write(&hook, "#!/bin/sh\nshell-only-command\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

        let base = [(OsString::from("PATH"), std::env::var_os("PATH").unwrap())]
            .into_iter()
            .collect();
        let shell_dir = tempfile::tempdir().unwrap();
        let shell = shell_dir.path().join("test-shell");
        fs::write(
            &shell,
            format!(
                "#!/bin/bash\nprintf 'startup noise\\n'\nexport PATH=\"{}:$PATH\" FOO=bar\nexec /bin/bash --noprofile --norc -c \"$4\"\n",
                fake_bin.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
        let resolved =
            crate::shell_env::resolve_environment(shell.as_os_str(), &base, Duration::from_secs(2))
                .unwrap();
        let user_environment = crate::shell_env::UserEnvironment::from_map(resolved);

        let (sink, receiver) = sink();
        let queue =
            JobQueue::new_with_user_environment("shell-env-hook".into(), sink, user_environment);
        queue
            .enqueue(
                JobSpec::new(
                    "commit",
                    "Commit",
                    path,
                    vec!["commit".into(), "-m".into(), "test hook".into()],
                    "Committed",
                ),
                |_| {},
            )
            .unwrap();
        let finished = receive_finished(&receiver);
        assert!(finished.ok, "{}", finished.message);
        assert_eq!(fs::read_to_string(marker).unwrap(), "ran");
    }

    #[test]
    fn failure_messages_are_friendly_for_common_git_errors() {
        let spec = JobSpec::new("pull", "Pull main", PathBuf::new(), vec![], "Pulled main");
        assert_eq!(
            friendly_failure(
                &spec,
                "fatal: Not possible to fast-forward, aborting.",
                false
            ),
            "Branch has diverged from upstream; merge or rebase instead"
        );
        assert_eq!(
            friendly_failure(&spec, "fatal: Authentication failed", false),
            "Authentication failed; check your Git credentials"
        );
    }

    #[test]
    fn rejected_push_offers_pull_only_for_new_remote_commits() {
        let push = JobSpec::new("push", "Push main", PathBuf::new(), vec![], "Pushed main");
        let pull = JobSpec::new("pull", "Pull main", PathBuf::new(), vec![], "Pulled main");
        for stderr in [
            " ! [rejected] main -> main (non-fast-forward)",
            "error: failed to push some refs; fetch first",
        ] {
            let message = friendly_failure(&push, stderr, false);
            assert_eq!(message, "Push rejected: remote has new commits");
            assert_eq!(friendly_failure(&pull, stderr, false), message);
        }
        assert_eq!(
            friendly_failure(&push, "remote: permission denied", false),
            "remote: permission denied"
        );
    }

    #[test]
    fn timeout_failure_is_reported() {
        let spec = JobSpec::new("fetch", "Fetch", PathBuf::new(), vec![], "Fetched");
        assert_eq!(friendly_failure(&spec, "", true), "Git operation timed out");
    }

    #[test]
    fn individual_running_jobs_can_be_cancelled_and_reaped() {
        let (sink, receiver) = sink();
        let queue = JobQueue::new("repo-test".into(), sink);
        let job_id = queue.enqueue(slow_spec("5"), |_| {}).unwrap();
        match receiver.recv_timeout(Duration::from_secs(2)).unwrap() {
            RecordedJobEvent::Started(event) => assert_eq!(event.job_id, job_id),
            RecordedJobEvent::Finished(_) => panic!("job finished before it started"),
        }
        assert!(queue.cancel_job(&job_id));
        let finished = receive_finished(&receiver);
        assert!(!finished.ok);
        assert!(finished.message.contains("cancelled"));
        assert!(!queue.cancel_job(&job_id));
    }

    #[test]
    fn redacts_url_credentials() {
        for (input, expected) in [
            (
                format!(
                    "fatal: unable to access 'https://user:{}@example.com/x.git'",
                    "secret"
                ),
                "fatal: unable to access 'https://***@example.com/x.git'".to_owned(),
            ),
            (
                "https://token@example.com/x.git".to_owned(),
                "https://***@example.com/x.git".to_owned(),
            ),
            (
                format!(
                    "https://user:{}@one.example/x https://token@two.example/y",
                    "secret"
                ),
                "https://***@one.example/x https://***@two.example/y".to_owned(),
            ),
            (
                "fatal: could not read from remote repository git@github.com:org/repo".to_owned(),
                "fatal: could not read from remote repository git@github.com:org/repo".to_owned(),
            ),
            (
                "No URL in this message".to_owned(),
                "No URL in this message".to_owned(),
            ),
        ] {
            assert_eq!(redact_credentials(&input), expected);
        }
    }

    #[test]
    fn jobs_for_one_repository_run_in_order() {
        let (sink, receiver) = sink();
        let queue = JobQueue::new("one".into(), sink);
        let ids = (0..3)
            .map(|_| queue.enqueue(slow_spec("0.05"), |_| {}).unwrap())
            .collect::<Vec<_>>();
        let mut observed = Vec::new();
        while observed.len() < 6 {
            match receiver.recv_timeout(Duration::from_secs(5)).unwrap() {
                RecordedJobEvent::Started(event) => observed.push(("start", event.job_id)),
                RecordedJobEvent::Finished(event) => observed.push(("finish", event.job_id)),
            }
        }
        assert_eq!(
            observed,
            ids.into_iter()
                .flat_map(|id| [("start", id.clone()), ("finish", id)])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn queue_remains_busy_for_running_and_waiting_jobs() {
        let (sink, receiver) = sink();
        let queue = JobQueue::new("one".into(), sink);
        queue.enqueue(slow_spec("0.1"), |_| {}).unwrap();
        queue.enqueue(slow_spec("0.1"), |_| {}).unwrap();
        assert!(queue.is_busy());
        receive_finished(&receiver);
        assert!(queue.is_busy());
        receive_finished(&receiver);
        let deadline = Instant::now() + Duration::from_secs(2);
        while queue.is_busy() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!queue.is_busy());
    }

    #[test]
    fn queued_and_running_fetches_are_counted() {
        let (sink, receiver) = sink();
        let queue = JobQueue::new("one".into(), sink);
        let mut spec = slow_spec("0.05");
        spec.kind = "fetch".into();
        queue.enqueue(spec, |_| {}).unwrap();
        assert!(queue.has_pending_fetch());
        receive_finished(&receiver);
        let deadline = Instant::now() + Duration::from_secs(2);
        while queue.has_pending_fetch() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!queue.has_pending_fetch());
    }

    #[test]
    fn queued_and_running_history_operations_are_counted() {
        let (sink, receiver) = sink();
        let queue = JobQueue::new("one".into(), sink);
        let mut spec = slow_spec("0.05");
        spec.kind = "merge".into();
        queue.enqueue(spec, |_| {}).unwrap();
        assert!(queue.has_pending_history_operation());
        receive_finished(&receiver);
        let deadline = Instant::now() + Duration::from_secs(2);
        while queue.has_pending_history_operation() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!queue.has_pending_history_operation());
    }

    #[test]
    fn different_repository_workers_overlap() {
        let (sink, receiver) = sink();
        let first = JobQueue::new("one".into(), Arc::clone(&sink));
        let second = JobQueue::new("two".into(), sink);
        first.enqueue(slow_spec("0.3"), |_| {}).unwrap();
        loop {
            if let RecordedJobEvent::Started(event) =
                receiver.recv_timeout(Duration::from_secs(2)).unwrap()
                && event.repo_id == "one"
            {
                break;
            }
        }
        second.enqueue(slow_spec("0.3"), |_| {}).unwrap();
        let mut second_started = false;
        while !second_started {
            match receiver.recv_timeout(Duration::from_secs(2)).unwrap() {
                RecordedJobEvent::Started(event) if event.repo_id == "two" => {
                    second_started = true;
                }
                RecordedJobEvent::Finished(event) if event.repo_id == "one" => {
                    panic!("first repository job finished before the second started");
                }
                _ => {}
            }
        }
        assert!(second_started);
    }

    #[test]
    fn timeout_kills_and_reaps_the_child() {
        let (sink, receiver) = sink();
        let queue = JobQueue::new("timeout".into(), sink);
        let mut spec = slow_spec("10");
        spec.timeout = Duration::from_millis(100);
        queue.enqueue(spec, |_| {}).unwrap();
        let finished = receive_finished(&receiver);
        assert!(!finished.ok);
        assert_eq!(finished.message, "Git operation timed out");
    }

    #[test]
    fn timeout_also_terminates_transport_children_holding_output_pipes() {
        let (sink, receiver) = sink();
        let queue = JobQueue::new("timeout-tree".into(), sink);
        let directory = tempfile::tempdir().unwrap();
        let grandchild_pid_path = directory.path().join("grandchild.pid");
        let mut spec = slow_spec("10");
        spec.cwd = directory.path().to_path_buf();
        spec.args = vec![
            "-c".into(),
            "sleep 10 & echo $! > \"$1\"; wait".into(),
            "sh".into(),
            grandchild_pid_path.to_string_lossy().into_owned(),
        ];
        spec.timeout = Duration::from_millis(100);
        let started = Instant::now();
        queue.enqueue(spec, |_| {}).unwrap();
        let finished = receive_finished(&receiver);
        assert!(!finished.ok);
        assert!(started.elapsed() < Duration::from_secs(2));

        let pid_deadline = Instant::now() + Duration::from_secs(2);
        while !grandchild_pid_path.exists() && Instant::now() < pid_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let grandchild_pid: u32 = std::fs::read_to_string(&grandchild_pid_path)
            .expect("grandchild did not write its PID")
            .trim()
            .parse()
            .unwrap();
        let exit_deadline = Instant::now() + Duration::from_secs(2);
        while std::path::Path::new(&format!("/proc/{grandchild_pid}")).exists()
            && Instant::now() < exit_deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !std::path::Path::new(&format!("/proc/{grandchild_pid}")).exists(),
            "grandchild process {grandchild_pid} is still present"
        );
    }

    #[test]
    fn failing_push_does_not_expose_url_credentials_in_job_finished() {
        use std::{net::TcpListener, process::Command};

        let directory = tempfile::tempdir().unwrap();
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(directory.path())
            .status()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(directory.path())
            .status()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(directory.path())
            .status()
            .unwrap();
        std::fs::write(directory.path().join("file"), "content").unwrap();
        Command::new("git")
            .args(["add", "file"])
            .current_dir(directory.path())
            .status()
            .unwrap();
        Command::new("git")
            .args(["commit", "--quiet", "-m", "test"])
            .current_dir(directory.path())
            .status()
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let (sink, receiver) = sink();
        let queue = JobQueue::new("redaction".into(), sink);
        let spec = JobSpec::new(
            "push",
            "Push",
            directory.path().to_path_buf(),
            vec![
                "push".into(),
                format!("https://user:{}@127.0.0.1:{port}/x.git", "secret"),
                "HEAD".into(),
            ],
            "Pushed",
        );
        queue.enqueue(spec, |_| {}).unwrap();
        let finished = receive_finished(&receiver);

        assert!(!finished.ok);
        assert!(!format!("{finished:?}").contains("secret"));
    }

    #[test]
    fn closing_a_queue_cancels_waiting_jobs_but_finishes_the_running_job() {
        let (sink, receiver) = sink();
        let queue = JobQueue::new("closing".into(), sink);
        let running = queue.enqueue(slow_spec("0.2"), |_| {}).unwrap();
        loop {
            if let RecordedJobEvent::Started(event) =
                receiver.recv_timeout(Duration::from_secs(2)).unwrap()
                && event.job_id == running
            {
                break;
            }
        }
        let queued = queue.enqueue(slow_spec("0.2"), |_| {}).unwrap();
        queue.cancel_queued();
        let first = receive_finished(&receiver);
        let second = receive_finished(&receiver);
        assert_eq!(first.job_id, running);
        assert!(first.ok);
        assert_eq!(second.job_id, queued);
        assert!(!second.ok);
        assert_eq!(
            second.message,
            "Job cancelled because the repository was closed"
        );
    }
}
