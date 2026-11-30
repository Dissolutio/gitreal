import { describe, expect, it } from "vitest";
import { beginBackgroundFetch, finishFetch, type AutoFetchUiState } from "./autoFetchStatus";

const initial: AutoFetchUiState = { fetchingRepoIds: [], warnings: {} };

describe("background fetch indicators", () => {
  it("shows a warning after a background failure and clears it after a successful fetch", () => {
    const started = beginBackgroundFetch(initial, "repo-1");
    const failed = finishFetch(started, {
      job_id: "job-1",
      repo_id: "repo-1",
      kind: "fetch",
      label: "Fetch all remotes",
      background: true,
      ok: false,
      message: "Authentication failed",
      stderr_tail: "",
    });
    expect(failed.fetchingRepoIds).toEqual([]);
    expect(failed.warnings).toEqual({ "repo-1": "Authentication failed" });

    const succeeded = finishFetch(failed, {
      job_id: "job-2",
      repo_id: "repo-1",
      kind: "fetch",
      label: "Fetch all remotes",
      background: false,
      ok: true,
      message: "Fetched all remotes",
      stderr_tail: "",
    });
    expect(succeeded.warnings).toEqual({});
  });
});
