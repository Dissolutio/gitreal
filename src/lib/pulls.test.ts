import { describe, expect, it } from "vitest";
import type { PullRequest } from "./api";
import {
  authorName, checksSummary, filterPulls, groupPulls, isGithubUrl, labelChoices, labelColor,
  localRepoFor, PULL_GROUPS, pullGroup, pullMenuItems, updatedLabel,
} from "./pulls";

function pull(changes: Partial<PullRequest> = {}): PullRequest {
  return {
    id: "1", number: 1, title: "Fix widgets", url: "https://github.com/octo/widgets/pull/1",
    draft: false, updated_at: "2026-01-01T00:00:00Z", additions: 1, deletions: 1,
    author: "octo", head: "fix/widgets", head_sha: "a", base: "main", fork: false,
    repo: "Octo/Widgets", labels: [], review: null, mergeable: "MERGEABLE",
    checks: checks(), approval_run_ids: [], ...changes,
  };
}
function checks(passed = 0, pending = 0, failed = 0) {
  return { total: passed + pending + failed, passed, pending, failed, action_required: 0 };
}

describe("pullGroup", () => {
  it.each([
    ["ready", "no checks and no review needed", {}],
    ["ready", "checks passed and approved", { checks: checks(3), review: "APPROVED" }],
    ["waiting", "checks running", { checks: checks(3, 2) }],
    ["failing", "a check failed", { checks: checks(3, 0, 1) }],
    ["approval", "runs wait for approval", { approval_run_ids: [7] }],
    ["review", "review required", { review: "REVIEW_REQUIRED" }],
    ["review", "changes requested", { review: "CHANGES_REQUESTED" }],
    ["draft", "draft", { draft: true }],
    ["other", "conflicts", { mergeable: "CONFLICTING" }],
    ["other", "mergeability not known yet", { mergeable: "UNKNOWN" }],
  ] as const)("is %s when %s", (group, _reason, changes) => {
    expect(pullGroup(pull(changes as Partial<PullRequest>))).toBe(group);
  });

  it("applies draft, approval, failing, waiting, conflicts, review, ready in order", () => {
    const all = pull({
      draft: true, approval_run_ids: [7], checks: checks(1, 1, 1),
      mergeable: "CONFLICTING", review: "REVIEW_REQUIRED",
    });
    const seen = [pullGroup(all)];
    all.draft = false; seen.push(pullGroup(all));
    all.approval_run_ids = []; seen.push(pullGroup(all));
    all.checks = checks(1, 1); seen.push(pullGroup(all));
    all.checks = checks(2); seen.push(pullGroup(all));
    all.mergeable = "MERGEABLE"; seen.push(pullGroup(all));
    all.review = null; seen.push(pullGroup(all));
    expect(seen).toEqual(["draft", "approval", "failing", "waiting", "other", "review", "ready"]);
  });

  it("puts each pull request in one group", () => {
    const groups = groupPulls([pull(), pull({ draft: true }), pull({ checks: checks(0, 1) })]);
    expect(PULL_GROUPS.map(group => groups[group.id].length)).toEqual([1, 1, 0, 0, 0, 1, 0]);
  });
});

describe("filterPulls", () => {
  const list = [
    pull({ labels: [{ name: "bug", color: "d73a4a" }] }),
    pull({ number: 42, title: "Docs", repo: "octo/docs", head: "patch-1", labels: [{ name: "docs", color: "x" }] }),
  ];
  const numbers = (changes: object) =>
    filterPulls(list, { search: "", labels: [], repos: null, ...changes }).map(item => item.number);

  it("searches title, number, repository and branch", () => {
    expect(numbers({})).toEqual([1, 42]);
    expect(numbers({ search: "WIDGETS fix" })).toEqual([1]);
    expect(numbers({ search: "#42" })).toEqual([42]);
    expect(numbers({ search: "octo/docs" })).toEqual([42]);
    expect(numbers({ search: "patch-1" })).toEqual([42]);
    expect(numbers({ search: "nothing" })).toEqual([]);
  });

  it("filters by any selected label and by repository", () => {
    expect(numbers({ labels: ["bug"] })).toEqual([1]);
    expect(numbers({ labels: ["bug", "docs"] })).toEqual([1, 42]);
    expect(numbers({ repos: new Set(["octo/widgets"]) })).toEqual([1]);
    expect(numbers({ repos: new Set() })).toEqual([]);
  });

  it("offers the labels in the list and keeps selected ones", () => {
    expect(labelChoices(list, ["gone", "bug"])).toEqual(["bug", "docs", "gone"]);
  });
});

describe("rows", () => {
  it("summarises checks", () => {
    expect(checksSummary(pull())).toMatchObject({ tone: "none", title: "No checks" });
    expect(checksSummary(pull({ checks: checks(5) }))).toMatchObject({ tone: "passed" });
    expect(checksSummary(pull({ checks: checks(3, 2) })).title).toBe("3 of 5 checks finished");
    expect(checksSummary(pull({ checks: checks(3, 1, 1) })).title).toBe("1 of 5 checks failed");
    expect(checksSummary(pull({ approval_run_ids: [1, 2] })).title).toBe("2 workflow runs need approval");
  });

  it("names authors and accepts only plain label colours", () => {
    expect(authorName("copilot-swe-agent")).toBe("Copilot");
    expect(authorName("Copilot")).toBe("Copilot");
    expect(authorName("copilot-fan")).toBe("copilot-fan");
    expect(authorName(null)).toBe("ghost");
    expect(labelColor("d73a4a")).toBe("#d73a4a");
    expect(labelColor("red;x:y")).toBe("#7d8699");
  });

  it("describes when the list was read", () => {
    expect(updatedLabel(1000, 13_400)).toBe("Updated 12s ago");
    expect(updatedLabel(0, 185_000)).toBe("Updated 3m ago");
    expect(updatedLabel(5000, 0)).toBe("Updated 0s ago");
  });
});

describe("actions", () => {
  const local = (path: string, remote = "origin") => ({ path, repo: "octo/widgets", remote });

  it("prefers a repository that is open, then one where it is origin", () => {
    const locals = [local("/fork", "upstream"), local("/a"), local("/b")];
    expect(localRepoFor(pull(), locals, [])?.path).toBe("/a");
    expect(localRepoFor(pull(), locals, ["/b"])?.path).toBe("/b");
    expect(localRepoFor(pull(), locals, ["/fork"])).toEqual(locals[0]);
    expect(localRepoFor(pull({ repo: "octo/other" }), locals, [])).toBeUndefined();
  });

  it("allows checkout only for a known repository's own branches", () => {
    const checkout = (item: PullRequest, known?: ReturnType<typeof local>) =>
      pullMenuItems(item, known).find(entry => entry.id === "checkout")!;
    expect(checkout(pull(), local("/a"))).toMatchObject({ disabled: false, label: "Check out branch fix/widgets" });
    expect(checkout(pull({ fork: true }), local("/a"))).toMatchObject({ disabled: true, title: expect.stringContaining("fork") });
    expect(checkout(pull())).toMatchObject({ disabled: true, title: expect.stringContaining("clone") });
    expect(pullMenuItems(pull(), undefined).map(item => item.id)).toEqual(["open", "review", "gitreal", "checkout"]);
  });

  it("recognises github.com links only", () => {
    expect(isGithubUrl("https://github.com/o/r/pull/1")).toBe(true);
    expect(isGithubUrl("https://github.com.evil.test/")).toBe(false);
    expect(isGithubUrl("http://github.com/")).toBe(false);
  });
});
