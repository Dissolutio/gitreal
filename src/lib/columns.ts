export type ColumnWidths = { sidebar: number; details: number };
export type ColumnName = keyof ColumnWidths;

export const MIN_SIDEBAR_WIDTH = 160;
export const MAX_SIDEBAR_WIDTH = 480;
export const MIN_DETAILS_WIDTH = 250;
export const MIN_GRAPH_WIDTH = 340;
export const MIN_GRAPH_COLUMN_WIDTH = 168;
export const MAX_GRAPH_COLUMN_WIDTH = 480;
export const DEFAULT_GRAPH_WIDTH = 176;
export const MIN_REFS_WIDTH = 110;
export const MAX_REFS_WIDTH = 420;
export const DEFAULT_REFS_WIDTH = 156;

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(value, max));
}

export function responsiveColumnDefaults(windowWidth: number): ColumnWidths {
  if (windowWidth <= 800) {
    return { sidebar: 168, details: 270 };
  }
  if (windowWidth <= 1100) {
    return { sidebar: 194, details: 250 };
  }
  if (windowWidth >= 1500) {
    return { sidebar: 244, details: 336 };
  }
  return { sidebar: 224, details: 302 };
}

export function clampSidebarWidth(width: number, windowWidth: number, detailsWidth: number): number {
  const maxAvailable = windowWidth <= 800
    ? windowWidth - MIN_GRAPH_WIDTH
    : windowWidth - detailsWidth - MIN_GRAPH_WIDTH;
  return clamp(
    width,
    MIN_SIDEBAR_WIDTH,
    Math.max(MIN_SIDEBAR_WIDTH, Math.min(MAX_SIDEBAR_WIDTH, maxAvailable)),
  );
}

export function clampDetailsWidth(width: number, windowWidth: number, sidebarWidth: number): number {
  if (windowWidth <= 800) return Math.max(MIN_DETAILS_WIDTH, width);
  const maxAvailable = windowWidth - sidebarWidth - MIN_GRAPH_WIDTH;
  return clamp(width, MIN_DETAILS_WIDTH, Math.max(MIN_DETAILS_WIDTH, maxAvailable));
}

export function clampRefsWidth(width: number): number {
  return Math.round(clamp(width, MIN_REFS_WIDTH, MAX_REFS_WIDTH));
}

export function clampGraphWidth(width: number): number {
  return Math.round(clamp(width, MIN_GRAPH_COLUMN_WIDTH, MAX_GRAPH_COLUMN_WIDTH));
}

export function refsWidthForKey(key: string, shiftKey: boolean, width: number): number | null {
  if (key === "Home") return DEFAULT_REFS_WIDTH;
  if (key === "ArrowLeft") return clampRefsWidth(width - keyboardColumnStep(shiftKey));
  if (key === "ArrowRight") return clampRefsWidth(width + keyboardColumnStep(shiftKey));
  return null;
}

export function graphWidthForKey(key: string, shiftKey: boolean, width: number): number | null {
  if (key === "Home") return DEFAULT_GRAPH_WIDTH;
  if (key === "ArrowLeft") return clampGraphWidth(width - keyboardColumnStep(shiftKey));
  if (key === "ArrowRight") return clampGraphWidth(width + keyboardColumnStep(shiftKey));
  return null;
}

export function clampColumnWidths(widths: ColumnWidths, windowWidth: number): ColumnWidths {
  const details = Math.max(MIN_DETAILS_WIDTH, widths.details);
  const sidebar = clampSidebarWidth(widths.sidebar, windowWidth, details);
  return {
    sidebar,
    details: clampDetailsWidth(details, windowWidth, sidebar),
  };
}

export function resetColumnWidth(
  column: ColumnName,
  widths: ColumnWidths,
  windowWidth: number,
): ColumnWidths {
  const defaults = responsiveColumnDefaults(windowWidth);
  return column === "sidebar"
    ? { ...widths, sidebar: clampSidebarWidth(defaults.sidebar, windowWidth, widths.details) }
    : { ...widths, details: clampDetailsWidth(defaults.details, windowWidth, widths.sidebar) };
}

export function keyboardColumnStep(shiftKey: boolean): number {
  return shiftKey ? 64 : 16;
}
