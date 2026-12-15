import type { GithubRepo, GithubRepoList, KnownRepo } from "./api";

export const GITHUB_SETUP_HINT = "Install `gh` (see README) and run `gh auth login`.";
export const GITHUB_REPO_CACHE_TTL = 10 * 60 * 1000;
let cachedGithubRepos: GithubRepoList | null = null;

export function fuzzyFilterGithubRepos(
  repos: GithubRepo[],
  query: string,
  showArchived: boolean,
): GithubRepo[] {
  const terms = query.toLowerCase().trim().split(/\s+/).filter(Boolean);
  return repos
    .filter(repo => showArchived || !repo.isArchived)
    .map((repo, order) => {
      const ownerName = repo.nameWithOwner.toLowerCase();
      const description = (repo.description ?? "").toLowerCase();
      const text = `${ownerName} ${description}`;
      const score = terms.reduce((total, term) => {
        const ownerAt = ownerName.indexOf(term);
        const descriptionAt = description.indexOf(term);
        if (ownerAt === 0) return total + 30;
        if (ownerAt > 0) return total + 20;
        if (descriptionAt >= 0) return total + 5;
        let cursor = 0;
        for (const char of term) {
          cursor = text.indexOf(char, cursor);
          if (cursor < 0) return Number.NEGATIVE_INFINITY;
          cursor += 1;
        }
        return total + 1;
      }, 0);
      return { repo, order, score };
    })
    .filter(entry => entry.score !== Number.NEGATIVE_INFINITY)
    .sort((left, right) => right.score - left.score || left.order - right.order)
    .map(entry => entry.repo);
}

export function knownRepoForGithubRepo(
  repo: GithubRepo,
  knownRepos: KnownRepo[],
  remoteUrls: Record<string, string[]>,
): KnownRepo | undefined {
  const wanted = new Set([repo.url, repo.sshUrl].map(normalizeRemote));
  return knownRepos.find(known =>
    (remoteUrls[known.path] ?? []).some(url => wanted.has(normalizeRemote(url))),
  );
}

function normalizeRemote(url: string) {
  return url.trim().replace(/\.git$/i, "").toLowerCase();
}

export function getCachedGithubRepos(
  cache: GithubRepoList | null,
  now: number,
  fetchRepos: () => Promise<GithubRepoList>,
  forceRefresh = false,
) {
  if (!forceRefresh && cache && now - cache.cached_at * 1000 < GITHUB_REPO_CACHE_TTL) {
    return Promise.resolve(cache);
  }
  return fetchRepos();
}

export async function loadCachedGithubRepos(
  now: number,
  fetchRepos: () => Promise<GithubRepoList>,
  forceRefresh = false,
) {
  cachedGithubRepos = await getCachedGithubRepos(cachedGithubRepos, now, fetchRepos, forceRefresh);
  return cachedGithubRepos;
}

export function validateGithubForm(owner: string, name: string, description: string) {
  const validOwner =
    owner.length > 0 && owner.length <= 39 && !owner.startsWith("-") && /^[A-Za-z0-9-]+$/.test(owner);
  const validName =
    name.length > 0 && name.length <= 100 && !name.startsWith("-")
      && name !== "." && name !== ".." && /^[A-Za-z0-9._-]+$/.test(name);
  return validOwner
    && validName
    && Array.from(description).length <= 350
    && !/[\u0000-\u001f\u007f]/.test(description);
}
