<script lang="ts">
  import type { KnownRepo } from "./lib/api";
  import type { RepoTab } from "./lib/tabs";

  interface Props {
    tabs: RepoTab[];
    activePath: string | null;
    pullsActive: boolean;
    onPulls: () => void;
    backgroundFetchingRepoIds: string[];
    knownRepos: KnownRepo[];
    onFocus: (path: string) => void;
    onClose: (path: string) => void;
    onOpenKnown: (path: string) => void;
    onOpenFolder: () => void;
    onOpenGithub: (mode: "clone" | "create") => void;
    onCycle: (direction: 1 | -1) => void;
  }

  let {
    tabs,
    activePath,
    pullsActive,
    onPulls,
    backgroundFetchingRepoIds,
    knownRepos,
    onFocus,
    onClose,
    onOpenKnown,
    onOpenFolder,
    onOpenGithub,
    onCycle,
  }: Props = $props();
  let pickerOpen = $state(false);
  let filter = $state("");
  let pickerFilter = $state<HTMLInputElement>();
  const filteredRepos = $derived(knownRepos.filter(repo =>
    `${repo.name} ${repo.path}`.toLowerCase().includes(filter.toLowerCase()),
  ));

  function keydown(event: KeyboardEvent) {
    if (pickerOpen && event.key === "Escape") {
      event.preventDefault();
      pickerOpen = false;
      return;
    }
    if (pickerOpen && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      const buttons = [...document.querySelectorAll<HTMLButtonElement>(".repo-picker-item, .repo-picker-action")];
      if (buttons.length) {
        event.preventDefault();
        const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
        const next = event.key === "ArrowDown"
          ? (index + 1) % buttons.length
          : (index <= 0 ? buttons.length - 1 : index - 1);
        buttons[next].focus();
      }
      return;
    }
    if (!event.ctrlKey || event.altKey || event.isComposing) return;
    if (event.key === "Tab") {
      event.preventDefault();
      onCycle(event.shiftKey ? -1 : 1);
    } else if (event.key.toLowerCase() === "w" && activePath) {
      event.preventDefault();
      onClose(activePath);
    } else if (event.key.toLowerCase() === "t") {
      event.preventDefault();
      pickerOpen = true;
    }
  }

  $effect(() => {
    if (pickerOpen) requestAnimationFrame(() => pickerFilter?.focus());
  });

  function openFolder() {
    pickerOpen = false;
    filter = "";
    onOpenFolder();
  }

  function openKnown(path: string) {
    pickerOpen = false;
    filter = "";
    onOpenKnown(path);
  }
</script>

<svelte:window onkeydown={keydown} />

<div class="tabs-bar">
  <div class="repo-tabs" role="tablist" aria-label="Open repositories">
    <div class:active={pullsActive} class="repo-tab-shell pulls-tab">
      <button class="repo-tab" role="tab" aria-selected={pullsActive} onclick={onPulls}>
        <span class="tab-repo-icon" aria-hidden="true">⇄</span><span class="tab-name">Pull requests</span>
      </button>
    </div>
    {#each tabs as tab (tab.path)}
      <div class:active={activePath === tab.path} class:unavailable={!!tab.error} class="repo-tab-shell">
        <button
          class="repo-tab"
          role="tab"
          aria-selected={activePath === tab.path}
          title={tab.path}
          onclick={() => onFocus(tab.path)}
          onauxclick={(event) => {
            if (event.button === 1) {
              event.preventDefault();
              onClose(tab.path);
            }
          }}
        >
          <span class="tab-repo-icon" aria-hidden="true">⑂</span>
          <span class="tab-name">{tab.name}</span>
          {#if tab.repository && backgroundFetchingRepoIds.includes(tab.repository.repo_id)}
            <span class="tab-fetch-spinner" aria-label="Fetching" title="Fetching latest changes"></span>
          {/if}
        </button>
        {#if tab.error}
          <span class="tab-error" title={tab.error.message}>Unavailable</span>
          <button class="tab-remove" aria-label={`Remove ${tab.name}`} onclick={() => onClose(tab.path)}>Remove</button>
        {:else}
          <button class="tab-close" aria-label={`Close ${tab.name}`} title="Close tab" onclick={() => onClose(tab.path)}>×</button>
        {/if}
      </div>
    {/each}
  </div>
  <button class="tab-add" aria-label="Open repository tab" title="Open repository (Ctrl+T)" onclick={() => { pickerOpen = true; }}>
    <span aria-hidden="true">+</span>
  </button>
  {#if pickerOpen}
    <div class="repo-picker-backdrop" role="presentation" onclick={(event) => {
      if (event.target === event.currentTarget) pickerOpen = false;
    }}>
      <dialog open class="repo-picker" aria-labelledby="repo-picker-title">
        <div class="repo-picker-heading">
          <div><span class="eyebrow">WORKSPACE</span><h2 id="repo-picker-title">Open a repository</h2></div>
          <button aria-label="Close picker" onclick={() => { pickerOpen = false; }}>×</button>
        </div>
        <label class="repo-picker-filter"><span aria-hidden="true">⌕</span>
          <input bind:this={pickerFilter} aria-label="Filter known repositories" placeholder="Filter repositories…" bind:value={filter} />
        </label>
        <div class="repo-picker-list">
          {#each filteredRepos as repo (repo.path)}
            <button class="repo-picker-item" title={repo.path} onclick={() => openKnown(repo.path)}>
              <span class="tab-repo-icon" aria-hidden="true">⑂</span>
              <span><strong>{repo.name}</strong><small>{repo.path}</small></span>
              {#if tabs.some(tab => tab.path === repo.path)}<span class="already-open">OPEN</span>{/if}
            </button>
          {:else}
            <p class="repo-picker-empty">{knownRepos.length ? "No matching repositories" : "No known repositories yet"}</p>
          {/each}
        </div>
        <div class="repo-picker-actions">
          <button class="repo-picker-folder repo-picker-action" onclick={openFolder}><span aria-hidden="true">▱</span> Open folder…</button>
          <button class="repo-picker-folder repo-picker-action" onclick={() => { pickerOpen = false; filter = ""; onOpenGithub("clone"); }}>↓ &nbsp; Clone repository…</button>
          <button class="repo-picker-folder repo-picker-action" onclick={() => { pickerOpen = false; filter = ""; onOpenGithub("create"); }}>＋ &nbsp; New GitHub repository…</button>
        </div>
      </dialog>
    </div>
  {/if}
</div>
