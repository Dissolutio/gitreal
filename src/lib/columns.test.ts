import { describe, expect, it } from "vitest";
import {
  clampColumnWidths,
  clampDetailsWidth,
  clampSidebarWidth,
  keyboardColumnStep,
  resetColumnWidth,
  responsiveColumnDefaults,
  toggleWidenedDetails,
} from "./columns";

describe("resizable columns", () => {
  it("clamps each column to its own and graph-space limits", () => {
    expect(clampSidebarWidth(600, 1280, 302)).toBe(480);
    expect(clampSidebarWidth(600, 1000, 302)).toBe(358);
    expect(clampSidebarWidth(50, 1280, 302)).toBe(160);
    expect(clampDetailsWidth(600, 1280, 224)).toBe(600);
    expect(clampDetailsWidth(900, 1280, 224)).toBe(716);
    expect(clampDetailsWidth(100, 1280, 224)).toBe(250);
  });

  it("shrinks the sidebar before the details panel when the window narrows", () => {
    expect(clampColumnWidths({ sidebar: 400, details: 400 }, 1000))
      .toEqual({ sidebar: 260, details: 400 });
    expect(clampColumnWidths({ sidebar: 400, details: 500 }, 850))
      .toEqual({ sidebar: 160, details: 350 });
    expect(clampColumnWidths({ sidebar: 400, details: 400 }, 800))
      .toEqual({ sidebar: 400, details: 400 });
  });

  it("uses the keyboard step sizes", () => {
    expect(keyboardColumnStep(false)).toBe(16);
    expect(keyboardColumnStep(true)).toBe(64);
  });

  it("resets to the responsive default for the current window width", () => {
    expect(responsiveColumnDefaults(1600)).toEqual({ sidebar: 244, details: 336 });
    expect(responsiveColumnDefaults(1000)).toEqual({ sidebar: 194, details: 250 });
    expect(responsiveColumnDefaults(1600, true)).toEqual({ sidebar: 224, details: 420 });
    expect(resetColumnWidth("details", { sidebar: 300, details: 700 }, 1000))
      .toEqual({ sidebar: 300, details: 250 });
  });

  it("widens to about sixty percent and restores the prior width", () => {
    const widened = toggleWidenedDetails(302, null, 1280, 224);
    expect(widened).toEqual({ width: 716, previousWidth: 302, widened: true });
    expect(toggleWidenedDetails(widened.width, widened.previousWidth, 1280, 224))
      .toEqual({ width: 302, previousWidth: null, widened: false });
  });
});
