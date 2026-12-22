import { describe, expect, it } from "vitest";
import { branchMenuItems, commitMenuItems, hiddenLabelItems, labelIcons, mergeCommitRefLabels, refGroupMenuItems, splitRowLabels, stashMenuItems, worktreeMenuItems } from "./menus";
import type { RefInfo } from "./api";

const ref = (
  name: string,
  kind: RefInfo["kind"],
  target: string,
  is_head = false,
): RefInfo => ({
  name,
  kind,
  target,
  is_head,
  upstream: null,
  ahead: null,
  behind: null,
  upstream_gone: false,
  truncated: false,
  full_name: kind === "local"
    ? `refs/heads/${name}`
    : kind === "remote"
      ? `refs/remotes/${name}`
      : `refs/tags/${name}`,
});

describe("branchMenuItems", () => {
  it("shows actions appropriate to a checked-out local branch", () => {
    const items = branchMenuItems({
      ref: ref("main", "local", "abc", true),
      running: false,
      currentBranch: "main",
      hasRemoteCounterpart: true,
    });

    expect(items.map(item => item.id)).toEqual([
      "checkout", "create-branch", "rename", "pull", "delete-local", "delete-both",
      "reset-remote", "copy",
    ]);
    expect(items[0].disabled).toBe(true);
    expect(items.find(item => item.id === "delete-local")?.disabled).toBe(true);
  });

  it("offers remote branch actions and disables mutations while a job runs", () => {
    const items = branchMenuItems({
      ref: ref("origin/topic", "remote", "abc"),
      running: true,
      currentBranch: "main",
      hasLocalCounterpart: true,
    });
    expect(items.map(item => item.id)).toEqual([
      "merge-into-current", "rebase-current-onto", "checkout", "create-branch", "delete-remote", "delete-both", "reset-remote", "copy",
    ]);
    expect(items.filter(item => item.id !== "copy").every(item => item.disabled)).toBe(true);
  });

  it("offers merge and rebase for local and remote refs with explicit source and target names", () => {
    for (const candidate of [
      ref("topic", "local", "abc"),
      ref("origin/topic", "remote", "abc"),
    ]) {
      const actions = branchMenuItems({
        ref: candidate,
        running: false,
        currentBranch: "dev",
      });
      expect(actions[0].label).toBe(`Merge ${candidate.name} into dev`);
      expect(actions[1].label).toBe(`Rebase dev onto ${candidate.name}`);
      expect(actions[0].disabled).toBe(false);
    }
  });

  it("hides merge and rebase for the current branch", () => {
    const items = branchMenuItems({
      ref: ref("main", "local", "abc", true),
      running: false,
      currentBranch: "main",
    });
    expect(items.some(item => item.id.startsWith("merge-") || item.id.startsWith("rebase-"))).toBe(false);
  });

  it("disables merge and rebase when detached or an operation is in progress", () => {
    const detached = branchMenuItems({
      ref: ref("origin/topic", "remote", "abc"),
      running: false,
      currentBranch: null,
    });
    expect(detached[0]).toMatchObject({ disabled: true, title: "Check out a branch first" });
    const operating = branchMenuItems({
      ref: ref("topic", "local", "abc"),
      running: false,
      currentBranch: "main",
      operationInProgress: true,
    });
    expect(operating.filter(item => item.id !== "copy").every(item => item.disabled)).toBe(true);
  });

  it("does not offer rename or delete actions for tags", () => {
    const items = branchMenuItems({ ref: ref("v1", "tag", "abc"), running: false });
    expect(items.map(item => item.id)).toEqual(["checkout", "create-branch", "copy"]);
  });

  it("exposes commit actions with mutations disabled while running", () => {
    const items = commitMenuItems({
      running: true,
      currentBranch: "main",
    });
    expect(items.map(item => item.id)).toEqual([
      "checkout-commit", "create-branch", "cherry-pick", "cherry-pick-no-commit",
      "revert-commit", "revert-no-commit",
      "reset-soft", "reset-mixed", "reset-hard", "copy-commit",
    ]);
    expect(items.filter(item => item.id !== "copy-commit").every(item => item.disabled)).toBe(true);
  });

  it("disables cherry-pick and revert variants for merge commits", () => {
    const items = commitMenuItems({ running: false, isMergeCommit: true });
    expect(items.filter(item => item.id.includes("cherry-pick") || item.id.includes("revert"))
      .every(item => item.disabled)).toBe(true);
    expect(items.find(item => item.id === "checkout-commit")?.disabled).toBe(false);
  });

  it("disables commit mutations during an operation but leaves copy enabled", () => {
    const items = commitMenuItems({ running: false, currentBranch: "dev", operationInProgress: true });
    expect(items.filter(item => item.id !== "copy-commit").every(item => item.disabled)).toBe(true);
    expect(items.find(item => item.id === "copy-commit")?.disabled).toBe(false);
  });
});

describe("worktreeMenuItems", () => {
  const file = (kind: "modified" | "conflicted" = "modified") => ({
    path: "file.txt",
    old_path: null,
    kind,
  });

  it("enables discard for unstaged files, disables it while running and blocks conflicts", () => {
    expect(worktreeMenuItems(file(), false, false).find(item => item.id === "discard-file"))
      .toMatchObject({ disabled: false, label: "Discard changes…" });
    expect(worktreeMenuItems(file(), false, true).find(item => item.id === "discard-file")?.disabled).toBe(true);
    expect(worktreeMenuItems(file("conflicted"), false, false).find(item => item.id === "discard-file"))
      .toMatchObject({ disabled: true, title: "Resolve or abort the merge first" });
    expect(worktreeMenuItems(file("conflicted"), false, false, 1).find(item => item.id === "discard-file")?.disabled)
      .toBe(false);
    expect(worktreeMenuItems(file(), false, false, 3).find(item => item.id === "discard-file")?.label)
      .toBe("Discard 3 changes…");
    expect(worktreeMenuItems(file(), true, false).some(item => item.id === "discard-file")).toBe(false);
  });
});

describe("stashMenuItems", () => {
  it("provides apply, pop, and confirmed drop actions and disables them during operations", () => {
    const items = stashMenuItems(false, true);
    expect(items.map(item => item.id)).toEqual(["stash-apply", "stash-pop-at", "stash-drop"]);
    expect(items.every(item => item.disabled)).toBe(true);
    expect(items[2].danger).toBe(true);
  });
});

describe("mergeCommitRefLabels", () => {
  it("combines a local branch and its remote counterpart at the same commit", () => {
    const labels = mergeCommitRefLabels(
      ["topic", "origin/topic"],
      [ref("topic", "local", "abc"), ref("origin/topic", "remote", "abc")],
    );
    expect(labels).toHaveLength(1);
    expect(labels[0].kinds).toEqual(["local", "remote"]);
    expect(labels[0].fullNames).toEqual(["refs/heads/topic", "refs/remotes/origin/topic"]);
  });

  it("combines same-name branches from multiple remotes and keeps each ref available", () => {
    const local = ref("topic", "local", "abc");
    const origin = ref("origin/topic", "remote", "abc");
    const fork = ref("fork/topic", "remote", "abc");
    const labels = mergeCommitRefLabels(
      [fork.name, local.name, origin.name],
      [local, origin, fork],
    );

    expect(labels).toHaveLength(1);
    expect(labels[0]).toMatchObject({
      name: "topic",
      fullNames: ["refs/heads/topic", "refs/remotes/origin/topic", "refs/remotes/fork/topic"],
      kinds: ["local", "remote", "remote"],
      remoteCount: 2,
    });
    expect(labelIcons(labels[0])).toEqual(["⑂", "☁"]);
    expect(refGroupMenuItems(labels[0].refs).map(item => [item.label, item.title])).toEqual([
      ["Local: topic ›", "refs/heads/topic"],
      ["origin: topic ›", "refs/remotes/origin/topic"],
      ["fork: topic ›", "refs/remotes/fork/topic"],
    ]);
  });

  it("keeps local and remote labels separate when their commits differ", () => {
    const labels = mergeCommitRefLabels(
      ["topic", "origin/topic"],
      [ref("topic", "local", "abc"), ref("origin/topic", "remote", "def")],
    );
    expect(labels).toHaveLength(2);
  });

  it("makes invisible characters visible without changing the underlying refs", () => {
    const branch = ref("main\u202e", "local", "abc");
    const labels = mergeCommitRefLabels([branch.name], [branch]);
    expect(labels[0].name).toBe("main⟨U+202E⟩");
    expect(labels[0].fullNames).toEqual(["refs/heads/main⟨U+202E⟩"]);
    expect(labels[0].refs[0].name).toBe("main\u202e");
  });

  const busyRefs = [
    ref("v1", "tag", "abc"),
    ref("origin/solo", "remote", "abc"),
    ref("origin/topic", "remote", "abc"),
    ref("topic", "local", "abc"),
    ref("alpha", "local", "abc"),
    ref("dev", "local", "abc", true),
  ];

  it("orders the current branch, local branches, remote-only branches, then tags", () => {
    const labels = mergeCommitRefLabels(busyRefs.map(item => item.name), busyRefs);
    expect(labels.map(label => label.fullNames)).toEqual([
      ["refs/heads/dev"],
      ["refs/heads/topic", "refs/remotes/origin/topic"],
      ["refs/heads/alpha"],
      ["refs/remotes/origin/solo"],
      ["refs/tags/v1"],
    ]);
  });

  const head: RefInfo = { ...ref("HEAD", "head", "abc", true), full_name: "HEAD" };

  it("marks the current branch instead of showing HEAD when attached", () => {
    const refs = [
      head,
      ref("alpha", "local", "abc"),
      ref("dev", "local", "abc", true),
      ref("origin/dev", "remote", "abc"),
    ];
    const labels = mergeCommitRefLabels(refs.map(item => item.name), refs);
    expect(labels.map(label => [label.name, label.currentBranch, labelIcons(label)])).toEqual([
      ["dev", true, ["✓", "☁"]],
      ["alpha", false, ["⑂"]],
    ]);
    expect(labels[0].kinds).toEqual(["local", "remote"]);
    expect(labels[0].remoteCount).toBe(1);
  });

  it("keeps a HEAD label first when detached", () => {
    const labels = mergeCommitRefLabels(["alpha", "HEAD"], [ref("alpha", "local", "abc"), head]);
    expect(labels.map(label => [label.name, label.currentBranch, labelIcons(label)])).toEqual([
      ["HEAD", false, ["●"]],
      ["alpha", false, ["⑂"]],
    ]);
  });

  it("hides exactly the labels after the first two", () => {
    const labels = mergeCommitRefLabels(busyRefs.map(item => item.name), busyRefs);
    const { shown, hidden } = splitRowLabels(labels);
    expect(shown.map(label => label.name)).toEqual(["dev", "topic"]);
    expect(hidden.map(label => label.name)).toEqual(["alpha", "solo", "v1"]);
    expect([...shown, ...hidden]).toEqual(labels);
    expect(hiddenLabelItems(hidden).map(item => [item.icon, item.label, item.title])).toEqual([
      ["⑂", "alpha", "refs/heads/alpha"],
      ["☁", "solo", "refs/remotes/origin/solo"],
      ["◆", "v1", "refs/tags/v1"],
    ]);
    expect(splitRowLabels(labels.slice(0, 2)).hidden).toEqual([]);
  });
});
