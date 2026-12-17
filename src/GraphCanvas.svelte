<script lang="ts">
  import { onMount } from "svelte";
  import type { GraphRow } from "./lib/api";
  import { ROW_HEIGHT } from "./lib/virtual";

  let {
    rows,
    start,
    scrollTop,
    height,
    selected,
    wipSelected = false,
    width = 168,
    laneWidth = 168,
    laneViewportWidth = width,
    visible = true,
  }: {
    rows: (GraphRow | undefined)[]; start: number; scrollTop: number;
    height: number; selected: string | null; wipSelected?: boolean; width?: number; laneWidth?: number;
    laneViewportWidth?: number; visible?: boolean;
  } = $props();
  let canvas: HTMLCanvasElement;
  let dpr = $state(1);
  let containerWidth = $state(0);
  const colors = ["#54d4b0", "#ac96fa", "#65b9f4", "#e7b665", "#f080a0", "#65d2de"];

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
    context.lineWidth = 2;
    const x = (lane: number) => 16 + lane * 15 * Math.min(1, (laneViewportWidth - 32) / (laneWidth - 32));
    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      if (!row) continue;
      const y = (start + i) * ROW_HEIGHT - scrollTop + ROW_HEIGHT / 2;
      if (y < -ROW_HEIGHT || y > height + ROW_HEIGHT) continue;
      for (const edge of row.parent_edges) {
        context.strokeStyle = colors[edge.to_lane % colors.length];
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
        context.lineWidth = 1.5;
        context.strokeStyle = wipSelected ? "#f5f8ff" : colors[row.lane % colors.length];
        context.stroke();
        context.setLineDash([]);
        context.lineWidth = 2;
        continue;
      }
      if (row.kind === "stash") {
        context.fillStyle = row.stash_oid === selected ? "#d6c6ff" : "#b69df0";
        context.font = "13px sans-serif";
        context.textAlign = "center";
        context.fillText("▱", x(row.lane), y + 4);
        context.textAlign = "start";
        continue;
      }
      context.beginPath();
      context.arc(x(row.lane), y, row.commit_id === selected ? 5 : 4, 0, Math.PI * 2);
      context.fillStyle = row.commit_id === selected ? "#f5f8ff" : colors[row.lane % colors.length];
      context.fill();
      context.strokeStyle = "#1a1e28";
      context.stroke();
    }
  });
</script>

<canvas bind:this={canvas} class="graph-canvas" style:width="{width}px" style:height="{height}px" aria-hidden="true"></canvas>
