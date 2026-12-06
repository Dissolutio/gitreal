use crate::{
    model::{BackendError, Result},
    repo::jobs::redact_credentials,
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloneDestination {
    pub path: String,
    pub exists: bool,
    pub same_repo: bool,
}

pub fn github_environment(command: &mut Command) -> &mut Command {
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
}

pub fn valid_owner_or_repo_name(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.len() <= 100
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub fn valid_description(value: &str) -> bool {
    value.len() <= 350 && !value.chars().any(char::is_control)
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
        });
    }
    if let Some(rest) = value.strip_prefix("ssh://") {
        return url::Url::parse(&format!("ssh://{rest}")).is_ok_and(|url| {
            url.host_str().is_some() && url.username().is_empty() && url.password().is_none()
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
            if valid_owner_or_repo_name(owner) && valid_owner_or_repo_name(repo)
    )
}

pub fn github_status_argv() -> Vec<&'static str> {
    vec!["auth", "status", "--hostname", "github.com"]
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
    if !valid_owner_or_repo_name(repo_name) || !valid_clone_url(url) {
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

pub fn parse_auth_status(output: &str, successful: bool) -> GithubStatus {
    let mut accounts = Vec::new();
    let mut hosts = Vec::new();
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
            }
            if let Some(account) = line
                .split(" account ")
                .nth(1)
                .and_then(|part| part.split_whitespace().next())
            {
                if !accounts.iter().any(|entry| entry == account) {
                    accounts.push(account.to_owned());
                }
            }
        }
    }
    let logged_in = successful
        && accounts
            .iter()
            .any(|_| hosts.iter().any(|host| host == "github.com"));
    GithubStatus {
        installed: true,
        logged_in,
        login: accounts.into_iter().next(),
        hosts,
    }
}

fn output_text(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    redact_credentials(&format!("{stdout}{stderr}"))
}

fn run_gh(args: &[String]) -> Result<Output> {
    let mut command = Command::new("gh");
    github_environment(&mut command).args(args);
    command
        .output()
        .map_err(|error| BackendError::new("github_cli", redact_credentials(&error.to_string())))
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
    github_environment(&mut version).arg("--version");
    if version.output().is_err() {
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
        .filter(|org| valid_owner_or_repo_name(org))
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
    repos.dedup_by(|left, right| {
        left.name_with_owner
            .eq_ignore_ascii_case(&right.name_with_owner)
    });
    Ok(GithubRepoList {
        repos,
        cached_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    })
}

pub fn get_choices() -> Result<GithubChoices> {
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
            .filter(|org| valid_owner_or_repo_name(org))
            .map(str::to_owned),
    );
    owners.sort();
    owners.dedup();
    let gitignore_templates = gh_text(vec![
        "api".into(),
        "gitignore/templates".into(),
        "--jq".into(),
        "keys[]".into(),
    ])
    .map(|output| {
        output
            .lines()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect()
    })?;
    let licenses = gh_text(vec![
        "api".into(),
        "licenses".into(),
        "--jq".into(),
        ".[].key".into(),
    ])?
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

pub fn create_github_repo(
    owner: &str,
    name: &str,
    description: &str,
    private: bool,
    add_readme: bool,
    gitignore: Option<&str>,
    license: Option<&str>,
) -> Result<()> {
    validate_repo_form(owner, name, description)?;
    let choices = get_choices()?;
    if gitignore.is_some_and(|template| {
        !choices
            .gitignore_templates
            .iter()
            .any(|entry| entry == template)
    }) || license.is_some_and(|license| !choices.licenses.iter().any(|entry| entry == license))
        || !choices.owners.iter().any(|entry| entry == owner)
    {
        return Err(BackendError::new(
            "invalid_github_choice",
            "Choose an owner, .gitignore template, and license from the available lists",
        ));
    }
    let output = run_gh(&create_repo_argv(
        owner,
        name,
        description,
        private,
        add_readme,
        gitignore,
        license,
    ))?;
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
    validate_repo_form(owner, name, description)?;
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
    let output = run_gh(&publish_repo_argv(
        owner,
        name,
        description,
        private,
        source,
    ))?;
    if !output.status.success() {
        return Err(BackendError::new(
            "github_publish",
            output_text(&output).trim().to_owned(),
        ));
    }
    Ok(())
}

pub fn validate_repo_form(owner: &str, name: &str, description: &str) -> Result<()> {
    if !valid_owner_or_repo_name(owner) || !valid_owner_or_repo_name(name) {
        return Err(BackendError::new(
            "invalid_repo_name",
            "Owner and repository name may contain only letters, numbers, hyphens, and underscores",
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
    if !valid_clone_url(url) {
        return Err(BackendError::new(
            "invalid_clone_url",
            "Enter a valid HTTPS or SSH Git URL",
        ));
    }
    let created_destination = !destination.exists();
    let mut command = Command::new("git");
    github_environment(&mut command)
        .args(clone_argv(url, destination))
        .stderr(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null());
    let output = command
        .output()
        .map_err(|error| BackendError::new("git_clone", redact_credentials(&error.to_string())))?;
    if output.status.success() {
        return Ok(());
    }
    if created_destination && destination.exists() {
        std::fs::remove_dir_all(destination)
            .map_err(|error| BackendError::new("clone_cleanup", error))?;
    }
    Err(BackendError::new(
        "git_clone",
        redact_credentials(&String::from_utf8_lossy(&output.stderr)),
    ))
}

pub fn git_protocol() -> String {
    let mut command = Command::new("gh");
    github_environment(&mut command)
        .args(["config", "get", "git_protocol"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    command
        .output()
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
        assert!(!valid_owner_or_repo_name("-owner"));
        assert!(!valid_owner_or_repo_name("owner/name"));
        assert!(!valid_owner_or_repo_name("bad name"));
        assert!(valid_description(&"x".repeat(350)));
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
}
