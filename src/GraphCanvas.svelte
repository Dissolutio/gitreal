<script lang="ts">
  import { onMount } from "svelte";
  import type { GraphRow, RefInfo } from "./lib/api";
  import { GRAPH_GUTTER, laneColor, lanePitchForWidth } from "./lib/graph";
  import { ROW_HEIGHT } from "./lib/virtual";

  let {
    rows,
    start,
    scrollTop,
    height,
    selected,
    wipSelected = false,
    width = 176,
    maxLane = 0,
    refs = [],
    visible = true,
  }: {
    rows: (GraphRow | undefined)[]; start: number; scrollTop: number;
    height: number; selected: string | null; wipSelected?: boolean; width?: number;
    maxLane?: number; refs?: RefInfo[]; visible?: boolean;
  } = $props();
  let canvas: HTMLCanvasElement;
  // Built when the refs change, not on every scroll frame.
  const branchRefs = $derived(new Set(
    refs.filter(ref => ref.kind === "local" || ref.kind === "remote").map(ref => ref.name),
  ));
  let dpr = $state(1);
  let containerWidth = $state(0);

  onMount(() => {
    let query: MediaQueryList;
    let resizeFrame = 0;
    let pendingWidth = 0;
    const update = () => {
      dpr = window.devicePixelRatio || 1;
      query?.removeEventListener("change", update);
      query = window.matchMedia(`(resolution: ${dpr}dppx)`);
      query.addEventListener("change", update, { once: true });
    };
    const observer = new ResizeObserver(entries => {
      pendingWidth = entries[0]?.contentRect.width ?? 0;
      if (resizeFrame) return;
      resizeFrame = requestAnimationFrame(() => {
        resizeFrame = 0;
        containerWidth = pendingWidth;
      });
    });
    if (canvas.parentElement) observer.observe(canvas.parentElement);
    update();
    return () => {
      query?.removeEventListener("change", update);
      observer.disconnect();
      if (resizeFrame) cancelAnimationFrame(resizeFrame);
    };
  });

  $effect(() => {
    const availableWidth = containerWidth;
    if (!canvas || !visible || availableWidth <= 0) return;
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
    const context = canvas.getContext("2d");
    if (!context) return;
    context.scale(dpr, dpr);
    const x = (lane: number) => GRAPH_GUTTER + lane * lanePitchForWidth(width, maxLane);

    context.lineWidth = 1;
    context.globalAlpha = 0.4;
    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      if (!row || row.kind !== "commit" || !row.ref_labels.some(name => branchRefs.has(name))) continue;
      const y = (start + i) * ROW_HEIGHT - scrollTop + ROW_HEIGHT / 2;
      if (y < -ROW_HEIGHT || y > height + ROW_HEIGHT) continue;
      context.strokeStyle = laneColor(row.lane);
      context.beginPath();
      context.moveTo(0, y);
      context.lineTo(Math.max(0, x(row.lane) - 7), y);
      context.stroke();
    }
    context.globalAlpha = 1;

    context.lineWidth = 2.75;
    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      if (!row) continue;
      const y = (start + i) * ROW_HEIGHT - scrollTop + ROW_HEIGHT / 2;
      if (y < -ROW_HEIGHT || y > height + ROW_HEIGHT) continue;
      for (const edge of row.parent_edges) {
        context.strokeStyle = laneColor(edge.to_lane);
        context.setLineDash(edge.dashed ? [5, 4] : edge.dotted ? [3, 3] : []);
        context.beginPath();
        context.moveTo(x(edge.from_lane), y);
        context.bezierCurveTo(x(edge.from_lane), y + 18, x(edge.to_lane), y + 18, x(edge.to_lane), y + ROW_HEIGHT);
        context.stroke();
      }
    }

    context.setLineDash([]);
    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      if (!row) continue;
      const y = (start + i) * ROW_HEIGHT - scrollTop + ROW_HEIGHT / 2;
      if (y < -8 || y > height + 8) continue;
      if (row.kind === "wip") {
        context.beginPath();
        context.arc(x(row.lane), y, 4.5, 0, Math.PI * 2);
        context.fillStyle = "#1a1e28";
        context.fill();
        context.setLineDash([2.5, 2]);
        context.lineWidth = 2;
        context.strokeStyle = wipSelected ? "#f5f8ff" : laneColor(row.lane);
        context.stroke();
        context.setLineDash([]);
        continue;
      }
      if (row.kind === "stash") {
        context.fillStyle = row.stash_oid === selected ? "#f5f8ff" : laneColor(row.lane);
        context.font = "13px sans-serif";
        context.textAlign = "center";
        context.fillText("▱", x(row.lane), y + 4);
        context.textAlign = "start";
        continue;
      }
      const isMerge = row.parents.length > 1;
      context.beginPath();
      context.arc(x(row.lane), y, isMerge ? 5 : 6, 0, Math.PI * 2);
      context.fillStyle = isMerge ? "#1a1e28" : row.commit_id === selected ? "#f5f8ff" : laneColor(row.lane);
      context.fill();
      context.strokeStyle = isMerge ? laneColor(row.lane) : "#12151c";
      context.lineWidth = 2;
      context.stroke();
    }
  });
</script>

<canvas bind:this={canvas} class="graph-canvas" style:width="100%" style:height="{height}px" aria-hidden="true"></canvas>
