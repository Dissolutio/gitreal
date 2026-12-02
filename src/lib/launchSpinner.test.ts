import { afterEach, describe, expect, it, vi } from "vitest";
import { createLaunchSpinner } from "./launchSpinner";

afterEach(() => {
  vi.useRealTimers();
});

describe("external launch spinners", () => {
  it("blur stops all pending spinners", () => {
    const spinner = createLaunchSpinner();
    spinner.start("external-terminal", "terminal-1", "Ghostty");
    spinner.start("vscode", "vscode-1", "VSCode");

    spinner.blur();

    expect(spinner.isPending("external-terminal")).toBe(false);
    expect(spinner.isPending("vscode")).toBe(false);
  });

  it("an exit event stops only the matching launch and reports failures", () => {
    const spinner = createLaunchSpinner();
    spinner.start("external-terminal", "terminal-1", "Ghostty");
    spinner.start("vscode", "vscode-1", "VSCode");

    expect(spinner.exit({ launch_id: "terminal-1", success: false, code: 3 })).toMatchObject({
      button: "external-terminal",
      errorMessage: "Ghostty exited with code 3",
    });
    expect(spinner.isPending("external-terminal")).toBe(false);
    expect(spinner.isPending("vscode")).toBe(true);
  });

  it("successful exits stop without an error message", () => {
    const spinner = createLaunchSpinner();
    spinner.start("vscode", "vscode-1", "VSCode");

    expect(spinner.exit({ launch_id: "vscode-1", success: true, code: 0 })).toMatchObject({
      button: "vscode",
      errorMessage: null,
    });
    expect(spinner.isPending("vscode")).toBe(false);
  });

  it("timeout stops the spinner", () => {
    vi.useFakeTimers();
    const spinner = createLaunchSpinner(100);
    spinner.start("launch", "launch-1", "Ghostty");

    vi.advanceTimersByTime(100);

    expect(spinner.isPending("launch")).toBe(false);
  });

  it("ignores repeat clicks while a button is pending", () => {
    const spinner = createLaunchSpinner();
    spinner.start("external-terminal", "terminal-1", "Ghostty");

    expect(spinner.start("external-terminal", "terminal-2", "Ghostty")).toBeNull();
    expect(spinner.isPending("external-terminal")).toBe(true);
  });

  it("stops immediately when invoke fails", () => {
    const spinner = createLaunchSpinner();
    spinner.begin("external-terminal");
    expect(spinner.isPending("external-terminal")).toBe(true);

    spinner.cancel("external-terminal");

    expect(spinner.isPending("external-terminal")).toBe(false);
  });

  it("applies an exit event that arrives before the launch response", () => {
    const spinner = createLaunchSpinner();
    expect(spinner.exit({ launch_id: "terminal-1", success: false, code: 1 })).toBeNull();

    expect(spinner.start("external-terminal", "terminal-1", "Ghostty")).toMatchObject({
      errorMessage: "Ghostty exited with code 1",
    });
    expect(spinner.isPending("external-terminal")).toBe(false);
  });
});
