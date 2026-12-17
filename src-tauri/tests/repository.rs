use gitreal_lib::{
    model::{FileDiffSource, JobFinished, JobStarted, RefsResponse, RepoChanged, RepoError},
    repo::reader::{Backend, EventSink},
};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

enum RecordedEvent {
    Changed(RepoChanged),
    Error(RepoError),
}

struct EventRecorder(mpsc::Sender<RecordedEvent>);

impl EventSink for EventRecorder {
    fn repo_changed(&self, event: RepoChanged) {
        let _ = self.0.send(RecordedEvent::Changed(event));
    }

    fn repo_error(&self, event: RepoError) {
        let _ = self.0.send(RecordedEvent::Error(event));
    }

    fn job_started(&self, _: JobStarted) {}

    fn job_finished(&self, _: JobFinished) {}
}

struct JobFinishedRecorder(mpsc::Sender<JobFinished>);

impl EventSink for JobFinishedRecorder {
    fn repo_changed(&self, _: RepoChanged) {}

    fn repo_error(&self, _: RepoError) {}

    fn job_started(&self, _: JobStarted) {}

    fn job_finished(&self, event: JobFinished) {
        let _ = self.0.send(event);
    }
}

struct Fixture {
    directory: TempDir,
    path: PathBuf,
}

struct TrackingFixture {
    _directory: TempDir,
    clone: PathBuf,
    writer: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let path = directory.path().join("repository");
        fs::create_dir(&path).unwrap();
        git(&path, &["init", "-b", "main"]);
        git(&path, &["config", "user.name", "Test Author"]);
        git(&path, &["config", "user.email", "author@example.test"]);
        Self { directory, path }
    }

    fn commit(&self, message: &str, content: &str) -> String {
        fs::write(self.path.join("tracked.txt"), content).unwrap();
        git(&self.path, &["add", "."]);
        git(&self.path, &["commit", "-m", message]);
        git(&self.path, &["rev-parse", "HEAD"])
    }

    fn commit_file(&self, path: &str, message: &str, content: &str) -> String {
        fs::write(self.path.join(path), content).unwrap();
        git(&self.path, &["add", path]);
        git(&self.path, &["commit", "-m", message]);
        git(&self.path, &["rev-parse", "HEAD"])
    }

    fn open(&self, backend: &Backend) -> String {
        backend
            .open_repo(self.path.to_string_lossy().into())
            .unwrap()
            .repo_id
    }
}

impl TrackingFixture {
    fn new() -> Self {
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let seed = directory.path().join("seed");
        let remote = directory.path().join("remote.git");
        let clone = directory.path().join("clone");
        let writer = directory.path().join("writer");
        fs::create_dir(&seed).unwrap();
        git(&seed, &["init", "-b", "main"]);
        configure_user(&seed);
        commit_at(&seed, "root.txt", "root", "Root");
        git(
            directory.path(),
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                remote.to_str().unwrap(),
            ],
        );
        git(
            &seed,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&seed, &["push", "-u", "origin", "main"]);
        git(
            directory.path(),
            &["clone", remote.to_str().unwrap(), clone.to_str().unwrap()],
        );
        git(
            directory.path(),
            &["clone", remote.to_str().unwrap(), writer.to_str().unwrap()],
        );
        configure_user(&clone);
        configure_user(&writer);
        git(
            &clone,
            &[
                "config",
                "--replace-all",
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/upstream/*",
            ],
        );
        let initial = git(&clone, &["rev-parse", "HEAD"]);
        for name in ["main", "alternate"] {
            git(
                &clone,
                &[
                    "update-ref",
                    &format!("refs/remotes/upstream/{name}"),
                    &initial,
                ],
            );
        }
        Self {
            _directory: directory,
            clone,
            writer,
        }
    }
}

fn configure_user(path: &Path) {
    git(path, &["config", "user.name", "Test Author"]);
    git(path, &["config", "user.email", "author@example.test"]);
}

fn commit_at(path: &Path, file: &str, content: &str, message: &str) -> String {
    fs::write(path.join(file), content).unwrap();
    git(path, &["add", file]);
    git(path, &["commit", "-m", message]);
    git(path, &["rev-parse", "HEAD"])
}

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(args)
        .current_dir(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().into()
}

fn git_fails(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(args)
        .current_dir(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "git {args:?} unexpectedly succeeded"
    );
    String::from_utf8_lossy(&output.stderr).into()
}

fn wait_for_generation(backend: &Backend, repo_id: &str, before: u64) -> RefsResponse {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let refs = backend.get_refs(repo_id).unwrap();
        if refs.generation > before {
            return refs;
        }
        assert!(
            Instant::now() < deadline,
            "repository generation did not advance"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_change(
    backend: &Backend,
    repo_id: &str,
    events: &mpsc::Receiver<RecordedEvent>,
    before: u64,
) -> RefsResponse {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match events
            .recv_timeout(remaining)
            .expect("timed out waiting for repo-changed")
        {
            RecordedEvent::Changed(event) => {
                assert_eq!(event.repo_id, repo_id);
                if event.generation > before {
                    let refs = backend.get_refs(repo_id).unwrap();
                    // Another refresh may already have landed after this event.
                    assert!(refs.generation >= event.generation);
                    return refs;
                }
            }
            RecordedEvent::Error(error) => {
                panic!("unexpected repository error: {}", error.message);
            }
        }
    }
}

/// Waits for a refresh after `before` whose state satisfies `settled`. A git command
/// that writes several files (e.g. `rebase-merge/*`) can trigger a refresh that
/// observes it half-way, so keep waiting for later refreshes until the state settles.
fn wait_for_settled(
    backend: &Backend,
    repo_id: &str,
    events: &mpsc::Receiver<RecordedEvent>,
    before: u64,
    settled: impl Fn(&RefsResponse) -> bool,
) -> RefsResponse {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut refs = wait_for_change(backend, repo_id, events, before);
    while !settled(&refs) {
        let current = backend.get_refs(repo_id).unwrap();
        if settled(&current) {
            return current;
        }
        assert!(
            Instant::now() < deadline,
            "repository state never settled; last state: operation {:?}, conflicted files {}",
            refs.operation,
            refs.conflicted_files
        );
        refs = wait_for_change(backend, repo_id, events, refs.generation);
    }
    refs
}

fn git_mismatch(backend: &Backend, repo_id: &str, path: &Path) -> Option<String> {
    let expected_commits: Vec<_> = git(path, &["log", "--all", "--topo-order", "--format=%H"])
        .lines()
        .map(str::to_owned)
        .collect();
    let page = backend.get_graph_page(repo_id, 0, 500).unwrap();
    let actual_commits: Vec<_> = page
        .rows
        .iter()
        .map(|row| row.commit_id().unwrap().to_owned())
        .collect();
    let mut sorted_actual = actual_commits.clone();
    let mut sorted_expected = expected_commits;
    sorted_actual.sort();
    sorted_expected.sort();
    if sorted_actual != sorted_expected {
        return Some(format!(
            "commits differ: gitreal {sorted_actual:?}, git {sorted_expected:?}"
        ));
    }
    let positions: HashMap<_, _> = actual_commits
        .iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    for (index, row) in page.rows.iter().enumerate() {
        if !row.parents.iter().all(|parent| positions[parent] > index) {
            return Some(format!("row {index} is not in topological order"));
        }
    }

    let expected_refs: Vec<_> = git(path, &["for-each-ref", "--format=%(refname) %(objectname)"])
        .lines()
        .map(|line| {
            let (name, target) = line.split_once(' ').unwrap();
            (name.to_owned(), target.to_owned())
        })
        .collect();
    let actual_refs: Vec<_> = backend
        .get_refs(repo_id)
        .unwrap()
        .refs
        .into_iter()
        .filter(|reference| reference.kind != "head")
        .map(|reference| {
            (
                reference.full_name,
                reference.target.expect("test refs point to commits"),
            )
        })
        .collect();
    if actual_refs != expected_refs {
        return Some(format!(
            "refs differ: gitreal {actual_refs:?}, git {expected_refs:?}"
        ));
    }
    let refs_generation = backend.get_refs(repo_id).unwrap().generation;
    if page.generation != refs_generation {
        return Some(format!(
            "page generation {} differs from refs generation {refs_generation}",
            page.generation
        ));
    }
    None
}

fn branch_ref<'a>(response: &'a RefsResponse, name: &str) -> &'a gitreal_lib::model::RefInfo {
    response
        .refs
        .iter()
        .find(|reference| reference.name == name)
        .unwrap()
}

/// Multi-step git commands (rebase, a burst of commits) can produce several
/// debounced refreshes; wait until the backend settles on git's final state.
fn wait_for_git_state(
    backend: &Backend,
    repo_id: &str,
    events: &mpsc::Receiver<RecordedEvent>,
    path: &Path,
    before: u64,
) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut generation = wait_for_change(backend, repo_id, events, before).generation;
    loop {
        let Some(mismatch) = git_mismatch(backend, repo_id, path) else {
            return generation;
        };
        assert!(
            Instant::now() < deadline,
            "backend never matched git: {mismatch}"
        );
        generation = wait_for_change(backend, repo_id, events, generation).generation;
    }
}

fn observed_backend() -> (Backend, mpsc::Receiver<RecordedEvent>) {
    let (sender, receiver) = mpsc::channel();
    (
        Backend::with_event_sink(Arc::new(EventRecorder(sender))),
        receiver,
    )
}

fn backend_with_job_events(fixture: &Fixture) -> (Backend, String, mpsc::Receiver<JobFinished>) {
    let (sender, receiver) = mpsc::channel();
    let backend = Backend::with_event_sink(Arc::new(JobFinishedRecorder(sender)));
    let repo_id = fixture.open(&backend);
    (backend, repo_id, receiver)
}

fn wait_for_job_finished(receiver: &mpsc::Receiver<JobFinished>, job_id: &str) -> JobFinished {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let event = receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("timed out waiting for job completion");
        if event.job_id == job_id {
            return event;
        }
    }
}

fn commit_file(fixture: &Fixture, name: &str, content: &str, message: &str) -> String {
    fs::write(fixture.path.join(name), content).unwrap();
    git(&fixture.path, &["add", name]);
    git(&fixture.path, &["commit", "-m", message]);
    git(&fixture.path, &["rev-parse", "HEAD"])
}

#[test]
fn refs_paging_details_and_live_refresh() {
    let fixture = Fixture::new();
    let first = fixture.commit("First commit\n\nFull body", "first");
    git(&fixture.path, &["branch", "feature"]);
    git(
        &fixture.path,
        &["tag", "-a", "v1", "-m", "Annotated tag", &first],
    );
    git(
        &fixture.path,
        &["update-ref", "refs/remotes/origin/main", &first],
    );
    let second = fixture.commit("Second commit", "second");
    git(&fixture.path, &["checkout", "--orphan", "tag-only"]);
    let tag_only = fixture.commit("Only reachable by tag", "tag");
    git(&fixture.path, &["tag", "-a", "archive", "-m", "Archive"]);
    git(&fixture.path, &["checkout", "main"]);
    git(&fixture.path, &["branch", "-D", "tag-only"]);
    let before = git(&fixture.path, &["status", "--porcelain=v1"]);
    let refs_before = git(&fixture.path, &["show-ref"]);
    let backend = Backend::default();
    let id = fixture.open(&backend);
    let refs = backend.get_refs(&id).unwrap().refs;
    assert!(
        refs.iter()
            .any(|r| r.name == "main" && r.is_head && r.kind == "local")
    );
    assert!(
        refs.iter()
            .any(|r| r.kind == "remote" && r.target.as_ref() == Some(&first))
    );
    assert!(
        refs.iter()
            .any(|r| r.name == "v1" && r.target.as_ref() == Some(&first))
    );
    let all = backend.get_graph_page(&id, 0, 500).unwrap();
    assert_eq!(all.total, 3);
    assert!(
        all.rows
            .iter()
            .any(|row| row.commit_id() == Some(tag_only.as_str()))
    );
    let positions: HashMap<_, _> = all
        .rows
        .iter()
        .enumerate()
        .map(|(i, row)| (row.commit_id().unwrap(), i))
        .collect();
    for (index, row) in all.rows.iter().enumerate() {
        for parent in &row.parents {
            assert!(positions[parent.as_str()] > index);
        }
        let page = backend.get_graph_page(&id, index, 1).unwrap();
        assert_eq!(
            serde_json::to_value(&page.rows[0]).unwrap(),
            serde_json::to_value(row).unwrap()
        );
    }
    let detail = backend.get_commit_detail(&id, &first).unwrap();
    assert_eq!(detail.message, "First commit\n\nFull body\n");
    assert_eq!(detail.author, "Test Author");
    assert_eq!(detail.author_email, "author@example.test");
    assert_eq!(detail.changed_paths[0].path, "tracked.txt");
    assert_eq!(detail.changed_paths[0].status, "added");
    let detail = backend.get_commit_detail(&id, &second).unwrap();
    assert_eq!(detail.parents, vec![first]);
    assert_eq!(detail.changed_paths[0].status, "modified");
    assert_eq!(git(&fixture.path, &["status", "--porcelain=v1"]), before);
    assert_eq!(git(&fixture.path, &["show-ref"]), refs_before);
    let generation = all.generation;
    fixture.commit("After snapshot", "later");
    wait_for_generation(&backend, &id, generation);
    assert_eq!(backend.get_graph_page(&id, 0, 500).unwrap().total, 4);
    let fresh = fixture.open(&backend);
    assert_eq!(backend.get_graph_page(&fresh, 0, 500).unwrap().total, 4);
    backend.close_repo(&id).unwrap();
    assert_eq!(
        backend.get_refs(&id).unwrap_err().code,
        "unknown_repository"
    );
}

#[test]
fn commit_file_diff_reads_old_path_for_renamed_content() {
    let fixture = Fixture::new();
    fixture.commit_file(
        "old.txt",
        "initial file",
        "shared one\nshared two\nshared three\noriginal\n",
    );
    fs::rename(fixture.path.join("old.txt"), fixture.path.join("new.txt")).unwrap();
    fs::write(
        fixture.path.join("new.txt"),
        "shared one\nshared two\nshared three\nupdated\n",
    )
    .unwrap();
    git(&fixture.path, &["add", "-A"]);
    git(&fixture.path, &["commit", "-m", "rename and modify"]);
    let commit_id = git(&fixture.path, &["rev-parse", "HEAD"]);
    let backend = Backend::default();
    let repo_id = fixture.open(&backend);

    let detail = backend.get_commit_detail(&repo_id, &commit_id).unwrap();
    assert!(
        detail
            .changed_paths
            .iter()
            .any(|change| change.path == "new.txt" && change.status == "added")
    );
    assert!(
        detail
            .changed_paths
            .iter()
            .any(|change| change.path == "old.txt" && change.status == "deleted")
    );
    let diff = backend
        .get_file_diff(
            &repo_id,
            FileDiffSource::Commit { oid: commit_id },
            "new.txt",
            Some("old.txt"),
            false,
        )
        .unwrap();
    assert!(
        diff.lines
            .iter()
            .any(|line| line.kind == "removed" && line.text == "original"),
        "diff lines: {:?}",
        diff.lines
    );
    assert!(
        diff.lines
            .iter()
            .any(|line| line.kind == "added" && line.text == "updated")
    );
}

#[test]
fn upstream_counts_cover_ahead_behind_diverged_missing_and_deleted() {
    let fixture = TrackingFixture::new();
    let (backend, events) = observed_backend();
    let id = backend
        .open_repo(fixture.clone.to_string_lossy().into())
        .unwrap()
        .repo_id;
    let initial = backend.get_refs(&id).unwrap();
    assert_eq!(
        branch_ref(&initial, "main").upstream.as_deref(),
        Some("origin/main")
    );
    assert_eq!(branch_ref(&initial, "main").ahead, Some(0));
    assert_eq!(branch_ref(&initial, "main").behind, Some(0));

    let generation = initial.generation;
    commit_at(&fixture.clone, "local.txt", "local", "Local ahead");
    let ahead = wait_for_generation(&backend, &id, generation);
    assert_eq!(branch_ref(&ahead, "main").ahead, Some(1));
    assert_eq!(branch_ref(&ahead, "main").behind, Some(0));

    commit_at(&fixture.writer, "remote.txt", "remote", "Remote ahead");
    git(&fixture.writer, &["push", "origin", "main"]);
    git(&fixture.clone, &["fetch", "origin"]);
    let behind = wait_for_generation(&backend, &id, ahead.generation);
    assert_eq!(branch_ref(&behind, "main").ahead, Some(1));
    assert_eq!(branch_ref(&behind, "main").behind, Some(1));

    commit_at(
        &fixture.writer,
        "remote-2.txt",
        "remote 2",
        "Remote ahead again",
    );
    git(&fixture.writer, &["push", "origin", "main"]);
    git(&fixture.clone, &["fetch", "origin"]);
    let diverged = wait_for_generation(&backend, &id, behind.generation);
    assert_eq!(branch_ref(&diverged, "main").ahead, Some(1));
    assert_eq!(branch_ref(&diverged, "main").behind, Some(2));

    git(
        &fixture.clone,
        &["config", "branch.main.merge", "refs/heads/alternate"],
    );
    let retargeted = wait_for_change(&backend, &id, &events, diverged.generation);
    assert_eq!(
        branch_ref(&retargeted, "main").upstream.as_deref(),
        Some("origin/alternate")
    );
    assert_eq!(branch_ref(&retargeted, "main").ahead, Some(1));
    assert_eq!(branch_ref(&retargeted, "main").behind, Some(0));
    assert_eq!(
        branch_ref(&retargeted, "main").target,
        branch_ref(&diverged, "main").target
    );

    git(&fixture.clone, &["branch", "no-upstream"]);
    let no_upstream = wait_for_change(&backend, &id, &events, retargeted.generation);
    assert_eq!(branch_ref(&no_upstream, "no-upstream").upstream, None);
    assert_eq!(branch_ref(&no_upstream, "no-upstream").ahead, None);
    assert_eq!(branch_ref(&no_upstream, "no-upstream").behind, None);

    git(
        &fixture.clone,
        &["update-ref", "-d", "refs/remotes/upstream/alternate"],
    );
    let deleted = wait_for_change(&backend, &id, &events, no_upstream.generation);
    assert_eq!(
        branch_ref(&deleted, "main").upstream.as_deref(),
        Some("origin/alternate")
    );
    assert!(branch_ref(&deleted, "main").upstream_gone);
    assert_eq!(branch_ref(&deleted, "main").ahead, None);
    assert_eq!(branch_ref(&deleted, "main").behind, None);
}

#[test]
fn default_fetch_refspec_resolves_origin_tracking_branch() {
    let fixture = TrackingFixture::new();
    git(
        &fixture.clone,
        &[
            "config",
            "--replace-all",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    let backend = Backend::default();
    let id = backend
        .open_repo(fixture.clone.to_string_lossy().into())
        .unwrap()
        .repo_id;
    let response = backend.get_refs(&id).unwrap();
    assert_eq!(
        branch_ref(&response, "main").upstream.as_deref(),
        Some("origin/main")
    );
    assert_eq!(branch_ref(&response, "main").ahead, Some(0));
    assert_eq!(branch_ref(&response, "main").behind, Some(0));
}

#[test]
fn unmapped_upstream_does_not_use_a_conventional_stale_tracking_ref() {
    let fixture = TrackingFixture::new();
    let base = git(&fixture.clone, &["rev-parse", "HEAD"]);
    let tree = git(&fixture.clone, &["rev-parse", "HEAD^{tree}"]);
    let stale = git(
        &fixture.clone,
        &[
            "commit-tree",
            &tree,
            "-p",
            &base,
            "-m",
            "stale tracking target",
        ],
    );
    git(
        &fixture.clone,
        &[
            "config",
            "--replace-all",
            "remote.origin.fetch",
            "+refs/heads/main:refs/remotes/upstream/main",
        ],
    );
    git(
        &fixture.clone,
        &["update-ref", "refs/heads/unmapped", &base],
    );
    git(
        &fixture.clone,
        &["update-ref", "refs/remotes/origin/unmapped", &stale],
    );
    git(
        &fixture.clone,
        &["config", "branch.unmapped.remote", "origin"],
    );
    git(
        &fixture.clone,
        &["config", "branch.unmapped.merge", "refs/heads/unmapped"],
    );

    let backend = Backend::default();
    let id = backend
        .open_repo(fixture.clone.to_string_lossy().into())
        .unwrap()
        .repo_id;
    let response = backend.get_refs(&id).unwrap();
    let unmapped = branch_ref(&response, "unmapped");
    assert_eq!(unmapped.upstream.as_deref(), Some("origin/unmapped"));
    assert_eq!(unmapped.ahead, None);
    assert_eq!(unmapped.behind, None);
    assert!(!unmapped.upstream_gone);
}

#[test]
fn upstream_read_performance_with_two_hundred_fifty_remote_branches() {
    let fixture = TrackingFixture::new();
    let base = git(&fixture.clone, &["rev-parse", "HEAD"]);
    let tree = git(&fixture.clone, &["rev-parse", "HEAD^{tree}"]);
    for index in 0..250 {
        let name = format!("tracking-{index:03}");
        let message = format!("Branch {index}");
        let commit = git(
            &fixture.clone,
            &["commit-tree", &tree, "-p", &base, "-m", &message],
        );
        git(
            &fixture.clone,
            &["update-ref", &format!("refs/heads/{name}"), &commit],
        );
        git(
            &fixture.clone,
            &[
                "update-ref",
                &format!("refs/remotes/upstream/{name}"),
                &base,
            ],
        );
        git(
            &fixture.clone,
            &["config", &format!("branch.{name}.remote"), "origin"],
        );
        git(
            &fixture.clone,
            &[
                "config",
                &format!("branch.{name}.merge"),
                &format!("refs/heads/{name}"),
            ],
        );
    }

    let started = Instant::now();
    let backend = Backend::default();
    let id = backend
        .open_repo(fixture.clone.to_string_lossy().into())
        .unwrap()
        .repo_id;
    let elapsed = started.elapsed();
    let response = backend.get_refs(&id).unwrap();
    assert_eq!(
        response
            .refs
            .iter()
            .filter(|reference| reference.name.starts_with("tracking-"))
            .count(),
        250
    );
    assert!(
        response
            .refs
            .iter()
            .filter(|reference| reference.name.starts_with("tracking-"))
            .all(|reference| reference.ahead == Some(1) && reference.behind == Some(0))
    );
    eprintln!("Reading 250 upstream-tracking branches took {elapsed:?}");
}

#[test]
fn operation_state_and_conflicts_refresh_for_merge_rebase_cherry_pick_and_revert() {
    let fixture = Fixture::new();
    fixture.commit("Root", "root");
    git(&fixture.path, &["checkout", "-b", "feature"]);
    let feature_commit = fixture.commit("Feature", "feature change");
    git(&fixture.path, &["checkout", "main"]);
    fixture.commit("Main", "main change");
    let (backend, events) = observed_backend();
    let id = fixture.open(&backend);

    let before_merge = backend.get_refs(&id).unwrap().generation;
    git_fails(&fixture.path, &["merge", "feature"]);
    let merge = wait_for_settled(&backend, &id, &events, before_merge, |refs| {
        refs.operation.is_some() && refs.conflicted_files == 1
    });
    assert_eq!(
        merge.operation.as_ref().map(|operation| operation.kind),
        Some("merge")
    );
    assert_eq!(merge.conflicted_files, 1);
    let before_abort = merge.generation;
    git(&fixture.path, &["merge", "--abort"]);
    let after_abort = wait_for_settled(&backend, &id, &events, before_abort, |refs| {
        refs.operation.is_none() && refs.conflicted_files == 0
    });
    assert_eq!(after_abort.operation, None);
    assert_eq!(after_abort.conflicted_files, 0);

    let before_rebase = after_abort.generation;
    git_fails(&fixture.path, &["rebase", "main", "feature"]);
    let rebase = wait_for_settled(&backend, &id, &events, before_rebase, |refs| {
        refs.operation
            .as_ref()
            .is_some_and(|operation| operation.step.is_some() && operation.total_steps.is_some())
            && refs.conflicted_files == 1
    });
    let operation = rebase.operation.as_ref().unwrap();
    assert_eq!(operation.kind, "rebase");
    assert_eq!(operation.head_name.as_deref(), Some("feature"));
    assert_eq!(operation.onto.as_deref(), Some("main"));
    assert_eq!(operation.step, Some(1));
    assert_eq!(operation.total_steps, Some(1));
    assert_eq!(rebase.conflicted_files, 1);
    let before_abort = rebase.generation;
    git(&fixture.path, &["rebase", "--abort"]);
    let after_abort = wait_for_settled(&backend, &id, &events, before_abort, |refs| {
        refs.operation.is_none() && refs.conflicted_files == 0
    });
    assert_eq!(after_abort.operation, None);

    git(&fixture.path, &["checkout", "main"]);
    let before_cherry_pick = after_abort.generation;
    git_fails(&fixture.path, &["cherry-pick", &feature_commit]);
    let cherry_pick = wait_for_settled(&backend, &id, &events, before_cherry_pick, |refs| {
        refs.operation.is_some() && refs.conflicted_files == 1
    });
    assert_eq!(
        cherry_pick
            .operation
            .as_ref()
            .map(|operation| operation.kind),
        Some("cherry-pick")
    );
    assert_eq!(cherry_pick.conflicted_files, 1);
    let before_abort = cherry_pick.generation;
    git(&fixture.path, &["cherry-pick", "--abort"]);
    let after_abort = wait_for_settled(&backend, &id, &events, before_abort, |refs| {
        refs.operation.is_none() && refs.conflicted_files == 0
    });
    assert_eq!(after_abort.operation, None);

    let before_revert = after_abort.generation;
    git_fails(&fixture.path, &["revert", "--no-edit", &feature_commit]);
    let revert = wait_for_settled(&backend, &id, &events, before_revert, |refs| {
        refs.operation.is_some() && refs.conflicted_files == 1
    });
    assert_eq!(
        revert.operation.as_ref().map(|operation| operation.kind),
        Some("revert")
    );
    assert_eq!(revert.conflicted_files, 1);
    let before_abort = revert.generation;
    git(&fixture.path, &["revert", "--abort"]);
    let after_abort = wait_for_settled(&backend, &id, &events, before_abort, |refs| {
        refs.operation.is_none() && refs.conflicted_files == 0
    });
    assert_eq!(after_abort.operation, None);
}

#[test]
fn cherry_pick_no_commit_stages_changes_without_creating_a_commit() {
    let fixture = Fixture::new();
    fixture.commit("Root", "base");
    git(&fixture.path, &["checkout", "-b", "feature"]);
    let picked = fixture.commit("Feature", "picked");
    git(&fixture.path, &["checkout", "main"]);
    let head_before = git(&fixture.path, &["rev-parse", "HEAD"]);
    let (backend, repo_id, events) = backend_with_job_events(&fixture);
    let page = backend.get_graph_page(&repo_id, 0, 500).unwrap();
    let expected_row = page
        .rows
        .iter()
        .position(|row| row.commit_id() == Some(picked.as_str()))
        .unwrap();
    assert_eq!(
        backend.row_of(&repo_id, &picked).unwrap(),
        Some(expected_row)
    );

    let job_id = backend.cherry_pick_no_commit(&repo_id, &picked).unwrap();
    let finished = wait_for_job_finished(&events, &job_id);
    assert!(finished.ok, "{}", finished.message);
    assert_eq!(
        finished.message,
        format!("Applied changes from {}", &picked[..7])
    );
    assert_eq!(git(&fixture.path, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(git(&fixture.path, &["show", ":tracked.txt"]), "picked");
    assert_eq!(
        fs::read_to_string(fixture.path.join("tracked.txt")).unwrap(),
        "picked"
    );
    assert!(
        backend
            .get_worktree_status(&repo_id)
            .unwrap()
            .staged
            .iter()
            .any(|file| file.path == "tracked.txt")
    );
}

#[test]
fn cherry_pick_no_commit_conflict_is_reported_in_wip_without_an_operation() {
    let fixture = Fixture::new();
    fixture.commit("Root", "base");
    git(&fixture.path, &["checkout", "-b", "feature"]);
    let picked = fixture.commit("Feature", "feature");
    git(&fixture.path, &["checkout", "main"]);
    fixture.commit("Main", "main");
    let (backend, repo_id, events) = backend_with_job_events(&fixture);

    let job_id = backend.cherry_pick_no_commit(&repo_id, &picked).unwrap();
    let finished = wait_for_job_finished(&events, &job_id);
    assert!(!finished.ok);
    assert!(finished.message.contains("resolve them in WIP"));
    let refs = backend.get_refs(&repo_id).unwrap();
    assert_eq!(refs.operation, None);
    assert!(
        backend
            .get_worktree_status(&repo_id)
            .unwrap()
            .conflicted
            .iter()
            .any(|file| file.path == "tracked.txt")
    );
    assert!(!fixture.path.join(".git/CHERRY_PICK_HEAD").exists());
}

#[test]
fn revert_no_commit_stages_changes_without_creating_a_commit() {
    let fixture = Fixture::new();
    fixture.commit("Root", "base");
    let reverted = fixture.commit("Target", "target");
    let head_before = git(&fixture.path, &["rev-parse", "HEAD"]);
    let (backend, repo_id, events) = backend_with_job_events(&fixture);

    let job_id = backend.revert_no_commit(&repo_id, &reverted).unwrap();
    let finished = wait_for_job_finished(&events, &job_id);
    assert!(finished.ok, "{}", finished.message);
    assert_eq!(
        finished.message,
        format!("Reverted changes from {}; not committed", &reverted[..7])
    );
    assert_eq!(git(&fixture.path, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(git(&fixture.path, &["show", ":tracked.txt"]), "base");
    assert_eq!(
        fs::read_to_string(fixture.path.join("tracked.txt")).unwrap(),
        "base"
    );
    assert!(
        backend
            .get_worktree_status(&repo_id)
            .unwrap()
            .staged
            .iter()
            .any(|file| file.path == "tracked.txt")
    );
}

#[test]
fn revert_no_commit_conflict_keeps_the_revert_operation_visible() {
    let fixture = Fixture::new();
    fixture.commit("Root", "base");
    let reverted = fixture.commit("Target", "target");
    fixture.commit("Main", "main");
    let (backend, repo_id, events) = backend_with_job_events(&fixture);

    let job_id = backend.revert_no_commit(&repo_id, &reverted).unwrap();
    let finished = wait_for_job_finished(&events, &job_id);
    assert!(!finished.ok);
    assert!(finished.message.contains("Revert stopped"));
    let refs = backend.get_refs(&repo_id).unwrap();
    assert_eq!(
        refs.operation.as_ref().map(|operation| operation.kind),
        Some("revert")
    );
    assert_eq!(refs.conflicted_files, 1);
    assert!(
        backend
            .get_worktree_status(&repo_id)
            .unwrap()
            .conflicted
            .iter()
            .any(|file| file.path == "tracked.txt")
    );
    assert!(fixture.path.join(".git/REVERT_HEAD").exists());
}

#[test]
fn watcher_emits_for_conflicting_merge_start_and_abort_without_ref_changes() {
    let fixture = Fixture::new();
    fixture.commit("Root", "root");
    git(&fixture.path, &["checkout", "-b", "feature"]);
    fixture.commit("Feature", "feature change");
    git(&fixture.path, &["checkout", "main"]);
    fixture.commit("Main", "main change");
    let (backend, events) = observed_backend();
    let id = fixture.open(&backend);
    let original_refs: Vec<_> = backend
        .get_refs(&id)
        .unwrap()
        .refs
        .iter()
        .filter(|reference| reference.kind != "head")
        .map(|reference| (reference.full_name.clone(), reference.target.clone()))
        .collect();

    let before_merge = backend.get_refs(&id).unwrap().generation;
    git_fails(&fixture.path, &["merge", "feature"]);
    let merge = wait_for_change(&backend, &id, &events, before_merge);
    assert_eq!(
        merge.operation.as_ref().map(|operation| operation.kind),
        Some("merge")
    );
    assert_eq!(
        original_refs,
        merge
            .refs
            .iter()
            .filter(|reference| reference.kind != "head")
            .map(|reference| (reference.full_name.clone(), reference.target.clone()))
            .collect::<Vec<_>>()
    );

    let before_abort = merge.generation;
    git(&fixture.path, &["merge", "--abort"]);
    // The conflicted tree also flips the WIP row, which can emit an extra event first.
    let aborted = wait_for_settled(&backend, &id, &events, before_abort, |refs| {
        refs.operation.is_none()
    });
    assert_eq!(aborted.operation, None);
}

#[test]
fn metadata_watcher_tracks_refs_commits_rebase_and_pack_refs() {
    let fixture = Fixture::new();
    fixture.commit("Root", "root");
    let (backend, events) = observed_backend();
    let id = fixture.open(&backend);
    let mut generation = backend.get_refs(&id).unwrap().generation;

    fixture.commit("External commit", "external");
    generation = wait_for_git_state(&backend, &id, &events, &fixture.path, generation);

    git(&fixture.path, &["branch", "feature"]);
    generation = wait_for_git_state(&backend, &id, &events, &fixture.path, generation);

    git(&fixture.path, &["branch", "-D", "feature"]);
    generation = wait_for_git_state(&backend, &id, &events, &fixture.path, generation);

    git(&fixture.path, &["commit", "--amend", "-m", "Amended"]);
    generation = wait_for_git_state(&backend, &id, &events, &fixture.path, generation);

    git(&fixture.path, &["branch", "topic"]);
    fixture.commit("Main ahead", "main");
    git(&fixture.path, &["checkout", "topic"]);
    commit_file(&fixture, "topic-1.txt", "1", "Topic 1");
    commit_file(&fixture, "topic-2.txt", "2", "Topic 2");
    commit_file(&fixture, "topic-3.txt", "3", "Topic 3");
    git(&fixture.path, &["checkout", "main"]);
    wait_for_git_state(&backend, &id, &events, &fixture.path, generation);

    generation = backend.get_refs(&id).unwrap().generation;
    git(&fixture.path, &["rebase", "main", "topic"]);
    generation = wait_for_git_state(&backend, &id, &events, &fixture.path, generation);

    git(&fixture.path, &["pack-refs", "--all"]);
    wait_for_git_state(&backend, &id, &events, &fixture.path, generation);
}

#[test]
fn metadata_watcher_debounces_bursts_and_ignores_worktree_files() {
    let fixture = Fixture::new();
    fixture.commit("Root", "root");
    let (backend, events) = observed_backend();
    let id = fixture.open(&backend);
    let initial = backend.get_refs(&id).unwrap().generation;

    for index in 0..20 {
        commit_file(
            &fixture,
            &format!("burst-{index}.txt"),
            &index.to_string(),
            &format!("Burst {index}"),
        );
    }
    let settled = wait_for_git_state(&backend, &id, &events, &fixture.path, initial);
    let mut rebuilds = settled - initial;
    while let Ok(event) = events.recv_timeout(Duration::from_millis(250)) {
        match event {
            RecordedEvent::Changed(event) => {
                assert_eq!(event.repo_id, id);
                rebuilds += 1;
            }
            RecordedEvent::Error(error) => panic!("unexpected repository error: {}", error.message),
        }
    }
    assert!(rebuilds < 10, "20 commits caused {rebuilds} rebuilds");
    let settled = backend.get_refs(&id).unwrap().generation;

    fs::write(fixture.path.join("tracked.txt"), "working tree only").unwrap();
    assert!(matches!(
        events.recv_timeout(Duration::from_millis(350)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    assert_eq!(backend.get_refs(&id).unwrap().generation, settled);

    // Staging is a metadata change that makes the tree dirty, so the WIP row appears.
    git(&fixture.path, &["add", "tracked.txt"]);
    let dirty = wait_for_change(&backend, &id, &events, settled);
    assert!(backend.get_graph_page(&id, 0, 1).unwrap().has_wip);

    // More changed files in an already dirty tree leave the history rows alone.
    fs::write(fixture.path.join("second.txt"), "second").unwrap();
    git(&fixture.path, &["add", "second.txt"]);
    assert!(matches!(
        events.recv_timeout(Duration::from_millis(350)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    assert_eq!(backend.get_refs(&id).unwrap().generation, dirty.generation);
}

fn wip_events(events: &mpsc::Receiver<RecordedEvent>) -> usize {
    let mut count = 0;
    while let Ok(event) = events.recv_timeout(Duration::from_millis(300)) {
        match event {
            RecordedEvent::Changed(_) => count += 1,
            RecordedEvent::Error(error) => panic!("unexpected repository error: {}", error.message),
        }
    }
    count
}

#[test]
fn wip_row_appears_and_disappears_with_the_dirty_state_only() {
    let fixture = Fixture::new();
    fixture.commit("Root", "root");
    let head = fixture.commit_file("second.txt", "Second", "two");
    let (backend, events) = observed_backend();
    let id = fixture.open(&backend);
    let clean = backend.get_graph_page(&id, 0, 10).unwrap();
    assert!(!clean.has_wip);
    assert_eq!((clean.total, clean.commit_count), (2, 2));
    assert_eq!(backend.row_of(&id, &head).unwrap(), Some(0));
    let clean_generation = clean.generation;

    // Dirty: one rebuild, one WIP row at index 0 parented on HEAD.
    fs::write(fixture.path.join("scratch.txt"), "1").unwrap();
    backend.get_worktree_status(&id).unwrap();
    assert_eq!(wip_events(&events), 1);
    let dirty = backend.get_graph_page(&id, 0, 10).unwrap();
    assert!(dirty.generation > clean_generation);
    assert!(dirty.has_wip);
    assert_eq!((dirty.total, dirty.commit_count), (3, 2));
    let wip = serde_json::to_value(&dirty.rows[0]).unwrap();
    assert_eq!(wip["kind"], "wip");
    assert_eq!(wip["parents"], serde_json::json!([head]));
    assert_eq!(dirty.rows[0].parent_edges[0].parent_id.as_ref(), head);
    assert!(dirty.rows[0].parent_edges[0].dashed);
    assert_eq!(dirty.rows[1].commit_id(), Some(head.as_str()));
    assert_eq!(dirty.rows[1].lane, dirty.rows[0].lane);
    assert_eq!(backend.row_of(&id, &head).unwrap(), Some(1));
    assert_eq!(backend.row_of(&id, &"0".repeat(40)).unwrap(), None);
    // Pages past the WIP row still line up with the full snapshot.
    let tail = backend.get_graph_page(&id, 1, 10).unwrap();
    assert_eq!(tail.rows.len(), 2);
    assert_eq!(tail.rows[0].commit_id(), Some(head.as_str()));
    assert!(backend.get_commit_detail(&id, &head).is_ok());

    // More dirty files: no rebuild, no history event.
    fs::write(fixture.path.join("scratch-two.txt"), "2").unwrap();
    backend.get_worktree_status(&id).unwrap();
    assert_eq!(wip_events(&events), 0);
    assert_eq!(
        backend.get_graph_page(&id, 0, 10).unwrap().generation,
        dirty.generation
    );

    // Clean again: one rebuild, no WIP row.
    fs::remove_file(fixture.path.join("scratch.txt")).unwrap();
    fs::remove_file(fixture.path.join("scratch-two.txt")).unwrap();
    backend.get_worktree_status(&id).unwrap();
    assert_eq!(wip_events(&events), 1);
    let clean_again = backend.get_graph_page(&id, 0, 10).unwrap();
    assert!(!clean_again.has_wip);
    assert_eq!((clean_again.total, clean_again.commit_count), (2, 2));
    assert_eq!(clean_again.rows[0].commit_id(), Some(head.as_str()));
}

#[test]
fn wip_row_follows_head_when_it_moves_detached_or_unborn() {
    let fixture = Fixture::new();
    let backend = Backend::default();
    let unborn = fixture.open(&backend);
    fs::write(fixture.path.join("new.txt"), "new").unwrap();
    backend.get_worktree_status(&unborn).unwrap();
    let page = backend.get_graph_page(&unborn, 0, 10).unwrap();
    assert!((page.total, page.commit_count) == (1, 0) && page.has_wip);
    assert!(page.rows[0].parents.is_empty() && page.rows[0].parent_edges.is_empty());
    git(&fixture.path, &["add", "new.txt"]);
    git(&fixture.path, &["commit", "-m", "First"]);
    let first = git(&fixture.path, &["rev-parse", "HEAD"]);
    let second = fixture.commit_file("two.txt", "Second", "2");
    git(&fixture.path, &["checkout", "--detach", &first]);
    fs::write(fixture.path.join("new.txt"), "edited").unwrap();

    let (backend, events) = observed_backend();
    let id = fixture.open(&backend);
    let page = backend.get_graph_page(&id, 0, 10).unwrap();
    assert!(page.has_wip);
    assert_eq!(page.rows[0].parents, std::slice::from_ref(&first));
    // The branch tip main (second) sits above the detached HEAD (first).
    assert_eq!(page.rows[1].commit_id(), Some(second.as_str()));
    assert_eq!(page.rows[2].commit_id(), Some(first.as_str()));
    assert_eq!(page.rows[0].lane, page.rows[2].lane);

    // Moving HEAD moves the WIP parent without the tree changing.
    let before = backend.get_refs(&id).unwrap().generation;
    git(&fixture.path, &["checkout", "--detach", &second]);
    wait_for_change(&backend, &id, &events, before);
    let page = backend.get_graph_page(&id, 0, 10).unwrap();
    assert_eq!(page.rows[0].parents, std::slice::from_ref(&second));
    assert_eq!(page.rows[1].commit_id(), Some(second.as_str()));
}

#[test]
fn close_stops_watcher_and_deleted_repo_keeps_last_snapshot() {
    let fixture = Fixture::new();
    fixture.commit("Root", "root");
    let (backend, events) = observed_backend();
    let id = fixture.open(&backend);
    backend.close_repo(&id).unwrap();
    fixture.commit("After close", "after");
    assert!(matches!(
        events.recv_timeout(Duration::from_millis(350)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));

    let failed_fixture = Fixture::new();
    failed_fixture.commit("Keep me", "contents");
    let failed_id = failed_fixture.open(&backend);
    let last_good = backend.get_graph_page(&failed_id, 0, 10).unwrap();
    fs::remove_dir_all(&failed_fixture.path).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(RecordedEvent::Error(error)) if error.repo_id == failed_id => break,
            Ok(RecordedEvent::Changed(_)) => {}
            Ok(RecordedEvent::Error(error)) => panic!("unexpected error for {}", error.repo_id),
            Err(error) => panic!("timed out waiting for repo-error: {error}"),
        }
    }
    let still_cached = backend.get_graph_page(&failed_id, 0, 10).unwrap();
    assert_eq!(still_cached.generation, last_good.generation);
    assert_eq!(
        still_cached.rows[0].commit_id(),
        last_good.rows[0].commit_id()
    );
}

#[test]
fn linked_worktree_watches_common_refs() {
    let fixture = Fixture::new();
    fixture.commit("Root", "root");
    let linked = fixture.directory.path().join("linked-worktree");
    git(
        &fixture.path,
        &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
    );
    let (backend, events) = observed_backend();
    let linked_id = backend
        .open_repo(linked.to_string_lossy().into())
        .unwrap()
        .repo_id;
    let generation = backend.get_refs(&linked_id).unwrap().generation;

    git(&fixture.path, &["branch", "external"]);
    wait_for_git_state(&backend, &linked_id, &events, &linked, generation);
}

#[test]
fn unborn_detached_bare_and_validation() {
    let fixture = Fixture::new();
    let backend = Backend::default();
    let unborn = fixture.open(&backend);
    assert_eq!(backend.get_graph_page(&unborn, 0, 10).unwrap().total, 0);
    assert!(
        backend
            .get_refs(&unborn)
            .unwrap()
            .refs
            .iter()
            .any(|r| r.kind == "head" && r.target.is_none())
    );
    let commit = fixture.commit("Detached", "content");
    git(&fixture.path, &["checkout", "--detach"]);
    git(&fixture.path, &["branch", "-D", "main"]);
    let id = fixture.open(&backend);
    assert_eq!(
        backend.get_graph_page(&id, 0, 10).unwrap().rows[0].commit_id(),
        Some(commit.as_str())
    );
    assert!(
        backend
            .get_refs(&id)
            .unwrap()
            .refs
            .iter()
            .all(|r| r.kind == "head")
    );
    for invalid in [
        "HEAD",
        "HEAD~1",
        "../../config",
        &commit[..8],
        "000000000000000000000000000000000000000g",
    ] {
        assert_eq!(
            backend.get_commit_detail(&id, invalid).unwrap_err().code,
            "invalid_commit_id"
        );
    }
    assert_eq!(
        backend
            .get_commit_detail(&id, &"0".repeat(40))
            .unwrap_err()
            .code,
        "unknown_commit"
    );
    assert_eq!(
        backend.get_graph_page(&id, 0, 0).unwrap_err().code,
        "invalid_page"
    );
    assert_eq!(
        backend.get_graph_page(&id, 0, 501).unwrap_err().code,
        "invalid_page"
    );
    assert!(
        backend
            .get_graph_page(&id, usize::MAX, 1)
            .unwrap()
            .rows
            .is_empty()
    );
    assert_eq!(
        backend.get_refs("arbitrary/path").unwrap_err().code,
        "unknown_repository"
    );
    assert_eq!(
        backend
            .open_repo(fixture.directory.path().to_string_lossy().into())
            .unwrap_err()
            .code,
        "not_repository"
    );
    let bare = fixture.directory.path().join("bare.git");
    git(
        &fixture.path,
        &["clone", "--bare", ".", bare.to_str().unwrap()],
    );
    let bare = backend.open_repo(bare.to_string_lossy().into()).unwrap();
    assert_eq!(
        backend.get_graph_page(&bare.repo_id, 0, 10).unwrap().total,
        1
    );
}

#[test]
fn shallow_boundary_and_deleted_paths() {
    let fixture = Fixture::new();
    let first = fixture.commit("Root", "root");
    let second = fixture.commit("Tip", "tip");
    let shallow = fixture.directory.path().join("shallow");
    git(
        &fixture.path,
        &[
            "clone",
            "--depth=1",
            &format!("file://{}", fixture.path.display()),
            shallow.to_str().unwrap(),
        ],
    );
    let backend = Backend::default();
    let id = backend
        .open_repo(shallow.to_string_lossy().into())
        .unwrap()
        .repo_id;
    let graph = backend.get_graph_page(&id, 0, 10).unwrap();
    assert_eq!(graph.total, 1);
    assert!(graph.rows[0].parent_edges.is_empty());
    let detail = backend.get_commit_detail(&id, &second).unwrap();
    assert_eq!(detail.changed_paths[0].status, "added");
    assert_eq!(detail.parents.len(), 1);
    // A separately fetched ref can make the raw parent visible, but must not
    // reintroduce an edge excluded by the shallow topological traversal.
    git(
        &shallow,
        &[
            "fetch",
            "--depth=1",
            "origin",
            &format!("{first}:refs/heads/older"),
        ],
    );
    let id = backend
        .open_repo(shallow.to_string_lossy().into())
        .unwrap()
        .repo_id;
    let graph = backend.get_graph_page(&id, 0, 10).unwrap();
    assert_eq!(graph.total, 2);
    assert!(
        graph
            .rows
            .iter()
            .find(|row| row.commit_id() == Some(second.as_str()))
            .unwrap()
            .parents
            .is_empty()
    );
    fs::remove_file(fixture.path.join("tracked.txt")).unwrap();
    git(&fixture.path, &["add", "-u"]);
    git(&fixture.path, &["commit", "-m", "Delete"]);
    let tip = git(&fixture.path, &["rev-parse", "HEAD"]);
    let id = fixture.open(&backend);
    assert_eq!(
        backend.get_commit_detail(&id, &tip).unwrap().changed_paths[0].status,
        "deleted"
    );
}

#[test]
fn topological_order_handles_skewed_dates_and_multiple_tips() {
    let fixture = Fixture::new();
    let root = fixture.commit("Root", "root");
    git(&fixture.path, &["branch", "other"]);
    let main = fixture.commit("Main", "main");
    git(&fixture.path, &["checkout", "other"]);
    let tree = git(&fixture.path, &["rev-parse", "HEAD^{tree}"]);
    let output = Command::new("git")
        .current_dir(&fixture.path)
        .args([
            "commit-tree",
            &tree,
            "-p",
            &root,
            "-m",
            "Old timestamp child",
        ])
        .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
        .output()
        .unwrap();
    assert!(output.status.success());
    let other = String::from_utf8_lossy(&output.stdout).trim().to_string();
    git(&fixture.path, &["update-ref", "refs/heads/other", &other]);
    let backend = Backend::default();
    let id = fixture.open(&backend);
    let page = backend.get_graph_page(&id, 0, 10).unwrap();
    let position = |id: &str| {
        page.rows
            .iter()
            .position(|row| row.commit_id() == Some(id))
            .unwrap()
    };
    assert!(position(&main) < position(&root));
    assert!(position(&other) < position(&root));
}

#[test]
fn merged_and_unmerged_branches_keep_stable_lanes() {
    let fixture = Fixture::new();
    fixture.commit("Root", "root");
    git(&fixture.path, &["branch", "feature"]);
    git(&fixture.path, &["checkout", "feature"]);
    let feature_one = fixture.commit_file("feature.txt", "Feature one", "one");
    let feature_two = fixture.commit_file("feature.txt", "Feature two", "two");
    git(&fixture.path, &["checkout", "main"]);
    let main_one = fixture.commit_file("main.txt", "Main one", "main");
    git(
        &fixture.path,
        &["merge", "--no-ff", "feature", "-m", "Merge feature"],
    );
    let merge = git(&fixture.path, &["rev-parse", "HEAD"]);
    git(&fixture.path, &["branch", "unmerged"]);
    git(&fixture.path, &["checkout", "unmerged"]);
    let unmerged_one = fixture.commit_file("unmerged.txt", "Unmerged one", "one");
    let unmerged_two = fixture.commit_file("unmerged.txt", "Unmerged two", "two");
    git(&fixture.path, &["checkout", "main"]);

    let backend = Backend::default();
    let id = fixture.open(&backend);
    let graph = backend.get_graph_page(&id, 0, 500).unwrap();
    assert_eq!(
        graph.max_lane,
        graph.rows.iter().map(|row| row.lane).max().unwrap()
    );
    let lanes: HashMap<_, _> = graph
        .rows
        .iter()
        .map(|row| (row.commit_id().unwrap(), row.lane))
        .collect();
    assert_eq!(lanes[feature_one.as_str()], lanes[feature_two.as_str()]);
    assert_eq!(lanes[unmerged_one.as_str()], lanes[unmerged_two.as_str()]);
    assert_eq!(lanes[merge.as_str()], 0);
    assert_eq!(lanes[main_one.as_str()], lanes[merge.as_str()]);
}

#[test]
fn fifty_thousand_commit_snapshot_is_cached_and_pages_are_bounded() {
    let fixture = Fixture::new();
    let mut child = Command::new("git")
        .args(["fast-import", "--quiet"])
        .current_dir(&fixture.path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        for index in 1..=50_000 {
            writeln!(input, "commit refs/heads/main\nmark :{index}\ncommitter Test <test@example.test> {} +0000\ndata 6\ncommit", 1_000_000_000 + index).unwrap();
            if index > 1 {
                writeln!(input, "from :{}", index - 1).unwrap();
            }
            writeln!(input).unwrap();
        }
        writeln!(input, "done").unwrap();
    }
    assert!(child.wait().unwrap().success());
    let backend = Backend::default();
    let id = fixture.open(&backend);
    let first = backend.get_graph_page(&id, 0, 200).unwrap();
    assert_eq!(first.total, 50_000);
    assert_eq!(first.rows.len(), 200);
    assert!(first.rows.iter().all(|row| row.lane == 0));
    // Make objects unavailable: another graph walk would now fail.
    fs::rename(
        fixture.path.join(".git/objects"),
        fixture.path.join(".git/cached-test-objects"),
    )
    .unwrap();
    let last = backend.get_graph_page(&id, 49_900, 200).unwrap();
    assert_eq!(last.total, 50_000);
    assert_eq!(last.rows.len(), 100);
    assert!(last.rows.last().unwrap().parent_edges.is_empty());
}
