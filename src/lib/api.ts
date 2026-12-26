import { invoke, isTauri, type Channel } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { JobFinishedEvent, JobProgressEvent, JobStartedEvent } from "./snackbar";
import type { UpdateInfo, UpdateProgress } from "./update";

export interface Repository { repo_id: string; path: string; name: string; worktree_status: WorktreeStatus }
export interface KnownRepo { path: string; name: string; last_opened: number }
export interface PersistedTab { path: string }
export interface AppConfig {
  version: number;
  projects_dir: string;
  active_tab: string | null;
  start_at_login: boolean;
  check_for_updates: boolean;
  auto_fetch: boolean;
  confirm_discard_single: boolean;
  diff_highlighting: boolean;
  pulls_open_repos_only: boolean;
  pulls_risk_red: string[];
  pulls_risk_amber: string[];
  auto_fetch_interval_minutes: number;
  launch_commands?: Record<string, string>;
  launch_modes?: Record<string, "builtin" | "external">;
  launch_terminal?: string | null;
  external_terminal?: string | null;
  external_terminal_emoji?: string | null;
  sidebar_width?: number | null;
  details_width?: number | null;
  refs_width?: number | null;
  graph_width?: number | null;
  repos: KnownRepo[];
  tabs: PersistedTab[];
}
export interface GithubStatus { installed: boolean; logged_in: boolean; login: string | null; hosts: string[] }
export interface GithubRepo {
  nameWithOwner: string;
  description: string | null;
  isPrivate: boolean;
  isFork: boolean;
  isArchived: boolean;
  updatedAt: string;
  url: string;
  sshUrl: string;
}
export interface GithubRepoList { repos: GithubRepo[]; cached_at: number }
export interface GithubChoices { owners: string[]; gitignore_templates: string[]; licenses: string[] }
export interface CloneDestination { path: string; exists: boolean; same_repo: boolean }
export interface PullChecks { total: number; passed: number; pending: number; failed: number; action_required: number }
export type MergeMethod = "merge" | "squash" | "rebase";
export interface PullRequest {
  id: string;
  number: number;
  title: string;
  url: string;
  draft: boolean;
  updated_at: string;
  additions: number;
  deletions: number;
  author: string | null;
  head: string;
  head_sha: string;
  base: string;
  fork: boolean;
  repo: string;
  labels: { name: string; color: string }[];
  review: "APPROVED" | "CHANGES_REQUESTED" | "REVIEW_REQUIRED" | null;
  mergeable: "MERGEABLE" | "CONFLICTING" | "UNKNOWN";
  checks: PullChecks;
  approval_run_ids: number[];
  author_is_bot: boolean;
  can_write: boolean;
  can_close: boolean;
  merge_methods: MergeMethod[];
}
export interface PullTarget { url: string; repo: string; number: number }
export interface PullDetails {
  files: string[];
  files_truncated: boolean;
  files_error: string | null;
  run_ids: number[];
}
export interface PullList { pulls: PullRequest[]; not_shown: number; warning: string | null; viewer: string | null }
export interface LocalGithubRepo { path: string; repo: string; remote: string }
export interface RefInfo {
  name: string;
  full_name: string;
  kind: "local" | "remote" | "tag" | "head";
  target: string | null;
  is_head: boolean;
  upstream: string | null;
  ahead: number | null;
  behind: number | null;
  upstream_gone: boolean;
  truncated: boolean;
}
export interface OperationInfo {
  kind: "merge" | "rebase" | "cherry-pick" | "revert" | "bisect";
  head_name: string | null;
  onto: string | null;
  step: number | null;
  total_steps: number | null;
}
export interface StashInfo {
  index: number;
  oid: string;
  message: string;
  branch: string | null;
  base_oid: string;
  timestamp: number;
}
export interface RefsResponse {
  refs: RefInfo[];
  has_remotes: boolean;
  stashes: StashInfo[];
  operation: OperationInfo | null;
  conflicted_files: number;
  stash_conflict: boolean;
  generation: number;
}
export interface FileChange {
  path: string;
  old_path: string | null;
  kind: "added" | "modified" | "deleted" | "renamed" | "typechange" | "untracked" | "conflicted";
}
export interface WorktreeStatus {
  staged: FileChange[];
  unstaged: FileChange[];
  untracked: FileChange[];
  conflicted: FileChange[];
  conflicted_markers: boolean;
  truncated: boolean;
  generation: number;
}
export interface RepoChangedEvent { repo_id: string; generation: number }
export interface WorktreeChangedEvent { repo_id: string; generation: number }
export interface RepoErrorEvent { repo_id: string; message: string }
export interface GraphEdge { from_lane: number; to_lane: number; parent_id: string; dotted: boolean; dashed: boolean }
interface GraphRowBase {
  lane: number;
  parent_edges: GraphEdge[];
  ref_labels: string[];
  summary: string;
  author: string;
  date: number;
  parents: string[];
}
export type GraphRow = GraphRowBase & (
  | { kind: "commit"; commit_id: string }
  | { kind: "stash"; stash_oid: string; index: number }
  | { kind: "wip" }
);
export interface GraphPage {
  rows: GraphRow[];
  total: number;
  commit_count: number;
  /** True when row 0 is the virtual WIP row; `total` counts it, `commit_count` does not. */
  has_wip: boolean;
  max_lane: number;
  generation: number;
}
export interface ChangedPath {
  path: string;
  status: "added" | "modified" | "deleted" | "renamed";
  old_path: string | null;
}
export interface CommitDetail {
  commit_id: string;
  message: string;
  summary: string;
  author: string;
  author_email: string;
  date: number;
  parents: string[];
  changed_paths: ChangedPath[];
}
export type FileDiffSource =
  | { kind: "worktree_unstaged" }
  | { kind: "worktree_staged" }
  | { kind: "commit"; oid: string };
export interface FileDiffLine {
  kind: "context" | "added" | "removed";
  old_no: number | null;
  new_no: number | null;
  text: string;
}
export interface FileDiff {
  path: string;
  old_path: string | null;
  binary: boolean;
  too_large: boolean;
  old_no_newline: boolean;
  new_no_newline: boolean;
  lines: FileDiffLine[];
  hunks: { start_index: number; end_index: number }[];
  stats: { added: number; removed: number };
}
export interface NativeError { code: string; message: string }
export interface LaunchSuggestion { command: string; reason: string }
export interface LaunchStart { launch_id: string; app_name: string }
export interface TerminalOutput { data: number[]; exit_status: number | null; error: string | null }
export interface ExternalLaunchExited { launch_id: string; success: boolean; code: number | null }

export function nativeError(error: unknown): NativeError {
  if (typeof error === "object" && error !== null && "code" in error && "message" in error) {
    return { code: String(error.code), message: String(error.message) };
  }
  return { code: "unexpected", message: typeof error === "string" ? error : "An unexpected error occurred." };
}

async function call<T>(command: string, args: Record<string, unknown>): Promise<T> {
  try { return await invoke<T>(command, args); }
  catch (error) { throw nativeError(error); }
}

export const desktop = isTauri();
export function onRepoChanged(handler: (event: RepoChangedEvent) => void): Promise<UnlistenFn> {
  return desktop ? listen<RepoChangedEvent>("repo-changed", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onWorktreeChanged(handler: (event: WorktreeChangedEvent) => void): Promise<UnlistenFn> {
  return desktop ? listen<WorktreeChangedEvent>("worktree-changed", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onRepoError(handler: (event: RepoErrorEvent) => void): Promise<UnlistenFn> {
  return desktop ? listen<RepoErrorEvent>("repo-error", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onOpenPath(handler: (path: string) => void): Promise<UnlistenFn> {
  return desktop ? listen<{ path: string }>("open-path", event => handler(event.payload.path)) : Promise.resolve(() => {});
}
export function onWindowVisibility(handler: (visible: boolean) => void): Promise<UnlistenFn> {
  return desktop ? listen<boolean>("window-visibility", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onExternalLaunchExited(handler: (event: ExternalLaunchExited) => void): Promise<UnlistenFn> {
  return desktop ? listen<ExternalLaunchExited>("external-launch-exited", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onJobStarted(handler: (event: JobStartedEvent) => void): Promise<UnlistenFn> {
  return desktop ? listen<JobStartedEvent>("job-started", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onJobFinished(handler: (event: JobFinishedEvent) => void): Promise<UnlistenFn> {
  return desktop ? listen<JobFinishedEvent>("job-finished", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onJobProgress(handler: (event: JobProgressEvent) => void): Promise<UnlistenFn> {
  return desktop ? listen<JobProgressEvent>("job-progress", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onUpdateFound(handler: (event: UpdateInfo) => void): Promise<UnlistenFn> {
  return desktop ? listen<UpdateInfo>("update-found", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onUpdateProgress(handler: (event: UpdateProgress) => void): Promise<UnlistenFn> {
  return desktop ? listen<UpdateProgress>("update-progress", event => handler(event.payload)) : Promise.resolve(() => {});
}
export function onUpdateWaitingForPassword(handler: () => void): Promise<UnlistenFn> {
  return desktop ? listen<void>("update-waiting-for-password", () => handler()) : Promise.resolve(() => {});
}
export function onUpdateError(handler: (event: { message: string }) => void): Promise<UnlistenFn> {
  return desktop ? listen<{ message: string }>("update-error", event => handler(event.payload)) : Promise.resolve(() => {});
}
export const api = {
  open: (path: string) => call<Repository>("open_repo", { path }),
  close: (repoId: string) => call<null>("close_repo", { repoId }),
  refs: (repoId: string) => call<RefsResponse>("get_refs", { repoId }),
  worktreeStatus: (repoId: string) => call<WorktreeStatus>("get_worktree_status", { repoId }),
  stagePaths: (repoId: string, paths: string[]) =>
    call<string>("stage_paths", { repoId, paths }),
  stageAll: (repoId: string) => call<string>("stage_all", { repoId }),
  unstagePaths: (repoId: string, paths: string[]) =>
    call<string>("unstage_paths", { repoId, paths }),
  unstageAll: (repoId: string) => call<string>("unstage_all", { repoId }),
  discardPaths: (repoId: string, paths: string[]) =>
    call<string>("discard_paths", { repoId, paths }),
  discardAllUnstaged: (repoId: string, paths: string[]) =>
    call<string>("discard_all_unstaged", { repoId, paths }),
  undoDiscard: (repoId: string, stashes: string[], patches: string[]) =>
    call<string>("undo_discard", { repoId, stashes, patches }),
  commit: (repoId: string, summary: string, description: string, amend: boolean, allowAmendPushed: boolean) =>
    call<string>("commit_changes", {
      repoId,
      summary,
      description,
      amend,
      allowAmendPushed,
    }),
  page: (repoId: string, offset: number, limit: number) =>
    call<GraphPage>("get_graph_page", { repoId, offset, limit }),
  searchCommits: (repoId: string, query: string) =>
    call<string[]>("search_commits", { repoId, query }),
  rowOf: (repoId: string, commitId: string) =>
    call<number | null>("row_of", { repoId, commitId }),
  detail: (repoId: string, commitId: string) =>
    call<CommitDetail>("get_commit_detail", { repoId, commitId }),
  fileDiff: (repoId: string, source: FileDiffSource, path: string, oldPath?: string | null, force = false) =>
    call<FileDiff>("get_file_diff", { repoId, source, path, oldPath, force }),
  fetch: (repoId: string, remote?: string) =>
    call<string>("fetch", { repoId, remote }),
  requestAutoFetch: (repoId: string, reason: "tab_activated" | "window_focused") =>
    call<string | null>("request_auto_fetch", { repoId, reason }),
  setAutoFetch: (enabled: boolean) => call<null>("set_auto_fetch", { enabled }),
  setConfirmDiscardSingle: (enabled: boolean) =>
    call<null>("set_confirm_discard_single", { enabled }),
  setAutoFetchIntervalMinutes: (minutes: number) =>
    call<null>("set_auto_fetch_interval_minutes", { minutes }),
  pull: (repoId: string) => call<string>("pull", { repoId }),
  push: (repoId: string, branch: string) =>
    call<string>("push", { repoId, branch }),
  forcePush: (repoId: string, branch: string) =>
    call<string>("force_push", { repoId, branch }),
  checkoutLocal: (repoId: string, branch: string) =>
    call<string>("checkout_local", { repoId, branch }),
  checkoutRemote: (repoId: string, remoteBranch: string) =>
    call<string>("checkout_remote", { repoId, remoteBranch }),
  resetLocalToRemote: (repoId: string, branch: string, remoteBranch: string, expectedLocalOid: string) =>
    call<string>("reset_local_to_remote", { repoId, branch, remoteBranch, expectedLocalOid }),
  resetAndCheckout: (repoId: string, branch: string, remoteBranch: string, expectedLocalOid: string) =>
    call<string>("reset_and_checkout", { repoId, branch, remoteBranch, expectedLocalOid }),
  checkoutCommit: (repoId: string, oid: string) =>
    call<string>("checkout_commit", { repoId, oid }),
  createBranch: (repoId: string, name: string, atOid: string, checkout: boolean) =>
    call<string>("create_branch", { repoId, name, atOid, checkout }),
  renameBranch: (repoId: string, old: string, newName: string) =>
    call<string>("rename_branch", { repoId, old, new: newName }),
  deleteLocal: (repoId: string, branch: string, force: boolean) =>
    call<string>("delete_local", { repoId, branch, force }),
  deleteRemote: (repoId: string, remote: string, branch: string) =>
    call<string>("delete_remote", { repoId, remote, branch }),
  deleteLocalAndRemote: (repoId: string, branch: string, remote: string, remoteBranch: string) =>
    call<string>("delete_local_and_remote", { repoId, branch, remote, remoteBranch }),
  stashPush: (repoId: string, includeUntracked: boolean, message?: string) =>
    call<string>("stash_push", { repoId, includeUntracked, message }),
  stashPop: (repoId: string, oid: string) =>
    call<string>("stash_pop", { repoId, oid }),
  stashApply: (repoId: string, oid: string) =>
    call<string>("stash_apply", { repoId, oid }),
  stashDrop: (repoId: string, oid: string) =>
    call<string>("stash_drop", { repoId, oid }),
  stashWithTarget: (repoId: string, oid: string, pop: boolean, message: string) =>
    call<string>("stash_with_target", { repoId, oid, pop, message }),
  stashAndContinue: (repoId: string, kind: string, target: string, message: string) =>
    call<string>("stash_and_continue", { repoId, kind, target, message }),
  resolveConflicts: (repoId: string) => call<string>("resolve_conflicts", { repoId }),
  undoConflicts: (repoId: string) => call<string>("undo_conflicts", { repoId }),
  mergeIntoCurrent: (repoId: string, source: string) =>
    call<string>("merge_into_current", { repoId, source }),
  rebaseCurrentOnto: (repoId: string, target: string) =>
    call<string>("rebase_current_onto", { repoId, target }),
  cherryPick: (repoId: string, oid: string) =>
    call<string>("cherry_pick", { repoId, oid }),
  cherryPickNoCommit: (repoId: string, oid: string) =>
    call<string>("cherry_pick_no_commit", { repoId, oid }),
  revert: (repoId: string, oid: string) =>
    call<string>("revert", { repoId, oid }),
  revertNoCommit: (repoId: string, oid: string) =>
    call<string>("revert_no_commit", { repoId, oid }),
  resetCurrent: (repoId: string, oid: string, mode: "soft" | "mixed" | "hard", expectedHead: string) =>
    call<string>("reset_current", { repoId, oid, mode, expectedHead }),
  continueOperation: (repoId: string, kind: OperationInfo["kind"]) =>
    call<string>("continue_operation", { repoId, kind }),
  abortOperation: (repoId: string, kind: OperationInfo["kind"]) =>
    call<string>("abort_operation", { repoId, kind }),
  skipOperation: (repoId: string, kind: OperationInfo["kind"]) =>
    call<string>("skip_operation", { repoId, kind }),
  openInVSCode: (repoId: string) => call<LaunchStart>("open_in_vscode", { repoId }),
  stashAndCheckout: (repoId: string, targetKind: string, target: string) =>
    call<string>("stash_and_checkout", { repoId, targetKind, target }),
  pushRemote: (repoId: string, branch: string) =>
    call<string>("get_push_remote", { repoId, branch }),
  config: () => call<AppConfig>("get_config", {}),
  githubStatus: () => call<GithubStatus>("github_status", {}),
  cancelGithubJob: (repoId: string, jobId: string) =>
    call<void>("cancel_github_job", { repoId, jobId }),
  githubGitProtocol: () => call<string>("github_git_protocol", {}),
  githubRepositories: () => call<GithubRepoList>("github_repositories", {}),
  githubChoices: () => call<GithubChoices>("github_choices", {}),
  githubCloneDestination: (directoryName: string, url: string) =>
    call<CloneDestination>("github_clone_destination", { directoryName, url }),
  knownRepoRemoteUrls: () => call<Record<string, string[]>>("known_repo_remote_urls", {}),
  setProjectsDir: (projectsDir: string) => call<void>("set_projects_dir", { projectsDir }),
  ensureProjectsDir: (confirmed: boolean) => call<string>("ensure_projects_dir", { confirmed }),
  cloneGithubRepository: (url: string, directoryName: string) =>
    call<string>("clone_github_repository", { url, directoryName }),
  createAndCloneGithubRepository: (
    owner: string, name: string, description: string, privateRepo: boolean,
    addReadme: boolean, gitignore: string | null, license: string | null, directoryName: string,
  ) => call<string>("create_and_clone_github_repository", {
    request: {
      owner, name, description, private: privateRepo, addReadme, gitignore, license, directoryName,
    },
  }),
  publishToGithub: (
    repoId: string, owner: string, name: string, description: string, privateRepo: boolean,
  ) => call<string>("publish_to_github", {
    repoId, owner, name, description, private: privateRepo,
  }),
  pullRequests: (force: boolean) => call<PullList>("list_pull_requests", { force }),
  pullDetails: (target: PullTarget, headSha: string, withRuns: boolean) =>
    call<PullDetails>("pull_request_details", { target, headSha, withRuns }),
  mergePull: (target: PullTarget, method: MergeMethod, headSha: string, deleteBranch: boolean) =>
    call<void>("merge_pull_request", { target, method, headSha, deleteBranch }),
  approvePullRuns: (target: PullTarget, runIds: number[]) =>
    call<void>("approve_pull_request_runs", { target, runIds }),
  closePull: (target: PullTarget) => call<void>("close_pull_request", { target }),
  knownGithubRepos: () => call<LocalGithubRepo[]>("known_github_repos", {}),
  openGithubUrl: (url: string) => call<void>("open_github_url", { url }),
  setPullsOpenReposOnly: (enabled: boolean) => call<void>("set_pulls_open_repos_only", { enabled }),
  setDiffHighlighting: (enabled: boolean) => call<void>("set_diff_highlighting", { enabled }),
  setColumnWidths: (sidebarWidth: number, detailsWidth: number) =>
    call<void>("set_column_widths", { sidebarWidth, detailsWidth }),
  setRefsWidth: (refsWidth: number) => call<void>("set_refs_width", { refsWidth }),
  setGraphWidth: (graphWidth: number) => call<void>("set_graph_width", { graphWidth }),
  launchSuggestion: (repoId: string) =>
    call<LaunchSuggestion | null>("get_launch_suggestion", { repoId }),
  setLaunchCommand: (repoId: string, command: string) =>
    call<void>("set_launch_command", { repoId, command }),
  resetLaunchCommand: (repoId: string) =>
    call<void>("reset_launch_command", { repoId }),
  launchRepo: (repoId: string) => call<LaunchStart>("launch_repo", { repoId }),
  terminalOpen: (repoId: string, onOutput: Channel<TerminalOutput>) =>
    call<string>("terminal_open", { repoId, onOutput }),
  terminalLaunch: (repoId: string, onOutput: Channel<TerminalOutput>) =>
    call<string>("terminal_launch", { repoId, onOutput }),
  terminalRestartLaunch: (repoId: string, terminalId: string, onOutput: Channel<TerminalOutput>) =>
    call<string>("terminal_restart_launch", { repoId, terminalId, onOutput }),
  terminalWrite: (terminalId: string, data: number[]) =>
    call<void>("terminal_write", { terminalId, data }),
  terminalResize: (terminalId: string, cols: number, rows: number) =>
    call<void>("terminal_resize", { terminalId, cols, rows }),
  terminalClose: (terminalId: string) => call<void>("terminal_close", { terminalId }),
  openUrl: (url: string) => call<void>("open_url", { url }),
  openExternalTerminal: (repoId: string) => call<LaunchStart>("open_external_terminal", { repoId }),
  externalTerminals: () => call<string[]>("get_external_terminals", {}),
  setLaunchMode: (repoId: string, mode: "builtin" | "external") =>
    call<void>("set_launch_mode", { repoId, mode }),
  setExternalTerminal: (terminal: string | null) =>
    call<void>("set_external_terminal", { terminal }),
  setExternalTerminalEmoji: (emoji: string | null) =>
    call<void>("set_external_terminal_emoji", { emoji }),
  installUpdate: () => call<void>("install_update_and_restart", {}),
  openReleasePage: () => call<void>("open_release_page", {}),
  frontendReady: () => call<void>("frontend_ready", {}),
  windowVisible: () => call<boolean>("get_window_visibility", {}),
  quit: () => call<void>("quit_app", {}),
  setOpenTabs: (paths: string[], active: string | null) =>
    call<void>("set_open_tabs", { paths, active }),
  addKnownRepo: (path: string) => call<void>("add_known_repo", { path }),
  removeKnownRepo: (path: string) => call<void>("remove_known_repo", { path }),
};
