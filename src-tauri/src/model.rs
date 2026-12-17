use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize)]
pub struct JobAction {
    pub kind: String,
    pub label: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct BackendError {
    pub code: &'static str,
    pub message: String,
}

impl BackendError {
    pub fn new(code: &'static str, message: impl ToString) -> Self {
        Self {
            code,
            message: message.to_string(),
        }
    }

    pub fn git(error: impl std::fmt::Display) -> Self {
        Self::new("git_error", error)
    }
}

pub type Result<T> = std::result::Result<T, BackendError>;
pub type JobId = String;

#[derive(Clone, Debug, Serialize)]
pub struct OpenRepo {
    pub repo_id: String,
    pub path: String,
    pub name: String,
    pub worktree_status: WorktreeStatus,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RefInfo {
    pub name: String,
    pub full_name: String,
    pub kind: &'static str,
    pub target: Option<String>,
    pub is_head: bool,
    pub upstream: Option<String>,
    pub ahead: Option<usize>,
    pub behind: Option<usize>,
    pub upstream_gone: bool,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GraphEdge {
    pub from_lane: usize,
    pub to_lane: usize,
    pub parent_id: Arc<str>,
    pub dotted: bool,
    pub dashed: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum GraphRowKind {
    Commit { commit_id: String },
    Stash { stash_oid: String, index: usize },
    Wip,
}

#[derive(Clone, Debug, Serialize)]
pub struct GraphRow {
    #[serde(flatten)]
    pub identity: GraphRowKind,
    pub lane: usize,
    pub parent_edges: Vec<GraphEdge>,
    pub ref_labels: Vec<String>,
    pub summary: String,
    pub author: String,
    pub date: i64,
    pub parents: Vec<String>,
}

impl GraphRow {
    pub fn commit_id(&self) -> Option<&str> {
        match &self.identity {
            GraphRowKind::Commit { commit_id } => Some(commit_id),
            GraphRowKind::Stash { .. } | GraphRowKind::Wip => None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct GraphPage {
    pub rows: Vec<GraphRow>,
    pub total: usize,
    pub commit_count: usize,
    pub has_wip: bool,
    pub max_lane: usize,
    pub generation: u64,
}

#[derive(Debug, Serialize)]
pub struct RefsResponse {
    pub refs: Vec<RefInfo>,
    pub has_remotes: bool,
    pub stashes: Vec<StashInfo>,
    pub operation: Option<OperationInfo>,
    pub conflicted_files: usize,
    pub stash_conflict: bool,
    pub generation: u64,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct WorktreeStatus {
    pub staged: Vec<FileChange>,
    pub unstaged: Vec<FileChange>,
    pub untracked: Vec<FileChange>,
    pub conflicted: Vec<FileChange>,
    pub conflicted_markers: bool,
    pub truncated: bool,
    pub generation: u64,
    #[serde(skip)]
    pub fingerprint: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, Hash)]
pub struct FileChange {
    pub path: String,
    pub old_path: Option<String>,
    pub kind: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorktreeChanged {
    pub repo_id: String,
    pub generation: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct StashInfo {
    pub index: usize,
    pub oid: String,
    pub message: String,
    pub branch: Option<String>,
    pub base_oid: String,
    pub timestamp: i64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct OperationInfo {
    pub kind: &'static str,
    pub head_name: Option<String>,
    pub onto: Option<String>,
    pub step: Option<usize>,
    pub total_steps: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RepoChanged {
    pub repo_id: String,
    pub generation: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct RepoError {
    pub repo_id: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct JobStarted {
    pub job_id: JobId,
    pub repo_id: String,
    pub kind: String,
    pub label: String,
    pub background: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct JobFinished {
    pub job_id: JobId,
    pub repo_id: String,
    pub kind: String,
    pub label: String,
    pub ok: bool,
    pub message: String,
    pub stderr_tail: String,
    pub action: Option<JobAction>,
    pub background: bool,
}

#[derive(Debug, Serialize)]
pub struct ChangedPath {
    pub path: String,
    pub status: &'static str,
    pub old_path: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileDiffSource {
    WorktreeUnstaged,
    WorktreeStaged,
    Commit { oid: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct FileDiffLine {
    pub kind: &'static str,
    pub old_no: Option<usize>,
    pub new_no: Option<usize>,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct FileDiffHunk {
    pub start_index: usize,
    pub end_index: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct FileDiffStats {
    pub added: usize,
    pub removed: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub binary: bool,
    pub too_large: bool,
    pub old_no_newline: bool,
    pub new_no_newline: bool,
    pub lines: Vec<FileDiffLine>,
    pub hunks: Vec<FileDiffHunk>,
    pub stats: FileDiffStats,
}

#[derive(Debug, Serialize)]
pub struct CommitDetail {
    pub commit_id: String,
    pub message: String,
    pub summary: String,
    pub author: String,
    pub author_email: String,
    pub date: i64,
    pub parents: Vec<String>,
    pub changed_paths: Vec<ChangedPath>,
}
