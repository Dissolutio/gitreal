export const LANE_COLORS = [
  "#54D6C1",
  "#C792EA",
  "#F2B84B",
  "#6CB6FF",
  "#FF8A65",
  "#B8D66D",
  "#E98DBA",
  "#88DCE7",
  "#C29A6B",
  "#9FA8FF",
] as const;

export const FULL_LANE_PITCH = 20;
export const MIN_LANE_PITCH = 15;
export const GRAPH_GUTTER = 16;

export function laneColor(lane: number): string {
  const index = ((lane % LANE_COLORS.length) + LANE_COLORS.length) % LANE_COLORS.length;
  return LANE_COLORS[index];
}

export function laneColorProperty(lane: number): string {
  const index = ((lane % LANE_COLORS.length) + LANE_COLORS.length) % LANE_COLORS.length;
  return `var(--lane-${index})`;
}

export function lanePitchForWidth(width: number, maxLane: number): number {
  if (maxLane <= 0) return FULL_LANE_PITCH;
  const availablePitch = (width - GRAPH_GUTTER * 2) / maxLane;
  return Math.max(MIN_LANE_PITCH, Math.min(FULL_LANE_PITCH, availablePitch));
}
