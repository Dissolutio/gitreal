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

/** The first reason that applies, in the order someone would have to act on it. */
export function pullGroup(pull: PullRequest): PullGroup {
  if (pull.draft) return "draft";
  if (pull.approval_run_ids.length) return "approval";
  if (pull.checks.failed) return "failing";
  if (pull.checks.pending) return "waiting";
  if (pull.mergeable === "CONFLICTING") return "other";
  if (pull.review === "REVIEW_REQUIRED" || pull.review === "CHANGES_REQUESTED") return "review";
  // GitHub reports UNKNOWN while it works out mergeability.
  return pull.mergeable === "MERGEABLE" ? "ready" : "other";
}

export function groupPulls(pulls: PullRequest[]): Record<PullGroup, PullRequest[]> {
  const groups: Record<PullGroup, PullRequest[]> = {
    ready: [], waiting: [], failing: [], approval: [], review: [], draft: [], other: [],
  };
  for (const pull of pulls) groups[pullGroup(pull)].push(pull);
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
  return [
    { id: "open", label: "Open on GitHub" },
    { id: "review", label: "Review on GitHub" },
    { id: "gitreal", label: local ? "Open in Gitreal" : "Clone to open in Gitreal…", title: local?.path },
    {
      id: "checkout",
      label: `Check out branch ${safeRefLabel(pull.head)}`,
      disabled: !!blocked,
      title: blocked ?? `Fetch ${local?.remote}, then check out ${safeRefLabel(pull.head)}`,
    },
  ];
}

export function updatedLabel(updatedAt: number, now: number): string {
  const seconds = Math.max(0, Math.round((now - updatedAt) / 1000));
  return seconds < 60 ? `Updated ${seconds}s ago` : `Updated ${Math.floor(seconds / 60)}m ago`;
}
