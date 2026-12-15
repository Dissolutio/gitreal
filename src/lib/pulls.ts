import type { LocalGithubRepo, PullChecks, PullRequest } from "./api";
import { safeRefLabel } from "./display";
import type { MenuItem } from "./menus";

export const PULL_GROUPS = [
  { id: "ready", label: "Ready to merge" },
  { id: "waiting", label: "Waiting on CI" },
  { id: "failing", label: "CI failing" },
  { id: "approval", label: "Needs approval to run" },
  { id: "review", label: "Needs review" },
  { id: "draft", label: "Draft" },
  { id: "other", label: "Other" },
] as const;
export type PullGroup = (typeof PULL_GROUPS)[number]["id"];

/** Runs were approved here, but their checks may not be listed yet. */
export interface Approval { sha: string; at: number; checks: string }
export type Approvals = Record<string, Approval>;
const STARTING_MS = 2 * 60_000;

export function approvalOf(pull: PullRequest, now: number): Approval {
  return { sha: pull.head_sha, at: now, checks: JSON.stringify(pull.checks) };
}

export function isStarting(pull: PullRequest, approvals: Approvals, now: number): boolean {
  const approval = approvals[pull.id];
  return !!approval && approval.sha === pull.head_sha && now - approval.at < STARTING_MS
    && approval.checks === JSON.stringify(pull.checks);
}

/** The first reason that applies, in the order someone would have to act on it. */
export function pullGroup(pull: PullRequest, starting = false): PullGroup {
  if (pull.draft) return "draft";
  if (starting) return "waiting";
  if (pull.approval_run_ids.length) return "approval";
  if (pull.checks.failed) return "failing";
  if (pull.checks.pending) return "waiting";
  if (pull.mergeable === "CONFLICTING") return "other";
  if (pull.review === "REVIEW_REQUIRED" || pull.review === "CHANGES_REQUESTED") return "review";
  // GitHub reports UNKNOWN while it works out mergeability.
  return pull.mergeable === "MERGEABLE" ? "ready" : "other";
}

/** CI is running, or about to, so the list is worth reading again soon. */
export function awaitsCi(pull: PullRequest, approvals: Approvals, now: number): boolean {
  return pullGroup(pull, isStarting(pull, approvals, now)) === "waiting"
    || isStarting(pull, approvals, now)
    // Approved here: follow the runs whatever else applies to it.
    || (approvals[pull.id]?.sha === pull.head_sha && pull.checks.pending > 0);
}

export function groupPulls(pulls: PullRequest[], approvals: Approvals = {}, now = 0): Record<PullGroup, PullRequest[]> {
  const groups: Record<PullGroup, PullRequest[]> = {
    ready: [], waiting: [], failing: [], approval: [], review: [], draft: [], other: [],
  };
  for (const pull of pulls) groups[pullGroup(pull, isStarting(pull, approvals, now))].push(pull);
  return groups;
}

export interface PullFilter {
  search: string;
  /** Pull requests with any of these labels; all of them when empty. */
  labels: string[];
  /** Lowercase `owner/name`; null for every repository. */
  repos: ReadonlySet<string> | null;
}

export function filterPulls(pulls: PullRequest[], filter: PullFilter): PullRequest[] {
  const terms = filter.search.toLowerCase().split(/\s+/).filter(Boolean);
  return pulls.filter(pull => {
    if (filter.repos && !filter.repos.has(pull.repo.toLowerCase())) return false;
    if (filter.labels.length && !pull.labels.some(label => filter.labels.includes(label.name))) return false;
    const text = `${pull.title} #${pull.number} ${pull.repo} ${pull.head}`.toLowerCase();
    return terms.every(term => text.includes(term));
  });
}

/** Labels in the list, plus selected ones so they can always be cleared. */
export function labelChoices(pulls: PullRequest[], selected: string[]): string[] {
  const names = new Set([...selected, ...pulls.flatMap(pull => pull.labels.map(label => label.name))]);
  return [...names].sort((left, right) => left.localeCompare(right));
}

export function checksSummary(pull: PullRequest): { icon: string; tone: string; title: string } {
  const { total, passed, failed, pending }: PullChecks = pull.checks;
  const runs = pull.approval_run_ids.length;
  if (runs) {
    return { icon: "!", tone: "pending", title: `${runs} workflow run${runs === 1 ? " needs" : "s need"} approval` };
  }
  if (failed) return { icon: "✕", tone: "failed", title: `${failed} of ${total} checks failed` };
  if (pending) return { icon: "●", tone: "pending", title: `${total - pending} of ${total} checks finished` };
  if (total) return { icon: "✓", tone: "passed", title: `${passed} of ${total} checks passed` };
  return { icon: "–", tone: "none", title: "No checks" };
}

export function authorName(login: string | null): string {
  if (!login) return "ghost";
  return /^(app\/)?copilot(-swe-agent)?(\[bot\])?$/i.test(login) ? "Copilot" : safeRefLabel(login);
}

export function labelColor(color: string): string {
  return /^[0-9a-f]{6}$/i.test(color) ? `#${color}` : "#7d8699";
}

export function isGithubUrl(url: string): boolean {
  return url.startsWith("https://github.com/");
}

/** The local copy of a pull request's repository: an open tab first, then `origin`. */
export function localRepoFor(
  pull: PullRequest,
  locals: LocalGithubRepo[],
  openPaths: string[],
): LocalGithubRepo | undefined {
  const rank = (local: LocalGithubRepo) =>
    (openPaths.includes(local.path) ? 0 : 2) + (local.remote === "origin" ? 0 : 1);
  return locals
    .filter(local => local.repo === pull.repo.toLowerCase())
    .sort((left, right) => rank(left) - rank(right))[0];
}

export function pullMenuItems(pull: PullRequest, local: LocalGithubRepo | undefined): MenuItem[] {
  const blocked = pull.fork
    ? "The branch is in a fork, not in this repository"
    : local ? undefined : "Open or clone the repository in Gitreal first";
  const items: MenuItem[] = [];
  if (canMerge(pull)) items.push({ id: "merge", label: "Merge…" });
  if (canApprove(pull)) items.push({ id: "approve", label: "Approve and run…" });
  items.push(
    { id: "open", label: "Open on GitHub" },
    { id: "review", label: "Review on GitHub" },
    { id: "gitreal", label: local ? "Open in Gitreal" : "Clone to open in Gitreal…", title: local?.path },
    {
      id: "checkout",
      label: `Check out branch ${safeRefLabel(pull.head)}`,
      disabled: !!blocked,
      title: blocked ?? `Fetch ${local?.remote}, then check out ${safeRefLabel(pull.head)}`,
    },
  );
  if (pull.can_close) items.push({ id: "close", label: "Close PR…", danger: true });
  return items;
}

/** GitHub has the last word, for example on required reviews and checks. */
export function canMerge(pull: PullRequest): boolean {
  return pull.can_write && !pull.draft && pull.mergeable === "MERGEABLE" && pull.merge_methods.length > 0;
}

export function canApprove(pull: PullRequest): boolean {
  return pull.can_write && pull.approval_run_ids.length > 0;
}

export function mainAction(pull: PullRequest, group: PullGroup): "merge" | "approve" | "open" {
  if (group === "ready" && canMerge(pull)) return "merge";
  if (group === "approval" && canApprove(pull)) return "approve";
  return "open";
}

export function authorNote(pull: PullRequest, viewer: string | null): string {
  if (!pull.author) return "Opened by a deleted account, not by you";
  const name = authorName(pull.author);
  if (pull.author_is_bot) return `Opened by ${name}, which is a bot`;
  return pull.author === viewer ? "Opened by you" : `Opened by ${name}, not by you`;
}

/** `**` matches across `/` (and `**\/` also nothing); `*` stays within one part. */
export function globToRegExp(pattern: string): RegExp {
  const source = pattern
    .replace(/(\*\*\/)+/g, "**/")
    .split(/(\*\*\/|\*\*|\*)/)
    .map(part => {
      if (part === "**/") return "(?:.*/)?";
      if (part === "**") return ".*";
      if (part === "*") return "[^/]*";
      return part.replace(/[\\^$.+?()[\]{}|]/g, "\\$&");
    })
    .join("");
  return new RegExp(`^${source}$`, "s");
}

export interface RiskyFiles { red: string[]; amber: string[] }

/** Sorts changed files by the first level that matches; red wins over amber. */
export function riskyFiles(files: string[], red: string[], amber: string[]): RiskyFiles {
  const redGlobs = red.map(globToRegExp);
  const amberGlobs = amber.map(globToRegExp);
  const found: RiskyFiles = { red: [], amber: [] };
  for (const file of files) {
    if (redGlobs.some(glob => glob.test(file))) found.red.push(file);
    else if (amberGlobs.some(glob => glob.test(file))) found.amber.push(file);
  }
  return found;
}

export function updatedLabel(updatedAt: number, now: number): string {
  const seconds = Math.max(0, Math.round((now - updatedAt) / 1000));
  return seconds < 60 ? `Updated ${seconds}s ago` : `Updated ${Math.floor(seconds / 60)}m ago`;
}
