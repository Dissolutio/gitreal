import { describe, expect, it } from "vitest";
import type { PullRequest } from "./api";
import {
  approvalOf, authorName, authorNote, awaitsCi, canMerge, checksSummary, filterPulls, globToRegExp, groupPulls, isGithubUrl, isStarting, labelChoices, labelColor,
  localRepoFor, mainAction, PULL_GROUPS, pullGroup, pullMenuItems, riskyFiles, updatedLabel,
} from "./pulls";

function pull(changes: Partial<PullRequest> = {}): PullRequest {
  return {
    id: "1", number: 1, title: "Fix widgets", url: "https://github.com/octo/widgets/pull/1",
    draft: false, updated_at: "2026-01-01T00:00:00Z", additions: 1, deletions: 1,
    author: "octo", head: "fix/widgets", head_sha: "a", base: "main", fork: false,
    repo: "Octo/Widgets", labels: [], review: null, mergeable: "MERGEABLE",
    checks: checks(), approval_run_ids: [], author_is_bot: false, can_write: true, can_close: true,
    merge_methods: ["merge", "squash"], ...changes,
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
    expect(pullMenuItems(pull(), undefined).map(item => item.id)).toEqual(["merge", "open", "review", "gitreal", "checkout", "close"]);
  });

  it("offers only what the account and the pull request allow", () => {
    const ids = (changes: Partial<PullRequest>) => pullMenuItems(pull(changes), undefined).map(item => item.id);
    expect(ids({ can_write: false, can_close: false, approval_run_ids: [1] })).toEqual(["open", "review", "gitreal", "checkout"]);
    expect(ids({ approval_run_ids: [1] })).toContain("approve");
    expect(canMerge(pull({ checks: checks(1, 0, 1) }))).toBe(true);
    for (const changes of [
      { draft: true }, { mergeable: "CONFLICTING" }, { mergeable: "UNKNOWN" }, { merge_methods: [] }, { can_write: false },
    ] as Partial<PullRequest>[]) expect(canMerge(pull(changes))).toBe(false);
  });

  it("puts the next step on the main button", () => {
    expect(mainAction(pull(), "ready")).toBe("merge");
    expect(mainAction(pull({ can_write: false }), "ready")).toBe("open");
    expect(mainAction(pull({ approval_run_ids: [1] }), "approval")).toBe("approve");
    expect(mainAction(pull(), "failing")).toBe("open");
  });

  it("says who opened a pull request", () => {
    expect(authorNote(pull(), "octo")).toBe("Opened by you");
    expect(authorNote(pull(), "someone")).toBe("Opened by octo, not by you");
    expect(authorNote(pull({ author: "copilot-swe-agent", author_is_bot: true }), "octo")).toBe("Opened by Copilot, which is a bot");
    expect(authorNote(pull({ author: null }), "octo")).toContain("deleted account");
  });

  it("recognises github.com links only", () => {
    expect(isGithubUrl("https://github.com/o/r/pull/1")).toBe(true);
    expect(isGithubUrl("https://github.com.evil.test/")).toBe(false);
    expect(isGithubUrl("http://github.com/")).toBe(false);
  });
});

describe("after approving runs", () => {
  const waiting = pull({ approval_run_ids: [7] });
  const approvals = { [waiting.id]: approvalOf(waiting, 1000) };

  it("waits on CI until the checks change, the branch moves, or two minutes pass", () => {
    const noRuns = pull();
    expect(groupPulls([waiting], approvals, 2000).waiting).toHaveLength(1);
    expect(groupPulls([noRuns], approvals, 2000).waiting).toHaveLength(1);
    expect(groupPulls([noRuns], approvals, 121_000).ready).toHaveLength(1);
    expect(isStarting(pull({ head_sha: "b" }), approvals, 2000)).toBe(false);
    expect(groupPulls([pull({ checks: checks(2) })], approvals, 2000).ready).toHaveLength(1);
  });

  it("keeps the short refresh while approved runs are in progress", () => {
    const failingAndRunning = pull({ checks: checks(0, 1, 1) });
    expect(awaitsCi(failingAndRunning, {}, 2000)).toBe(false);
    expect(awaitsCi(failingAndRunning, approvals, 900_000)).toBe(true);
    expect(awaitsCi(pull({ draft: true }), approvals, 2000)).toBe(true);
    expect(awaitsCi(pull({ checks: checks(2) }), approvals, 2000)).toBe(false);
  });
});

describe("risky files", () => {
  it.each([
    [".github/workflows/**", ".github/workflows/ci.yml", true],
    [".github/workflows/**", ".github/workflows/a/b.yml", true],
    [".github/workflows/**", "docs/.github/workflows/ci.yml", false],
    [".github/workflows/**", "xgithub/workflows/ci.yml", false],
    ["**/capabilities/**", "src-tauri/capabilities/default.json", true],
    ["**/capabilities/**", "capabilities/default.json", true],
    ["**/capabilities/**", "src/mycapabilities/x", false],
    ["**/Cargo.toml", "Cargo.toml", true],
    ["**/Cargo.toml", "a/b/Cargo.toml", true],
    ["**/Cargo.toml", "a/NotCargo.toml", false],
    ["**/Cargo.toml", "Cargo.toml.bak", false],
    ["Makefile", "Makefile", true],
    ["Makefile", "sub/Makefile", false],
    ["*.config.js", "vite.config.js", true],
    ["*.config.js", "app/vite.config.js", false],
    ["*.config.js", "viteXconfigXjs", false],
    ["a+(b)[c]?", "a+(b)[c]?", true],
    ["scripts/**", "scripts/evil\nname.sh", true],
    ["**/**/**/x", "a/b/x", true],
  ])("%s on %s: %s", (pattern, file, matches) => {
    expect(globToRegExp(pattern).test(file)).toBe(matches);
  });

  it("stays fast on repeated wildcards", () => {
    const started = performance.now();
    globToRegExp("**/".repeat(60) + "x").test("a/".repeat(200) + "y");
    expect(performance.now() - started).toBeLessThan(200);
  });

  it("lists each file once, red before amber", () => {
    expect(riskyFiles(
      ["src/main.ts", "package.json", "scripts/build.mjs", "scripts/package.json"],
      ["scripts/**"],
      ["package.json", "**/package.json"],
    )).toEqual({ red: ["scripts/build.mjs", "scripts/package.json"], amber: ["package.json"] });
    expect(riskyFiles(["a"], [], [])).toEqual({ red: [], amber: [] });
  });
});
