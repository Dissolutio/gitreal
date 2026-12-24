import { describe, expect, it } from "vitest";
import {
  clampColumnWidths,
  clampDetailsWidth,
  clampGraphWidth,
  clampRefsWidth,
  clampSidebarWidth,
  graphWidthForKey,
  keyboardColumnStep,
  refsWidthForKey,
  resetColumnWidth,
  responsiveColumnDefaults,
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

  it("clamps the reference column and rounds it to whole pixels", () => {
    expect(clampRefsWidth(20)).toBe(110);
    expect(clampRefsWidth(900)).toBe(420);
    expect(clampRefsWidth(200.6)).toBe(201);
  });

  it("maps keys to reference column widths", () => {
    expect(refsWidthForKey("ArrowRight", false, 156)).toBe(172);
    expect(refsWidthForKey("ArrowLeft", false, 156)).toBe(140);
    expect(refsWidthForKey("ArrowLeft", false, 112)).toBe(110);
    expect(refsWidthForKey("ArrowRight", true, 400)).toBe(420);
    expect(refsWidthForKey("Home", false, 300)).toBe(156);
    expect(refsWidthForKey("Enter", false, 300)).toBeNull();
  });

  it("clamps and maps keys to graph column widths", () => {
    expect(clampGraphWidth(20)).toBe(168);
    expect(clampGraphWidth(900)).toBe(480);
    expect(clampGraphWidth(200.6)).toBe(201);
    expect(graphWidthForKey("ArrowRight", false, 176)).toBe(192);
    expect(graphWidthForKey("ArrowLeft", true, 240)).toBe(176);
    expect(graphWidthForKey("Home", false, 300)).toBe(176);
    expect(graphWidthForKey("Enter", false, 300)).toBeNull();
  });

  it("resets to the responsive default for the current window width", () => {
    expect(responsiveColumnDefaults(1600)).toEqual({ sidebar: 244, details: 336 });
    expect(responsiveColumnDefaults(1000)).toEqual({ sidebar: 194, details: 250 });
    expect(resetColumnWidth("details", { sidebar: 300, details: 700 }, 1000))
      .toEqual({ sidebar: 300, details: 250 });
  });
});
