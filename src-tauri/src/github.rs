use crate::{
    model::{BackendError, Result},
    repo::jobs::redact_credentials,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const REPO_JSON_FIELDS: &str =
    "nameWithOwner,description,isPrivate,isFork,isArchived,updatedAt,url,sshUrl";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubStatus {
    pub installed: bool,
    pub logged_in: bool,
    pub login: Option<String>,
    pub hosts: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GithubRepo {
    pub name_with_owner: String,
    pub description: Option<String>,
    pub is_private: bool,
    pub is_fork: bool,
    pub is_archived: bool,
    pub updated_at: String,
    pub url: String,
    pub ssh_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubRepoList {
    pub repos: Vec<GithubRepo>,
    pub cached_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubChoices {
    pub owners: Vec<String>,
    pub gitignore_templates: Vec<String>,
    pub licenses: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GithubCreateRequest {
    pub owner: String,
    pub name: String,
    pub description: String,
    pub private: bool,
    pub add_readme: bool,
    pub gitignore: Option<String>,
    pub license: Option<String>,
    pub directory_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloneDestination {
    pub path: String,
    pub exists: bool,
    pub same_repo: bool,
}

pub fn github_environment(command: &mut Command) -> &mut Command {
    // Use the user's login-shell environment (gh and git may live on a PATH
    // that only the shell's startup files add), then apply Gitreal's
    // non-interactive overrides on top so nothing can prompt.
    crate::shell_env::apply_user_env(command);
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
}

fn terminate_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // The child is started in its own process group so cancellation also
        // stops helper processes such as Git spawned by the GitHub CLI.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
}

fn process_percent(chunk: &[u8]) -> Option<u8> {
    let text = String::from_utf8_lossy(chunk);
    if !text.contains("Receiving objects")
        && !text.contains("Resolving deltas")
        && !text.contains("Updating files")
    {
        return None;
    }
    text.split('%')
        .next()
        .and_then(|before| before.split_whitespace().last())
        .and_then(|digits| digits.parse::<u8>().ok())
        .filter(|percent| *percent <= 100)
}

const PROCESS_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Bounds for one child process.
pub(crate) struct ProcessLimits {
    pub timeout: Duration,
    /// More standard output than this is an `output_too_large` error.
    pub max_stdout: Option<u64>,
    /// Working directory; Gitreal's own when none.
    pub directory: Option<PathBuf>,
}

fn run_process(
    program: &str,
    args: &[String],
    cancelled: Option<&AtomicBool>,
    progress: impl FnMut(u8),
) -> Result<Output> {
    let limits = ProcessLimits {
        timeout: PROCESS_TIMEOUT,
        max_stdout: None,
        directory: None,
    };
    let (mut output, timed_out) = run_process_limited(program, args, cancelled, progress, &limits)?;
    if timed_out {
        output
            .stderr
            .extend_from_slice(b"\nProcess timed out after five minutes");
    }
    Ok(output)
}

/// Runs a child process and reports whether it was stopped by the timeout.
pub(crate) fn run_process_limited(
    program: &str,
    args: &[String],
    cancelled: Option<&AtomicBool>,
    mut progress: impl FnMut(u8),
    limits: &ProcessLimits,
) -> Result<(Output, bool)> {
    let mut command = Command::new(program);
    github_environment(&mut command)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(directory) = &limits.directory {
        command.current_dir(directory);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|error| {
        let code = if error.kind() == std::io::ErrorKind::NotFound {
            "process_not_found"
        } else {
            "process_start"
        };
        BackendError::new(code, redact_credentials(&error.to_string()))
    })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| BackendError::new("process_io", "Could not read process output"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| BackendError::new("process_io", "Could not read process progress"))?;
    let max_stdout = limits.max_stdout;
    let stdout_reader = thread::spawn(move || {
        // Read one byte past the limit to tell "exactly full" from "too much".
        // Dropping the reader early closes the pipe, which ends the child.
        let mut reader = stdout.take(max_stdout.map_or(u64::MAX, |limit| limit + 1));
        let mut output = Vec::new();
        reader.read_to_end(&mut output).map(|_| output)
    });
    let (sender, receiver) = mpsc::channel();
    let stderr_reader = thread::spawn(move || {
        let mut reader = stderr;
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    if sender.send(buffer[..count].to_vec()).is_err() {
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });

    let started = Instant::now();
    let mut stderr_tail = Vec::new();
    let mut was_cancelled = false;
    let mut timed_out = false;
    let status = loop {
        while let Ok(chunk) = receiver.try_recv() {
            if let Some(percent) = process_percent(&chunk) {
                progress(percent);
            }
            stderr_tail.extend_from_slice(&chunk);
            if stderr_tail.len() > 32 * 1024 {
                stderr_tail.drain(..stderr_tail.len() - 32 * 1024);
            }
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|error| BackendError::new("process_wait", error))?
        {
            break status;
        }
        if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            was_cancelled = true;
            terminate_child(&mut child);
        } else if started.elapsed() >= limits.timeout {
            timed_out = true;
            terminate_child(&mut child);
        }
        thread::sleep(Duration::from_millis(25));
    };
    while let Ok(chunk) = receiver.try_recv() {
        if let Some(percent) = process_percent(&chunk) {
            progress(percent);
        }
        stderr_tail.extend_from_slice(&chunk);
        if stderr_tail.len() > 32 * 1024 {
            stderr_tail.drain(..stderr_tail.len() - 32 * 1024);
        }
    }
    let _ = stderr_reader.join();
    let stdout = stdout_reader
        .join()
        .map_err(|_| BackendError::new("process_io", "Could not collect process output"))?
        .map_err(|error| BackendError::new("process_io", error))?;
    if was_cancelled {
        return Err(BackendError::new("job_cancelled", "Job cancelled"));
    }
    if max_stdout.is_some_and(|limit| stdout.len() as u64 > limit) {
        return Err(BackendError::new(
            "output_too_large",
            "The response was larger than Gitreal accepts",
        ));
    }
    let output = Output {
        status,
        stdout,
        stderr: stderr_tail,
    };
    Ok((output, timed_out))
}

pub fn valid_owner_or_repo_name(value: &str) -> bool {
    valid_owner(value) || valid_repository_name(value)
}

pub fn valid_owner(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.len() <= 39
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

pub fn valid_repository_name(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.starts_with('-')
        && value.len() <= 100
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub fn valid_description(value: &str) -> bool {
    value.chars().count() <= 350 && !value.chars().any(char::is_control)
}

pub fn valid_clone_url(value: &str) -> bool {
    if value.is_empty() || value.starts_with('-') || value.chars().any(char::is_control) {
        return false;
    }
    if let Some(rest) = value.strip_prefix("https://") {
        if rest.starts_with("github.com/") {
            let path = rest.trim_start_matches("github.com/");
            return valid_repo_path(path);
        }
        return url::Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "https" | "ssh")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        });
    }
    if let Some(rest) = value.strip_prefix("ssh://") {
        return url::Url::parse(&format!("ssh://{rest}")).is_ok_and(|url| {
            url.host_str().is_some()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        });
    }
    if let Some(rest) = value.strip_prefix("git@github.com:") {
        return valid_repo_path(rest);
    }
    if value.starts_with("ext::") || value.starts_with("file:") {
        return false;
    }
    if let Some((host, path)) = value.split_once(':') {
        return !host.is_empty()
            && !host.contains('/')
            && !host.starts_with('-')
            && !path.is_empty()
            && !path.starts_with('-')
            && path.split('/').all(|part| {
                !part.is_empty()
                    && part != "."
                    && part != ".."
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.@".contains(&byte))
            });
    }
    false
}

fn valid_repo_path(path: &str) -> bool {
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(owner), Some(repo), None)
            if valid_owner(owner) && valid_repository_name(repo)
    )
}

pub fn github_status_argv() -> Vec<&'static str> {
    vec!["auth", "status", "--hostname", "github.com"]
}

pub fn gh_version_argv() -> Vec<&'static str> {
    vec!["--version"]
}

pub fn git_protocol_argv() -> Vec<&'static str> {
    vec!["config", "get", "git_protocol"]
}

pub fn gitignore_templates_argv() -> Vec<&'static str> {
    vec!["api", "gitignore/templates", "--jq", ".[]"]
}

pub fn licenses_argv() -> Vec<&'static str> {
    vec!["api", "licenses", "--jq", ".[].key"]
}

pub fn own_repos_argv() -> Vec<&'static str> {
    vec![
        "repo",
        "list",
        "--limit",
        "1000",
        "--json",
        REPO_JSON_FIELDS,
    ]
}

pub fn org_repos_argv(org: &str) -> Vec<String> {
    vec![
        "repo".into(),
        "list".into(),
        org.into(),
        "--limit".into(),
        "1000".into(),
        "--json".into(),
        REPO_JSON_FIELDS.into(),
    ]
}

pub fn organizations_argv() -> Vec<&'static str> {
    vec!["api", "user/orgs", "--jq", ".[].login"]
}

pub fn create_repo_argv(
    owner: &str,
    name: &str,
    description: &str,
    private: bool,
    add_readme: bool,
    gitignore: Option<&str>,
    license: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "repo".into(),
        "create".into(),
        format!("{owner}/{name}"),
        if private { "--private" } else { "--public" }.into(),
    ];
    if !description.is_empty() {
        args.extend(["--description".into(), description.into()]);
    }
    if add_readme {
        args.push("--add-readme".into());
    }
    if let Some(template) = gitignore {
        args.extend(["--gitignore".into(), template.into()]);
    }
    if let Some(license) = license {
        args.extend(["--license".into(), license.into()]);
    }
    args.push("--clone=false".into());
    args
}

pub fn publish_repo_argv(
    owner: &str,
    name: &str,
    description: &str,
    private: bool,
    source: &Path,
) -> Vec<String> {
    let mut args = vec![
        "repo".into(),
        "create".into(),
        format!("{owner}/{name}"),
        if private { "--private" } else { "--public" }.into(),
    ];
    if !description.is_empty() {
        args.extend(["--description".into(), description.into()]);
    }
    args.extend([
        "--source".into(),
        source.to_string_lossy().into_owned(),
        "--remote".into(),
        "origin".into(),
        "--push".into(),
    ]);
    args
}

pub fn clone_argv(url: &str, destination: &Path) -> Vec<String> {
    vec![
        "clone".into(),
        "--progress".into(),
        "--".into(),
        url.into(),
        destination.to_string_lossy().into_owned(),
    ]
}

pub fn destination_path(
    projects_dir: &Path,
    repo_name: &str,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    let mut candidate = projects_dir.join(repo_name);
    let mut suffix = 2;
    while exists(&candidate) {
        candidate = projects_dir.join(format!("{repo_name}-{suffix}"));
        suffix += 1;
    }
    candidate
}

pub fn clone_destination(
    projects_dir: &Path,
    repo_name: &str,
    url: &str,
) -> Result<CloneDestination> {
    if !valid_repository_name(repo_name) || !valid_clone_url(url) {
        return Err(BackendError::new(
            "invalid_clone_request",
            "Invalid repository name or URL",
        ));
    }
    let root = projects_dir
        .canonicalize()
        .map_err(|error| BackendError::new("projects_dir", error))?;
    let original = root.join(repo_name);
    if original.exists() {
        if repo_has_remote(&original, url) {
            return Ok(CloneDestination {
                path: original.to_string_lossy().into_owned(),
                exists: true,
                same_repo: true,
            });
        }
        let destination = destination_path(&root, repo_name, Path::exists);
        return Ok(CloneDestination {
            path: destination.to_string_lossy().into_owned(),
            exists: false,
            same_repo: false,
        });
    }
    Ok(CloneDestination {
        path: original.to_string_lossy().into_owned(),
        exists: false,
        same_repo: false,
    })
}

fn repo_has_remote(path: &Path, wanted: &str) -> bool {
    let Ok(repo) = gix::open(path) else {
        return false;
    };
    let config = repo.config_snapshot();
    repo.remote_names().iter().any(|name| {
        let name = name.to_string();
        config.string_by("remote", &name, "url").is_some_and(|url| {
            normalize_remote(url.to_string().as_str()) == normalize_remote(wanted)
        })
    })
}

fn normalize_remote(url: &str) -> String {
    url.trim().trim_end_matches(".git").to_ascii_lowercase()
}

/// The lowercase `owner/name` a github.com remote URL points at.
pub fn github_repo_from_remote(url: &str) -> Option<String> {
    let url = normalize_remote(url);
    let path = [
        "https://github.com/",
        "ssh://git@github.com/",
        "git@github.com:",
    ]
    .iter()
    .find_map(|prefix| url.strip_prefix(prefix))?;
    valid_repo_path(path).then(|| path.to_owned())
}

pub fn parse_auth_status(output: &str, _exit_success: bool) -> GithubStatus {
    let mut github_accounts = Vec::new();
    let mut hosts = Vec::new();
    let mut current_github_account = None;
    let mut active_account = None;
    for line in output.lines() {
        if line.contains("Logged in to ") {
            if let Some(host) = line
                .split("Logged in to ")
                .nth(1)
                .and_then(|part| part.split_whitespace().next())
            {
                if !hosts.iter().any(|entry| entry == host) {
                    hosts.push(host.to_owned());
                }
                if host == "github.com" {
                    // gh >= 2.40 prints "Logged in to github.com account NAME (keyring)";
                    // older releases (e.g. Ubuntu 22.04's 2.4.0) print
                    // "Logged in to github.com as NAME (/path/hosts.yml)".
                    if let Some(account) = line
                        .split(" account ")
                        .nth(1)
                        .or_else(|| line.split(" as ").nth(1))
                        .and_then(|part| part.split_whitespace().next())
                    {
                        current_github_account = Some(account.to_owned());
                        if !github_accounts.iter().any(|entry| entry == account) {
                            github_accounts.push(account.to_owned());
                        }
                    }
                } else {
                    current_github_account = None;
                }
            }
        } else if line.contains("Active account: true") {
            active_account = current_github_account.clone();
        }
    }
    // `gh auth status` exits non-zero when *any* stored account has a problem
    // (for example an expired token for a second account), even though a
    // working github.com login exists. A successful "Logged in to github.com"
    // line is the signal that matters.
    let logged_in = !github_accounts.is_empty();
    GithubStatus {
        installed: true,
        logged_in,
        login: active_account.or_else(|| github_accounts.into_iter().next()),
        hosts,
    }
}

fn output_text(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    redact_credentials(&format!("{stdout}{stderr}"))
}

fn run_gh(args: &[String]) -> Result<Output> {
    run_gh_with(args, None, |_| {})
}

fn run_gh_with(
    args: &[String],
    cancelled: Option<&AtomicBool>,
    progress: impl FnMut(u8),
) -> Result<Output> {
    run_process("gh", args, cancelled, progress)
}

fn gh_text(args: Vec<String>) -> Result<String> {
    let output = run_gh(&args)?;
    if !output.status.success() {
        return Err(BackendError::new(
            "github_cli",
            output_text(&output).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn github_status() -> GithubStatus {
    let mut version = Command::new("gh");
    github_environment(&mut version).args(gh_version_argv());
    if !version.output().is_ok_and(|output| output.status.success()) {
        return GithubStatus::default();
    }
    let output = run_gh(
        &github_status_argv()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    );
    match output {
        Ok(output) => parse_auth_status(&output_text(&output), output.status.success()),
        Err(_) => GithubStatus {
            installed: true,
            ..GithubStatus::default()
        },
    }
}

fn parse_repo_list(json: &str) -> Result<Vec<GithubRepo>> {
    serde_json::from_str(json).map_err(|error| BackendError::new("github_json", error))
}

pub fn list_repositories() -> Result<GithubRepoList> {
    let own = gh_text(own_repos_argv().into_iter().map(str::to_owned).collect())?;
    let orgs = gh_text(
        organizations_argv()
            .into_iter()
            .map(str::to_owned)
            .collect(),
    )?;
    let organizations = orgs
        .lines()
        .map(str::trim)
        .filter(|org| valid_owner(org))
        .collect::<Vec<_>>();
    let mut repos = parse_repo_list(&own)?;
    let org_results = thread::scope(|scope| {
        let mut handles = Vec::new();
        for batch in organizations.chunks(4) {
            for org in batch {
                handles.push(scope.spawn(move || {
                    gh_text(org_repos_argv(org)).and_then(|json| parse_repo_list(&json))
                }));
            }
            for handle in handles.drain(..) {
                match handle.join() {
                    Ok(Ok(list)) => repos.extend(list),
                    Ok(Err(error)) => return Err(error),
                    Err(_) => {
                        return Err(BackendError::new(
                            "github_cli",
                            "Repository list request failed",
                        ));
                    }
                }
            }
        }
        Ok(())
    });
    org_results?;
    repos.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    let mut seen = HashSet::new();
    repos.retain(|repo| seen.insert(repo.name_with_owner.to_ascii_lowercase()));
    Ok(GithubRepoList {
        repos,
        cached_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    })
}

pub fn get_choices() -> Result<GithubChoices> {
    let owners = get_owners()?;
    let gitignore_templates = gh_text(
        gitignore_templates_argv()
            .into_iter()
            .map(str::to_owned)
            .collect(),
    )
    .map(|output| {
        output
            .lines()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect()
    })?;
    let licenses = gh_text(licenses_argv().into_iter().map(str::to_owned).collect())?
        .lines()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(GithubChoices {
        owners,
        gitignore_templates,
        licenses,
    })
}

pub fn get_owners() -> Result<Vec<String>> {
    let account = github_status().login.into_iter().collect::<Vec<_>>();
    let orgs = gh_text(
        organizations_argv()
            .into_iter()
            .map(str::to_owned)
            .collect(),
    )?;
    let mut owners = account;
    owners.extend(
        orgs.lines()
            .map(str::trim)
            .filter(|org| valid_owner(org))
            .map(str::to_owned),
    );
    owners.sort();
    owners.dedup();
    Ok(owners)
}

pub fn create_github_repo(
    owner: &str,
    name: &str,
    description: &str,
    private: bool,
    add_readme: bool,
    gitignore: Option<&str>,
    license: Option<&str>,
) -> Result<()> {
    let request = GithubCreateRequest {
        owner: owner.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        private,
        add_readme,
        gitignore: gitignore.map(str::to_owned),
        license: license.map(str::to_owned),
        directory_name: name.to_owned(),
    };
    create_github_repo_with(&request, None, |_| {})
}

pub fn create_github_repo_with(
    request: &GithubCreateRequest,
    cancelled: Option<&AtomicBool>,
    progress: impl FnMut(u8),
) -> Result<()> {
    validate_repo_form(&request.owner, &request.name, &request.description)?;
    let choices = get_choices()?;
    if request.gitignore.as_deref().is_some_and(|template| {
        !choices
            .gitignore_templates
            .iter()
            .any(|entry| entry == template)
    }) || request
        .license
        .as_deref()
        .is_some_and(|license| !choices.licenses.iter().any(|entry| entry == license))
        || !choices.owners.iter().any(|entry| entry == &request.owner)
    {
        return Err(BackendError::new(
            "invalid_github_choice",
            "Choose an owner, .gitignore template, and license from the available lists",
        ));
    }
    let output = run_gh_with(
        &create_repo_argv(
            &request.owner,
            &request.name,
            &request.description,
            request.private,
            request.add_readme,
            request.gitignore.as_deref(),
            request.license.as_deref(),
        ),
        cancelled,
        progress,
    )?;
    if !output.status.success() {
        return Err(BackendError::new(
            "github_create",
            output_text(&output).trim().to_owned(),
        ));
    }
    Ok(())
}

pub fn publish_github_repo(
    source: &Path,
    owner: &str,
    name: &str,
    description: &str,
    private: bool,
) -> Result<()> {
    publish_github_repo_with(source, owner, name, description, private, None, |_| {})
}

pub fn publish_github_repo_with(
    source: &Path,
    owner: &str,
    name: &str,
    description: &str,
    private: bool,
    cancelled: Option<&AtomicBool>,
    progress: impl FnMut(u8),
) -> Result<()> {
    validate_publish_target(source, owner, name, description)?;
    let output = run_gh_with(
        &publish_repo_argv(owner, name, description, private, source),
        cancelled,
        progress,
    )?;
    if !output.status.success() {
        return Err(BackendError::new(
            "github_publish",
            output_text(&output).trim().to_owned(),
        ));
    }
    Ok(())
}

pub fn validate_publish_target(
    source: &Path,
    owner: &str,
    name: &str,
    description: &str,
) -> Result<()> {
    validate_repo_form(owner, name, description)?;
    if !get_owners()?.iter().any(|entry| entry == owner) {
        return Err(BackendError::new(
            "invalid_github_owner",
            "Choose your account or an organization you belong to",
        ));
    }
    let repo = gix::open(source).map_err(|error| BackendError::new("not_repository", error))?;
    if repo.head_id().is_err() {
        return Err(BackendError::new(
            "no_commits",
            "Create a first commit before publishing this repository",
        ));
    }
    if !repo.remote_names().is_empty() {
        return Err(BackendError::new(
            "has_remotes",
            "This repository already has a remote",
        ));
    }
    Ok(())
}

pub fn validate_repo_form(owner: &str, name: &str, description: &str) -> Result<()> {
    if !valid_owner(owner) || !valid_repository_name(name) {
        return Err(BackendError::new(
            "invalid_repo_name",
            "Owner names allow letters, numbers, and hyphens; repository names also allow dots and underscores",
        ));
    }
    if !valid_description(description) {
        return Err(BackendError::new(
            "invalid_description",
            "Description must be at most 350 characters and contain no control characters",
        ));
    }
    Ok(())
}

pub fn clone_repository(url: &str, destination: &Path) -> Result<()> {
    clone_repository_with(url, destination, None, |_| {})
}

pub fn clone_repository_with(
    url: &str,
    destination: &Path,
    cancelled: Option<&AtomicBool>,
    progress: impl FnMut(u8),
) -> Result<()> {
    if !valid_clone_url(url) {
        return Err(BackendError::new(
            "invalid_clone_url",
            "Enter a valid HTTPS or SSH Git URL",
        ));
    }
    clone_from_validated_url(url, destination, cancelled, progress)
}

fn clone_from_validated_url(
    url: &str,
    destination: &Path,
    cancelled: Option<&AtomicBool>,
    progress: impl FnMut(u8),
) -> Result<()> {
    std::fs::create_dir(destination).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            BackendError::new("destination_exists", "The destination already exists")
        } else {
            BackendError::new("clone_destination", error)
        }
    })?;
    let output = match run_process("git", &clone_argv(url, destination), cancelled, progress) {
        Ok(output) => output,
        Err(error) => {
            remove_created_clone(destination)?;
            return Err(error);
        }
    };
    if output.status.success() {
        return Ok(());
    }
    remove_created_clone(destination)?;
    Err(BackendError::new(
        "git_clone",
        redact_credentials(&String::from_utf8_lossy(&output.stderr)),
    ))
}

fn remove_created_clone(destination: &Path) -> Result<()> {
    std::fs::remove_dir_all(destination).map_err(|error| BackendError::new("clone_cleanup", error))
}

pub fn git_protocol() -> String {
    run_gh(
        &git_protocol_argv()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )
    .ok()
    .filter(|output| output.status.success())
    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    .unwrap_or_else(|| "https".into())
}

pub fn clone_url<'a>(repo: &'a GithubRepo, protocol: &str) -> &'a str {
    if protocol == "ssh" {
        &repo.ssh_url
    } else {
        &repo.url
    }
}

pub fn command_timeout() -> Duration {
    Duration::from_secs(5 * 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_owner_names_and_descriptions() {
        assert!(valid_owner_or_repo_name("my-org_2"));
        assert!(valid_owner("my-org"));
        assert!(!valid_owner("my_org"));
        assert!(valid_repository_name("my.repo_2"));
        assert!(!valid_repository_name(".."));
        assert!(!valid_owner_or_repo_name("-owner"));
        assert!(!valid_owner_or_repo_name("owner/name"));
        assert!(!valid_owner_or_repo_name("bad name"));
        assert!(valid_description(&"x".repeat(350)));
        assert!(valid_description(&"é".repeat(350)));
        assert!(!valid_description(&"x".repeat(351)));
        assert!(!valid_description("bad\nvalue"));
    }

    #[test]
    fn validates_clone_schemes_and_rejects_dangerous_protocols() {
        for url in [
            "https://github.com/owner/repo",
            "https://github.com/owner/repo.git",
            "git@github.com:owner/repo.git",
            "https://git.example.test/group/repo.git",
            "ssh://git.example.test/group/repo.git",
            "ssh://git@git.example.test/group/repo.git",
            "git@example.test:group/repo.git",
        ] {
            assert!(valid_clone_url(url), "{url}");
        }
        for url in [
            "-help",
            "file:///tmp/repo",
            "ext::sh -c evil",
            "https://user:password@github.com/owner/repo",
            "https://github.com/-owner/repo",
        ] {
            assert!(!valid_clone_url(url), "{url}");
        }
    }

    #[test]
    fn finds_the_github_repository_of_a_remote() {
        for url in [
            "https://github.com/Owner/My.Repo.git",
            "https://github.com/owner/my.repo",
            "git@github.com:owner/my.repo.git",
            "ssh://git@github.com/owner/my.repo.git",
        ] {
            assert_eq!(
                github_repo_from_remote(url).as_deref(),
                Some("owner/my.repo"),
                "{url}"
            );
        }
        for url in [
            "https://github.com.evil.test/owner/repo",
            "https://gitlab.com/owner/repo",
            "https://github.com/owner",
            "/srv/git/repo.git",
        ] {
            assert_eq!(github_repo_from_remote(url), None, "{url}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn limited_processes_stop_at_the_timeout_and_the_output_cap() {
        let run = |script: &str, timeout: u64, max: u64| {
            run_process_limited(
                "sh",
                &["-c".to_owned(), script.to_owned()],
                None,
                |_| {},
                &ProcessLimits {
                    timeout: Duration::from_millis(timeout),
                    max_stdout: Some(max),
                    directory: None,
                },
            )
        };
        let (output, timed_out) = run("printf 12345", 10_000, 5).unwrap();
        assert_eq!(
            (output.stdout.as_slice(), timed_out),
            (&b"12345"[..], false)
        );
        assert_eq!(
            run("yes", 10_000, 1000).unwrap_err().code,
            "output_too_large"
        );
        let started = Instant::now();
        assert!(run("sleep 30", 100, 5).unwrap().1);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn argv_builders_match_expected_commands() {
        assert_eq!(
            create_repo_argv(
                "org",
                "repo",
                "hello",
                true,
                true,
                Some("Rust"),
                Some("mit")
            ),
            [
                "repo",
                "create",
                "org/repo",
                "--private",
                "--description",
                "hello",
                "--add-readme",
                "--gitignore",
                "Rust",
                "--license",
                "mit",
                "--clone=false"
            ]
        );
        assert_eq!(
            publish_repo_argv("me", "repo", "", false, Path::new("/tmp/repo")),
            [
                "repo",
                "create",
                "me/repo",
                "--public",
                "--source",
                "/tmp/repo",
                "--remote",
                "origin",
                "--push"
            ]
        );
        assert_eq!(
            clone_argv("https://github.com/me/repo.git", Path::new("/tmp/repo")),
            [
                "clone",
                "--progress",
                "--",
                "https://github.com/me/repo.git",
                "/tmp/repo"
            ]
        );
        assert_eq!(
            github_status_argv(),
            ["auth", "status", "--hostname", "github.com"]
        );
        assert_eq!(gh_version_argv(), ["--version"]);
        assert_eq!(git_protocol_argv(), ["config", "get", "git_protocol"]);
        assert_eq!(
            own_repos_argv(),
            [
                "repo",
                "list",
                "--limit",
                "1000",
                "--json",
                REPO_JSON_FIELDS
            ]
        );
        assert_eq!(
            org_repos_argv("my-org"),
            [
                "repo",
                "list",
                "my-org",
                "--limit",
                "1000",
                "--json",
                REPO_JSON_FIELDS
            ]
        );
        assert_eq!(
            organizations_argv(),
            ["api", "user/orgs", "--jq", ".[].login"]
        );
        assert_eq!(
            gitignore_templates_argv(),
            ["api", "gitignore/templates", "--jq", ".[]"]
        );
        assert_eq!(licenses_argv(), ["api", "licenses", "--jq", ".[].key"]);
        assert_eq!(
            create_repo_argv("me", "repo", "", false, false, None, None),
            ["repo", "create", "me/repo", "--public", "--clone=false"]
        );
    }

    #[test]
    fn parses_auth_output_for_accounts_and_hosts() {
        let output = "github.com\n  ✓ Logged in to github.com account alice (keyring)\n  ✓ Logged in to github.com account bob (keyring)";
        let status = parse_auth_status(output, true);
        assert!(status.logged_in);
        assert_eq!(status.login.as_deref(), Some("alice"));
        assert_eq!(status.hosts, ["github.com"]);
        assert!(!parse_auth_status("You are not logged into any GitHub hosts", false).logged_in);
    }

    #[test]
    fn parses_legacy_auth_status_format() {
        let output = "github.com\n  ✓ Logged in to github.com as Dissolutio (/home/me/.config/gh/hosts.yml)\n  ✓ Git operations for github.com configured to use https protocol.\n  ✓ Token: *******************";
        let status = parse_auth_status(output, true);
        assert!(status.logged_in);
        assert_eq!(status.login.as_deref(), Some("Dissolutio"));
    }

    #[test]
    fn working_login_counts_even_when_another_account_fails() {
        let output = "github.com\n  ✓ Logged in to github.com account good (keyring)\n  - Active account: true\n  X Failed to log in to github.com account stale (keyring)\n  - The token in keyring is invalid.";
        let status = parse_auth_status(output, false);
        assert!(status.logged_in);
        assert_eq!(status.login.as_deref(), Some("good"));
        let only_failed = "github.com\n  X Failed to log in to github.com account stale (keyring)";
        assert!(!parse_auth_status(only_failed, false).logged_in);
    }

    #[test]
    fn account_is_selected_only_from_github_com() {
        let output = "Logged in to enterprise.example account enterprise-user (keyring)\nLogged in to github.com account first-user (keyring)\n  - Active account: false\nLogged in to github.com account active-user (keyring)\n  - Active account: true";
        let status = parse_auth_status(output, true);
        assert_eq!(status.login.as_deref(), Some("active-user"));
        assert_eq!(status.hosts, ["enterprise.example", "github.com"]);
    }

    #[test]
    fn parses_repo_json_and_resolves_collisions() {
        let fixture = r#"[{"nameWithOwner":"a/r","description":null,"isPrivate":true,"isFork":false,"isArchived":false,"updatedAt":"2025-01-01T00:00:00Z","url":"https://github.com/a/r","sshUrl":"git@github.com:a/r.git"}]"#;
        let repos = parse_repo_list(fixture).unwrap();
        assert_eq!(repos[0].name_with_owner, "a/r");
        let path = destination_path(Path::new("/projects"), "r", |path| {
            path.ends_with("r") || path.ends_with("r-2")
        });
        assert_eq!(path, Path::new("/projects/r-3"));
    }

    #[test]
    fn argv_never_requests_auth_token() {
        assert!(
            !github_status_argv()
                .windows(2)
                .any(|pair| pair == ["auth", "token"])
        );
        assert!(
            !own_repos_argv()
                .windows(2)
                .any(|pair| pair == ["auth", "token"])
        );
    }

    #[test]
    fn local_bare_repository_clone_succeeds() {
        let temp = tempfile::tempdir().unwrap();
        let bare = temp.path().join("remote.git");
        let destination = temp.path().join("clone");
        assert!(
            Command::new("git")
                .args(["init", "--bare", bare.to_str().unwrap()])
                .output()
                .unwrap()
                .status
                .success()
        );
        clone_from_validated_url(bare.to_str().unwrap(), &destination, None, |_| {}).unwrap();
        assert!(destination.join(".git").exists());
    }

    #[test]
    fn clone_preserves_an_existing_destination() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("existing");
        std::fs::create_dir(&destination).unwrap();
        let marker = destination.join("keep.txt");
        std::fs::write(&marker, "keep").unwrap();

        let error =
            clone_repository("https://github.com/owner/repo.git", &destination).unwrap_err();

        assert_eq!(error.code, "destination_exists");
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "keep");
    }

    #[test]
    fn clone_destination_recognizes_same_remote_and_suggests_suffix() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("projects");
        std::fs::create_dir(&root).unwrap();
        let existing = root.join("repo");
        std::fs::create_dir(&existing).unwrap();
        assert!(
            Command::new("git")
                .args(["init", existing.to_str().unwrap()])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-C",
                    existing.to_str().unwrap(),
                    "remote",
                    "add",
                    "origin",
                    "https://github.com/me/repo.git",
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        let same = clone_destination(&root, "repo", "https://github.com/me/repo").unwrap();
        assert!(same.exists && same.same_repo);
        let different = clone_destination(&root, "repo", "https://github.com/other/repo").unwrap();
        assert_eq!(Path::new(&different.path), root.join("repo-2"));
    }

    #[cfg(unix)]
    #[test]
    fn fake_gh_cli_lists_creates_and_publishes_without_requesting_tokens() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let fake_bin = temp.path().join("bin");
        std::fs::create_dir(&fake_bin).unwrap();
        let gh = fake_bin.join("gh");
        std::fs::write(
            &gh,
            r#"#!/bin/sh
printf '<%s>' "$@" >> "$FAKE_GH_TRACE"
printf '\n' >> "$FAKE_GH_TRACE"
if [ "$1" = auth ] && [ "$2" = token ]; then
  echo "FAKE_TOKEN"
  exit 97
fi
if [ "$GH_PROMPT_DISABLED" != 1 ] || [ "$GH_NO_UPDATE_NOTIFIER" != 1 ] || [ "$NO_COLOR" != 1 ] || [ "$GIT_TERMINAL_PROMPT" != 0 ]; then
  echo "required non-interactive environment missing" >&2
  exit 98
fi
if [ "$1" = --version ]; then echo "gh version test"; exit 0; fi
if [ "$1" = auth ] && [ "$2" = status ]; then
  printf 'Logged in to github.com account alice (keyring)\n'
  exit 0
fi
if [ "$1" = repo ] && [ "$2" = list ]; then
  if [ "$3" = org-one ]; then
    printf '[{"nameWithOwner":"org-one/project","description":"Org project","isPrivate":false,"isFork":false,"isArchived":false,"updatedAt":"2025-02-01T00:00:00Z","url":"https://github.com/org-one/project","sshUrl":"git@github.com:org-one/project.git"}]\n'
  else
    printf '[{"nameWithOwner":"alice/project","description":"My project","isPrivate":true,"isFork":false,"isArchived":false,"updatedAt":"2025-01-01T00:00:00Z","url":"https://github.com/alice/project","sshUrl":"git@github.com:alice/project.git"}]\n'
  fi
  exit 0
fi
if [ "$1" = api ] && [ "$2" = user/orgs ]; then echo org-one; exit 0; fi
if [ "$1" = api ] && [ "$2" = gitignore/templates ]; then echo Rust; exit 0; fi
if [ "$1" = api ] && [ "$2" = licenses ]; then echo mit; exit 0; fi
if [ "$1" = config ] && [ "$2" = get ]; then echo https; exit 0; fi
if [ "$1" = repo ] && [ "$2" = create ]; then exit 0; fi
echo "unexpected gh arguments" >&2
exit 2
"#,
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&gh).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&gh, permissions).unwrap();
        let trace = temp.path().join("trace");
        let path = std::env::join_paths(std::iter::once(fake_bin.clone()).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "github::tests::fake_gh_cli_child_flow",
                "--nocapture",
            ])
            .env("PATH", path)
            .env("FAKE_GH_TRACE", &trace)
            .env("FAKE_GH_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let trace = std::fs::read_to_string(trace).unwrap();
        assert!(!trace.contains("<auth><token>"));
        assert!(trace.contains("<repo><list><org-one>"));
        assert!(trace.contains("<--source>"));
        assert!(trace.contains("<--push>"));
    }

    #[cfg(unix)]
    #[test]
    fn fake_gh_cli_child_flow() {
        if std::env::var_os("FAKE_GH_CHILD").is_none() {
            return;
        }
        let repos = list_repositories().unwrap();
        assert_eq!(repos.repos.len(), 2);
        assert_eq!(repos.repos[0].name_with_owner, "org-one/project");
        let choices = get_choices().unwrap();
        assert!(choices.owners.contains(&"alice".into()));
        assert!(choices.owners.contains(&"org-one".into()));
        assert_eq!(choices.gitignore_templates, ["Rust"]);
        assert_eq!(choices.licenses, ["mit"]);
        create_github_repo(
            "org-one",
            "new-repo",
            "description",
            true,
            true,
            Some("Rust"),
            Some("mit"),
        )
        .unwrap();

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("publish-source");
        std::fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .args(["init", repo.to_str().unwrap()])
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(repo.join("README.md"), "publish test").unwrap();
        assert!(
            Command::new("git")
                .args(["-C", repo.to_str().unwrap(), "add", "README.md"])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-C",
                    repo.to_str().unwrap(),
                    "-c",
                    "user.name=Gitreal Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "-m",
                    "test",
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        publish_github_repo(&repo, "org-one", "published", "", false).unwrap();
    }
}
