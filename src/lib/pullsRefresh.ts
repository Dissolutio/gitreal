export const REFRESH_MS = 60_000;
export const CI_REFRESH_MS = 20_000;

/**
 * Runs one refresh at a time and, only while active, the next one after the
 * delay the last one asked for. Inactive means no timer at all.
 */
export function createRefresher(run: (force: boolean) => Promise<number>) {
  let active = false;
  let running = false;
  let dueAt = 0;
  let again = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function schedule() {
    clearTimeout(timer);
    timer = undefined;
    if (active && !running) timer = setTimeout(() => { void refresh(); }, Math.max(0, dueAt - Date.now()));
  }

  async function refresh(force = false) {
    if (running) return;
    running = true;
    again = false;
    clearTimeout(timer);
    let delay = REFRESH_MS;
    try {
      delay = await run(force);
    } finally {
      running = false;
      dueAt = again ? 0 : Date.now() + delay;
      schedule();
    }
  }

  return {
    refresh,
    /**
     * Makes the next refresh due now, or as soon as the page is active. With
     * `changed`, a refresh that is already running is too old to count.
     */
    expire(changed = false) {
      dueAt = 0;
      again = changed && running;
      schedule();
    },
    setActive(next: boolean) {
      if (next === active) return;
      active = next;
      schedule();
    },
  };
}
