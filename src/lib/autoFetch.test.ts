import { afterEach, describe, expect, it, vi } from "vitest";
import { createAutoFetchDebouncer } from "./autoFetch";

describe("auto-fetch requests", () => {
  afterEach(() => vi.useRealTimers());

  it("debounces tab activation and window focus into one request", () => {
    vi.useFakeTimers();
    const request = vi.fn().mockResolvedValue(null);
    const debouncer = createAutoFetchDebouncer(request, () => true);

    debouncer.schedule("repo-1", "tab_activated");
    debouncer.schedule("repo-1", "window_focused");
    vi.advanceTimersByTime(150);

    expect(request).toHaveBeenCalledOnce();
    expect(request).toHaveBeenCalledWith("repo-1", "window_focused");
  });

  it("does not request for a repository that is no longer active or visible", () => {
    vi.useFakeTimers();
    const request = vi.fn().mockResolvedValue(null);
    const debouncer = createAutoFetchDebouncer(request, () => false);

    debouncer.schedule("repo-1", "tab_activated");
    vi.advanceTimersByTime(150);

    expect(request).not.toHaveBeenCalled();
  });
});
