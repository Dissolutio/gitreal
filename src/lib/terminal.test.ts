import { describe, expect, it } from "vitest";
import {
  addTerminalTab,
  focusTerminalTab,
  removeTerminalTab,
  terminalButtonEmoji,
  terminalEmojis,
  terminalSettingChoice,
  terminalToggleShortcut,
  terminalUrlAllowed,
  type TerminalTabState,
} from "./terminal";

const launchTab: TerminalTabState = {
  key: "launch-one",
  terminalId: "terminal-1",
  repoId: "repo-1",
  repoName: "one",
  title: "🚀 one",
  kind: "launch",
  running: true,
  exitStatus: null,
};

describe("terminal panel helpers", () => {
  it("adds a launch tab, focuses an existing running launch tab, and closes tabs", () => {
    const added = addTerminalTab([], launchTab);
    expect(added).toMatchObject({ activeKey: "launch-one", existing: false });
    const focused = addTerminalTab(added.tabs, { ...launchTab, key: "launch-two" });
    expect(focused).toMatchObject({ activeKey: "launch-one", existing: true });
    expect(focused.tabs).toHaveLength(1);
    expect(focusTerminalTab(focused.tabs, "launch-one")).toBe("launch-one");
    expect(removeTerminalTab(focused.tabs, "launch-one")).toEqual([]);
  });

  it("toggles the panel for Ctrl+backtick except in commit fields", () => {
    const shortcut = { ctrlKey: true, metaKey: false, code: "Backquote", key: "`" };
    expect(terminalToggleShortcut({ ...shortcut, target: { id: "history-scroll" } })).toBe(true);
    expect(terminalToggleShortcut({ ...shortcut, target: { id: "commit-summary" } })).toBe(false);
    expect(terminalToggleShortcut({ ...shortcut, target: { id: "commit-description" } })).toBe(false);
    expect(terminalToggleShortcut({ ...shortcut, ctrlKey: false })).toBe(false);
  });

  it("filters URLs before invoking the native opener", () => {
    expect(terminalUrlAllowed("http://localhost:5173")).toBe(true);
    expect(terminalUrlAllowed("https://example.com")).toBe(true);
    for (const value of [
      "file:///etc/passwd",
      "javascript:alert(1)",
      "https://user:pass@example.com",
      "not a URL",
    ]) {
      expect(terminalUrlAllowed(value)).toBe(false);
    }
  });

  it("chooses terminal emoji defaults and built-in choices", () => {
    expect(terminalButtonEmoji("ghostty", null)).toBe("👻");
    expect(terminalButtonEmoji("/usr/bin/ghostty", null)).toBe("👻");
    expect(terminalButtonEmoji("kitty", null)).toBe("💻");
    expect(terminalButtonEmoji("ghostty", "⚡")).toBe("⚡");
    expect(terminalEmojis).toContain("🛠️");
    expect(terminalSettingChoice("__custom__")).toEqual({ kind: "custom" });
    expect(terminalSettingChoice("")).toEqual({ kind: "terminal", terminal: null });
    expect(terminalSettingChoice("ghostty")).toEqual({ kind: "terminal", terminal: "ghostty" });
  });
});
