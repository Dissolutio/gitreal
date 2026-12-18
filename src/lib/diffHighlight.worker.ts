import type { HLJSApi, LanguageFn } from "highlight.js";
import {
  cacheContentHash,
  buildDiffSegments,
  exceedsFileByteLimit,
  languageForPath,
  mapTokensToDiffLines,
  reconstructDiffTexts,
  shouldSkipHighlighting,
  splitHighlightedLines,
  wordChangeRanges,
  type DiffHighlightInput,
  type DiffHighlightOutput,
  type SyntaxSegment,
  type TokenTreeNode,
} from "./diffHighlightCore";

type WorkerRequest =
  | { type: "highlight"; requestId: number; input: DiffHighlightInput }
  | { type: "cancel"; requestId: number };
type WorkerResponse =
  | { type: "result"; requestId: number; output: DiffHighlightOutput }
  | { type: "error"; requestId: number; message: string };
type LanguageLoader = () => Promise<LanguageFn>;

const languageLoaders: Readonly<Record<string, LanguageLoader>> = {
  javascript: async () => (await import("highlight.js/lib/languages/javascript")).default,
  typescript: async () => (await import("highlight.js/lib/languages/typescript")).default,
  rust: async () => (await import("highlight.js/lib/languages/rust")).default,
  css: async () => (await import("highlight.js/lib/languages/css")).default,
  scss: async () => (await import("highlight.js/lib/languages/scss")).default,
  xml: async () => (await import("highlight.js/lib/languages/xml")).default,
  json: async () => (await import("highlight.js/lib/languages/json")).default,
  markdown: async () => (await import("highlight.js/lib/languages/markdown")).default,
  toml: async () => (await import("highlight.js/lib/languages/ini")).default,
  ini: async () => (await import("highlight.js/lib/languages/ini")).default,
  yaml: async () => (await import("highlight.js/lib/languages/yaml")).default,
  bash: async () => (await import("highlight.js/lib/languages/bash")).default,
  python: async () => (await import("highlight.js/lib/languages/python")).default,
  dockerfile: async () => (await import("highlight.js/lib/languages/dockerfile")).default,
  makefile: async () => (await import("highlight.js/lib/languages/makefile")).default,
  sql: async () => (await import("highlight.js/lib/languages/sql")).default,
};

const cancelled = new Set<number>();
const cached = new Map<string, DiffHighlightOutput>();
let highlighterPromise: Promise<HLJSApi> | null = null;
const loadedLanguages = new Set<string>();

async function getHighlighter(): Promise<HLJSApi> {
  if (!highlighterPromise) {
    highlighterPromise = import("highlight.js/lib/core").then(module => module.default);
  }
  return highlighterPromise;
}

async function registerLanguage(hljs: HLJSApi, language: string) {
  if (loadedLanguages.has(language)) return;
  const loadLanguage = languageLoaders[language];
  if (!loadLanguage) throw new Error(`Unsupported highlighting language: ${language}`);
  const definition = await loadLanguage();
  hljs.registerLanguage(language, definition);
  loadedLanguages.add(language);
}

async function highlightText(
  hljs: HLJSApi,
  language: string,
  text: string,
): Promise<SyntaxSegment[][]> {
  await registerLanguage(hljs, language);
  const result = hljs.highlight(text, { language, ignoreIllegals: true });
  const emitter = result._emitter as typeof result._emitter & { rootNode: TokenTreeNode };
  return splitHighlightedLines(emitter.rootNode);
}

function cacheKey(input: DiffHighlightInput): string {
  return `${input.path}\0${input.sourceKey}\0${cacheContentHash(input.lines)}`;
}

function remember(key: string, output: DiffHighlightOutput) {
  cached.delete(key);
  cached.set(key, output);
  if (cached.size > 20) cached.delete(cached.keys().next().value!);
}

async function processHighlight(
  requestId: number,
  input: DiffHighlightInput,
): Promise<DiffHighlightOutput | null> {
  const key = cacheKey(input);
  const hit = cached.get(key);
  if (hit) {
    cached.delete(key);
    cached.set(key, hit);
    return hit;
  }

  const { oldLines, newLines, mappings } = reconstructDiffTexts(input.lines);
  if (
    shouldSkipHighlighting(input.tooLarge, input.lines) ||
    exceedsFileByteLimit(oldLines, newLines)
  ) {
    const output = { segments: input.lines.map(() => []) };
    remember(key, output);
    return output;
  }

  let oldTokens: SyntaxSegment[][] = [];
  let newTokens: SyntaxSegment[][] = [];
  const language = languageForPath(input.path, oldLines[0] ?? newLines[0] ?? "");
  if (language) {
    const hljs = await getHighlighter();
    const sourceText = `${oldLines.join("\n")}\n${newLines.join("\n")}`;
    if (language === "xml" && /<\s*script\b/i.test(sourceText)) {
      await registerLanguage(hljs, "javascript");
    }
    if (language === "xml" && /<\s*style\b/i.test(sourceText)) {
      await registerLanguage(hljs, "css");
    }
    oldTokens = await highlightText(hljs, language, oldLines.join("\n"));
    await new Promise<void>(resolve => setTimeout(resolve, 0));
    if (cancelled.has(requestId)) return null;
    newTokens = await highlightText(hljs, language, newLines.join("\n"));
  }

  const syntaxByDiffLine = mapTokensToDiffLines(
    input.lines,
    mappings,
    oldTokens,
    newTokens,
  );
  const wordRanges = wordChangeRanges(input.lines);
  const output: DiffHighlightOutput = {
    segments: buildDiffSegments(input.lines, syntaxByDiffLine, wordRanges),
  };
  if (cancelled.has(requestId)) return null;
  remember(key, output);
  return output;
}

self.addEventListener("message", (event: MessageEvent<WorkerRequest>) => {
  const request = event.data;
  if (request.type === "cancel") {
    cancelled.add(request.requestId);
    return;
  }

  cancelled.delete(request.requestId);
  void processHighlight(request.requestId, request.input).then(output => {
    if (!output || cancelled.has(request.requestId)) return;
    const response: WorkerResponse = { type: "result", requestId: request.requestId, output };
    self.postMessage(response);
  }).catch((failure: unknown) => {
    if (cancelled.has(request.requestId)) return;
    const response: WorkerResponse = {
      type: "error",
      requestId: request.requestId,
      message: failure instanceof Error ? failure.message : String(failure),
    };
    self.postMessage(response);
  }).finally(() => cancelled.delete(request.requestId));
});
