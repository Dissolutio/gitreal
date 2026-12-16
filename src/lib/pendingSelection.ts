export type SelectionIntent =
  | { kind: "head" }
  | { kind: "commit"; oid: string }
  | { kind: "wip" };

export type ResolvedSelection =
  | { kind: "commit"; oid: string }
  | { kind: "wip" };

export interface PendingSelection {
  repoId: string;
  path: string;
  jobKind: string;
  jobId: string | null;
  selectionEpoch: number;
  beforeHead: string | null;
  beforeGeneration: number;
  intent: SelectionIntent;
  complete: boolean;
}

export function createPendingSelection(input: Omit<PendingSelection, "jobId" | "complete">): PendingSelection {
  return { ...input, jobId: null, complete: false };
}

export function pendingSelectionStarted(
  pending: PendingSelection,
  event: { repo_id: string; kind: string; job_id: string },
): PendingSelection {
  if (pending.repoId !== event.repo_id || pending.jobKind !== event.kind) return pending;
  if (pending.jobId && pending.jobId !== event.job_id) return pending;
  return { ...pending, jobId: event.job_id };
}

export function pendingSelectionJobId(pending: PendingSelection, jobId: string): PendingSelection {
  return pending.jobId && pending.jobId !== jobId ? pending : { ...pending, jobId };
}

export function finishPendingSelection(
  pending: PendingSelection,
  event: { repo_id: string; kind: string; job_id: string; ok: boolean },
  selectConflicts: boolean,
): PendingSelection | null {
  if (
    pending.repoId !== event.repo_id ||
    pending.jobKind !== event.kind ||
    (pending.jobId !== null && pending.jobId !== event.job_id)
  ) return pending;
  if (!event.ok && !selectConflicts) return null;
  return { ...pending, jobId: event.job_id, complete: true };
}

export function resolvePendingSelection(
  pending: PendingSelection,
  refresh: { repoId: string; path: string; selectionEpoch: number; generation: number; head: string | null },
): { pending: PendingSelection | null; selection: ResolvedSelection | null } {
  if (
    pending.repoId !== refresh.repoId ||
    pending.path !== refresh.path ||
    pending.selectionEpoch !== refresh.selectionEpoch
  ) return { pending: null, selection: null };
  if (!pending.complete || refresh.generation < pending.beforeGeneration) {
    return { pending, selection: null };
  }
  if (pending.intent.kind === "wip") return { pending: null, selection: { kind: "wip" } };
  if (pending.intent.kind === "commit") {
    return { pending: null, selection: { kind: "commit", oid: pending.intent.oid } };
  }
  return {
    pending: null,
    selection: refresh.head ? { kind: "commit", oid: refresh.head } : null,
  };
}
