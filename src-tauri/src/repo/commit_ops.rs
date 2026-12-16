use crate::{
    model::{BackendError, Result},
    repo::jobs::{DiscardRequest, JobPrecondition, JobSpec, UndoDiscardRequest},
};
use std::path::{Component, Path, PathBuf};

pub fn stage_paths(path: PathBuf, paths: &[String]) -> Result<JobSpec> {
    let paths = validate_paths(paths)?;
    let count = paths.len();
    let mut args = vec!["--literal-pathspecs".into(), "add".into(), "--".into()];
    args.extend(paths);
    Ok(JobSpec::new(
        "stage",
        format!("Stage {count} file{}", if count == 1 { "" } else { "s" }),
        path,
        args,
        "Staged changes",
    ))
}

pub fn stage_all(path: PathBuf) -> JobSpec {
    JobSpec::new(
        "stage",
        "Stage all changes",
        path,
        vec!["add".into(), "-A".into()],
        "Staged all changes",
    )
}

pub fn unstage_paths(path: PathBuf, paths: &[String], has_head: bool) -> Result<JobSpec> {
    let paths = validate_paths(paths)?;
    let count = paths.len();
    let mut args = if has_head {
        vec![
            "--literal-pathspecs".into(),
            "restore".into(),
            "--staged".into(),
            "--".into(),
        ]
    } else {
        vec![
            "--literal-pathspecs".into(),
            "rm".into(),
            "--cached".into(),
            "--".into(),
        ]
    };
    args.extend(paths);
    Ok(JobSpec::new(
        "unstage",
        format!("Unstage {count} file{}", if count == 1 { "" } else { "s" }),
        path,
        args,
        "Unstaged changes",
    ))
}

pub fn unstage_all(path: PathBuf, has_head: bool) -> JobSpec {
    let args = if has_head {
        vec![
            "--literal-pathspecs".into(),
            "restore".into(),
            "--staged".into(),
            "--".into(),
            ".".into(),
        ]
    } else {
        vec![
            "--literal-pathspecs".into(),
            "rm".into(),
            "--cached".into(),
            "--".into(),
            ".".into(),
        ]
    };
    JobSpec::new(
        "unstage",
        "Unstage all changes",
        path,
        args,
        "Unstaged all changes",
    )
}

pub fn discard_paths(path: PathBuf, paths: &[String]) -> Result<JobSpec> {
    let paths = validate_paths(paths)?;
    let count = paths.len();
    let mut spec = JobSpec::new(
        "discard",
        format!("Discard {count} file{}", if count == 1 { "" } else { "s" }),
        path,
        Vec::new(),
        "Discarded changes",
    );
    spec.discard = Some(DiscardRequest {
        paths: Some(paths),
        all: false,
    });
    Ok(spec)
}

pub fn discard_all_unstaged(path: PathBuf, paths: &[String]) -> Result<JobSpec> {
    let paths = validate_paths(paths)?;
    let mut spec = JobSpec::new(
        "discard",
        "Discard all unstaged changes",
        path,
        Vec::new(),
        "Discarded all unstaged changes",
    );
    spec.discard = Some(DiscardRequest {
        paths: Some(paths),
        all: true,
    });
    Ok(spec)
}

pub fn undo_discard(path: PathBuf, stashes: &[String], patches: &[String]) -> Result<JobSpec> {
    let valid_oid = |oid: &str| {
        matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    let valid_patch = |patch: &str| {
        (16..=64).contains(&patch.len()) && patch.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    if (stashes.is_empty() && patches.is_empty())
        || stashes.iter().any(|oid| !valid_oid(oid))
        || patches.iter().any(|patch| !valid_patch(patch))
    {
        return Err(BackendError::new("invalid_stash", "Invalid discard backup"));
    }
    let mut spec = JobSpec::new(
        "discard-undo",
        "Undo discard",
        path,
        Vec::new(),
        "Restored discarded changes",
    );
    spec.undo_discard = Some(UndoDiscardRequest {
        stashes: stashes.to_vec(),
        patches: patches.to_vec(),
    });
    Ok(spec)
}

pub fn commit(
    path: PathBuf,
    summary: &str,
    description: &str,
    amend: bool,
    amend_pushed: Option<String>,
) -> Result<JobSpec> {
    if summary.trim().is_empty() {
        return Err(BackendError::new(
            "empty_summary",
            "Enter a commit summary before committing",
        ));
    }
    let mut args = vec!["commit".into(), "-m".into(), summary.into()];
    if !description.trim().is_empty() {
        args.extend(["-m".into(), description.into()]);
    }
    if amend {
        args.push("--amend".into());
    }
    let mut spec = JobSpec::new(
        "commit",
        if amend {
            "Amend commit"
        } else {
            "Commit changes"
        },
        path,
        args,
        "changes",
    );
    spec.envs.push(("GIT_EDITOR".into(), "true".into()));
    spec.preconditions
        .push(JobPrecondition::NoStagedConflictMarkers);
    if amend && let Some(upstream) = amend_pushed {
        spec.preconditions
            .push(JobPrecondition::HeadNotPushed { upstream });
    }
    Ok(spec)
}

fn validate_paths(paths: &[String]) -> Result<Vec<String>> {
    if paths.is_empty() {
        return Err(BackendError::new("empty_paths", "Select at least one file"));
    }
    paths
        .iter()
        .map(|path| {
            let path_obj = Path::new(path);
            if path.is_empty()
                || path_obj.is_absolute()
                || path_obj.components().any(|component| {
                    matches!(
                        component,
                        Component::ParentDir | Component::RootDir | Component::Prefix(_)
                    )
                })
            {
                return Err(BackendError::new(
                    "invalid_path",
                    "File paths must stay inside the repository",
                ));
            }
            Ok(path.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{JobFinished, JobStarted, RepoChanged, RepoError},
        repo::{jobs::JobQueue, reader::EventSink},
    };
    use std::{
        fs,
        process::Command,
        sync::{Arc, mpsc},
        time::Duration,
    };
    use tempfile::TempDir;

    struct FinishedSink(mpsc::Sender<JobFinished>);

    impl EventSink for FinishedSink {
        fn repo_changed(&self, _: RepoChanged) {}
        fn repo_error(&self, _: RepoError) {}
        fn job_started(&self, _: JobStarted) {}
        fn job_finished(&self, event: JobFinished) {
            let _ = self.0.send(event);
        }
    }

    fn git(path: &Path, args: &[&str]) {
        let output = Command::new("git")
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
    }

    fn run(_path: &Path, spec: JobSpec) -> JobFinished {
        let (sender, receiver) = mpsc::channel();
        let queue = JobQueue::new("commit-ops-test".into(), Arc::new(FinishedSink(sender)));
        queue.enqueue(spec, |_| {}).unwrap();
        receiver.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    fn repository() -> (TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("repo");
        fs::create_dir(&path).unwrap();
        git(&path, &["init", "-b", "main"]);
        git(&path, &["config", "user.name", "Test Author"]);
        git(&path, &["config", "user.email", "author@example.test"]);
        (directory, path)
    }

    #[test]
    fn stage_and_unstage_paths_use_separator_and_reject_escape() {
        let paths = vec!["a file.txt".into(), "unicodé.txt".into()];
        let staged = stage_paths(PathBuf::from("."), &paths).unwrap();
        assert_eq!(
            staged.args,
            [
                "--literal-pathspecs",
                "add",
                "--",
                "a file.txt",
                "unicodé.txt"
            ]
        );
        let unstaged = unstage_paths(PathBuf::from("."), &paths, true).unwrap();
        assert_eq!(
            unstaged.args,
            [
                "--literal-pathspecs",
                "restore",
                "--staged",
                "--",
                "a file.txt",
                "unicodé.txt"
            ]
        );
        assert!(stage_paths(PathBuf::from("."), &["../outside".into()]).is_err());
        assert!(unstage_paths(PathBuf::from("."), &["/outside".into()], true).is_err());
    }

    #[test]
    fn unborn_unstage_uses_cached_remove_and_commit_rejects_empty_summary() {
        let spec = unstage_paths(PathBuf::from("."), &["new.txt".into()], false).unwrap();
        assert_eq!(
            spec.args,
            ["--literal-pathspecs", "rm", "--cached", "--", "new.txt"]
        );
        assert_eq!(
            unstage_all(PathBuf::from("."), false).args,
            ["--literal-pathspecs", "rm", "--cached", "--", "."]
        );
        assert_eq!(
            commit(PathBuf::from("."), "  ", "", false, None)
                .err()
                .unwrap()
                .code,
            "empty_summary"
        );
    }

    #[test]
    fn commit_arguments_preserve_description_and_editor_suppression() {
        let spec = commit(
            PathBuf::from("."),
            "summary",
            "description\nmore",
            true,
            Some("refs/remotes/origin/main".into()),
        )
        .unwrap();
        assert_eq!(
            spec.args,
            [
                "commit",
                "-m",
                "summary",
                "-m",
                "description\nmore",
                "--amend"
            ]
        );
        assert_eq!(spec.envs[0], ("GIT_EDITOR".into(), "true".into()));
        assert_eq!(spec.preconditions.len(), 2);
    }

    #[test]
    fn stage_unstage_and_commit_work_in_an_unborn_repository() {
        let (_directory, path) = repository();
        fs::write(path.join("new file.txt"), "hello").unwrap();

        assert!(
            run(
                &path,
                stage_paths(path.clone(), &["new file.txt".into()]).unwrap()
            )
            .ok
        );
        assert!(
            path.join(".git/index").is_file(),
            "staging should create the index"
        );
        assert!(
            run(
                &path,
                unstage_paths(path.clone(), &["new file.txt".into()], false).unwrap()
            )
            .ok
        );
        assert!(
            !Command::new("git")
                .args(["ls-files", "--error-unmatch", "new file.txt"])
                .current_dir(&path)
                .output()
                .unwrap()
                .status
                .success()
        );

        run(
            &path,
            stage_paths(path.clone(), &["new file.txt".into()]).unwrap(),
        );
        let finished = run(
            &path,
            commit(path.clone(), "Summary", "Description\nbody", false, None).unwrap(),
        );
        assert!(finished.ok, "{}", finished.message);
        assert!(finished.message.starts_with("Committed "));
        let log = Command::new("git")
            .args(["log", "-1", "--format=%B"])
            .current_dir(&path)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&log.stdout).trim(),
            "Summary\n\nDescription\nbody"
        );

        fs::write(path.join("another.txt"), "another").unwrap();
        fs::write(path.join("second.txt"), "second").unwrap();
        assert!(run(&path, stage_all(path.clone())).ok);
        let staged = Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&path)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&staged.stdout).lines().count(), 2);
        assert!(run(&path, unstage_all(path.clone(), true)).ok);
        let nothing_staged = run(
            &path,
            commit(path.clone(), "nothing", "", false, None).unwrap(),
        );
        assert!(!nothing_staged.ok);
        assert_eq!(nothing_staged.message, "Nothing staged to commit");

        fs::write(path.join("new file.txt"), "updated").unwrap();
        assert!(
            run(
                &path,
                stage_paths(path.clone(), &["new file.txt".into()]).unwrap()
            )
            .ok
        );
        let amended = run(
            &path,
            commit(path.clone(), "Amended summary", "", true, None).unwrap(),
        );
        assert!(amended.ok, "{}", amended.message);
        let log = Command::new("git")
            .args(["log", "-1", "--format=%B"])
            .current_dir(&path)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&log.stdout).trim(),
            "Amended summary"
        );
    }

    #[test]
    fn pathspec_magic_names_are_staged_literally() {
        let (_directory, path) = repository();
        let filename = ":(top,glob)**.txt";
        fs::write(path.join(filename), "literal").unwrap();
        fs::write(path.join("safe.txt"), "safe").unwrap();
        let finished = run(
            &path,
            stage_paths(path.clone(), &[filename.into()]).unwrap(),
        );
        assert!(finished.ok, "{}", finished.message);
        let staged = Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&path)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), filename);
        assert!(
            run(
                &path,
                stage_paths(path.clone(), &["safe.txt".into()]).unwrap()
            )
            .ok
        );
        assert!(
            run(
                &path,
                unstage_paths(path.clone(), &[filename.into()], false).unwrap()
            )
            .ok
        );
        let staged = Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&path)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), "safe.txt");
    }

    #[test]
    fn discard_preserves_staged_content_and_undo_restores_worktree_and_untracked_bytes() {
        let (_directory, path) = repository();
        fs::write(path.join("tracked.txt"), "one\ntwo\nthree\n").unwrap();
        git(&path, &["add", "tracked.txt"]);
        git(
            &path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.test",
                "commit",
                "-m",
                "base",
            ],
        );

        fs::write(path.join("tracked.txt"), "ONE\ntwo\nthree\n").unwrap();
        git(&path, &["add", "tracked.txt"]);
        fs::write(path.join("tracked.txt"), "ONE\ntwo\nTHREE\n").unwrap();
        let untracked = [0, 0xff, 0x28, 0x80];
        fs::write(path.join("untracked ü.bin"), untracked).unwrap();

        let finished = run(
            &path,
            discard_paths(
                path.clone(),
                &["tracked.txt".into(), "untracked ü.bin".into()],
            )
            .unwrap(),
        );
        assert!(finished.ok, "{}", finished.message);
        assert_eq!(finished.message, "Discarded 2 files");
        assert_eq!(
            fs::read(path.join("tracked.txt")).unwrap(),
            b"ONE\ntwo\nthree\n"
        );
        assert!(!path.join("untracked ü.bin").exists());
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new("git")
                    .args(["show", ":tracked.txt"])
                    .current_dir(&path)
                    .output()
                    .unwrap()
                    .stdout
            ),
            "ONE\ntwo\nthree\n"
        );

        let stashes = finished.action.unwrap().payload["stashes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|stash| stash.as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(stashes.len(), 2);
        let undone = run(&path, undo_discard(path.clone(), &stashes, &[]).unwrap());
        assert!(undone.ok, "{}", undone.message);
        assert_eq!(
            fs::read(path.join("tracked.txt")).unwrap(),
            b"ONE\ntwo\nTHREE\n"
        );
        assert_eq!(fs::read(path.join("untracked ü.bin")).unwrap(), untracked);
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new("git")
                    .args(["show", ":tracked.txt"])
                    .current_dir(&path)
                    .output()
                    .unwrap()
                    .stdout
            ),
            "ONE\ntwo\nthree\n"
        );
    }

    #[test]
    fn discard_restores_deleted_file_and_leaves_ignored_files_untouched() {
        let (_directory, path) = repository();
        fs::write(path.join("tracked.txt"), "tracked\n").unwrap();
        fs::write(path.join(".gitignore"), "ignored/\n").unwrap();
        git(&path, &["add", "."]);
        git(
            &path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.test",
                "commit",
                "-m",
                "base",
            ],
        );
        fs::remove_file(path.join("tracked.txt")).unwrap();
        fs::create_dir(path.join("ignored")).unwrap();
        fs::write(path.join("ignored/keep.txt"), "ignored\n").unwrap();

        let finished = run(
            &path,
            discard_paths(path.clone(), &["tracked.txt".into()]).unwrap(),
        );
        assert!(finished.ok, "{}", finished.message);
        assert_eq!(fs::read(path.join("tracked.txt")).unwrap(), b"tracked\n");
        assert_eq!(
            fs::read(path.join("ignored/keep.txt")).unwrap(),
            b"ignored\n"
        );
    }

    #[test]
    fn discard_all_handles_nested_untracked_files_and_conflicts_are_refused() {
        let (_directory, path) = repository();
        fs::write(path.join("tracked.txt"), "base\n").unwrap();
        git(&path, &["add", "tracked.txt"]);
        git(
            &path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.test",
                "commit",
                "-m",
                "base",
            ],
        );
        fs::create_dir(path.join("nested")).unwrap();
        fs::write(path.join("nested/untracked.txt"), "untracked\n").unwrap();
        let all_spec =
            discard_all_unstaged(path.clone(), &["nested/untracked.txt".into()]).unwrap();
        fs::write(path.join("nested/created-after-confirmation.txt"), "keep\n").unwrap();
        let all = run(&path, all_spec);
        assert!(all.ok, "{}", all.message);
        assert!(!path.join("nested/untracked.txt").exists());
        assert!(path.join("nested/created-after-confirmation.txt").exists());

        git(&path, &["checkout", "-b", "side"]);
        fs::write(path.join("tracked.txt"), "side\n").unwrap();
        git(&path, &["add", "tracked.txt"]);
        git(
            &path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.test",
                "commit",
                "-m",
                "side",
            ],
        );
        git(&path, &["checkout", "main"]);
        fs::write(path.join("tracked.txt"), "main\n").unwrap();
        git(&path, &["add", "tracked.txt"]);
        git(
            &path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.test",
                "commit",
                "-m",
                "main",
            ],
        );
        assert!(
            !Command::new("git")
                .args(["merge", "side"])
                .current_dir(&path)
                .output()
                .unwrap()
                .status
                .success()
        );
        let conflicted = run(
            &path,
            discard_paths(path.clone(), &["tracked.txt".into()]).unwrap(),
        );
        assert!(!conflicted.ok);
        assert!(conflicted.message.contains("conflicted"));
        assert!(path.join("tracked.txt").exists());
    }

    #[test]
    fn discard_uses_literal_paths_and_skips_paths_that_are_no_longer_unstaged() {
        let (_directory, path) = repository();
        fs::write(path.join("base.txt"), "base\n").unwrap();
        git(&path, &["add", "base.txt"]);
        git(
            &path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.test",
                "commit",
                "-m",
                "base",
            ],
        );
        let magic_name = ":(top,glob)**.txt";
        let dash_name = "--file";
        fs::write(path.join(magic_name), "magic\n").unwrap();
        fs::write(path.join(dash_name), "dash\n").unwrap();
        let finished = run(
            &path,
            discard_paths(path.clone(), &[magic_name.into(), dash_name.into()]).unwrap(),
        );
        assert!(finished.ok, "{}", finished.message);
        assert!(!path.join(magic_name).exists());
        assert!(!path.join(dash_name).exists());

        fs::write(path.join("changed.txt"), "changed\n").unwrap();
        let spec = discard_paths(path.clone(), &["changed.txt".into()]).unwrap();
        fs::remove_file(path.join("changed.txt")).unwrap();
        let skipped = run(&path, spec);
        assert!(!skipped.ok);
        assert!(skipped.message.contains("no longer unstaged"));
        assert!(!path.join("changed.txt").exists());
    }

    #[test]
    fn discard_and_undo_preserve_a_staged_rename() {
        let (_directory, path) = repository();
        fs::write(path.join("old.txt"), "base\n").unwrap();
        git(&path, &["add", "old.txt"]);
        git(
            &path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.test",
                "commit",
                "-m",
                "base",
            ],
        );
        git(&path, &["mv", "old.txt", "new.txt"]);
        git(&path, &["add", "-A"]);
        fs::write(path.join("new.txt"), "edited after rename\n").unwrap();

        let finished = run(
            &path,
            discard_paths(path.clone(), &["new.txt".into()]).unwrap(),
        );
        assert!(finished.ok, "{}", finished.message);
        assert_eq!(fs::read(path.join("new.txt")).unwrap(), b"base\n");
        assert!(!path.join("old.txt").exists());
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new("git")
                    .args(["diff", "--cached", "--name-status"])
                    .current_dir(&path)
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            "R100\told.txt\tnew.txt"
        );
        let patches = finished.action.unwrap().payload["patches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|patch| patch.as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(patches.len(), 1);
        let undone = run(&path, undo_discard(path.clone(), &[], &patches).unwrap());
        assert!(undone.ok, "{}", undone.message);
        assert_eq!(
            fs::read(path.join("new.txt")).unwrap(),
            b"edited after rename\n"
        );
        assert!(!path.join("old.txt").exists());
    }

    #[test]
    fn pushed_head_blocks_amend_and_failing_hook_reports_details() {
        let (_directory, path) = repository();
        fs::write(path.join("tracked.txt"), "before").unwrap();
        git(&path, &["add", "."]);
        git(&path, &["commit", "-m", "original"]);
        let remote = path.with_extension("git");
        git(
            remote.parent().unwrap(),
            &["init", "--bare", remote.to_str().unwrap()],
        );
        git(
            &path,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&path, &["push", "-u", "origin", "main"]);
        git(&path, &["fetch", "origin"]);

        let finished = run(
            &path,
            commit(
                path.clone(),
                "amended",
                "",
                true,
                Some("refs/remotes/origin/main".into()),
            )
            .unwrap(),
        );
        assert!(!finished.ok);
        assert!(finished.message.contains("already on origin/main"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook = path.join(".git/hooks/pre-commit");
            fs::write(&hook, "#!/bin/sh\necho 'test hook rejection' >&2\nexit 1\n").unwrap();
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(path.join("tracked.txt"), "after").unwrap();
            run(
                &path,
                stage_paths(path.clone(), &["tracked.txt".into()]).unwrap(),
            );
            let failed = run(
                &path,
                commit(path.clone(), "blocked", "", false, None).unwrap(),
            );
            assert!(!failed.ok);
            assert!(
                failed.message.contains("hook rejected"),
                "{} ({})",
                failed.message,
                failed.stderr_tail
            );
            assert!(failed.stderr_tail.contains("test hook rejection"));
        }
    }
}
