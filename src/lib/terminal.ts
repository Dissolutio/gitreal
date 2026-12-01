export interface TerminalTabState {
  key: string;
  terminalId: string | null;
  repoId: string;
  repoName: string;
  title: string;
  kind: "shell" | "launch";
  running: boolean;
  exitStatus: number | null;
}

export const terminalEmojis = ["💻", "👻", "🐱", "🦊", "⚡", "🐚", "🖥️", "🚀", "🧪", "🛠️"] as const;

export function terminalSettingChoice(value: string): { kind: "custom" } | { kind: "terminal"; terminal: string | null } {
  if (value === "__custom__") return { kind: "custom" };
  return { kind: "terminal", terminal: value || null };
}

export function addTerminalTab(
  tabs: TerminalTabState[],
  tab: TerminalTabState,
): { tabs: TerminalTabState[]; activeKey: string; existing: boolean } {
  if (tab.kind === "launch") {
    const existing = tabs.find(item => item.kind === "launch" && item.repoId === tab.repoId && item.running);
    if (existing) return { tabs, activeKey: existing.key, existing: true };
  }
  return { tabs: [...tabs, tab], activeKey: tab.key, existing: false };
}

export function removeTerminalTab(tabs: TerminalTabState[], key: string): TerminalTabState[] {
  return tabs.filter(tab => tab.key !== key);
}

export function focusTerminalTab(tabs: TerminalTabState[], key: string): string | null {
  return tabs.some(tab => tab.key === key) ? key : null;
}

export function terminalToggleShortcut(event: {
  ctrlKey: boolean;
  metaKey: boolean;
  code: string;
  key: string;
  target?: { id?: string } | EventTarget | null;
}): boolean {
  if (!(event.ctrlKey || event.metaKey) || !(event.code === "Backquote" || event.key === "`" || event.key === "~")) {
    return false;
  }
  const target = event.target;
  const targetId = target && typeof target === "object" && "id" in target && typeof target.id === "string"
    ? target.id
    : "";
  return targetId !== "commit-summary" && targetId !== "commit-description";
}

export function terminalUrlAllowed(value: string): boolean {
  try {
    const url = new URL(value);
    return (url.protocol === "http:" || url.protocol === "https:")
      && !!url.hostname
      && !url.username
      && !url.password;
  } catch {
    return false;
  }
}

export function terminalButtonEmoji(terminal: string | null, configuredEmoji: string | null): string {
  if (configuredEmoji) return configuredEmoji;
  return terminal?.split("/").at(-1) === "ghostty" ? "👻" : "💻";
}
