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
    collections::{HashMap, HashSet},
    process::Output,
    sync::Mutex,
    thread,
    time::Duration,
};

const PULLS_QUERY: &str = include_str!("pulls.graphql");
const OPEN_PULLS: &str = "is:pr is:open archived:false sort:updated-desc";
const GH_LIMITS: ProcessLimits = ProcessLimits {
    timeout: Duration::from_secs(20),
    max_stdout: Some(2 * 1024 * 1024),
};
const APPROVAL_LOOKUPS_AT_ONCE: usize = 6;
/// The page size of `contexts` in the query.
const MAX_CHECKS: usize = 100;

static LOGIN: Mutex<Option<String>> = Mutex::new(None);
/// Run IDs waiting for approval by repository and head commit, for the pull
/// requests in the last list only.
static APPROVALS: Mutex<Option<Approvals>> = Mutex::new(None);

type ApprovalKey = (String, String);
type Approvals = HashMap<ApprovalKey, Vec<u64>>;

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct PullList {
    pub pulls: Vec<PullRequest>,
    /// How many more results the largest search has than GitHub returned.
    pub not_shown: u64,
    /// Set when GitHub answered only part of the query.
    pub warning: Option<String>,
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
    login: String,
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
    commits: Nodes<CommitNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryNode {
    name_with_owner: String,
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
        Self {
            id: node.id,
            number: node.number,
            title: node.title,
            url: node.url,
            draft: node.is_draft,
            updated_at: node.updated_at,
            additions: node.additions,
            deletions: node.deletions,
            author: node.author.map(|author| author.login),
            head: node.head_ref_name,
            head_sha: node.head_ref_oid,
            base: node.base_ref_name,
            fork: node.is_cross_repository,
            repo: node.repository.name_with_owner,
            labels: node
                .labels
                .map(|labels| labels.nodes.into_iter().flatten().collect())
                .unwrap_or_default(),
            review: node.review_decision,
            mergeable: node.mergeable,
            checks: count_checks(rollup),
            approval_run_ids: Vec::new(),
        }
    }
}

/// Parses the GraphQL answer into the list and the login it was made with.
fn parse_pulls(json: &[u8]) -> Result<(PullList, Option<String>)> {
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
    let list = PullList {
        pulls,
        not_shown,
        warning,
    };
    Ok((list, data.viewer.map(|viewer| viewer.login)))
}

fn error_code(message: &str) -> &'static str {
    if message.to_ascii_lowercase().contains("rate limit") {
        "rate_limited"
    } else {
        "github_cli"
    }
}

fn run_gh(args: &[String]) -> Result<Output> {
    let (output, timed_out) =
        run_process_limited("gh", args, None, |_| {}, &GH_LIMITS).map_err(|error| {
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

fn approval_argv(repo: &str, sha: &str) -> Option<Vec<String>> {
    let (owner, name) = repo.split_once('/')?;
    if !is_plain_name(owner)
        || !is_plain_name(name)
        || !sha.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    Some(vec![
        "api".into(),
        format!("repos/{owner}/{name}/actions/runs?head_sha={sha}&status=action_required"),
        "--jq".into(),
        "[.workflow_runs[].id]".into(),
    ])
}

/// GraphQL does not reliably show runs waiting for approval, but such a pull
/// request has no checks at all yet, or one that requires action.
fn may_need_approval(pull: &PullRequest) -> bool {
    pull.checks.total == 0 || pull.checks.action_required > 0
}

/// Fills in `approval_run_ids`, asking `lookup` only for commits that are not
/// in `cache` (or for all of them with `force`). Leaves `cache` with just the
/// commits of this list.
fn add_approvals(
    pulls: &mut [PullRequest],
    cache: &mut Approvals,
    force: bool,
    lookup: impl Fn(&ApprovalKey) -> Result<Vec<u64>> + Sync,
) {
    let key = |pull: &PullRequest| (pull.repo.clone(), pull.head_sha.clone());
    let wanted: HashSet<ApprovalKey> = pulls
        .iter()
        .filter(|pull| may_need_approval(pull))
        .map(key)
        .collect();
    cache.retain(|key, _| wanted.contains(key));
    let missing: Vec<&ApprovalKey> = wanted
        .iter()
        .filter(|key| force || !cache.contains_key(*key))
        .collect();
    let lookup = &lookup;
    for batch in missing.chunks(APPROVAL_LOOKUPS_AT_ONCE) {
        let results = thread::scope(|scope| {
            let running: Vec<_> = batch
                .iter()
                .map(|key| scope.spawn(move || lookup(key)))
                .collect();
            running
                .into_iter()
                .map(|handle| handle.join())
                .collect::<Vec<_>>()
        });
        let mut failed = false;
        for (key, result) in batch.iter().zip(results) {
            match result {
                Ok(Ok(runs)) => {
                    cache.insert((*key).clone(), runs);
                }
                _ => failed = true,
            }
        }
        // Offline or rate limited: the rest would fail too. Uncached commits
        // are tried again on the next refresh.
        if failed {
            break;
        }
    }
    for pull in pulls.iter_mut().filter(|pull| may_need_approval(pull)) {
        pull.approval_run_ids = cache.get(&key(pull)).cloned().unwrap_or_default();
    }
}

fn lookup_approval((repo, sha): &ApprovalKey) -> Result<Vec<u64>> {
    let Some(args) = approval_argv(repo, sha) else {
        return Ok(Vec::new());
    };
    let output = run_gh(&args)?;
    if !output.status.success() {
        let error = gh_error(&output);
        // Actions is off or not readable in this repository. That is an
        // answer, unlike a rate limit or a network failure.
        if error.code == "github_cli" && error.message.contains("(HTTP 4") {
            return Ok(Vec::new());
        }
        return Err(error);
    }
    serde_json::from_slice(&output.stdout).map_err(|error| BackendError::new("github_json", error))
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
    let (mut list, viewer) = match parsed {
        Ok(parsed) => parsed,
        // `gh` explains a failure better than its empty or partial output.
        Err(_) if !output.status.success() => return Err(gh_error(&output)),
        Err(error) => return Err(error),
    };
    if viewer.is_some_and(|viewer| viewer != login) {
        // `gh auth switch` changed the account; look it up again next time.
        *lock(&LOGIN)? = None;
    }
    let mut cache = lock(&APPROVALS)?.take().unwrap_or_default();
    add_approvals(&mut list.pulls, &mut cache, force, lookup_approval);
    *lock(&APPROVALS)? = Some(cache);
    Ok(list)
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/pulls.json");

    fn fixture() -> PullList {
        parse_pulls(FIXTURE).unwrap().0
    }

    fn pull(list: &PullList, number: u64) -> &PullRequest {
        list.pulls
            .iter()
            .find(|pull| pull.number == number)
            .unwrap()
    }

    #[test]
    fn parses_and_dedupes_the_recorded_response() {
        let (list, viewer) = parse_pulls(FIXTURE).unwrap();
        assert_eq!(viewer.as_deref(), Some("octo-dev"));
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
        let (list, _) = parse_pulls(partial).unwrap();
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
    fn approval_paths_accept_only_plain_names() {
        assert_eq!(
            approval_argv("my_org/repo.js", "abc123").unwrap()[1],
            "repos/my_org/repo.js/actions/runs?head_sha=abc123&status=action_required"
        );
        for (repo, sha) in [
            ("owner", "abc"),
            ("owner/../x", "abc"),
            ("owner/..", "abc"),
            ("owner/a?b", "abc"),
            ("owner/repo", "abc&x=1"),
        ] {
            assert!(approval_argv(repo, sha).is_none(), "{repo} {sha}");
        }
    }

    #[test]
    fn approvals_are_looked_up_once_per_head_commit() {
        let mut list = fixture();
        let calls = AtomicUsize::new(0);
        let lookup = |_: &ApprovalKey| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(vec![7])
        };
        let mut cache = Approvals::new();
        cache.insert(("gone/repo".into(), "abc".into()), vec![1]);
        add_approvals(&mut list.pulls, &mut cache, false, lookup);
        // 103 requires action; 104 and 105 have no checks.
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        assert_eq!(cache.len(), 3, "commits not in the list are dropped");
        assert_eq!(pull(&list, 103).approval_run_ids, [7]);
        assert_eq!(pull(&list, 104).approval_run_ids, [7]);
        assert!(pull(&list, 101).approval_run_ids.is_empty());

        add_approvals(&mut list.pulls, &mut cache, false, lookup);
        assert_eq!(calls.load(Ordering::Relaxed), 3, "cached");
        list.pulls[3].head_sha = "f00d".into();
        add_approvals(&mut list.pulls, &mut cache, false, lookup);
        assert_eq!(calls.load(Ordering::Relaxed), 4, "new commit");
        add_approvals(&mut list.pulls, &mut cache, true, lookup);
        assert_eq!(calls.load(Ordering::Relaxed), 7, "forced");

        // A failed lookup keeps the last answer and is not cached as empty.
        let fail = |_: &ApprovalKey| Err(BackendError::new("github_cli", "offline"));
        add_approvals(&mut list.pulls, &mut cache, true, fail);
        assert_eq!(pull(&list, 103).approval_run_ids, [7]);
        let mut empty = Approvals::new();
        add_approvals(&mut list.pulls, &mut empty, false, fail);
        assert!(empty.is_empty());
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
