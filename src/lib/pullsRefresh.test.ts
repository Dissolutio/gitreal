import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { CI_REFRESH_MS, createRefresher, REFRESH_MS } from "./pullsRefresh";

describe("pull request refresher", () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });

  it("does nothing until it is active, then follows the requested delay", async () => {
    let delay = CI_REFRESH_MS;
    const run = vi.fn(async () => delay);
    const refresher = createRefresher(run);
    await vi.advanceTimersByTimeAsync(600_000);
    expect(run).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);

    refresher.setActive(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(run).toHaveBeenCalledTimes(1);
    delay = REFRESH_MS;
    await vi.advanceTimersByTimeAsync(CI_REFRESH_MS);
    expect(run).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(REFRESH_MS - 1);
    expect(run).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(run).toHaveBeenCalledTimes(3);
  });

  it("keeps no timer while inactive and resumes when the next refresh is due", async () => {
    const run = vi.fn(async () => REFRESH_MS);
    const refresher = createRefresher(run);
    refresher.setActive(true);
    await vi.advanceTimersByTimeAsync(0);
    refresher.setActive(false);
    expect(vi.getTimerCount()).toBe(0);
    await vi.advanceTimersByTimeAsync(10_000);
    refresher.setActive(true);
    await vi.advanceTimersByTimeAsync(REFRESH_MS - 10_001);
    expect(run).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(run).toHaveBeenCalledTimes(2);

    refresher.setActive(false);
    refresher.expire();
    refresher.setActive(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(run).toHaveBeenCalledTimes(3);
  });

  it("refreshes at once when expired while already active", async () => {
    const run = vi.fn(async () => REFRESH_MS);
    const refresher = createRefresher(run);
    refresher.setActive(true);
    await vi.advanceTimersByTimeAsync(0);
    refresher.setActive(false);
    refresher.setActive(true);
    refresher.expire();
    await vi.advanceTimersByTimeAsync(0);
    expect(run).toHaveBeenCalledTimes(2);
    expect(vi.getTimerCount()).toBe(1);
  });

  it("ignores requests while a slow refresh runs and never stacks timers", async () => {
    let finish = (_delay: number) => {};
    const run = vi.fn((_force: boolean) => new Promise<number>(resolve => { finish = resolve; }));
    const refresher = createRefresher(run);
    refresher.setActive(true);
    await vi.advanceTimersByTimeAsync(0);
    void refresher.refresh(true);
    refresher.setActive(false);
    refresher.setActive(true);
    await vi.advanceTimersByTimeAsync(600_000);
    expect(run).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);

    finish(REFRESH_MS);
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.getTimerCount()).toBe(1);
    void refresher.refresh(true);
    expect(run).toHaveBeenLastCalledWith(true);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("refreshes again when something changed during a refresh", async () => {
    let finish = (_delay: number) => {};
    const run = vi.fn(() => new Promise<number>(resolve => { finish = resolve; }));
    const refresher = createRefresher(run);
    refresher.setActive(true);
    await vi.advanceTimersByTimeAsync(0);
    refresher.expire();
    finish(REFRESH_MS);
    await vi.advanceTimersByTimeAsync(0);
    expect(run).toHaveBeenCalledTimes(1);
    void refresher.refresh();
    refresher.expire(true);
    expect(run).toHaveBeenCalledTimes(2);
    finish(REFRESH_MS);
    await vi.advanceTimersByTimeAsync(0);
    expect(run).toHaveBeenCalledTimes(3);
    finish(REFRESH_MS);
    await vi.advanceTimersByTimeAsync(0);
    expect(run).toHaveBeenCalledTimes(3);
  });

  it("stays idle when a refresh ends after the page was left", async () => {
    let finish = (_delay: number) => {};
    const refresher = createRefresher(() => new Promise<number>(resolve => { finish = resolve; }));
    refresher.setActive(true);
    await vi.advanceTimersByTimeAsync(0);
    refresher.setActive(false);
    finish(CI_REFRESH_MS);
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.getTimerCount()).toBe(0);
  });
});
