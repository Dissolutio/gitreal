import { describe, expect, it } from "vitest";
import {
  createPendingSelection,
  finishPendingSelection,
  resolvePendingSelection,
} from "./pendingSelection";

const pendingSelection = () => ({
  ...createPendingSelection({
    repoId: "repo-1",
    path: "/repo",
    jobKind: "rebase",
    selectionEpoch: 4,
    beforeHead: "old-head",
    beforeGeneration: 8,
    intent: { kind: "head" },
  }),
  jobId: "job-1",
});

describe("pending selection", () => {
  it("resolves the new HEAD after the completed job's refresh", () => {
    const pending = finishPendingSelection(pendingSelection(), {
      repo_id: "repo-1",
      kind: "rebase",
      job_id: "job-1",
      ok: true,
    }, false);
    expect(pending).not.toBeNull();
    expect(resolvePendingSelection(pending!, {
      repoId: "repo-1",
      path: "/repo",
      selectionEpoch: 4,
      generation: 9,
      head: "new-head",
    })).toEqual({ pending: null, selection: { kind: "commit", oid: "new-head" } });
  });

  it("drops the pending selection if the user selects something else", () => {
    expect(resolvePendingSelection(pendingSelection(), {
      repoId: "repo-1",
      path: "/repo",
      selectionEpoch: 5,
      generation: 9,
      head: "new-head",
    })).toEqual({ pending: null, selection: null });
  });

  it("drops the pending selection after switching tabs", () => {
    expect(resolvePendingSelection(pendingSelection(), {
      repoId: "repo-1",
      path: "/other-repo",
      selectionEpoch: 5,
      generation: 9,
      head: "new-head",
    })).toEqual({ pending: null, selection: null });
  });
});
