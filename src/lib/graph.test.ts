import { describe, expect, it } from "vitest";
import { FULL_LANE_PITCH, LANE_COLORS, laneClass, laneColor, laneColorProperty, lanePitchForWidth, MIN_LANE_PITCH } from "./graph";

function rgbDistance(first: string, second: string): number {
  const channels = (color: string) => color.match(/[0-9A-F]{2}/gi)!.map(value => Number.parseInt(value, 16));
  const [firstRed, firstGreen, firstBlue] = channels(first);
  const [secondRed, secondGreen, secondBlue] = channels(second);
  return Math.hypot(firstRed - secondRed, firstGreen - secondGreen, firstBlue - secondBlue);
}

describe("graph palette and lane geometry", () => {
  it("uses ten palette colours with distinct neighbouring lanes", () => {
    expect(LANE_COLORS).toHaveLength(10);
    for (let index = 0; index < LANE_COLORS.length; index++) {
      const next = (index + 1) % LANE_COLORS.length;
      expect(rgbDistance(LANE_COLORS[index], LANE_COLORS[next])).toBeGreaterThanOrEqual(80);
    }
  });

  it("maps lane indexes to stable repeating palette colours", () => {
    expect(laneColor(0)).toBe(LANE_COLORS[0]);
    expect(laneColor(9)).toBe(LANE_COLORS[9]);
    expect(laneColor(10)).toBe(LANE_COLORS[0]);
    expect(laneColor(-1)).toBe(LANE_COLORS[9]);
    expect(laneColorProperty(10)).toBe("var(--lane-0)");
  });

  it("gives rows a repeating lane class", () => {
    expect(laneClass(0)).toBe("lane-0");
    expect(laneClass(10)).toBe("lane-0");
    expect(laneClass(-1)).toBe("lane-9");
  });

  it("keeps full lane pitch when eight lanes fit", () => {
    expect(lanePitchForWidth(176, 7)).toBe(FULL_LANE_PITCH);
  });

  it("compresses only as needed and never below the old pitch", () => {
    expect(lanePitchForWidth(248, 12)).toBe(18);
    expect(lanePitchForWidth(168, 20)).toBe(MIN_LANE_PITCH);
    expect(lanePitchForWidth(400, 7)).toBe(FULL_LANE_PITCH);
  });
});
