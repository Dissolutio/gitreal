//! Open pull requests across GitHub, read through the `gh` CLI.
//!
//! Nothing here runs on its own: each refresh is one call from the Pull
//! requests page, which only asks while it is on screen.

use crate::{
    github::{ProcessLimits, github_repo_from_remote, run_process_limited},
    model::{BackendError, Result},
    repo::jobs::redact_credentials,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    process::Output,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

const PULLS_QUERY: &str = include_str!("pulls.graphql");
const OPEN_PULLS: &str = "is:pr is:open archived:false sort:updated-desc";
const GH_LIMITS: ProcessLimits = ProcessLimits {
    timeout: Duration::from_secs(20),
    max_stdout: Some(2 * 1024 * 1024),
    directory: None,
};
const APPROVAL_LOOKUPS_AT_ONCE: usize = 4;
/// GitHub lists at most this many changed files of a pull request.
const MAX_CHANGED_FILES: usize = 3000;
/// The page size of `contexts` in the query.
const MAX_CHECKS: usize = 100;

static LOGIN: Mutex<Option<String>> = Mutex::new(None);
/// Runs waiting for approval by repository, for the last list only.
static APPROVALS: Mutex<Option<Approvals>> = Mutex::new(None);
/// Repositories whose cached answer turned out to be out of date. Kept apart
/// from `APPROVALS`, which a running refresh holds.
static STALE_REPOS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static WORK_DIRECTORY_ID: AtomicU64 = AtomicU64::new(0);

/// Run IDs by head commit; empty for a commit known to have none.
type RunsByCommit = HashMap<String, Vec<u64>>;
type Approvals = HashMap<String, RunsByCommit>;

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct PullList {
    pub pulls: Vec<PullRequest>,
    /// How many more results the largest search has than GitHub returned.
    pub not_shown: u64,
    /// Set when GitHub answered only part of the query.
    pub warning: Option<String>,
    /// The login the list was read with.
    pub viewer: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct PullRequest {
    pub id: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub draft: bool,
    pub updated_at: String,
    pub additions: u64,
    pub deletions: u64,
    pub author: Option<String>,
    pub author_is_bot: bool,
    pub head: String,
    pub head_sha: String,
    pub base: String,
    pub fork: bool,
    pub repo: String,
    pub labels: Vec<Label>,
    /// `APPROVED`, `CHANGES_REQUESTED`, `REVIEW_REQUIRED`, or none.
    pub review: Option<String>,
    /// `MERGEABLE`, `CONFLICTING`, or `UNKNOWN` while GitHub works it out.
    pub mergeable: String,
    pub checks: Checks,
    /// Workflow runs waiting for a maintainer's approval.
    pub approval_run_ids: Vec<u64>,
    /// The account may push to the repository, so it may merge and approve.
    pub can_write: bool,
    pub can_close: bool,
    /// What the repository allows, in order of preference.
    pub merge_methods: Vec<MergeMethod>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

/// The pull request an action is for, as the list showed it.
#[derive(Clone, Debug, Deserialize)]
pub struct PullTarget {
    pub url: String,
    pub repo: String,
    pub number: u64,
}

/// What a confirmation dialog shows beyond the list.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct PullDetails {
    pub files: Vec<String>,
    /// There may be changed files that are not in `files`.
    pub files_truncated: bool,
    /// Set when the changed files could not be read.
    pub files_error: Option<String>,
    pub run_ids: Vec<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Label {
    pub name: String,
    pub color: String,
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Checks {
    pub total: u32,
    pub passed: u32,
    pub pending: u32,
    /// Includes `action_required`.
    pub failed: u32,
    pub action_required: u32,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct LocalGithubRepo {
    pub path: String,
    /// Lowercase `owner/name`.
    pub repo: String,
    /// The local remote that points at `repo`.
    pub remote: String,
}

#[derive(Deserialize)]
struct Response {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<ResponseError>,
}

#[derive(Deserialize)]
struct ResponseError {
    message: String,
}

#[derive(Deserialize)]
struct Data {
    viewer: Option<Actor>,
    authored: Option<Search>,
    reviewing: Option<Search>,
    assigned: Option<Search>,
    owned: Option<Search>,
}

#[derive(Deserialize)]
struct Actor {
    /// Only asked for authors.
    #[serde(rename = "__typename")]
    kind: Option<String>,
    login: String,
}

#[derive(Deserialize)]
struct WaitingRun {
    id: u64,
    head_sha: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Search {
    issue_count: u64,
    /// GitHub sends null for a result the account may not read.
    nodes: Vec<Option<PullNode>>,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<Option<T>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullNode {
    id: String,
    number: u64,
    title: String,
    url: String,
    is_draft: bool,
    updated_at: String,
    additions: u64,
    deletions: u64,
    author: Option<Actor>,
    head_ref_name: String,
    head_ref_oid: String,
    base_ref_name: String,
    is_cross_repository: bool,
    repository: RepositoryNode,
    labels: Option<Nodes<Label>>,
    review_decision: Option<String>,
    mergeable: String,
    viewer_can_close: bool,
    commits: Nodes<CommitNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryNode {
    name_with_owner: String,
    viewer_permission: Option<String>,
    merge_commit_allowed: bool,
    squash_merge_allowed: bool,
    rebase_merge_allowed: bool,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: Commit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
    contexts: Nodes<Check>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Check {
    #[serde(rename = "CheckRun")]
    Run {
        status: String,
        conclusion: Option<String>,
    },
    #[serde(rename = "StatusContext")]
    Status { state: String },
    #[serde(other)]
    Unknown,
}

fn count_checks(rollup: Option<Rollup>) -> Checks {
    let mut checks = Checks::default();
    let Some(rollup) = rollup else {
        return checks;
    };
    let full_page = rollup.contexts.nodes.len() >= MAX_CHECKS;
    for check in rollup.contexts.nodes.into_iter().flatten() {
        let outcome = match &check {
            Check::Run { status, conclusion } if status == "COMPLETED" => {
                conclusion.as_deref().unwrap_or("FAILURE")
            }
            Check::Run { .. } => "PENDING",
            Check::Status { state } => state,
            Check::Unknown => continue,
        };
        checks.total += 1;
        match outcome {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => checks.passed += 1,
            "PENDING" | "EXPECTED" => checks.pending += 1,
            // FAILURE, ERROR, TIMED_OUT, CANCELLED, STARTUP_FAILURE, STALE,
            // ACTION_REQUIRED: none of these lets the pull request merge.
            other => {
                checks.failed += 1;
                checks.action_required += u32::from(other == "ACTION_REQUIRED");
            }
        }
    }
    // Checks past the first page are invisible except through the rollup.
    if full_page && checks.failed == 0 {
        match rollup.state.as_str() {
            "FAILURE" | "ERROR" => {
                checks.total += 1;
                checks.failed = 1;
            }
            "PENDING" | "EXPECTED" if checks.pending == 0 => {
                checks.total += 1;
                checks.pending = 1;
            }
            _ => {}
        }
    }
    checks
}

impl From<PullNode> for PullRequest {
    fn from(node: PullNode) -> Self {
        let rollup = node
            .commits
            .nodes
            .into_iter()
            .flatten()
            .next()
            .and_then(|node| node.commit.status_check_rollup);
        let repository = node.repository;
        let merge_methods = [
            (MergeMethod::Merge, repository.merge_commit_allowed),
            (MergeMethod::Squash, repository.squash_merge_allowed),
            (MergeMethod::Rebase, repository.rebase_merge_allowed),
        ]
        .into_iter()
        .filter_map(|(method, allowed)| allowed.then_some(method))
        .collect();
        Self {
            id: node.id,
            number: node.number,
            title: node.title,
            url: node.url,
            draft: node.is_draft,
            updated_at: node.updated_at,
            additions: node.additions,
            deletions: node.deletions,
            author_is_bot: node
                .author
                .as_ref()
                .is_some_and(|author| author.kind.as_deref() == Some("Bot")),
            author: node.author.map(|author| author.login),
            head: node.head_ref_name,
            head_sha: node.head_ref_oid,
            base: node.base_ref_name,
            fork: node.is_cross_repository,
            repo: repository.name_with_owner,
            labels: node
                .labels
                .map(|labels| labels.nodes.into_iter().flatten().collect())
                .unwrap_or_default(),
            review: node.review_decision,
            mergeable: node.mergeable,
            checks: count_checks(rollup),
            approval_run_ids: Vec::new(),
            can_write: matches!(
                repository.viewer_permission.as_deref(),
                Some("ADMIN" | "MAINTAIN" | "WRITE")
            ),
            can_close: node.viewer_can_close,
            merge_methods,
        }
    }
}

fn parse_pulls(json: &[u8]) -> Result<PullList> {
    let response: Response =
        serde_json::from_slice(json).map_err(|error| BackendError::new("github_json", error))?;
    let warning = response
        .errors
        .first()
        .map(|error| redact_credentials(&error.message));
    let no_data = || {
        let message = warning
            .clone()
            .unwrap_or_else(|| "GitHub returned no pull request data".into());
        BackendError::new(error_code(&message), message)
    };
    let data = response.data.ok_or_else(no_data)?;
    let searches = [data.authored, data.reviewing, data.assigned, data.owned];
    if searches.iter().all(Option::is_none) {
        return Err(no_data());
    }
    let mut seen = HashSet::new();
    let mut pulls = Vec::new();
    let mut not_shown = 0;
    for search in searches.into_iter().flatten() {
        not_shown = not_shown.max(search.issue_count.saturating_sub(search.nodes.len() as u64));
        for node in search.nodes.into_iter().flatten() {
            if seen.insert(node.id.clone()) {
                pulls.push(PullRequest::from(node));
            }
        }
    }
    // Timestamps are all UTC in one ISO 8601 format, so text order is time order.
    pulls.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    Ok(PullList {
        pulls,
        not_shown,
        warning,
        viewer: data.viewer.map(|viewer| viewer.login),
    })
}

fn error_code(message: &str) -> &'static str {
    if message.to_ascii_lowercase().contains("rate limit") {
        "rate_limited"
    } else {
        "github_cli"
    }
}

fn run_gh(args: &[String]) -> Result<Output> {
    run_gh_limited(args, &GH_LIMITS)
}

fn run_gh_limited(args: &[String], limits: &ProcessLimits) -> Result<Output> {
    let (output, timed_out) =
        run_process_limited("gh", args, None, |_| {}, limits).map_err(|error| {
            match error.code {
                "process_not_found" => {
                    BackendError::new("gh_missing", "The GitHub CLI is not installed")
                }
                _ => error,
            }
        })?;
    if timed_out {
        return Err(BackendError::new(
            "timeout",
            "GitHub did not answer within 20 seconds",
        ));
    }
    Ok(output)
}

fn gh_error(output: &Output) -> BackendError {
    let stderr = redact_credentials(String::from_utf8_lossy(&output.stderr).trim());
    if output.status.code() == Some(4) || stderr.contains("gh auth login") {
        return BackendError::new("gh_auth", "The GitHub CLI is not logged in");
    }
    if stderr.is_empty() {
        return BackendError::new("github_cli", "The GitHub CLI failed");
    }
    BackendError::new(error_code(&stderr), stderr)
}

/// GitHub answered, and the answer was no.
fn is_refusal(error: &BackendError) -> bool {
    error.code == "github_cli" && error.message.contains("(HTTP 4")
}

/// Owners, names and logins go into a search or a path, so only plain ones.
fn is_plain_name(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn login() -> Result<String> {
    if let Some(login) = lock(&LOGIN)?.clone() {
        return Ok(login);
    }
    let output = run_gh(&["api", "user", "--jq", ".login"].map(str::to_owned))?;
    if !output.status.success() {
        return Err(gh_error(&output));
    }
    let login = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !is_plain_name(&login) {
        return Err(BackendError::new(
            "github_cli",
            "GitHub returned an unexpected login",
        ));
    }
    *lock(&LOGIN)? = Some(login.clone());
    Ok(login)
}

fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| BackendError::new("internal_error", "Pull request state unavailable"))
}

fn pulls_argv(login: &str) -> Vec<String> {
    let mut args = vec![
        "api".to_owned(),
        "graphql".into(),
        "-f".into(),
        format!("query={PULLS_QUERY}"),
    ];
    for (name, filter) in [
        ("authored", "author:@me"),
        ("reviewing", "review-requested:@me"),
        ("assigned", "assignee:@me"),
        ("owned", &format!("user:{login}")),
    ] {
        args.extend(["-f".into(), format!("{name}={OPEN_PULLS} {filter}")]);
    }
    args
}

fn plain_repo(repo: &str) -> Option<&str> {
    let (owner, name) = repo.split_once('/')?;
    (is_plain_name(owner) && is_plain_name(name)).then_some(repo)
}

/// Lists a repository's runs that wait for approval, for one commit or all.
fn waiting_runs_argv(repo: &str, commit: Option<&str>) -> Option<Vec<String>> {
    let repo = plain_repo(repo)?;
    let filter = match commit {
        Some(sha) if !sha.is_empty() && sha.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
            format!("head_sha={sha}&")
        }
        Some(_) => return None,
        None => String::new(),
    };
    Some(vec![
        "api".into(),
        format!("repos/{repo}/actions/runs?{filter}status=action_required&per_page=100"),
        "--jq".into(),
        "[.workflow_runs[] | {id, head_sha}]".into(),
    ])
}

/// GraphQL does not reliably show runs waiting for approval, but such a pull
/// request has no checks at all yet, or one that requires action.
fn may_need_approval(pull: &PullRequest) -> bool {
    pull.checks.total == 0 || pull.checks.action_required > 0
}

/// Fills in `approval_run_ids` with one `lookup` per repository. A repository
/// in `cache` is asked again only for a commit it has no answer for (or with
/// `force`). Leaves `cache` with just the repositories of this list.
fn add_approvals(
    pulls: &mut [PullRequest],
    cache: &mut Approvals,
    force: bool,
    lookup: impl Fn(&str) -> Result<RunsByCommit> + Sync,
) {
    let mut wanted: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pull in pulls.iter().filter(|pull| may_need_approval(pull)) {
        wanted
            .entry(pull.repo.clone())
            .or_default()
            .push(pull.head_sha.clone());
    }
    cache.retain(|repo, _| wanted.contains_key(repo));
    let missing: Vec<(&String, &Vec<String>)> = wanted
        .iter()
        .filter(|(repo, commits)| {
            force
                || cache
                    .get(*repo)
                    .is_none_or(|known| commits.iter().any(|commit| !known.contains_key(commit)))
        })
        .collect();
    let lookup = &lookup;
    for batch in missing.chunks(APPROVAL_LOOKUPS_AT_ONCE) {
        let results = thread::scope(|scope| {
            let running: Vec<_> = batch
                .iter()
                .map(|(repo, _)| scope.spawn(move || lookup(repo)))
                .collect();
            running
                .into_iter()
                .map(|handle| handle.join())
                .collect::<Vec<_>>()
        });
        let mut failed = false;
        for ((repo, commits), result) in batch.iter().zip(results) {
            match result {
                Ok(Ok(mut runs)) => {
                    // "Nothing is waiting" is an answer worth keeping too.
                    for commit in *commits {
                        runs.entry(commit.clone()).or_default();
                    }
                    cache.insert((*repo).clone(), runs);
                }
                _ => failed = true,
            }
        }
        // Offline or rate limited: the rest would fail too. Unanswered
        // repositories are tried again on the next refresh.
        if failed {
            break;
        }
    }
    for pull in pulls.iter_mut().filter(|pull| may_need_approval(pull)) {
        pull.approval_run_ids = cache
            .get(&pull.repo)
            .and_then(|runs| runs.get(&pull.head_sha))
            .cloned()
            .unwrap_or_default();
    }
}

fn lookup_approvals(repo: &str) -> Result<RunsByCommit> {
    let Some(args) = waiting_runs_argv(repo, None) else {
        return Ok(RunsByCommit::new());
    };
    let output = run_gh(&args)?;
    if !output.status.success() {
        let error = gh_error(&output);
        // Actions is off or not readable in this repository. That is an
        // answer, unlike a rate limit or a network failure.
        if is_refusal(&error) {
            return Ok(RunsByCommit::new());
        }
        return Err(error);
    }
    parse_waiting_runs(&output.stdout)
}

fn parse_waiting_runs(json: &[u8]) -> Result<RunsByCommit> {
    let runs: Vec<WaitingRun> =
        serde_json::from_slice(json).map_err(|error| BackendError::new("github_json", error))?;
    let mut by_commit = RunsByCommit::new();
    for run in runs {
        by_commit.entry(run.head_sha).or_default().push(run.id);
    }
    Ok(by_commit)
}

fn is_gateway_error(output: &Output) -> bool {
    let stderr = String::from_utf8_lossy(&output.stderr);
    !output.status.success() && (stderr.contains("HTTP 502") || stderr.contains("HTTP 504"))
}

/// Lists the open pull requests that concern the logged-in account. `force`
/// also repeats the cached approval lookups.
pub fn list_pull_requests(force: bool) -> Result<PullList> {
    let login = login()?;
    let args = pulls_argv(&login);
    let mut output = run_gh(&args)?;
    // GitHub gives up on slow searches after ten seconds; a second try is
    // usually answered.
    if is_gateway_error(&output) {
        output = run_gh(&args)?;
    }
    let parsed = parse_pulls(&output.stdout);
    let mut list = match parsed {
        Ok(parsed) => parsed,
        // `gh` explains a failure better than its empty or partial output.
        Err(_) if !output.status.success() => return Err(gh_error(&output)),
        Err(error) => return Err(error),
    };
    if list.viewer.as_ref().is_some_and(|viewer| *viewer != login) {
        // `gh auth switch` changed the account; look it up again next time.
        *lock(&LOGIN)? = None;
    }
    let mut cache = lock(&APPROVALS)?.take().unwrap_or_default();
    for repo in lock(&STALE_REPOS)?.drain(..) {
        cache.remove(&repo);
    }
    add_approvals(&mut list.pulls, &mut cache, force, lookup_approvals);
    *lock(&APPROVALS)? = Some(cache);
    Ok(list)
}

/// Splits `https://github.com/{owner}/{name}/pull/{number}`.
fn parse_pull_url(url: &str) -> Option<(String, u64)> {
    let path = url.strip_prefix("https://github.com/")?;
    let (repo, number) = path.split_once("/pull/")?;
    if !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((plain_repo(repo)?.to_owned(), number.parse().ok()?))
}

impl PullTarget {
    /// The URL must be a pull request on github.com, and the very one the list
    /// item named.
    fn check(&self) -> Result<()> {
        validate_github_url(&self.url)?;
        if parse_pull_url(&self.url) == Some((self.repo.clone(), self.number)) {
            Ok(())
        } else {
            Err(BackendError::new(
                "invalid_pull_request",
                "The pull request's link does not match the list",
            ))
        }
    }
}

/// Runs a `gh` command that changes something on GitHub, in a new empty
/// directory so that `gh` cannot find and touch a local checkout.
fn run_gh_action(args: &[String]) -> Result<()> {
    let directory = std::env::temp_dir().join(format!(
        "gitreal-gh-{}-{}",
        std::process::id(),
        WORK_DIRECTORY_ID.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&directory).map_err(|error| BackendError::new("work_directory", error))?;
    let result = run_gh_limited(args, &action_limits(directory.clone()));
    if let Err(error) = std::fs::remove_dir_all(&directory) {
        eprintln!("Gitreal could not remove a temporary directory: {error}");
    }
    match result {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(gh_error(&output)),
        Err(error) if error.code == "timeout" => Err(BackendError::new(
            "timeout",
            "GitHub did not answer within 20 seconds. The action may still have gone through.",
        )),
        Err(error) => Err(error),
    }
}

fn action_limits(directory: PathBuf) -> ProcessLimits {
    ProcessLimits {
        directory: Some(directory),
        ..GH_LIMITS
    }
}

/// `--match-head-commit` makes GitHub refuse the merge if the branch moved
/// since the dialog showed its files.
fn merge_argv(url: &str, method: MergeMethod, head_sha: &str, delete_branch: bool) -> Vec<String> {
    let method = match method {
        MergeMethod::Merge => "--merge",
        MergeMethod::Squash => "--squash",
        MergeMethod::Rebase => "--rebase",
    };
    let mut args = ["pr", "merge", url, method, "--match-head-commit", head_sha]
        .map(str::to_owned)
        .to_vec();
    if delete_branch {
        args.push("--delete-branch".into());
    }
    args
}

fn is_commit_id(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn close_argv(url: &str) -> Vec<String> {
    ["pr", "close", url].map(str::to_owned).to_vec()
}

fn approve_argv(repo: &str, run_id: u64) -> Vec<String> {
    [
        "api",
        "--method",
        "POST",
        &format!("repos/{repo}/actions/runs/{run_id}/approve"),
    ]
    .map(str::to_owned)
    .to_vec()
}

fn files_argv(repo: &str, number: u64) -> Vec<String> {
    [
        "api",
        &format!("repos/{repo}/pulls/{number}/files"),
        "--paginate",
        "--jq",
        ".[].filename",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn head_argv(repo: &str, number: u64) -> Vec<String> {
    [
        "api",
        &format!("repos/{repo}/pulls/{number}"),
        "--jq",
        ".head.sha",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn gh_stdout(args: &[String]) -> Result<Vec<u8>> {
    let output = run_gh(args)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(gh_error(&output))
    }
}

fn parse_files(output: &[u8]) -> (Vec<String>, bool) {
    let files: Vec<String> = String::from_utf8_lossy(output)
        .lines()
        .filter(|name| !name.is_empty())
        .take(MAX_CHANGED_FILES)
        .map(str::to_owned)
        .collect();
    let truncated = files.len() == MAX_CHANGED_FILES;
    (files, truncated)
}

/// Reads what a confirmation dialog needs: the changed files and, with
/// `with_runs`, the runs of `head_sha` that wait for approval now. Fails when
/// the pull request has moved on from `head_sha`, because its files would then
/// not be the ones in question.
pub fn pull_request_details(
    target: &PullTarget,
    head_sha: &str,
    with_runs: bool,
) -> Result<PullDetails> {
    target.check()?;
    let runs_args = waiting_runs_argv(&target.repo, Some(head_sha))
        .ok_or_else(|| BackendError::new("invalid_commit", "Invalid commit ID"))?;
    let (head, files, runs) = thread::scope(|scope| {
        let head = scope.spawn(|| gh_stdout(&head_argv(&target.repo, target.number)));
        let files = scope.spawn(|| gh_stdout(&files_argv(&target.repo, target.number)));
        let runs = with_runs.then(|| scope.spawn(|| gh_stdout(&runs_args)));
        (
            join(head.join()),
            join(files.join()),
            runs.map(|runs| join(runs.join())),
        )
    });
    if String::from_utf8_lossy(&head?).trim() != head_sha {
        return Err(BackendError::new(
            "pull_request_changed",
            "This pull request has new commits since the list was read",
        ));
    }
    let run_ids = match runs {
        Some(runs) => parse_waiting_runs(&runs?)?
            .remove(head_sha)
            .unwrap_or_default(),
        None => Vec::new(),
    };
    if with_runs && run_ids.is_empty() {
        lock(&STALE_REPOS)?.push(target.repo.clone());
    }
    let (files, files_error) = match files {
        Ok(files) => (parse_files(&files), None),
        Err(error) => ((Vec::new(), false), Some(error.message)),
    };
    Ok(PullDetails {
        files: files.0,
        files_truncated: files.1,
        files_error,
        run_ids,
    })
}

fn join(result: thread::Result<Result<Vec<u8>>>) -> Result<Vec<u8>> {
    result.unwrap_or_else(|_| Err(BackendError::new("internal_error", "GitHub request failed")))
}

pub fn merge_pull_request(
    target: &PullTarget,
    method: MergeMethod,
    head_sha: &str,
    delete_branch: bool,
) -> Result<()> {
    target.check()?;
    if !is_commit_id(head_sha) {
        return Err(BackendError::new(
            "invalid_commit",
            "The pull request's head commit is not a commit ID",
        ));
    }
    run_gh_action(&merge_argv(&target.url, method, head_sha, delete_branch))
}

pub fn close_pull_request(target: &PullTarget) -> Result<()> {
    target.check()?;
    run_gh_action(&close_argv(&target.url))
}

pub fn approve_pull_request_runs(target: &PullTarget, run_ids: &[u64]) -> Result<()> {
    target.check()?;
    let result = approve_each(run_ids, |id| run_gh_action(&approve_argv(&target.repo, id)));
    lock(&STALE_REPOS)?.push(target.repo.clone());
    result
}

/// Approves every run even if one is refused, then reports the first refusal.
fn approve_each(run_ids: &[u64], approve: impl Fn(u64) -> Result<()>) -> Result<()> {
    let mut failure = None;
    let mut approved = 0;
    for id in run_ids {
        match approve(*id) {
            Ok(()) => approved += 1,
            Err(error) if is_refusal(&error) => failure = failure.or(Some(error)),
            // Offline, rate limited or logged out: the rest would fail too.
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    match failure {
        None => Ok(()),
        Some(error) if approved == 0 => Err(error),
        Some(error) => Err(BackendError::new(
            error.code,
            format!(
                "Approved {approved} of {} runs. {}",
                run_ids.len(),
                error.message
            ),
        )),
    }
}

/// The GitHub repositories that local repositories have as a remote. A path
/// can appear more than once; its `origin` comes first.
pub fn local_github_repos(paths: impl IntoIterator<Item = String>) -> Vec<LocalGithubRepo> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for path in paths {
        if !seen.insert(path.clone()) {
            continue;
        }
        let Ok(repo) = gix::open(&path) else {
            continue;
        };
        let config = repo.config_snapshot();
        let mut remotes: Vec<String> = repo
            .remote_names()
            .iter()
            .map(|name| name.to_string())
            .collect();
        remotes.sort_by_key(|name| name != "origin");
        for remote in remotes {
            if let Some(repo) = config
                .string_by("remote", &remote, "url")
                .and_then(|url| github_repo_from_remote(&url.to_string()))
            {
                found.push(LocalGithubRepo {
                    path: path.clone(),
                    repo,
                    remote,
                });
            }
        }
    }
    found
}

pub fn validate_github_url(url: &str) -> Result<()> {
    if url.starts_with("https://github.com/") && !url.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(BackendError::new(
            "invalid_url",
            "Only https://github.com/ links can be opened from pull requests",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/pulls.json");

    fn fixture() -> PullList {
        parse_pulls(FIXTURE).unwrap()
    }

    fn pull(list: &PullList, number: u64) -> &PullRequest {
        list.pulls
            .iter()
            .find(|pull| pull.number == number)
            .unwrap()
    }

    #[test]
    fn parses_and_dedupes_the_recorded_response() {
        let list = parse_pulls(FIXTURE).unwrap();
        assert_eq!(list.viewer.as_deref(), Some("octo-dev"));
        // 101 is in three searches; a null result is skipped; newest first.
        assert_eq!(
            list.pulls
                .iter()
                .map(|pull| pull.number)
                .collect::<Vec<_>>(),
            [101, 102, 103, 104, 105]
        );
        assert_eq!(list.not_shown, 33);
        assert_eq!(list.warning, None);

        let first = pull(&list, 101);
        assert_eq!(first.repo, "octo-dev/widgets");
        assert_eq!(first.url, "https://github.com/octo-dev/widgets/pull/101");
        assert_eq!(first.head, "copilot/fix-widgets");
        assert_eq!(first.base, "main");
        assert_eq!(first.author.as_deref(), Some("copilot-swe-agent"));
        assert_eq!((first.additions, first.deletions), (120, 7));
        assert_eq!(first.review.as_deref(), Some("REVIEW_REQUIRED"));
        assert_eq!(
            first.labels,
            [Label {
                name: "bug".into(),
                color: "d73a4a".into()
            }]
        );
        assert!(!first.fork && !first.draft);
        assert!(first.author_is_bot && !pull(&list, 102).author_is_bot);
        assert!(first.can_write && first.can_close);
        assert_eq!(
            first.merge_methods,
            [MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase]
        );
        // Read access to a repository that only squashes.
        assert!(!pull(&list, 103).can_write && !pull(&list, 103).can_close);
        assert_eq!(pull(&list, 103).merge_methods, [MergeMethod::Squash]);
        // A deleted account has no author.
        assert_eq!(pull(&list, 103).author, None);
        assert!(pull(&list, 103).fork);
        assert!(pull(&list, 104).draft);
    }

    #[test]
    fn counts_every_check_state() {
        let list = fixture();
        // Runs: SUCCESS, NEUTRAL, SKIPPED; status: SUCCESS.
        assert_eq!(
            pull(&list, 101).checks,
            Checks {
                total: 4,
                passed: 4,
                ..Checks::default()
            }
        );
        // Runs: QUEUED, IN_PROGRESS, WAITING, PENDING, REQUESTED, and one
        // SUCCESS; statuses: PENDING, EXPECTED.
        assert_eq!(
            pull(&list, 102).checks,
            Checks {
                total: 8,
                passed: 1,
                pending: 7,
                ..Checks::default()
            }
        );
        // Runs: FAILURE, TIMED_OUT, CANCELLED, STARTUP_FAILURE, STALE,
        // ACTION_REQUIRED; statuses: ERROR, FAILURE.
        assert_eq!(
            pull(&list, 103).checks,
            Checks {
                total: 8,
                failed: 8,
                action_required: 1,
                ..Checks::default()
            }
        );
        assert_eq!(pull(&list, 104).checks, Checks::default());
    }

    #[test]
    fn checks_past_the_first_page_count_through_the_rollup() {
        let rollup = |state: &str, count: usize| {
            let check = r#"{"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"}"#;
            let json = format!(
                r#"{{"state":"{state}","contexts":{{"nodes":[{}]}}}}"#,
                vec![check; count].join(",")
            );
            count_checks(serde_json::from_str(&json).unwrap())
        };
        assert_eq!(rollup("FAILURE", 100).failed, 1);
        assert_eq!(rollup("PENDING", 100).pending, 1);
        assert_eq!(rollup("SUCCESS", 100).passed, 100);
        assert_eq!(rollup("FAILURE", 3).failed, 0);
    }

    #[test]
    fn partial_answers_keep_their_data_and_empty_ones_are_errors() {
        let partial = br#"{"data":{"viewer":null,"authored":{"issueCount":0,"nodes":[]},
            "reviewing":null,"assigned":null,"owned":null},
            "errors":[{"message":"Resource protected by organization SAML enforcement."}]}"#;
        let list = parse_pulls(partial).unwrap();
        assert!(list.warning.unwrap().contains("SAML"));

        let limited = br#"{"data":null,"errors":[{"message":"API rate limit exceeded"}]}"#;
        assert_eq!(parse_pulls(limited).unwrap_err().code, "rate_limited");
        assert_eq!(parse_pulls(b"").unwrap_err().code, "github_json");
    }

    #[test]
    fn variables_are_passed_as_arguments() {
        let args = pulls_argv("octo-dev");
        assert_eq!(args[..2], ["api", "graphql"]);
        assert_eq!(args[3], format!("query={PULLS_QUERY}"));
        assert_eq!(
            args.last().unwrap(),
            "owned=is:pr is:open archived:false sort:updated-desc user:octo-dev"
        );
        assert_eq!(args.iter().filter(|arg| *arg == "-f").count(), 5);
    }

    #[test]
    fn run_lookups_accept_only_plain_names() {
        assert_eq!(
            waiting_runs_argv("my_org/repo.js", None).unwrap()[1],
            "repos/my_org/repo.js/actions/runs?status=action_required&per_page=100"
        );
        assert_eq!(
            waiting_runs_argv("o/r", Some("abc123")).unwrap()[1],
            "repos/o/r/actions/runs?head_sha=abc123&status=action_required&per_page=100"
        );
        for repo in ["owner", "owner/../x", "owner/..", "owner/a?b", "/repo"] {
            assert!(waiting_runs_argv(repo, None).is_none(), "{repo}");
        }
        for sha in ["", "abc&x=1", "HEAD"] {
            assert!(waiting_runs_argv("o/r", Some(sha)).is_none(), "{sha}");
        }
    }

    #[test]
    fn approvals_are_looked_up_once_per_repository() {
        let mut list = fixture();
        // 103 (octo-org/docs) requires action; 104 (octo-dev/widgets) and 105
        // (octo-dev/gizmos) have no checks. Give widgets a second one.
        let index = |list: &PullList, number| {
            list.pulls
                .iter()
                .position(|pull| pull.number == number)
                .unwrap()
        };
        let second = index(&list, 102);
        list.pulls[second].checks = Checks::default();
        let waiting = pull(&list, 104).head_sha.clone();
        let asked = Mutex::new(Vec::new());
        let lookup = |repo: &str| {
            asked.lock().unwrap().push(repo.to_owned());
            Ok(RunsByCommit::from([(waiting.clone(), vec![7, 8])]))
        };
        let take_asked = || {
            let mut repos = std::mem::take(&mut *asked.lock().unwrap());
            repos.sort();
            repos
        };
        let all = ["octo-dev/gizmos", "octo-dev/widgets", "octo-org/docs"];
        let mut cache = Approvals::from([("gone/repo".into(), RunsByCommit::new())]);

        add_approvals(&mut list.pulls, &mut cache, false, lookup);
        assert_eq!(take_asked(), all);
        assert!(!cache.contains_key("gone/repo"));
        assert_eq!(pull(&list, 104).approval_run_ids, [7, 8]);
        assert!(pull(&list, 102).approval_run_ids.is_empty());

        // Commits without waiting runs are remembered as well.
        add_approvals(&mut list.pulls, &mut cache, false, lookup);
        assert_eq!(take_asked(), [""; 0]);
        list.pulls[second].head_sha = "f00d".into();
        add_approvals(&mut list.pulls, &mut cache, false, lookup);
        assert_eq!(take_asked(), ["octo-dev/widgets"]);
        add_approvals(&mut list.pulls, &mut cache, true, lookup);
        assert_eq!(take_asked(), all);

        // A failed lookup keeps the last answer and is not cached as empty.
        let fail = |_: &str| Err(BackendError::new("github_cli", "offline"));
        add_approvals(&mut list.pulls, &mut cache, true, fail);
        assert_eq!(pull(&list, 104).approval_run_ids, [7, 8]);
        let mut empty = Approvals::new();
        add_approvals(&mut list.pulls, &mut empty, false, fail);
        assert!(empty.is_empty());
    }

    #[test]
    fn approval_lookups_run_four_at_a_time_and_stop_after_a_failure() {
        let template = pull(&fixture(), 105).clone();
        let mut pulls: Vec<PullRequest> = (0..10)
            .map(|index| PullRequest {
                repo: format!("octo/r{index}"),
                ..template.clone()
            })
            .collect();
        let running = AtomicU64::new(0);
        let most = AtomicU64::new(0);
        let calls = AtomicU64::new(0);
        add_approvals(&mut pulls, &mut Approvals::new(), true, |repo| {
            calls.fetch_add(1, Ordering::SeqCst);
            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(20));
            running.fetch_sub(1, Ordering::SeqCst);
            if repo == "octo/r5" {
                return Err(BackendError::new("rate_limited", "rate limit"));
            }
            Ok(RunsByCommit::new())
        });
        assert!(most.load(Ordering::SeqCst) <= 4);
        assert_eq!(calls.load(Ordering::SeqCst), 8);
    }

    #[test]
    fn groups_waiting_runs_by_commit() {
        let runs = parse_waiting_runs(
            br#"[{"id":1,"head_sha":"a"},{"id":2,"head_sha":"b"},{"id":3,"head_sha":"a"}]"#,
        )
        .unwrap();
        assert_eq!(runs["a"], [1, 3]);
        assert_eq!(runs["b"], [2]);
    }

    #[test]
    fn actions_require_the_link_of_the_listed_pull_request() {
        let check = |url: &str| {
            PullTarget {
                url: url.into(),
                repo: "octo/widgets".into(),
                number: 12,
            }
            .check()
            .is_ok()
        };
        assert!(check("https://github.com/octo/widgets/pull/12"));
        for url in [
            "https://github.com/octo/widgets/pull/13",
            "https://github.com/octo/other/pull/12",
            "https://github.com/octo/widgets/pull/12/files",
            "https://github.com/octo/widgets/pull/12?x=1",
            "https://github.com/octo/widgets/pull/+12",
            "https://github.com/octo/widgets/issues/12",
            "https://github.com/a/octo/widgets/pull/12",
            "http://github.com/octo/widgets/pull/12",
            "https://evil.test/octo/widgets/pull/12",
            "--admin",
        ] {
            assert!(!check(url), "{url}");
        }
    }

    #[test]
    fn action_arguments_are_exact() {
        let url = "https://github.com/o/r/pull/1";
        let sha = "a".repeat(40);
        assert_eq!(
            merge_argv(url, MergeMethod::Merge, &sha, false),
            ["pr", "merge", url, "--merge", "--match-head-commit", &sha]
        );
        assert_eq!(
            merge_argv(url, MergeMethod::Squash, &sha, true),
            [
                "pr",
                "merge",
                url,
                "--squash",
                "--match-head-commit",
                &sha,
                "--delete-branch"
            ]
        );
        assert_eq!(
            merge_argv(url, MergeMethod::Rebase, &sha, false),
            ["pr", "merge", url, "--rebase", "--match-head-commit", &sha]
        );
        assert!(is_commit_id(&sha));
        assert!(!is_commit_id("abc123"));
        assert!(!is_commit_id(&"g".repeat(40)));
        assert!(!is_commit_id("--admin"));
        assert_eq!(close_argv(url), ["pr", "close", url]);
        assert_eq!(
            approve_argv("o/r", 42),
            [
                "api",
                "--method",
                "POST",
                "repos/o/r/actions/runs/42/approve"
            ]
        );
        assert_eq!(
            files_argv("o/r", 1),
            [
                "api",
                "repos/o/r/pulls/1/files",
                "--paginate",
                "--jq",
                ".[].filename"
            ]
        );
    }

    #[test]
    fn approves_every_run_and_reports_a_refusal() {
        let refused = || BackendError::new("github_cli", "gh: Not a fork (HTTP 403)");
        let approve = |fail: &'static [u64], error: fn() -> BackendError| {
            let tried = Mutex::new(Vec::new());
            let result = approve_each(&[1, 2, 3], |id| {
                tried.lock().unwrap().push(id);
                if fail.contains(&id) {
                    Err(error())
                } else {
                    Ok(())
                }
            });
            (result, tried.into_inner().unwrap())
        };
        assert!(approve(&[], refused).0.is_ok());
        let (result, tried) = approve(&[1], refused);
        assert_eq!(tried, [1, 2, 3]);
        assert_eq!(
            result.unwrap_err().message,
            "Approved 2 of 3 runs. gh: Not a fork (HTTP 403)"
        );
        let (result, tried) = approve(&[1], || BackendError::new("timeout", "slow"));
        assert_eq!(tried, [1]);
        assert_eq!(result.unwrap_err().message, "slow");
    }

    #[test]
    fn changed_files_are_capped() {
        assert_eq!(
            parse_files(b"a.rs\nsrc/b c.rs\n"),
            (vec!["a.rs".to_owned(), "src/b c.rs".to_owned()], false)
        );
        let (files, truncated) = parse_files("x\n".repeat(3500).as_bytes());
        assert_eq!((files.len(), truncated), (3000, true));
    }

    #[cfg(unix)]
    #[test]
    fn explains_gh_failures() {
        use std::os::unix::process::ExitStatusExt;
        let output = |code: i32, stderr: &str| Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: Vec::new(),
            stderr: stderr.into(),
        };
        assert_eq!(gh_error(&output(4, "")).code, "gh_auth");
        assert_eq!(
            gh_error(&output(
                1,
                "HTTP 401: Bad credentials\nTry authenticating with:  gh auth login"
            ))
            .code,
            "gh_auth"
        );
        assert_eq!(
            gh_error(&output(1, "gh: API rate limit exceeded for user ID 1.")).code,
            "rate_limited"
        );
        let offline = gh_error(&output(1, "error connecting to api.github.com"));
        assert_eq!(offline.code, "github_cli");
        assert!(offline.message.contains("api.github.com"));
        assert!(is_gateway_error(&output(1, "gh: HTTP 502")));
        assert!(!is_gateway_error(&output(1, "gh: HTTP 404")));
    }

    #[test]
    fn finds_local_repositories_by_github_remote() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("widgets");
        gix::init(&path).unwrap();
        let config = path.join(".git/config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str(concat!(
            "[remote \"fork\"]\n\turl = https://github.com/someone/widgets\n",
            "[remote \"origin\"]\n\turl = git@github.com:Octo-Dev/Widgets.git\n",
            "[remote \"mirror\"]\n\turl = https://gitlab.com/octo-dev/widgets\n",
        ));
        std::fs::write(&config, text).unwrap();
        let path = path.to_string_lossy().into_owned();
        let entry = |repo: &str, remote: &str| LocalGithubRepo {
            path: path.clone(),
            repo: repo.into(),
            remote: remote.into(),
        };
        assert_eq!(
            local_github_repos([path.clone(), path.clone(), "/missing".into()]),
            [
                entry("octo-dev/widgets", "origin"),
                entry("someone/widgets", "fork")
            ]
        );
    }

    #[test]
    fn only_github_links_are_opened() {
        assert!(validate_github_url("https://github.com/o/r/pull/1/files").is_ok());
        for url in [
            "http://github.com/o/r",
            "https://github.com.evil.test/",
            "https://github.com@evil.test/",
            "https://gist.github.com/x",
            "file:///etc/passwd",
        ] {
            assert!(validate_github_url(url).is_err(), "{url}");
        }
    }
}
