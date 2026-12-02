import { describe, expect, it } from "vitest";
import {
  addTerminalTab,
  beginClose,
  confirmClose,
  focusTerminalTab,
  removeTerminalTab,
  revertClose,
  terminalButtonEmoji,
  terminalEmojis,
  terminalOutputCanUpdateTab,
  terminalIsClosing,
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

  it("optimistically removes the closing tab and selects its neighbor", () => {
    const tabs = [
      { ...launchTab, key: "left", terminalId: "terminal-left" },
      { ...launchTab, key: "closing", terminalId: "terminal-closing" },
      { ...launchTab, key: "right", terminalId: "terminal-right" },
    ];
    const result = beginClose(tabs, "terminal-closing", "closing");
    expect(result.tabs.map(tab => tab.key)).toEqual(["left", "right"]);
    expect(result.activeKey).toBe("right");
    expect(result.closing.get("terminal-closing")).toMatchObject({
      index: 1,
      tab: { key: "closing" },
    });
  });

  it("restores a failed close at its original index and activates it", () => {
    const tabs = [
      { ...launchTab, key: "left", terminalId: "terminal-left" },
      { ...launchTab, key: "closing", terminalId: "terminal-closing" },
      { ...launchTab, key: "right", terminalId: "terminal-right" },
    ];
    const pending = beginClose(tabs, "terminal-closing", "closing");
    const restored = revertClose(pending.tabs, pending.closing, "terminal-closing");
    expect(restored.tabs.map(tab => tab.key)).toEqual(["left", "closing", "right"]);
    expect(restored.activeKey).toBe("closing");
    expect(restored.closing.has("terminal-closing")).toBe(false);
  });

  it("restores at the end when the original index no longer exists", () => {
    const pending = beginClose([
      { ...launchTab, key: "left", terminalId: "terminal-left" },
      launchTab,
    ], "terminal-1", "launch-one");
    const restored = revertClose([], pending.closing, "terminal-1");
    expect(restored.tabs).toEqual([launchTab]);
    expect(restored.activeKey).toBe("launch-one");
  });

  it("confirms a close by clearing its entry and ignores duplicate closes", () => {
    const pending = beginClose([launchTab], "terminal-1", "launch-one");
    const duplicate = beginClose(
      pending.tabs,
      "terminal-1",
      pending.activeKey,
      pending.closing,
    );
    expect(duplicate.tabs).toBe(pending.tabs);
    expect(duplicate.closing).toBe(pending.closing);
    expect(terminalIsClosing(duplicate.closing, "terminal-1")).toBe(true);
    expect(confirmClose(duplicate.closing, "terminal-1").has("terminal-1")).toBe(false);
  });

  it("safely ignores tab state updates for output arriving while a tab is closing", () => {
    const pending = beginClose([launchTab], "terminal-1", "launch-one");
    expect(() => terminalOutputCanUpdateTab(pending.closing, "launch-one")).not.toThrow();
    expect(terminalOutputCanUpdateTab(pending.closing, "launch-one")).toBe(false);
    expect(terminalOutputCanUpdateTab(pending.closing, "other-tab")).toBe(true);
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
