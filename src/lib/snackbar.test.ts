import { afterEach, describe, expect, it, vi } from "vitest";
import { createSnackbarStore, type JobFinishedEvent, type JobStartedEvent, type SnackbarEntry } from "./snackbar";

function events(jobId: string): { started: JobStartedEvent; finished: JobFinishedEvent } {
  const started = { job_id: jobId, repo_id: "repo-1", kind: "fetch", label: `Fetch ${jobId}`, background: false };
  return {
    started,
    finished: { ...started, ok: true, message: `Fetched ${jobId}`, stderr_tail: "" },
  };
}

function snapshot(store: ReturnType<typeof createSnackbarStore>) {
  let value: SnackbarEntry[] = [];
  store.subscribe(entries => { value = entries; })();
  return value;
}

describe("snackbar state", () => {
  afterEach(() => vi.useRealTimers());

  it("keeps newest notifications first and caps the stack at four", () => {
    const store = createSnackbarStore();
    for (let index = 1; index <= 5; index++) {
      store.jobStarted(events(String(index)).started, "repo");
    }
    expect(snapshot(store).map(entry => entry.job_id)).toEqual(["5", "4", "3", "2"]);
  });

  it("auto-dismisses successful results after four seconds", () => {
    vi.useFakeTimers();
    const store = createSnackbarStore();
    const { started, finished } = events("success");
    store.jobStarted(started, "repo");
    store.jobFinished(finished, "repo");
    vi.advanceTimersByTime(3999);
    expect(snapshot(store)).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(snapshot(store)).toHaveLength(0);
  });

  it("keeps failed results until explicitly dismissed", () => {
    vi.useFakeTimers();
    const store = createSnackbarStore();
    const { started, finished } = events("failure");
    store.jobStarted(started, "repo");
    store.jobFinished({ ...finished, ok: false, message: "Failed", stderr_tail: "fatal: denied" }, "repo");
    vi.advanceTimersByTime(60_000);
    expect(snapshot(store)[0].message).toBe("Failed");
    expect(snapshot(store)[0].stderr_tail).toBe("fatal: denied");
    store.dismiss("failure");
    expect(snapshot(store)).toHaveLength(0);
  });

  it("dismisses completed notifications oldest-first without dismissing running jobs", () => {
    const store = createSnackbarStore();
    const first = events("first");
    const second = events("second");
    const running = events("running");
    store.jobStarted(first.started, "repo");
    store.jobFinished(first.finished, "repo");
    store.jobStarted(second.started, "repo");
    store.jobFinished(second.finished, "repo");
    store.jobStarted(running.started, "repo");

    store.dismissOldestCompleted();
    expect(snapshot(store).map(entry => entry.job_id)).toEqual(["running", "second"]);
    store.dismissOldestCompleted();
    expect(snapshot(store).map(entry => entry.job_id)).toEqual(["running"]);
    store.dismissOldestCompleted();
    expect(snapshot(store).map(entry => entry.job_id)).toEqual(["running"]);
  });

  it("updates the running toast by job id when its result arrives", () => {
    const store = createSnackbarStore();
    const { started, finished } = events("same-job");
    store.jobStarted(started, "repo");
    expect(snapshot(store)[0].ok).toBeNull();
    store.jobFinished({ ...finished, ok: false, message: "Push rejected", stderr_tail: "details" }, "repo");
    expect(snapshot(store)).toHaveLength(1);
    expect(snapshot(store)[0]).toMatchObject({
      job_id: "same-job",
      ok: false,
      message: "Push rejected",
      stderr_tail: "details",
    });
  });

  it("does not create notifications for background job events", () => {
    const store = createSnackbarStore();
    const { started, finished } = events("background");
    store.jobStarted({ ...started, background: true }, "repo");
    store.jobFinished({ ...finished, background: true }, "repo");
    expect(snapshot(store)).toEqual([]);
  });

  it("keeps discard Undo available until dismissal or the next discard for that repository", () => {
    vi.useFakeTimers();
    const store = createSnackbarStore();
    const started = { ...events("discard-1").started, kind: "discard", label: "Discard 1 file" };
    store.jobStarted(started, "repo");
    store.jobFinished({
      ...started,
      ok: true,
      message: "Discarded 1 file",
      stderr_tail: "",
      action: { kind: "undo_discard", label: "Undo", payload: { stashes: ["a".repeat(40)] } },
    }, "repo");
    vi.advanceTimersByTime(60_000);
    expect(snapshot(store)[0].action?.kind).toBe("undo_discard");

    store.jobStarted({ ...events("discard-2").started, kind: "discard" }, "repo");
    expect(snapshot(store).find(entry => entry.job_id === "discard-1")?.action).toBeNull();
    store.dismiss("discard-1");
    expect(snapshot(store).some(entry => entry.job_id === "discard-1")).toBe(false);
  });
});
