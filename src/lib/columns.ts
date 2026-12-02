export type ColumnWidths = { sidebar: number; details: number };
export type ColumnName = keyof ColumnWidths;

export const MIN_SIDEBAR_WIDTH = 160;
export const MAX_SIDEBAR_WIDTH = 480;
export const MIN_DETAILS_WIDTH = 250;
export const MIN_GRAPH_WIDTH = 340;

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(value, max));
}

export function responsiveColumnDefaults(windowWidth: number, diffOpen = false): ColumnWidths {
  if (windowWidth <= 800) {
    return { sidebar: 168, details: diffOpen ? 320 : 270 };
  }
  if (windowWidth <= 1100) {
    return { sidebar: 194, details: diffOpen ? 340 : 250 };
  }
  if (diffOpen) {
    return { sidebar: 224, details: 420 };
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
  diffOpen = false,
): ColumnWidths {
  const defaults = responsiveColumnDefaults(windowWidth, diffOpen);
  return column === "sidebar"
    ? { ...widths, sidebar: clampSidebarWidth(defaults.sidebar, windowWidth, widths.details) }
    : { ...widths, details: clampDetailsWidth(defaults.details, windowWidth, widths.sidebar) };
}

export function keyboardColumnStep(shiftKey: boolean): number {
  return shiftKey ? 64 : 16;
}

export function toggleWidenedDetails(
  currentWidth: number,
  previousWidth: number | null,
  windowWidth: number,
  sidebarWidth: number,
): { width: number; previousWidth: number | null; widened: boolean } {
  if (previousWidth !== null) {
    return {
      width: clampDetailsWidth(previousWidth, windowWidth, sidebarWidth),
      previousWidth: null,
      widened: false,
    };
  }
  return {
    width: clampDetailsWidth(Math.round(windowWidth * 0.6), windowWidth, sidebarWidth),
    previousWidth: currentWidth,
    widened: true,
  };
}
