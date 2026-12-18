import type { FileDiffLine } from "./api";

export const MAX_HIGHLIGHT_LINES = 20_000;
export const MAX_HIGHLIGHT_LINE_LENGTH = 1_000;
export const MAX_HIGHLIGHT_FILE_BYTES = 2 * 1024 * 1024;
export const MAX_WORD_DIFF_BLOCK_LINES = 200;

export type TokenClass =
  | "tok-keyword"
  | "tok-string"
  | "tok-comment"
  | "tok-number"
  | "tok-title"
  | "tok-type"
  | "tok-attr"
  | "tok-built_in"
  | "tok-meta"
  | "tok-tag"
  | "tok-name"
  | "tok-variable"
  | "tok-punctuation";

export interface DiffHighlightSegment {
  text: string;
  syntaxClass?: TokenClass;
  changed?: boolean;
}

export interface DiffHighlightInput {
  path: string;
  sourceKey: string;
  tooLarge: boolean;
  lines: readonly FileDiffLine[];
}

export interface DiffHighlightOutput {
  segments: DiffHighlightSegment[][];
}

export interface DiffLineMapping {
  oldIndex: number | null;
  newIndex: number | null;
}

export interface TextRange {
  start: number;
  end: number;
}

export interface SyntaxSegment {
  text: string;
  syntaxClass?: TokenClass;
}

export interface TokenTreeNode {
  scope?: string;
  children?: (TokenTreeNode | string)[];
}

const scopeClasses: Readonly<Record<string, TokenClass>> = {
  keyword: "tok-keyword",
  string: "tok-string",
  comment: "tok-comment",
  number: "tok-number",
  title: "tok-title",
  type: "tok-type",
  attr: "tok-attr",
  built_in: "tok-built_in",
  meta: "tok-meta",
  tag: "tok-tag",
  name: "tok-name",
  variable: "tok-variable",
  punctuation: "tok-punctuation",
};

const wordPattern = /(\s+|[\p{L}\p{N}_]+|[^\s\p{L}\p{N}_]+)/gu;

export function reconstructDiffTexts(lines: readonly FileDiffLine[]): {
  oldLines: string[];
  newLines: string[];
  mappings: DiffLineMapping[];
} {
  const oldLines: string[] = [];
  const newLines: string[] = [];
  const mappings: DiffLineMapping[] = [];

  for (const line of lines) {
    if (line.kind === "context") {
      mappings.push({ oldIndex: oldLines.length, newIndex: newLines.length });
      oldLines.push(line.text);
      newLines.push(line.text);
    } else if (line.kind === "removed") {
      mappings.push({ oldIndex: oldLines.length, newIndex: null });
      oldLines.push(line.text);
    } else {
      mappings.push({ oldIndex: null, newIndex: newLines.length });
      newLines.push(line.text);
    }
  }

  return { oldLines, newLines, mappings };
}

export function splitHighlightedLines(root: TokenTreeNode): SyntaxSegment[][] {
  const lines: SyntaxSegment[][] = [[]];
  const scopes: string[] = [];

  function append(text: string) {
    let start = 0;
    for (let index = 0; index < text.length; index++) {
      if (text[index] !== "\n") continue;
      appendSegment(lines[lines.length - 1], text.slice(start, index), scopeClass(scopes));
      lines.push([]);
      start = index + 1;
    }
    appendSegment(lines[lines.length - 1], text.slice(start), scopeClass(scopes));
  }

  function visit(node: TokenTreeNode | string) {
    if (typeof node === "string") {
      append(node);
      return;
    }
    if (node.scope) scopes.push(node.scope);
    for (const child of node.children ?? []) visit(child);
    if (node.scope) scopes.pop();
  }

  visit(root);
  return lines;
}

function scopeClass(scopes: readonly string[]): TokenClass | undefined {
  for (let index = scopes.length - 1; index >= 0; index--) {
    const rootScope = scopes[index].split(".")[0];
    const tokenClass = scopeClasses[rootScope];
    if (tokenClass) return tokenClass;
  }
  return undefined;
}

function appendSegment(line: SyntaxSegment[], text: string, syntaxClass?: TokenClass) {
  if (!text) return;
  const previous = line[line.length - 1];
  if (previous && previous.syntaxClass === syntaxClass) previous.text += text;
  else line.push({ text, ...(syntaxClass ? { syntaxClass } : {}) });
}

export function mapTokensToDiffLines(
  lines: readonly FileDiffLine[],
  mappings: readonly DiffLineMapping[],
  oldTokens: readonly SyntaxSegment[][],
  newTokens: readonly SyntaxSegment[][],
): SyntaxSegment[][] {
  return lines.map((line, index) => {
    const mapping = mappings[index];
    const tokenLines = line.kind === "removed" ? oldTokens : newTokens;
    const tokenIndex = line.kind === "removed" ? mapping.oldIndex : mapping.newIndex;
    return tokenIndex === null ? [] : tokenLines[tokenIndex] ?? [];
  });
}

export function languageForPath(path: string, firstLine = ""): string | null {
  const filename = path.slice(path.lastIndexOf("/") + 1).toLowerCase();
  if (filename === "dockerfile") return "dockerfile";
  if (filename === "makefile" || filename === "gnumakefile") return "makefile";

  const extension = filename.includes(".") ? filename.slice(filename.lastIndexOf(".") + 1) : "";
  if (["ts", "tsx", "mts", "cts"].includes(extension)) return "typescript";
  if (["js", "jsx", "mjs", "cjs"].includes(extension)) return "javascript";
  if (extension === "rs") return "rust";
  if (["css", "scss"].includes(extension)) return extension;
  if (["html", "htm", "xml", "svg", "svelte"].includes(extension)) return "xml";
  if (extension === "json") return "json";
  if (["md", "markdown"].includes(extension)) return "markdown";
  if (extension === "toml") return "toml";
  if (["ini", "cfg"].includes(extension)) return "ini";
  if (["yaml", "yml"].includes(extension)) return "yaml";
  if (["sh", "bash"].includes(extension)) return "bash";
  if (extension === "py") return "python";
  if (extension === "sql") return "sql";
  if (/^#!.*(?:^|[\s/])(?:bash|sh)(?:\s|$)/.test(firstLine)) return "bash";
  return null;
}

export function shouldSkipHighlighting(
  tooLarge: boolean,
  lines: readonly FileDiffLine[],
): boolean {
  return tooLarge || lines.length > MAX_HIGHLIGHT_LINES;
}

export function exceedsFileByteLimit(oldLines: readonly string[], newLines: readonly string[]): boolean {
  const encoder = new TextEncoder();
  return encodedLength(oldLines, encoder) > MAX_HIGHLIGHT_FILE_BYTES
    || encodedLength(newLines, encoder) > MAX_HIGHLIGHT_FILE_BYTES;
}

function encodedLength(lines: readonly string[], encoder: TextEncoder): number {
  let length = Math.max(0, lines.length - 1);
  for (const line of lines) {
    length += encoder.encode(line).length;
    if (length > MAX_HIGHLIGHT_FILE_BYTES) return length;
  }
  return length;
}

export function wordChangeRanges(
  lines: readonly FileDiffLine[],
): Map<number, TextRange[]> {
  const changes = new Map<number, TextRange[]>();
  let index = 0;

  while (index < lines.length) {
    if (lines[index].kind !== "removed") {
      index++;
      continue;
    }

    const removedStart = index;
    while (index < lines.length && lines[index].kind === "removed") index++;
    const removedEnd = index;
    const addedStart = index;
    while (index < lines.length && lines[index].kind === "added") index++;
    const addedEnd = index;
    const removedCount = removedEnd - removedStart;
    const addedCount = addedEnd - addedStart;

    if (
      !addedCount ||
      removedCount > MAX_WORD_DIFF_BLOCK_LINES ||
      addedCount > MAX_WORD_DIFF_BLOCK_LINES
    ) continue;

    for (let pair = 0; pair < Math.min(removedCount, addedCount); pair++) {
      const removedIndex = removedStart + pair;
      const addedIndex = addedStart + pair;
      const oldLine = lines[removedIndex].text;
      const newLine = lines[addedIndex].text;
      if (
        oldLine.length > MAX_HIGHLIGHT_LINE_LENGTH ||
        newLine.length > MAX_HIGHLIGHT_LINE_LENGTH
      ) continue;

      const oldTokens = tokenizeWords(oldLine);
      const newTokens = tokenizeWords(newLine);
      const shared = commonTokenCount(oldTokens, newTokens);
      if (shared / Math.max(oldTokens.length, newTokens.length, 1) < 0.4) continue;

      const matched = myersMatches(oldTokens, newTokens);
      if (matched.length / Math.max(oldTokens.length, newTokens.length, 1) < 0.4) continue;

      const oldChanged = changedTokenRanges(oldTokens, matched, 0);
      const newChanged = changedTokenRanges(newTokens, matched, 1);
      if (oldChanged.length) changes.set(removedIndex, oldChanged);
      if (newChanged.length) changes.set(addedIndex, newChanged);
    }
  }

  return changes;
}

interface WordToken {
  text: string;
  start: number;
  end: number;
}

function tokenizeWords(text: string): WordToken[] {
  const tokens: WordToken[] = [];
  for (const match of text.matchAll(wordPattern)) {
    const token = match[0];
    const start = match.index ?? 0;
    tokens.push({ text: token, start, end: start + token.length });
  }
  return tokens;
}

function commonTokenCount(left: readonly WordToken[], right: readonly WordToken[]): number {
  const counts = new Map<string, number>();
  for (const token of left) counts.set(token.text, (counts.get(token.text) ?? 0) + 1);
  let shared = 0;
  for (const token of right) {
    const count = counts.get(token.text) ?? 0;
    if (!count) continue;
    shared++;
    if (count === 1) counts.delete(token.text);
    else counts.set(token.text, count - 1);
  }
  return shared;
}

function myersMatches(left: readonly WordToken[], right: readonly WordToken[]): [number, number][] {
  const maxDistance = left.length + right.length;
  const frontier = new Map<number, number>([[1, 0]]);
  const trace: Map<number, number>[] = [];
  let distance = 0;

  outer: for (; distance <= maxDistance; distance++) {
    for (let diagonal = -distance; diagonal <= distance; diagonal += 2) {
      const down = frontier.get(diagonal + 1) ?? -1;
      const rightward = frontier.get(diagonal - 1) ?? -1;
      let x = diagonal === -distance || (diagonal !== distance && rightward < down)
        ? Math.max(0, down)
        : rightward + 1;
      let y = x - diagonal;
      while (
        x < left.length &&
        y < right.length &&
        y >= 0 &&
        left[x].text === right[y].text
      ) {
        x++;
        y++;
      }
      frontier.set(diagonal, x);
      if (x >= left.length && y >= right.length) {
        trace.push(new Map(frontier));
        break outer;
      }
    }
    trace.push(new Map(frontier));
  }

  let x = left.length;
  let y = right.length;
  const matches: [number, number][] = [];
  for (let d = trace.length - 1; d > 0; d--) {
    const previous = trace[d - 1];
    const diagonal = x - y;
    const down = previous.get(diagonal + 1) ?? -1;
    const rightward = previous.get(diagonal - 1) ?? -1;
    const previousDiagonal = diagonal === -d || (diagonal !== d && rightward < down)
      ? diagonal + 1
      : diagonal - 1;
    const previousX = previous.get(previousDiagonal) ?? 0;
    const previousY = previousX - previousDiagonal;
    while (x > previousX && y > previousY) {
      matches.push([x - 1, y - 1]);
      x--;
      y--;
    }
    if (x === previousX) y--;
    else x--;
  }
  while (x > 0 && y > 0 && left[x - 1].text === right[y - 1].text) {
    matches.push([x - 1, y - 1]);
    x--;
    y--;
  }
  return matches.reverse();
}

function changedTokenRanges(
  tokens: readonly WordToken[],
  matches: readonly [number, number][],
  side: 0 | 1,
): TextRange[] {
  const matched = new Set(matches.map(pair => pair[side]));
  const ranges: TextRange[] = [];
  for (let index = 0; index < tokens.length; index++) {
    if (matched.has(index)) continue;
    const token = tokens[index];
    const previous = ranges[ranges.length - 1];
    if (previous && previous.end === token.start) previous.end = token.end;
    else ranges.push({ start: token.start, end: token.end });
  }
  return ranges;
}

export function mergeSegments(
  text: string,
  syntax: readonly SyntaxSegment[],
  changedRanges: readonly TextRange[],
): DiffHighlightSegment[] {
  if (!text || (!syntax.length && !changedRanges.length)) return [];
  const boundaries = new Set<number>([0, text.length]);
  let offset = 0;
  for (const token of syntax) {
    offset += token.text.length;
    boundaries.add(offset);
  }
  for (const range of changedRanges) {
    boundaries.add(Math.max(0, Math.min(text.length, range.start)));
    boundaries.add(Math.max(0, Math.min(text.length, range.end)));
  }
  const points = [...boundaries].sort((a, b) => a - b);
  const result: DiffHighlightSegment[] = [];
  let syntaxIndex = 0;
  let syntaxStart = 0;

  for (let point = 0; point < points.length - 1; point++) {
    const start = points[point];
    const end = points[point + 1];
    if (start === end) continue;
    while (
      syntaxIndex < syntax.length - 1 &&
      start >= syntaxStart + syntax[syntaxIndex].text.length
    ) {
      syntaxStart += syntax[syntaxIndex].text.length;
      syntaxIndex++;
    }
    const syntaxClass = syntax[syntaxIndex]?.syntaxClass;
    const changed = changedRanges.some(range => start >= range.start && end <= range.end);
    const previous = result[result.length - 1];
    if (
      previous &&
      previous.syntaxClass === syntaxClass &&
      previous.changed === (changed || undefined)
    ) {
      previous.text += text.slice(start, end);
    } else {
      result.push({
        text: text.slice(start, end),
        ...(syntaxClass ? { syntaxClass } : {}),
        ...(changed ? { changed: true } : {}),
      });
    }
  }
  return result;
}

export function buildDiffSegments(
  lines: readonly FileDiffLine[],
  syntaxByDiffLine: readonly SyntaxSegment[][],
  changedRanges: ReadonlyMap<number, readonly TextRange[]>,
): DiffHighlightSegment[][] {
  return lines.map((line, index) => {
    const syntax = line.text.length > MAX_HIGHLIGHT_LINE_LENGTH
      ? []
      : syntaxByDiffLine[index] ?? [];
    return mergeSegments(line.text, syntax, changedRanges.get(index) ?? []);
  });
}

export function cacheContentHash(lines: readonly FileDiffLine[]): string {
  let first = 0x811c9dc5;
  let second = 0x9e3779b9;
  for (const line of lines) {
    const value = `${line.kind}\0${line.text}\0`;
    for (let index = 0; index < value.length; index++) {
      const code = value.charCodeAt(index);
      first = Math.imul(first ^ code, 0x01000193);
      second = Math.imul(second ^ code, 0x85ebca6b);
    }
  }
  return `${lines.length}:${first >>> 0}:${second >>> 0}`;
}
