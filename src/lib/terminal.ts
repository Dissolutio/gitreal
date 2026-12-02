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

export interface ClosingTerminalTab {
  id: string;
  index: number;
  tab: TerminalTabState;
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

export function beginClose(
  tabs: TerminalTabState[],
  id: string,
  activeKey: string | null = null,
  closing: ReadonlyMap<string, ClosingTerminalTab> = new Map(),
): {
  tabs: TerminalTabState[];
  closing: ReadonlyMap<string, ClosingTerminalTab>;
  activeKey: string | null;
} {
  if (closing.has(id)) return { tabs, closing, activeKey };
  const index = tabs.findIndex(tab => tab.key === id || tab.terminalId === id);
  if (index < 0) return { tabs, closing, activeKey };

  const [tab] = tabs.slice(index, index + 1);
  const remaining = [...tabs.slice(0, index), ...tabs.slice(index + 1)];
  const nextActiveKey = activeKey === tab.key
    ? remaining[Math.min(index, remaining.length - 1)]?.key ?? null
    : activeKey;
  const nextClosing = new Map(closing);
  nextClosing.set(id, { id, index, tab });
  return { tabs: remaining, closing: nextClosing, activeKey: nextActiveKey };
}

export function confirmClose(
  closing: ReadonlyMap<string, ClosingTerminalTab>,
  id: string,
): ReadonlyMap<string, ClosingTerminalTab> {
  if (!closing.has(id)) return closing;
  const nextClosing = new Map(closing);
  nextClosing.delete(id);
  return nextClosing;
}

export function revertClose(
  tabs: TerminalTabState[],
  closing: ReadonlyMap<string, ClosingTerminalTab>,
  id: string,
): {
  tabs: TerminalTabState[];
  closing: ReadonlyMap<string, ClosingTerminalTab>;
  activeKey: string | null;
} {
  const entry = closing.get(id);
  if (!entry) return { tabs, closing, activeKey: null };
  const restored = [...tabs];
  restored.splice(Math.min(entry.index, restored.length), 0, entry.tab);
  return {
    tabs: restored,
    closing: confirmClose(closing, id),
    activeKey: entry.tab.key,
  };
}

export function terminalIsClosing(closing: ReadonlyMap<string, ClosingTerminalTab>, id: string): boolean {
  return closing.has(id);
}

export function terminalOutputCanUpdateTab(
  closing: ReadonlyMap<string, ClosingTerminalTab>,
  tabKey: string,
): boolean {
  return ![...closing.values()].some(entry => entry.tab.key === tabKey);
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
