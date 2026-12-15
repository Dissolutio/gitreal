<script module lang="ts">
  import { api, nativeError, type LocalGithubRepo, type NativeError, type PullList } from "./lib/api";
  import { approvalOf, awaitsCi, type Approvals, type PullGroup } from "./lib/pulls";
  import { CI_REFRESH_MS, createRefresher, REFRESH_MS } from "./lib/pullsRefresh";

  import type { PullDialogState } from "./PullDialog.svelte";

  // Kept while the tab is closed so reopening it shows the last list at once.
  const page = $state({
    list: null as PullList | null,
    updatedAt: 0,
    refreshing: false,
    failure: null as NativeError | null,
    openReposOnly: null as boolean | null,
    search: "",
    labels: [] as string[],
    collapsed: {} as Partial<Record<PullGroup, boolean>>,
    approvals: {} as Approvals,
    // Here so that the result of an action is not lost by leaving the tab.
    dialog: null as PullDialogState | null,
  });

  const refresher = createRefresher(async force => {
    page.refreshing = true;
    try {
      const list = await api.pullRequests(force);
      const { pulls } = list;
      const now = Date.now();
      page.list = list;
      page.updatedAt = now;
      for (const id of Object.keys(page.approvals)) {
        if (!pulls.some(pull => pull.id === id)) delete page.approvals[id];
      }
      page.failure = null;
      return pulls.some(pull => awaitsCi(pull, page.approvals, now)) ? CI_REFRESH_MS : REFRESH_MS;
    } catch (failure) {
      page.failure = nativeError(failure);
      return REFRESH_MS;
    } finally {
      page.refreshing = false;
    }
  });
</script>

<script lang="ts">
  import { onMount } from "svelte";
  import ContextMenu from "./ContextMenu.svelte";
  import PullDialog from "./PullDialog.svelte";
  import type { MergeMethod, PullRequest, Repository } from "./lib/api";
  import { safeRefLabel } from "./lib/display";
  import { GITHUB_SETUP_HINT } from "./lib/github";
  import {
    authorName, checksSummary, filterPulls, groupPulls, isGithubUrl, labelChoices, labelColor,
    localRepoFor, mainAction, PULL_GROUPS, pullMenuItems, riskyFiles, updatedLabel,
  } from "./lib/pulls";
  import { formatRelativeDate } from "./lib/stashes";

  let { windowVisible, openPaths, onOpenRepo, onFetchRepo, onClone, onOperationError }: {
    windowVisible: boolean;
    openPaths: string[];
    /** Focuses or opens the repository's tab; rejects when it cannot be opened. */
    onOpenRepo: (path: string) => Promise<Repository>;
    /** Queues a fetch, also for a known repository that has no tab. */
    onFetchRepo: (path: string, remote: string) => void;
    onClone: (repo: string) => void;
    onOperationError: (repo: Repository, kind: string, label: string, failure: unknown) => void;
  } = $props();

  type Row =
    | { key: string; top: number; height: number; group: (typeof PULL_GROUPS)[number]; count: number }
    | { key: string; top: number; height: number; pull: PullRequest; main: ReturnType<typeof mainAction> };
  const GROUP_HEIGHT = 38;
  const PULL_HEIGHT = 54;
  const mainLabels = { merge: "Merge…", approve: "Approve and run…", open: "Open on GitHub" };
  const OVERSCAN = 300;

  let focused = $state(document.hasFocus());
  let documentVisible = $state(document.visibilityState === "visible");
  let locals = $state.raw<LocalGithubRepo[]>([]);
  let actionError = $state("");
  let menu = $state<{ x: number; y: number; pull: PullRequest } | null>(null);
  let labelsOpen = $state(false);
  let labelsElement: HTMLDivElement;
  let listElement: HTMLDivElement;
  let now = $state(Date.now());
  let scrollTop = $state(0);
  let listHeight = $state(600);

  const active = $derived(windowVisible && focused && documentVisible);
  const openRepos = $derived(new Set(locals.filter(local => openPaths.includes(local.path)).map(local => local.repo)));
  const pulls = $derived(page.list?.pulls ?? []);
  const shown = $derived(filterPulls(pulls, {
    search: page.search,
    labels: page.labels,
    repos: page.openReposOnly ? openRepos : null,
  }));
  const layout = $derived.by(() => {
    const groups = groupPulls(shown, page.approvals, page.updatedAt);
    const rows: Row[] = [];
    let top = 0;
    for (const group of PULL_GROUPS) {
      const items = groups[group.id];
      if (!items.length) continue;
      rows.push({ key: group.id, top, height: GROUP_HEIGHT, group, count: items.length });
      top += GROUP_HEIGHT;
      if (page.collapsed[group.id]) continue;
      for (const pull of items) {
        rows.push({ key: pull.id, top, height: PULL_HEIGHT, pull, main: mainAction(pull, group.id) });
        top += PULL_HEIGHT;
      }
    }
    return { rows, height: top };
  });
  const visibleRows = $derived(layout.rows.filter(row =>
    row.top + row.height > scrollTop - OVERSCAN && row.top < scrollTop + listHeight + OVERSCAN));
  const needsSetup = $derived(page.failure?.code === "gh_missing" || page.failure?.code === "gh_auth");
  const warning = $derived(
    needsSetup ? GITHUB_SETUP_HINT : page.failure?.message ?? page.list?.warning ?? "",
  );

  $effect(() => { refresher.setActive(active); });
  $effect(() => {
    if (!active) return;
    now = Date.now();
    const ticker = setInterval(() => { now = Date.now(); }, 5000);
    return () => clearInterval(ticker);
  });

  onMount(() => {
    refresher.expire();
    void api.knownGithubRepos().then(found => { locals = found; }).catch(() => {});
    if (page.openReposOnly === null) {
      void api.config()
        .then(config => { page.openReposOnly ??= config.pulls_open_repos_only; })
        .catch(() => { page.openReposOnly ??= false; });
    }
    const observer = new ResizeObserver(() => { listHeight = listElement.clientHeight; });
    observer.observe(listElement);
    return () => {
      observer.disconnect();
      if (!page.dialog?.busy) page.dialog = null;
      refresher.setActive(false);
    };
  });

  function setOpenReposOnly(enabled: boolean) {
    page.openReposOnly = enabled;
    void api.setPullsOpenReposOnly(enabled).catch(failure => { actionError = nativeError(failure).message; });
  }

  function toggleLabel(name: string) {
    page.labels = page.labels.includes(name)
      ? page.labels.filter(label => label !== name)
      : [...page.labels, name];
  }

  async function openUrl(url: string) {
    actionError = "";
    if (!isGithubUrl(url)) return;
    try { await api.openGithubUrl(url); }
    catch (failure) { actionError = nativeError(failure).message; }
  }

  async function openLocal(local: LocalGithubRepo) {
    actionError = "";
    try { return await onOpenRepo(local.path); }
    catch (failure) { actionError = nativeError(failure).message; }
  }

  async function checkOut(pull: PullRequest, local: LocalGithubRepo) {
    const repo = await openLocal(local);
    if (!repo) return;
    // Both go to the repository's job queue, so the checkout waits for the fetch.
    const branch = `${local.remote}/${pull.head}`;
    try {
      await api.fetch(repo.repo_id, local.remote);
      await api.checkoutRemote(repo.repo_id, branch);
    } catch (failure) {
      onOperationError(repo, "checkout-remote", `Checkout ${branch}`, failure);
    }
  }

  async function openDialog(kind: PullDialogState["kind"], pull: PullRequest) {
    actionError = "";
    page.dialog = {
      kind, pull,
      loading: kind !== "close", details: null, risks: { red: [], amber: [] }, loadError: "", stale: false,
      busy: false, error: "",
    };
    if (kind === "close") return;
    const dialog = page.dialog;
    try {
      const [config, details] = await Promise.all([
        api.config(),
        api.pullDetails(target(pull), pull.head_sha, kind === "approve"),
      ]);
      dialog.risks = riskyFiles(details.files, config.pulls_risk_red, config.pulls_risk_amber);
      dialog.details = details;
      if (kind === "approve" && !details.run_ids.length) refresher.expire(true);
    } catch (failure) {
      const { code, message } = nativeError(failure);
      dialog.loadError = code === "pull_request_changed" ? `${message}. Close this and try again.` : `The pull request could not be checked: ${message}`;
      dialog.stale = code === "pull_request_changed";
      if (dialog.stale) refresher.expire(true);
    } finally {
      dialog.loading = false;
    }
  }

  function target({ url, repo, number }: PullRequest) {
    return { url, repo, number };
  }

  async function confirmDialog(method: MergeMethod, deleteBranch: boolean) {
    const dialog = page.dialog;
    if (!dialog || dialog.busy) return;
    const { kind, pull } = dialog;
    dialog.busy = true;
    dialog.error = "";
    try {
      if (kind === "merge") {
        // The commit whose files the dialog showed; GitHub refuses if the branch moved.
        await api.mergePull(target(pull), method, pull.head_sha, deleteBranch);
        const local = localRepoFor(pull, locals, openPaths);
        if (local) onFetchRepo(local.path, local.remote);
      } else if (kind === "approve") {
        await api.approvePullRuns(target(pull), dialog.details?.run_ids ?? []);
        page.approvals[pull.id] = approvalOf(pull, Date.now());
      } else {
        await api.closePull(target(pull));
      }
      page.dialog = null;
    } catch (failure) {
      dialog.error = nativeError(failure).message;
    } finally {
      dialog.busy = false;
      // Also after a failure: it may have gone through in part.
      refresher.expire(true);
    }
  }

  function runMain(action: ReturnType<typeof mainAction>, pull: PullRequest) {
    if (action === "open") void openUrl(pull.url);
    else void openDialog(action, pull);
  }

  function selectMenuItem(id: string) {
    const pull = menu?.pull;
    menu = null;
    if (!pull) return;
    const local = localRepoFor(pull, locals, openPaths);
    if (id === "merge" || id === "approve" || id === "close") void openDialog(id, pull);
    else if (id === "open") void openUrl(pull.url);
    else if (id === "review") void openUrl(`${pull.url}/files`);
    else if (id === "gitreal" && local) void openLocal(local);
    else if (id === "gitreal") onClone(pull.repo);
    else if (id === "checkout" && local && !pull.fork) void checkOut(pull, local);
  }

  function toggleMenu(event: MouseEvent, pull: PullRequest) {
    if (menu?.pull.id === pull.id) { menu = null; return; }
    const bounds = (event.currentTarget as HTMLElement).getBoundingClientRect();
    menu = { x: bounds.right - 220, y: bounds.bottom + 3, pull };
  }
</script>

<svelte:window
  onfocus={() => { focused = true; }}
  onblur={() => { focused = false; }}
  onpointerdown={(event) => { if (labelsOpen && !labelsElement.contains(event.target as Node)) labelsOpen = false; }}
  onkeydown={(event) => { if (event.key === "Escape") labelsOpen = false; }}
/>
<svelte:document onvisibilitychange={() => { documentVisible = document.visibilityState === "visible"; }} />

<main class="pulls-page" aria-label="Pull requests" inert={!!page.dialog}>
  <div class="pulls-toolbar">
    <label class="filter pulls-search"><span aria-hidden="true">⌕</span>
      <input aria-label="Filter pull requests" placeholder="Filter by title, number, repository or branch…" bind:value={page.search} />
    </label>
    <div class="labels" bind:this={labelsElement}>
      <button class="control" aria-expanded={labelsOpen} onclick={() => { labelsOpen = !labelsOpen; }}>
        Labels{page.labels.length ? ` (${page.labels.length})` : ""} ⌄
      </button>
      {#if labelsOpen}
        <div class="label-choices" role="group" aria-label="Labels">
          {#each labelChoices(pulls, page.labels) as name (name)}
            <label><input type="checkbox" checked={page.labels.includes(name)} onchange={() => toggleLabel(name)} /> {safeRefLabel(name)}</label>
          {:else}
            <p>No labels in this list</p>
          {/each}
        </div>
      {/if}
    </div>
    <label class="open-only">
      <input type="checkbox" checked={page.openReposOnly ?? false} onchange={(event) => setOpenReposOnly(event.currentTarget.checked)} />
      Only repos open in Gitreal
    </label>
    <button class="control" aria-label="Refresh pull requests" title="Refresh" aria-busy={page.refreshing} onclick={() => { void refresher.refresh(true); }}>
      {#if page.refreshing}<span class="tab-fetch-spinner"></span>{:else}↻{/if}
    </button>
    <span class="updated">
      {#if page.updatedAt}
        {active ? updatedLabel(page.updatedAt, now) : `Updated at ${new Date(page.updatedAt).toLocaleTimeString()}`}
      {/if}
    </span>
  </div>

  {#if warning}<p class="notice" role="status">{safeRefLabel(warning)}{page.failure && page.list ? " Showing the last list." : ""}</p>{/if}
  {#if actionError}<p class="notice" role="alert">{safeRefLabel(actionError)}</p>{/if}

  <div class="pulls-list" bind:this={listElement} onscroll={(event) => { scrollTop = event.currentTarget.scrollTop; }}>
    {#if !shown.length}
      {#if page.list}
        <p class="empty">{pulls.length ? "No pull requests match the filters." : "No open pull requests."}</p>
      {:else if !page.failure}
        <p class="empty">Loading pull requests…</p>
      {/if}
    {/if}
    <div class="rows" style:height="{layout.height}px">
      {#each visibleRows as row (row.key)}
        <div class="row" style:top="{row.top}px" style:height="{row.height}px">
          {#if "group" in row}
            {@const closed = !!page.collapsed[row.group.id]}
            <button class="group" aria-expanded={!closed} onclick={() => { page.collapsed[row.group.id] = !closed; }}>
              <span class:closed class="chevron">⌄</span>{row.group.label}<span class="count">{row.count}</span>
            </button>
          {:else}
            {@const pull = row.pull}
            {@const ci = checksSummary(pull)}
            <div class="pull">
              <span class="age" title={new Date(pull.updated_at).toLocaleString()}>{formatRelativeDate(Date.parse(pull.updated_at) / 1000, now)}</span>
              <span class="ci {ci.tone}" role="img" aria-label={ci.title} title={ci.title}>{ci.icon}</span>
              <div class="about">
                <div class="line">
                  <span class="title" title={safeRefLabel(pull.title)}>{safeRefLabel(pull.title)}</span>
                  <span class="number">#{pull.number}</span>
                  <span class="changes"><span class="added">+{pull.additions}</span> / <span class="removed">−{pull.deletions}</span></span>
                  {#if pull.mergeable === "CONFLICTING"}<span class="badge">Conflicts</span>{/if}
                  {#each pull.labels as label (label.name)}
                    <span class="chip" style:border-color={labelColor(label.color)}>{safeRefLabel(label.name)}</span>
                  {/each}
                </div>
                <div class="line details-line">
                  <span>{authorName(pull.author)}</span>
                  <span>{safeRefLabel(pull.repo)}</span>
                  <span class="branch" title={safeRefLabel(pull.head)}>⑂ {safeRefLabel(pull.head)}</span>
                </div>
              </div>
              {#if pull.checks.pending}
                {@const finished = pull.checks.total - pull.checks.pending}
                <div class="progress" title={ci.title}>
                  {finished}/{pull.checks.total}
                  <span class="bar"><span style:width="{100 * finished / pull.checks.total}%"></span></span>
                </div>
              {/if}
              <div class="actions">
                <button class:main={row.main !== "open"} onclick={() => runMain(row.main, pull)}>{mainLabels[row.main]}</button>
                <button aria-label={`More actions for #${pull.number}`} aria-haspopup="menu" aria-expanded={menu?.pull.id === pull.id}
                  onpointerdown={(event) => { if (menu?.pull.id === pull.id) event.stopPropagation(); }}
                  onclick={(event) => toggleMenu(event, pull)}>⌄</button>
              </div>
            </div>
          {/if}
        </div>
      {/each}
    </div>
    {#if page.list?.not_shown}
      <p class="cut">GitHub returns at most 100 results per search, so {page.list.not_shown} older pull request{page.list.not_shown === 1 ? " is" : "s are"} not shown.</p>
    {/if}
  </div>
</main>

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} label="Pull request actions"
    items={pullMenuItems(menu.pull, localRepoFor(menu.pull, locals, openPaths))}
    onSelect={selectMenuItem} onClose={() => { menu = null; }} />
{/if}

{#if page.dialog}
  {@const { pull } = page.dialog}
  <PullDialog dialog={page.dialog} viewer={page.list?.viewer ?? null} onConfirm={(method, deleteBranch) => { void confirmDialog(method, deleteBranch); }}
    onCancel={() => { page.dialog = null; }} onOpenChecks={() => { void openUrl(`${pull.url}/checks`); }} />
{/if}

<style>
  .pulls-page { display: flex; flex-direction: column; height: 100%; min-width: 0; }
  .pulls-toolbar { display: flex; align-items: center; gap: 12px; padding: 12px 18px; border-bottom: 1px solid var(--border); background: #1b1f29; font-size: 11px; white-space: nowrap; }
  .pulls-search { flex: 1; min-width: 120px; margin: 0; }
  .control { height: 32px; min-width: 34px; padding: 0 10px; border: 1px solid #343b49; color: #aab5c7; }
  .open-only { display: flex; align-items: center; gap: 6px; color: #aab5c7; }
  .updated { min-width: 96px; color: var(--muted); font-size: 10px; text-align: right; }
  .labels { position: relative; }
  .label-choices { position: absolute; z-index: 5; top: 36px; left: 0; min-width: 190px; max-height: 320px; overflow-y: auto; padding: 6px; background: #202632; border: 1px solid #3a4351; border-radius: 6px; box-shadow: 0 10px 32px #0009; }
  .label-choices label { display: flex; align-items: center; gap: 7px; padding: 6px; }
  .label-choices p { padding: 6px; color: var(--muted); }
  .notice { padding: 8px 18px; border-bottom: 1px solid var(--border); background: #2b2720; color: #e0c48f; font-size: 11px; overflow-wrap: anywhere; }
  .pulls-list { flex: 1; min-height: 0; overflow: auto; overflow-anchor: none; }
  .empty, .cut { padding: 28px 18px; color: var(--muted); font-size: 12px; text-align: center; }
  .cut { padding: 16px 18px; font-size: 10px; }
  .rows { position: relative; }
  .row { position: absolute; left: 0; right: 0; }
  .group { display: flex; align-items: center; gap: 8px; width: 100%; height: 100%; padding: 0 18px; border-radius: 0; background: #181b23; color: #c4cbd7; font-size: 12px; font-weight: 550; text-align: left; }
  .group .count { margin-left: 2px; }
  .pull { display: flex; align-items: center; gap: 12px; height: 100%; padding: 0 18px; border-bottom: 1px solid #ffffff08; font-size: 11px; }
  .pull:hover { background: #ffffff05; }
  .age { flex: 0 0 84px; color: var(--muted); font-size: 10px; }
  .ci { flex: 0 0 14px; font-weight: 700; text-align: center; }
  .ci.passed, .added { color: var(--mint); }
  .ci.failed, .removed { color: #e6858f; }
  .ci.pending { color: #e0b96a; }
  .ci.none { color: var(--muted); }
  .about { flex: 1; min-width: 0; }
  .line { display: flex; align-items: center; gap: 8px; min-width: 0; overflow: hidden; white-space: nowrap; }
  .line > span { flex-shrink: 0; }
  .line > .title, .line > .branch { flex-shrink: 1; min-width: 60px; overflow: hidden; text-overflow: ellipsis; }
  .title { color: #e0e5ef; font-size: 12px; font-weight: 550; }
  .number, .changes, .details-line { color: var(--muted); }
  .changes, .details-line { font-size: 10px; }
  .details-line { gap: 14px; margin-top: 5px; }
  .chip, .badge { max-width: 150px; overflow: hidden; text-overflow: ellipsis; padding: 1px 6px; border: 1px solid; border-radius: 9px; font-size: 9px; }
  .badge { color: #e6a9b0; }
  .progress { flex: 0 0 64px; color: #e0b96a; font-size: 10px; }
  .bar { display: block; height: 3px; margin-top: 4px; overflow: hidden; border-radius: 2px; background: #343b49; }
  .bar > span { display: block; height: 100%; background: #e0b96a; }
  .actions { display: flex; flex: none; border: 1px solid #343b49; border-radius: 5px; }
  .actions button { height: 28px; padding: 0 10px; color: #c4cbd7; }
  .actions .main { color: #98e5cb; }
  .actions button + button { padding: 0 8px; border-left: 1px solid #343b49; border-radius: 0 4px 4px 0; }
</style>
