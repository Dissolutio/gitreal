export type LaunchButton = "external-terminal" | "vscode" | "launch";

export interface ExternalLaunchExited {
  launch_id: string;
  success: boolean;
  code: number | null;
}

interface PendingLaunch {
  button: LaunchButton;
  appName: string;
  repo?: LaunchRepo;
  timer: ReturnType<typeof setTimeout>;
}

export interface LaunchCompletion {
  button: LaunchButton;
  launchId: string;
  appName: string;
  repoId?: string;
  repoName?: string;
  errorMessage: string | null;
}

export interface LaunchRepo {
  id: string;
  name: string;
}

export function createLaunchSpinner(timeoutMs = 15_000) {
  const pending = new Map<string, PendingLaunch>();
  const buttonLaunches = new Map<LaunchButton, string>();
  const startingButtons = new Set<LaunchButton>();
  const earlyExits = new Map<string, { event: ExternalLaunchExited; timer: ReturnType<typeof setTimeout> }>();
  const listeners = new Set<(buttons: ReadonlySet<LaunchButton>) => void>();

  function publish() {
    const buttons = new Set([...startingButtons, ...buttonLaunches.keys()]);
    for (const listener of listeners) listener(buttons);
  }

  function finish(launchId: string): PendingLaunch | undefined {
    const launch = pending.get(launchId);
    if (!launch) return undefined;
    clearTimeout(launch.timer);
    pending.delete(launchId);
    if (buttonLaunches.get(launch.button) === launchId) buttonLaunches.delete(launch.button);
    publish();
    return launch;
  }

  function timeout(launchId: string) {
    return finish(launchId) !== undefined;
  }

  function exitMessage(appName: string, event: ExternalLaunchExited) {
    if (event.success) return null;
    return `${appName} exited${event.code === null ? "" : ` with code ${event.code}`}`;
  }

  return {
    subscribe(listener: (buttons: ReadonlySet<LaunchButton>) => void) {
      listeners.add(listener);
      listener(new Set(buttonLaunches.keys()));
      return () => listeners.delete(listener);
    },
    isPending(button: LaunchButton) {
      return startingButtons.has(button) || buttonLaunches.has(button);
    },
    begin(button: LaunchButton) {
      if (startingButtons.has(button) || buttonLaunches.has(button)) return false;
      startingButtons.add(button);
      publish();
      return true;
    },
    start(
      button: LaunchButton,
      launchId: string,
      appName: string,
      repo?: LaunchRepo,
    ): LaunchCompletion | null {
      if (buttonLaunches.has(button)) return null;

      const earlyExit = earlyExits.get(launchId);
      startingButtons.delete(button);
      if (earlyExit) {
        clearTimeout(earlyExit.timer);
        earlyExits.delete(launchId);
        publish();
        return {
          button,
          launchId,
          appName,
          repoId: repo?.id,
          repoName: repo?.name,
          errorMessage: exitMessage(appName, earlyExit.event),
        };
      }

      const timer = setTimeout(() => { timeout(launchId); }, timeoutMs);
      pending.set(launchId, { button, appName, repo, timer });
      buttonLaunches.set(button, launchId);
      publish();
      return {
        button,
        launchId,
        appName,
        repoId: repo?.id,
        repoName: repo?.name,
        errorMessage: null,
      };
    },
    finish,
    cancel(button: LaunchButton) {
      const launchId = buttonLaunches.get(button);
      if (launchId) return finish(launchId) !== undefined;
      const cancelled = startingButtons.delete(button);
      if (cancelled) publish();
      return cancelled;
    },
    timeout,
    blur() {
      for (const launchId of pending.keys()) clearTimeout(pending.get(launchId)?.timer);
      if (!pending.size && !startingButtons.size) return;
      pending.clear();
      buttonLaunches.clear();
      startingButtons.clear();
      for (const exit of earlyExits.values()) clearTimeout(exit.timer);
      earlyExits.clear();
      publish();
    },
    exit(event: ExternalLaunchExited): LaunchCompletion | null {
      const launch = finish(event.launch_id);
      if (!launch) {
        const previous = earlyExits.get(event.launch_id);
        if (previous) clearTimeout(previous.timer);
        const timer = setTimeout(() => { earlyExits.delete(event.launch_id); }, timeoutMs);
        earlyExits.set(event.launch_id, { event, timer });
        return null;
      }
      return {
        button: launch.button,
        launchId: event.launch_id,
        appName: launch.appName,
        repoId: launch.repo?.id,
        repoName: launch.repo?.name,
        errorMessage: exitMessage(launch.appName, event),
      };
    },
  };
}
