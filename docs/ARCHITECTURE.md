# Architecture and native API

This document describes the current implementation for contributors. Git on
disk is the source of truth: the interface changes only after Git state has
been read back and confirmed.

## Architecture

Gitreal is a Tauri 2 desktop application with a Svelte 5, TypeScript and Vite
frontend. The frontend asks the Rust backend to read repository state or enqueue
a Git operation; it does not read or write repository files itself.

| Area | Responsibility |
| --- | --- |
| `src-tauri/src/repo/reader.rs` | Repository handles, refs, stashes, status, history snapshots and commit details; history and refs use `gix`. |
| `src-tauri/src/repo/graph.rs` | Pure graph lane assignment and per-page edge reconstruction; no IO or Tauri dependencies. |
| `src-tauri/src/repo/jobs.rs` | Per-repository serialized Git CLI jobs, preconditions, timeouts and job events. |
| `src-tauri/src/repo/` operation modules | Build validated Git jobs for branches, remotes, commits, stashes and in-progress history operations. |
| `src-tauri/src/commands.rs` | Typed Tauri commands, repository handles, event forwarding and blocking-work offload. |
| `src/` | Svelte UI, virtualized lists, visible graph rows, diffs and terminal panels. |

Repository history and references are read with `gix`. Worktree status uses
Git's porcelain output with `core.fsmonitor=false`, so reading status does not
run a repository-configured fsmonitor command. Git mutations use the `git`
executable with separate arguments, on a serialized worker queue per
repository. Commits run hooks normally and set `GIT_EDITOR=true`. After a job,
Gitreal refreshes state and notifies the frontend; it does not update the UI
optimistically. Blocking repository work stays off the async runtime.

Gitreal resolves the user's interactive login-shell environment once in a
background thread and keeps it in memory for spawned Git tools, VSCode,
external terminals and external launches. Resolution output is marker-delimited
to ignore shell startup noise; failures use Gitreal's captured environment.
Children wait at most two seconds for an in-progress resolution. The tray can
reload the environment after shell configuration changes. AppImage-specific
launcher variables and bundled library paths are removed from child
environments. The built-in terminal continues to start its configured login
shell independently.

## Native API

The frontend invokes the Rust commands registered in
`src-tauri/src/commands.rs`; TypeScript wrappers and response types live in
`src/lib/api.ts`. Repository-specific commands take the opaque `repoId`
returned by `open_repo`. Errors serialize as `{ "code": string, "message":
string }`.

### Reading repositories

| Command | Inputs | Result |
| --- | --- | --- |
| `open_repo` | `path` | `{ repo_id, path, name, worktree_status }`; opens the selected repository and starts its metadata watcher. |
| `close_repo` | `repoId` | Releases the repository handle and its job queue. |
| `get_refs` | `repoId` | `{ refs, stashes, operation, conflicted_files, stash_conflict, generation }`. |
| `get_worktree_status` | `repoId` | `{ staged, unstaged, untracked, conflicted, conflicted_markers, truncated, generation }`. |
| `get_graph_page` | `repoId`, `offset`, `limit` | `{ rows, total, commit_count, has_wip, max_lane, generation }`; `total` includes virtual stash and WIP rows, while `commit_count` counts commits only; limit must be 1–500. |
| `get_commit_detail` | `repoId`, full `commitId` | Commit message, author, Unix timestamp, parents and changed paths. |
| `get_file_diff` | `repoId`, `source`, `path`, optional `oldPath`, optional `force` | Text/binary and size metadata, diff lines, hunks and added/removed counts. |

Ref entries contain `name`, `full_name`, `kind` (`local`, `remote`, `tag` or
`head`), nullable commit `target`, `is_head`, nullable upstream/ahead/behind
values, `upstream_gone` and `truncated`. Annotated tags are peeled; refs that
do not resolve to commits have a null target. Local branch upstreams follow
Git's fetch refspecs. Ahead/behind walks are capped at 10,000 commits per side;
`truncated` marks counts that hit the cap.

`operation` is null or describes merge, rebase, cherry-pick, revert or bisect
state. The backend reads Git's operation metadata, including rebase state under
`rebase-merge/` or `rebase-apply/`. `conflicted_files` counts unresolved index
entries even when Git has no operation metadata. Stash-apply conflict details
are held in memory only; after restart, unresolved index entries remain visible
as generic conflicts. `conflicted_markers` indicates that a conflicted worktree
file still contains conflict-marker lines.

Status is limited to 5,000 changed entries; `truncated` indicates more were
present. It is refreshed when a repository opens, after operations, when
relevant Git metadata changes, and on relevant UI activation/selection. It is
not computed while paging history.

Graph pages contain discriminated commit and stash rows, metadata, reference
labels, a lane, parent IDs and parent edges. Stashes are virtual rows placed by
their reflog date above the first older commit, clamped above their base commit.
Their first-parent edge is dotted and remains connected through intermediate
rows and page boundaries; stash index and untracked parents are not graph rows.
`total` counts all rows and `commit_count` excludes stashes and the WIP row.
`max_lane` is the widest lane index in the snapshot.

While the worktree has changes (the same condition as the frontend's
`hasWorktreeChanges`: any staged, unstaged, untracked or conflicted entry) the
snapshot has one virtual WIP row (`kind: "wip"`, no object ID) at index 0, above
every stash row, and `has_wip` is true. Its only parent is the `HEAD` commit
(attached or detached); with an unborn HEAD it has no parent. Its edge is
dashed (`dashed: true`, stash edges are `dotted`). The row is laid out in the
lane HEAD would take without it, so the dashed line is reserved from the WIP row
down to HEAD's own dot and stashes and other branches route around it.
Joining an existing lane never changes that lane's style. A dirty/clean flip
rebuilds the snapshot and emits `repo-changed`; a change in the number of
changed files does not, because the UI shows that count from worktree status.
`get_commit_detail` and `row_of` never match the WIP row.

Commit detail accepts a full 40- or 64-character hexadecimal object ID in the
current snapshot (or a known stash), not a revision expression. Changed paths
compare the commit with its first parent; root commits and shallow boundaries
compare with an empty tree.

File-diff sources are tagged values: `worktree_unstaged`,
`worktree_staged`, or `{ "kind": "commit", "oid": "..." }`. File paths are
validated before being read. Diffs identify binary and oversized files; normal
diff output is withheld above 2 MiB or 20,000 lines unless the caller explicitly
requests the forced view.

### Git operations

Operations return a job ID; their completion is reported by events below.
Commands include:

- Remote operations: `fetch`, `pull`, `push`, `force_push` and `get_push_remote`.
  Pull is fast-forward-only. Force push requires a previously observed remote
  tracking ref and uses `--force-with-lease` against its object ID. A push
  rejected because the remote has new commits offers a pull-and-fast-forward
  action; pull still refuses divergent branches.
- Worktree changes: `stage_paths`, `stage_all`, `unstage_paths`, `unstage_all`,
  `discard_paths`, `discard_all_unstaged`, `undo_discard` and `commit_changes`.
  Discard requests re-check the confirmed paths inside the repository job queue.
  Tracked and untracked paths are saved in separate stash entries so staged
  content is preserved; staged renames use a binary patch under the Git
  directory because applying a path-limited stash can conflict with the index.
  A commit accepts a summary, optional description and amend settings.
- Branch operations: `checkout_local`, `checkout_remote`, `checkout_commit`,
  `create_branch`, `rename_branch`, `delete_local`, `delete_remote`,
  `delete_local_and_remote` and `reset_local_to_remote`.
- Stashes: `stash_push`, oid-based `stash_pop`, `stash_apply`, and `stash_drop`,
  plus `stash_and_checkout` and `stash_and_continue`. Applying or popping
  requires a clean worktree; queued preconditions block other operations while
  unmerged index entries exist. Conflicted stash applications can be marked
  resolved or undone with `reset --merge`. Rebase, merge and pull disable
  Git's implicit auto-stash behavior.
- History operations: `merge_into_current`, `rebase_current_onto`,
  `cherry_pick`, `revert`, `reset_current`, `continue_operation`,
  `skip_operation` and `abort_operation`.
  `merge_into_current` uses `--no-ff`, so a merge always records a merge commit.

Git runs through argument vectors rather than a shell command string. Branch
names, remote names, commit IDs and paths are validated at the native boundary.
Jobs use preconditions where an operation depends on state that may have moved
since the user requested it. Each repository has its own queue, so operations
for one repository are serialized without blocking work for another.

Other IPC commands handle configuration and tabs, auto-fetch settings,
launch-command suggestions, the built-in terminal, external terminals, opening
the repository in VSCode, and update checks/install. The built-in terminal
streams output over a Tauri channel; its output events contain byte data, an
optional exit status and an optional error.

The `diff_highlighting` configuration option defaults to true. Diff syntax and
word highlighting are loaded on demand in a same-origin module worker; the
worker is terminated after 60 seconds with no diff open, which also clears its
bounded result cache.

GitHub operations use the installed `gh` executable only. The frontend checks
`github_status` and requests repository/owner/template lists only when the
GitHub dialog opens; repository results are filtered locally and cached in
memory for ten minutes. Clone/create use a serialized global job lane, while
publish uses the repository job queue so the normal watcher refreshes refs after
the push. Commands use fixed argument vectors, non-interactive environment
variables, credential-redacted errors, bounded process timeouts and child
reaping. Gitreal never reads or stores a GitHub token.

The Pull requests page (`src/PullRequestsPage.svelte`, loaded on first use)
uses `src-tauri/src/pulls.rs`:

| Command | Inputs | Result |
| --- | --- | --- |
| `list_pull_requests` | `force` | `{ pulls, not_shown, warning, viewer }`: open pull requests by, assigned to, or waiting for the account, or in its repositories. |
| `pull_request_details` | `target`, `head_sha`, `with_runs` | `{ files, files_truncated, files_error, run_ids }` for a confirmation dialog; `pull_request_changed` if the head is no longer `head_sha`. |
| `merge_pull_request` | `target`, `method`, `delete_branch` | Runs `gh pr merge`, never with `--admin` or `--auto`. |
| `approve_pull_request_runs` | `target`, `run_ids` | Approves each waiting workflow run. |
| `close_pull_request` | `target` | Runs `gh pr close`; keeps the branch. |
| `known_github_repos` | none | `[{ path, repo, remote }]` for known and open repositories with a github.com remote. |
| `open_github_url` | `url` | Opens an `https://github.com/` link in the browser. |
| `set_pulls_open_repos_only` | `enabled` | Saves the page's repository filter. |

A list is one `gh api graphql` call with the constant query in `pulls.graphql`
(repeated once if GitHub answers 502 or 504). Pull requests with no checks, or
with one that requires action, may have workflow runs waiting for approval. One
REST call per repository with such a pull request finds them, at most four at a
time. The answers are cached by repository and asked for again with `force`, for
an unknown head commit, or after an approval. Each `gh` call is limited to 20 seconds and 2 MB. Errors use the codes `gh_missing`,
`gh_auth`, `rate_limited`, `timeout` and `github_cli`.

The page asks for a new list when it opens and then 60 seconds after the last
one finished, or 20 seconds while a pull request is in "Waiting on CI". It has no
timers and starts no processes unless it is on screen in a visible, focused
window, and it never runs two refreshes at once.

The `target` of an action is `{ url, repo, number }` from the list; Rust refuses
it with `invalid_pull_request` unless the URL names that same pull request. The
page calls an action only after its confirmation dialog, and `gh` runs it in a
new empty directory so that it cannot touch a checkout. After a merge the page
queues a fetch if the repository is known, opening it without a tab if needed.

## User interface

An action that creates something leaves the user on it: a new branch is checked
out, a new commit is selected, and a new repository opens in a focused tab.
Checkout, merge, rebase and commit-creating history actions select the new
`HEAD` after repository refresh; if the commit is outside the loaded history
page, that page is loaded before scrolling to it.

Exceptions and their reasons:

- If the user unchecks **Check out after creating**, branch creation leaves the
  current branch checked out, honoring that explicit choice.
- A commit made from the WIP panel leaves WIP selected because the user usually
  keeps working.
- Stashing leaves WIP selected because stashing means clearing the decks.
- Merging a pull request on the Pull requests page leaves the user on that page
  because they often work through several pull requests.

Merge and approve dialogs warn about sensitive changed files. The globs are
`pulls_risk_red` and `pulls_risk_amber` in the configuration file (`**` crosses
`/`, `*` does not); matching is in `src/lib/pulls.ts`. Warnings never block.

### Events

| Event | Payload |
| --- | --- |
| `repo-changed` | `{ repo_id, generation }` when repository state changes. |
| `worktree-changed` | `{ repo_id, generation }` when worktree status changes. |
| `repo-error` | `{ repo_id, message }` for a watcher/refresh error. |
| `job-started` | `{ job_id, repo_id, kind, label, background }`. |
| `job-finished` | `{ job_id, repo_id, kind, label, ok, message, stderr_tail, action, background }`. `action` may be null or a follow-up action. |
| `open-path` | `{ path }`, forwarded from a `gitreal open` request. |
| `window-visibility` | A boolean. |
| `external-launch-exited` | `{ launch_id, success, code }`. |
| `update-found` | `{ version, notes, date, can_install, install_kind }`. |
| `update-progress` | `{ downloaded, total }`. |
| `update-waiting-for-password` | Empty payload, before a `.deb` install requests authorization. |
| `update-error` | `{ message }`. |

Background job events are identified by `background: true`, allowing the UI to
show background fetch status without presenting it as a foreground operation.
Repository and worktree generations let the frontend discard stale responses.

## Layout, refresh and performance

The reader walks reachable commits from reference targets and stash base
commits in topological order and keeps a compact snapshot of commit rows,
virtual stash rows, parent indexes and lane assignments. Stash-only row
metadata is stored separately so commit rows do not carry stash fields.
Lane-occupancy checkpoints are stored every 256 rows; graph edges are
reconstructed only for the requested page. Page sizes are bounded at 500, and
the frontend keeps a bounded page cache.
The graph uses a stable ten-colour lane palette with a 20 px nominal pitch and
compresses to no less than 15 px when needed. Its resizable column width is
persisted with the other layout settings.

When refs move, Gitreal rebuilds the graph snapshot. A status-only refresh
updates status and operation state without rebuilding unchanged graph lanes.
The metadata watcher observes Git metadata in the worktree and common Git
directories; it does not recursively watch project files. Relevant filesystem
events are debounced for 150 ms. Inactive repository tabs do not run periodic
refresh loops.

Other deliberate bounds include 16 open repository handles, a maximum 10,000
commits per side when counting upstream differences, 5,000 worktree entries,
and 2 MiB/20,000-line file diffs by default. Auto-fetch is event-driven on tab
activation or window focus, defaults to five minutes between attempts per
repository, and can be configured from one to 120 minutes. It fetches refs; it
never pulls.

## Security model

The webview Content Security Policy in `src-tauri/tauri.conf.json` restricts
scripts to the app origin, disables objects and frames, and limits connections
to Tauri IPC (plus the local Vite server in development). Images are limited to
app/asset/data sources. The main-window capability grants Tauri core defaults
and the native open-file dialog; it does not grant broad filesystem access.

Repository-derived labels are rendered as text, not HTML. The frontend also
makes invisible direction and zero-width characters visible in ref labels.
Native commands validate paths and Git identifiers, and Git operations pass
arguments separately instead of interpolating them into a shell string. The
Launch feature is intentionally different: a suggested command is shown for
review and only runs after the user confirms it in the chosen terminal.

Diff content is untrusted and remains rendered as Svelte text nodes. Syntax
scopes are mapped through a fixed allow-list; highlighting uses a same-origin
module worker, so it requires no CSP relaxation.

Destructive actions require confirmation in the interface. Force pushes use
the observed remote-tracking object ID as a lease, rather than an unconditional
force flag. Remote operations use the user's installed Git environment, so
their normal SSH agent and credential-helper setup can be used.

The updater requires signed versions. Signing private keys and their password
belong in repository secrets; they must never be placed in source, docs or
build artifacts.
