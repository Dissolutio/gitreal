export type AutoFetchReason = "tab_activated" | "window_focused";

export function createAutoFetchDebouncer(
  request: (repoId: string, reason: AutoFetchReason) => Promise<unknown>,
  isEligible: (repoId: string) => boolean,
  delay = 150,
) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let pending: { repoId: string; reason: AutoFetchReason } | undefined;

  function schedule(repoId: string, reason: AutoFetchReason) {
    pending = { repoId, reason };
    clearTimeout(timer);
    timer = setTimeout(() => {
      const requestFor = pending;
      pending = undefined;
      timer = undefined;
      if (requestFor && isEligible(requestFor.repoId)) {
        void request(requestFor.repoId, requestFor.reason).catch(() => {});
      }
    }, delay);
  }

  function cancel() {
    clearTimeout(timer);
    timer = undefined;
    pending = undefined;
  }

  return { schedule, cancel };
}
