import { describe, expect, it } from "vitest";
import type { FileDiffLine } from "./api";
import {
  cacheContentHash,
  buildDiffSegments,
  exceedsFileByteLimit,
  languageForPath,
  mapTokensToDiffLines,
  mergeSegments,
  reconstructDiffTexts,
  shouldSkipHighlighting,
  splitHighlightedLines,
  wordChangeRanges,
  MAX_HIGHLIGHT_FILE_BYTES,
  type TokenTreeNode,
} from "./diffHighlightCore";

function line(kind: FileDiffLine["kind"], text: string): FileDiffLine {
  return { kind, text, old_no: null, new_no: null };
}

describe("diff highlighting helpers", () => {
  it("reconstructs the old and new file text in diff order", () => {
    const result = reconstructDiffTexts([
      line("context", "before"),
      line("removed", "old"),
      line("added", "new"),
      line("context", "after"),
    ]);

    expect(result.oldLines).toEqual(["before", "old", "after"]);
    expect(result.newLines).toEqual(["before", "new", "after"]);
    expect(result.mappings).toEqual([
      { oldIndex: 0, newIndex: 0 },
      { oldIndex: 1, newIndex: null },
      { oldIndex: null, newIndex: 1 },
      { oldIndex: 2, newIndex: 2 },
    ]);
  });

  it("splits multiline comments and template strings while preserving their scopes", () => {
    const result = splitHighlightedLines({
      children: [
        { scope: "comment", children: ["/* first\nsecond\nthird */"] },
        "\nconst message = ",
        { scope: "string", children: ["`hello\nworld`"] },
      ],
    });

    expect(result.map(tokens => tokens.map(token => token.text).join(""))).toEqual([
      "/* first",
      "second",
      "third */",
      "const message = `hello",
      "world`",
    ]);
    expect(result.slice(0, 3).every(tokens => tokens[0].syntaxClass === "tok-comment")).toBe(true);
    expect(result[3].at(-1)?.syntaxClass).toBe("tok-string");
    expect(result[4][0].syntaxClass).toBe("tok-string");
  });

  it("splits actual Highlight.js token trees across multiline strings and comments", async () => {
    const [core, javascript] = await Promise.all([
      import("highlight.js/lib/core"),
      import("highlight.js/lib/languages/javascript"),
    ]);
    const hljs = core.default.newInstance();
    hljs.registerLanguage("javascript", javascript.default);
    const result = hljs.highlight(
      "const message = `first\nsecond`;\n/* first\nsecond */",
      { language: "javascript", ignoreIllegals: true },
    );
    const emitter = result._emitter as typeof result._emitter & { rootNode: TokenTreeNode };
    const lines = splitHighlightedLines(emitter.rootNode);

    expect(lines[0].some(token => token.syntaxClass === "tok-string")).toBe(true);
    expect(lines[1].some(token => token.syntaxClass === "tok-string")).toBe(true);
    expect(lines[2].some(token => token.syntaxClass === "tok-comment")).toBe(true);
    expect(lines[3].some(token => token.syntaxClass === "tok-comment")).toBe(true);
  });

  it("maps removed tokens from the old text and additions/context from the new text", () => {
    const lines = [
      line("context", "context"),
      line("removed", "old"),
      line("added", "new"),
      line("context", "tail"),
    ];
    const reconstructed = reconstructDiffTexts(lines);
    const result = mapTokensToDiffLines(
      lines,
      reconstructed.mappings,
      [[{ text: "old-context" }], [{ text: "old-change" }], [{ text: "old-tail" }]],
      [[{ text: "new-context" }], [{ text: "new-change" }], [{ text: "new-tail" }]],
    );

    expect(result.map(tokens => tokens[0].text)).toEqual([
      "new-context",
      "old-change",
      "new-change",
      "new-tail",
    ]);
  });

  it("marks only renamed words, changed numbers and inserted arguments", () => {
    const lines = [
      line("removed", "const userName = account;"),
      line("added", "const displayName = account;"),
      line("removed", "const retries = 3;"),
      line("added", "const retries = 5;"),
      line("removed", "call(first, second);"),
      line("added", "call(first, extra, second);"),
    ];
    const ranges = wordChangeRanges(lines);

    expect(ranges.get(0)?.map(range => lines[0].text.slice(range.start, range.end)).join("")).toBe("userName");
    expect(ranges.get(1)?.map(range => lines[1].text.slice(range.start, range.end)).join("")).toBe("displayName");
    expect(ranges.get(2)?.map(range => lines[2].text.slice(range.start, range.end)).join("")).toBe("3");
    expect(ranges.get(3)?.map(range => lines[3].text.slice(range.start, range.end)).join("")).toBe("5");
    expect(ranges.get(5)?.map(range => lines[5].text.slice(range.start, range.end)).join("")).toContain("extra");
    expect(ranges.get(5)?.some(range => lines[5].text.slice(range.start, range.end).includes("second"))).toBe(false);
  });

  it("skips rewrites below the token similarity threshold and leaves unpaired lines alone", () => {
    const lines = [
      line("removed", "alpha+beta*gamma/delta"),
      line("added", "one-two=three/four"),
      line("removed", "unpaired"),
    ];

    expect(wordChangeRanges(lines).size).toBe(0);
  });

  it("merges syntax and word ranges without losing text", () => {
    const text = "const name = 3";
    const segments = mergeSegments(
      text,
      [{ text: "const ", syntaxClass: "tok-keyword" }, { text: "name = 3" }],
      [{ start: 6, end: 10 }],
    );

    expect(segments).toEqual([
      { text: "const ", syntaxClass: "tok-keyword" },
      { text: "name", changed: true },
      { text: " = 3" },
    ]);
    expect(segments.map(segment => segment.text).join("")).toBe(text);
  });

  it("selects only the requested languages and recognizes shell shebangs", () => {
    for (const [path, language] of [
      ["file.ts", "typescript"],
      ["file.tsx", "typescript"],
      ["file.js", "javascript"],
      ["file.jsx", "javascript"],
      ["file.mjs", "javascript"],
      ["file.cjs", "javascript"],
      ["file.rs", "rust"],
      ["file.css", "css"],
      ["file.scss", "scss"],
      ["file.html", "xml"],
      ["file.xml", "xml"],
      ["file.svg", "xml"],
      ["file.svelte", "xml"],
      ["file.json", "json"],
      ["file.md", "markdown"],
      ["file.toml", "toml"],
      ["file.ini", "ini"],
      ["file.yaml", "yaml"],
      ["file.py", "python"],
      ["Dockerfile", "dockerfile"],
      ["Makefile", "makefile"],
      ["file.sql", "sql"],
    ] as const) {
      expect(languageForPath(path)).toBe(language);
    }
    expect(languageForPath("script.sh")).toBe("bash");
    expect(languageForPath("script.bash")).toBe("bash");
    expect(languageForPath("script", "#!/usr/bin/env bash -e")).toBe("bash");
    expect(languageForPath("script", "#!/bin/sh")).toBe("bash");
    expect(languageForPath("script", "#!/bin/zsh")).toBeNull();
    expect(languageForPath("unknown.data")).toBeNull();
  });

  it("enforces file and line limits", () => {
    expect(shouldSkipHighlighting(true, [])).toBe(true);
    expect(shouldSkipHighlighting(false, Array.from({ length: 20_001 }, () => line("context", "")))).toBe(true);
    expect(shouldSkipHighlighting(false, [line("context", "x".repeat(1_001))])).toBe(false);
    expect(exceedsFileByteLimit(["x".repeat(MAX_HIGHLIGHT_FILE_BYTES + 1)], [])).toBe(true);
    expect(exceedsFileByteLimit(["x".repeat(MAX_HIGHLIGHT_FILE_BYTES)], [])).toBe(false);

    const longLines = [
      line("removed", "x".repeat(1_001)),
      line("added", "x".repeat(1_000) + "y"),
    ];
    expect(wordChangeRanges(longLines).size).toBe(0);
    const oversizedBlock = [
      ...Array.from({ length: 201 }, () => line("removed", "old name")),
      ...Array.from({ length: 201 }, () => line("added", "new name")),
    ];
    expect(wordChangeRanges(oversizedBlock).size).toBe(0);
    const maximumBlock = [
      ...Array.from({ length: 200 }, () => line("removed", "const oldName = value;")),
      ...Array.from({ length: 200 }, () => line("added", "const newName = value;")),
    ];
    expect(wordChangeRanges(maximumBlock).size).toBe(400);

    expect(shouldSkipHighlighting(false, Array.from({ length: 20_000 }, () => line("context", "")))).toBe(false);
    const perLine = [line("context", "x".repeat(1_001)), line("context", "const value = 1;")];
    expect(buildDiffSegments(
      perLine,
      [
        [{ text: perLine[0].text, syntaxClass: "tok-string" }],
        [{ text: perLine[1].text, syntaxClass: "tok-keyword" }],
      ],
      new Map(),
    )).toEqual([
      [],
      [{ text: perLine[1].text, syntaxClass: "tok-keyword" }],
    ]);
  });

  it("allows only known token scopes and preserves markup-like text as text", () => {
    expect(splitHighlightedLines({ scope: "keyword.control", children: ["if"] })[0])
      .toEqual([{ text: "if", syntaxClass: "tok-keyword" }]);
    const text = "<img src=x onerror=alert(1)>";
    const segments = splitHighlightedLines({
      scope: "custom-dangerous",
      children: [text],
    })[0];
    expect(segments).toEqual([{ text }]);
  });

  it("hashes both line kinds and text for cache identity", () => {
    expect(cacheContentHash([line("removed", "x")])).not.toBe(cacheContentHash([line("added", "x")]));
    expect(cacheContentHash([line("context", "x")])).not.toBe(cacheContentHash([line("context", "y")]));
  });
});
