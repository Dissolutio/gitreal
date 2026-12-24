import type { FileChange, RefInfo } from "./api";
import { safeRefLabel } from "./display";

export interface MenuItem {
  id: string;
  label: string;
  icon?: string;
  disabled?: boolean;
  danger?: boolean;
  title?: string;
}

export interface BranchMenuState {
  ref: RefInfo;
  running: boolean;
  currentBranch?: string | null;
  operationInProgress?: boolean;
  hasLocalCounterpart?: boolean;
  hasRemoteCounterpart?: boolean;
}

export interface CommitMenuState {
  running: boolean;
  currentBranch?: string | null;
  operationInProgress?: boolean;
  isMergeCommit?: boolean;
}

export interface CommitRefLabel {
  name: string;
  fullNames: string[];
  kinds: Array<"local" | "remote" | "tag" | "head">;
  refs: RefInfo[];
  remoteCount: number;
  /** The checked-out branch; false for a detached `HEAD` label. */
  currentBranch: boolean;
}

const item = (
  id: string,
  label: string,
  disabled: boolean,
  danger = false,
  title?: string,
): MenuItem => ({
  id, label, disabled, danger, title,
});

export function branchMenuItems(state: BranchMenuState): MenuItem[] {
  const { ref, running } = state;
  const currentBranch = state.currentBranch ?? null;
  const operationInProgress = state.operationInProgress ?? false;
  const mutationsDisabled = running || operationInProgress;
  const historyDisabled = mutationsDisabled || !currentBranch;
  const checkOutFirst = !currentBranch ? "Check out a branch first" : undefined;
  const items: MenuItem[] = [];
  if ((ref.kind === "local" || ref.kind === "remote") && !ref.is_head) {
    items.push(
      item("merge-into-current", `Merge ${safeRefLabel(ref.name)} into ${currentBranch ? safeRefLabel(currentBranch) : "current branch"}`, historyDisabled, false, checkOutFirst),
      item("rebase-current-onto", `Rebase ${currentBranch ? safeRefLabel(currentBranch) : "current branch"} onto ${safeRefLabel(ref.name)}`, historyDisabled, false, checkOutFirst),
    );
  }
  items.push(item("checkout", "Checkout", mutationsDisabled || ref.is_head));
  if (ref.target) items.push(item("create-branch", "Create branch here…", mutationsDisabled));
  if (ref.kind === "local") {
    items.push(item("rename", "Rename…", mutationsDisabled));
    items.push(item(ref.is_head ? "pull" : "push", ref.is_head ? "Pull" : "Push", mutationsDisabled));
    items.push(item("delete-local", "Delete local branch…", mutationsDisabled || ref.is_head, true));
    if (state.hasRemoteCounterpart) {
      items.push(item("delete-both", "Delete local and remote…", mutationsDisabled || ref.is_head, true));
    }
    if (state.hasRemoteCounterpart) {
      items.push(item("reset-remote", "Reset local to remote…", mutationsDisabled, true));
    }
  } else if (ref.kind === "remote") {
    items.push(item("delete-remote", "Delete remote branch…", mutationsDisabled, true));
    if (state.hasLocalCounterpart) {
      items.push(item("delete-both", "Delete local and remote…", mutationsDisabled, true));
      items.push(item("reset-remote", "Reset local to remote…", mutationsDisabled, true));
    }
  }
  items.push(item("copy", "Copy branch name", false));
  return items;
}

export function commitMenuItems(state: CommitMenuState | boolean): MenuItem[] {
  const { running, operationInProgress = false, currentBranch = null, isMergeCommit = false } = typeof state === "boolean"
    ? { running: state, operationInProgress: false, currentBranch: null, isMergeCommit: false }
    : state;
  const disabled = running || operationInProgress;
  const historyCommitDisabled = disabled || isMergeCommit;
  const branch = currentBranch ? safeRefLabel(currentBranch) : "HEAD";
  return [
    item("checkout-commit", "Checkout this commit…", disabled),
    item("create-branch", "Create branch here…", disabled),
    item("cherry-pick", "Cherry-pick commit", historyCommitDisabled),
    item("cherry-pick-no-commit", "Cherry-pick changes only (no commit)", historyCommitDisabled),
    item("revert-commit", "Revert commit", historyCommitDisabled),
    item("revert-no-commit", "Revert changes only (no commit)", historyCommitDisabled),
    item("reset-soft", `Reset ${branch} to this commit · Soft`, disabled),
    item("reset-mixed", `Reset ${branch} to this commit · Mixed`, disabled),
    item("reset-hard", `Reset ${branch} to this commit · Hard…`, disabled, true),
    item("copy-commit", "Copy commit SHA", false),
  ];
}

export function stashMenuItems(running: boolean, operationInProgress: boolean): MenuItem[] {
  const disabled = running || operationInProgress;
  return [
    item("stash-apply", "Apply stash", disabled),
    item("stash-pop-at", "Pop stash", disabled),
    item("stash-drop", "Drop stash…", disabled, true),
  ];
}

export function worktreeMenuItems(
  file: FileChange,
  staged: boolean,
  mutationsDisabled: boolean,
  discardCount?: number,
): MenuItem[] {
  const items = [
    item(staged ? "unstage-file" : "stage-file", staged ? "Unstage" : "Stage", mutationsDisabled),
  ];
  if (!staged) {
    const eligibleCount = discardCount ?? (file.kind === "conflicted" ? 0 : 1);
    items.push(item(
      "discard-file",
      eligibleCount > 1 ? `Discard ${eligibleCount} changes…` : "Discard changes…",
      mutationsDisabled || eligibleCount === 0,
      true,
      eligibleCount === 0 && file.kind === "conflicted" ? "Resolve or abort the merge first" : undefined,
    ));
  }
  items.push(item("copy-path", "Copy path", false), item("open-file-in-vscode", "Open in VSCode", false));
  return items;
}

export const MAX_ROW_LABELS = 2;

function labelRank(ref: RefInfo | undefined): number {
  if (!ref) return 4;
  if (ref.is_head || ref.kind === "head") return 0;
  if (ref.kind === "local") return 1;
  return ref.kind === "remote" ? 2 : 3;
}

/** Splits ordered labels into those shown on the row and those behind the +N chip. */
export function splitRowLabels(labels: CommitRefLabel[]): { shown: CommitRefLabel[]; hidden: CommitRefLabel[] } {
  return { shown: labels.slice(0, MAX_ROW_LABELS), hidden: labels.slice(MAX_ROW_LABELS) };
}

export function labelIcons(label: CommitRefLabel): string[] {
  if (label.kinds.includes("local")) {
    return [label.currentBranch ? "✓" : refIcon("local"), ...(label.remoteCount ? [refIcon("remote")] : [])];
  }
  if (label.kinds.includes("remote")) return [refIcon("remote")];
  return label.kinds.map(kind => refIcon(kind));
}

/** Returns the choices shown before opening actions for a grouped branch label. */
export function refGroupMenuItems(refs: RefInfo[]): MenuItem[] {
  return refs.map((ref, index) => {
    if (ref.kind === "remote") {
      const { remote, branch } = remoteBranchParts(ref.name);
      return {
        id: `ref:${index}`,
        label: `${safeRefLabel(remote)}: ${safeRefLabel(branch)} ›`,
        icon: refIcon("remote"),
        title: safeRefLabel(ref.full_name),
      };
    }
    return {
      id: `ref:${index}`,
      label: `Local: ${safeRefLabel(ref.name)} ›`,
      icon: ref.kind === "local" && ref.is_head ? "✓" : refIcon(ref.kind),
      title: safeRefLabel(ref.full_name),
    };
  });
}

function remoteBranchParts(name: string): { remote: string; branch: string } {
  const separator = name.indexOf("/");
  return separator < 0
    ? { remote: name, branch: name }
    : { remote: name.slice(0, separator), branch: name.slice(separator + 1) };
}

/** One popup entry per hidden label; `id` is the index into `labels`. */
export function hiddenLabelItems(labels: CommitRefLabel[]): MenuItem[] {
  return labels.map((label, index) => ({
    id: String(index),
    label: label.name,
    icon: `${labelIcons(label).join(" ")}${label.remoteCount > 1 ? ` ×${label.remoteCount}` : ""}`,
    title: label.fullNames.join(", "),
  }));
}

/**
 * Combines branches with the same short name and target, ordered HEAD/current
 * branch, other local branches, remote-only branches, then tags. `HEAD` gets
 * its own label only when detached; otherwise the current branch is marked.
 */
export function mergeCommitRefLabels(
  labels: string[],
  refs: RefInfo[],
): CommitRefLabel[] {
  const refOrder = new Map(refs.map((ref, index) => [ref.name, index]));
  const resolved = [...new Set(labels)].map(name => ({
    name,
    ref: refs.find(reference => reference.name === name),
  })).sort((a, b) =>
    labelRank(a.ref) - labelRank(b.ref)
    || (refOrder.get(a.name) ?? Number.MAX_SAFE_INTEGER) - (refOrder.get(b.name) ?? Number.MAX_SAFE_INTEGER),
  );
  const consumed = new Set<string>();
  const merged: CommitRefLabel[] = [];

  for (const label of resolved) {
    if (consumed.has(label.name)) continue;
    const ref = label.ref;
    if (ref?.kind === "head" && resolved.some(other => other.ref?.kind === "local" && other.ref.is_head)) continue;
    consumed.add(label.name);
    const shortName = ref?.kind === "remote"
      ? remoteBranchParts(ref.name).branch
      : ref?.kind === "local"
        ? ref.name
        : label.name.replace(/^refs\/(heads|remotes|tags)\//, "");
    const refsForLabel = ref?.kind === "local" || ref?.kind === "remote"
      ? resolved
        .filter(candidate => {
          if (!candidate.ref || (candidate.ref.kind !== "local" && candidate.ref.kind !== "remote")) return false;
          const candidateName = candidate.ref.kind === "remote"
            ? remoteBranchParts(candidate.ref.name).branch
            : candidate.ref.name;
          return candidate.ref.target === ref.target && candidateName === shortName;
        })
        .map(candidate => {
          consumed.add(candidate.name);
          return candidate.ref!;
        })
        .sort((a, b) => labelRank(a) - labelRank(b))
      : ref ? [ref] : [];
    merged.push({
      name: safeRefLabel(shortName),
      fullNames: refsForLabel.map(value => safeRefLabel(value.full_name)),
      kinds: refsForLabel.map(value => value.kind),
      refs: refsForLabel,
      remoteCount: refsForLabel.filter(value => value.kind === "remote").length,
      currentBranch: refsForLabel.some(value => value.kind === "local" && value.is_head),
    });
  }
  return merged;
}

export function refIcon(kind: RefInfo["kind"]): string {
  if (kind === "remote") return "☁";
  if (kind === "tag") return "◆";
  return kind === "head" ? "●" : "⑂";
}
