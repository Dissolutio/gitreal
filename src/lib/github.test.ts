import { describe, expect, it, vi } from "vitest";
import type { GithubRepo, KnownRepo } from "./api";
import {
  fuzzyFilterGithubRepos,
  getCachedGithubRepos,
  knownRepoForGithubRepo,
  validateGithubForm,
} from "./github";

const repos: GithubRepo[] = [
  {
    nameWithOwner: "other/toolkit",
    description: "Developer tools",
    isPrivate: false,
    isFork: false,
    isArchived: false,
    updatedAt: "2025-01-03",
    url: "https://github.com/other/toolkit",
    sshUrl: "git@github.com:other/toolkit.git",
  },
  {
    nameWithOwner: "alice/tools",
    description: "Archived utilities",
    isPrivate: true,
    isFork: false,
    isArchived: true,
    updatedAt: "2025-01-02",
    url: "https://github.com/alice/tools",
    sshUrl: "git@github.com:alice/tools.git",
  },
  {
    nameWithOwner: "alice/tool",
    description: "Git helper",
    isPrivate: true,
    isFork: false,
    isArchived: false,
    updatedAt: "2025-01-01",
    url: "https://github.com/alice/tool",
    sshUrl: "git@github.com:alice/tool.git",
  },
];

describe("GitHub repository helpers", () => {
  it("filters archived repos and ranks owner/name matches before descriptions", () => {
    expect(fuzzyFilterGithubRepos(repos, "alice tool", false).map(repo => repo.nameWithOwner))
      .toEqual(["alice/tool"]);
    expect(fuzzyFilterGithubRepos(repos, "utilities", true).map(repo => repo.nameWithOwner))
      .toEqual(["alice/tools"]);
  });

  it("chooses Open for a known repo with the same normalized remote", () => {
    const known: KnownRepo = { path: "/code/tool", name: "tool", last_opened: 1 };
    expect(knownRepoForGithubRepo(repos[2], [known], {
      "/code/tool": ["git@github.com:alice/tool.git"],
    })).toEqual(known);
    expect(knownRepoForGithubRepo(repos[2], [known], { "/code/tool": [] })).toBeUndefined();
  });

  it("validates owner, name, and description bounds", () => {
    expect(validateGithubForm("alice", "my_repo-2", "Short description")).toBe(true);
    expect(validateGithubForm("-alice", "repo", "")).toBe(false);
    expect(validateGithubForm("alice", "bad/repo", "")).toBe(false);
    expect(validateGithubForm("alice", "repo", "bad\ntext")).toBe(false);
    expect(validateGithubForm("alice", "repo", "x".repeat(351))).toBe(false);
    expect(validateGithubForm("alice", "repo", "😀".repeat(350))).toBe(true);
    expect(validateGithubForm("alice", "repo", "😀".repeat(351))).toBe(false);
  });

  it("uses the ten-minute cache unless explicitly refreshed", async () => {
    const cached = { repos, cached_at: 100 };
    const fetchRepos = vi.fn(async () => ({ repos: [], cached_at: 700 }));
    await expect(getCachedGithubRepos(cached, 100_001, fetchRepos)).resolves.toBe(cached);
    await expect(getCachedGithubRepos(cached, 700_001, fetchRepos)).resolves.toEqual({
      repos: [],
      cached_at: 700,
    });
    await getCachedGithubRepos(cached, 100_001, fetchRepos, true);
    expect(fetchRepos).toHaveBeenCalledTimes(2);
  });
});
