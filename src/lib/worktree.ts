import type { FileChange, WorktreeStatus } from "./api";
import { safeRefLabel } from "./display";

export function worktreeFileCount(status: WorktreeStatus | null): number {
  if (!status) return 0;
  return new Set([
    ...status.staged.map(file => file.path),
    ...status.unstaged.map(file => file.path),
    ...status.untracked.map(file => file.path),
    ...status.conflicted.map(file => file.path),
  ]).size;
}

export function hasWorktreeChanges(status: WorktreeStatus | null): boolean {
  return worktreeFileCount(status) > 0;
}

export function discardDisabled(file: FileChange, mutationsDisabled: boolean): boolean {
  return mutationsDisabled || !matchesDiscardKind(file.kind);
}

function matchesDiscardKind(kind: FileChange["kind"]): boolean {
  return kind === "modified" || kind === "deleted" || kind === "renamed" || kind === "typechange" || kind === "untracked";
}

export function discardConfirmationText(files: FileChange[], all: boolean, truncated = false): string {
  const names = files.slice(0, 5).map(file => safeRefLabel(file.path));
  const remaining = files.length - names.length;
  const list = `${names.join(", ")}${remaining > 0 ? ` and ${remaining} more` : ""}`;
  const action = all ? "Discard all unstaged changes" : "Discard changes";
  const limit = truncated
    ? " Status is limited to 5,000 entries, so only the shown files will be discarded."
    : "";
  return `${action}${list ? ` (${list})` : ""}? Staged changes will be kept. Undo will be offered.${limit}`;
}

export function shouldConfirmDiscard(fileCount: number, all: boolean, confirmSingle: boolean): boolean {
  return all || fileCount !== 1 || confirmSingle;
}

export function sortedFiles(files: FileChange[]): FileChange[] {
  return [...files].sort((a, b) => a.path.localeCompare(b.path));
}

export function groupWorktreeFiles(status: WorktreeStatus | null) {
  return {
    unstaged: sortedFiles([
      ...(status?.unstaged ?? []),
      ...(status?.untracked ?? []),
      ...(status?.conflicted ?? []),
    ]),
    staged: sortedFiles(status?.staged ?? []),
  };
}

export function summaryTone(length: number): "normal" | "warning" | "error" {
  return length > 72 ? "error" : length > 50 ? "warning" : "normal";
}

export function canCommit(status: WorktreeStatus | null, summary: string): boolean {
  return !!status?.staged.length && !!summary.trim();
}

export function selectFile(
  files: FileChange[],
  selected: string[],
  path: string,
  shift: boolean,
  additive: boolean,
): string[] {
  if (shift && selected.length) {
    const anchor = files.findIndex(file => file.path === selected[selected.length - 1]);
    const target = files.findIndex(file => file.path === path);
    if (anchor >= 0 && target >= 0) {
      const range = files.slice(Math.min(anchor, target), Math.max(anchor, target) + 1).map(file => file.path);
      return additive ? [...new Set([...selected, ...range])] : range;
    }
  }
  if (additive) {
    return selected.includes(path) ? selected.filter(item => item !== path) : [...selected, path];
  }
  return [path];
}

export function selectedPaths(files: FileChange[], selected: string[]): string[] {
  const paths = new Set(selected);
  return files.filter(file => paths.has(file.path)).map(file => file.path);
}
