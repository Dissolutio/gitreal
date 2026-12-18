import type {
  DiffHighlightInput,
  DiffHighlightOutput,
} from "./diffHighlightCore";

type WorkerResponse =
  | { type: "result"; requestId: number; output: DiffHighlightOutput }
  | { type: "error"; requestId: number; message: string };

interface PendingRequest {
  resolve: (output: DiffHighlightOutput) => void;
  reject: (error: Error) => void;
}

let worker: Worker | null = null;
let requestSequence = 0;
let idleTimer: ReturnType<typeof setTimeout> | null = null;
const pending = new Map<number, PendingRequest>();

function clearIdleTimer() {
  if (idleTimer === null) return;
  clearTimeout(idleTimer);
  idleTimer = null;
}

function stopWorker(error?: Error) {
  clearIdleTimer();
  worker?.terminate();
  worker = null;
  for (const [requestId, request] of pending) {
    if (error) request.reject(error);
    else request.resolve({ segments: [] });
    pending.delete(requestId);
  }
}

function getWorker(): Worker {
  if (worker) return worker;
  const instance = new Worker(new URL("./diffHighlight.worker.ts", import.meta.url), {
    type: "module",
  });
  instance.addEventListener("message", (event: MessageEvent<WorkerResponse>) => {
    const request = pending.get(event.data.requestId);
    if (!request) return;
    pending.delete(event.data.requestId);
    if (event.data.type === "error") request.reject(new Error(event.data.message));
    else request.resolve(event.data.output);
  });
  instance.addEventListener("error", event => {
    event.preventDefault();
    stopWorker(new Error(event.message || "The diff highlighter worker failed"));
  });
  instance.addEventListener("messageerror", () => {
    stopWorker(new Error("The diff highlighter worker returned an invalid response"));
  });
  worker = instance;
  return instance;
}

export function requestDiffHighlight(input: DiffHighlightInput): {
  requestId: number;
  result: Promise<DiffHighlightOutput>;
} {
  clearIdleTimer();
  const requestId = ++requestSequence;
  const promise = new Promise<DiffHighlightOutput>((resolve, reject) => {
    pending.set(requestId, { resolve, reject });
  });
  getWorker().postMessage({ type: "highlight", requestId, input });
  return { requestId, result: promise };
}

export function cancelDiffHighlight(requestId: number) {
  const request = pending.get(requestId);
  if (!request) return;
  pending.delete(requestId);
  worker?.postMessage({ type: "cancel", requestId });
  request.resolve({ segments: [] });
}

export function disableDiffHighlightWorker() {
  stopWorker();
}

export function retainDiffHighlightWorker() {
  clearIdleTimer();
}

export function releaseDiffHighlightWorker() {
  clearIdleTimer();
  idleTimer = setTimeout(() => stopWorker(), 60_000);
}
