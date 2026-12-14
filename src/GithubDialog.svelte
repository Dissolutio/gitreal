<script lang="ts">
  import { onMount } from "svelte";
  import { api, type GithubChoices, type GithubRepo, type GithubRepoList, type GithubStatus, type KnownRepo, type Repository } from "./lib/api";
  import { fuzzyFilterGithubRepos, GITHUB_SETUP_HINT, loadCachedGithubRepos, knownRepoForGithubRepo, validateGithubForm } from "./lib/github";
  import { nativeError } from "./lib/api";
  import { safeRefLabel } from "./lib/display";
  import VirtualList from "./VirtualList.svelte";

  type Mode = "clone" | "create" | "publish";
  let {
    mode,
    cloneRepo = null,
    knownRepos,
    repository,
    projectsDir,
    onOpen,
    onClose,
    onCommitPanel,
    onProjectsDirChange,
  }: {
    mode: Mode;
    /** `owner/name` to prefill the clone URL with. */
    cloneRepo?: string | null;
    knownRepos: KnownRepo[];
    repository: Repository | null;
    projectsDir: string;
    onOpen: (path: string) => void;
    onClose: () => void;
    onCommitPanel: () => void;
    onProjectsDirChange: (path: string) => void;
  } = $props();

  let status = $state<GithubStatus | null>(null);
  let repoList = $state<GithubRepoList | null>(null);
  let choices = $state<GithubChoices | null>(null);
  let remoteUrls = $state<Record<string, string[]>>({});
  let protocol = $state("https");
  let search = $state("");
  let selectedRepo = $state<GithubRepo | null>(null);
  let cloneUrl = $state("");
  let projectFolder = $state("");
  let owner = $state("");
  let name = $state("");
  let description = $state("");
  let privateRepo = $state(true);
  let addReadme = $state(true);
  let gitignore = $state("");
  let license = $state("");
  let showArchived = $state(false);
  let busy = $state(false);
  let loading = $state(false);
  let error = $state("");
  let errorCode = $state("");
  let createdClone = $state<{ url: string; name: string } | null>(null);
  let listElement = $state<HTMLDivElement>();

  let filteredRepos = $derived(fuzzyFilterGithubRepos(repoList?.repos ?? [], search, showArchived));
  let canSubmit = $derived(
    !busy
      && (mode === "clone"
        ? cloneUrl.trim().length > 0
        : !!choices?.owners.includes(owner) && validateGithubForm(owner, name, description)),
  );

  onMount(() => {
    projectFolder = projectsDir;
    name = mode === "publish" && repository ? repository.name : "";
    const httpsUrl = cloneRepo ? `https://github.com/${cloneRepo}.git` : "";
    cloneUrl = httpsUrl;
    void loadDialogData().then(() => {
      if (httpsUrl && protocol === "ssh" && cloneUrl === httpsUrl) cloneUrl = `git@github.com:${cloneRepo}.git`;
    });
  });

  function dialogKeydown(event: KeyboardEvent) {
    if (event.key === "Escape" && !busy) {
      event.preventDefault();
      onClose();
    }
  }

  async function loadDialogData(refresh = false) {
    loading = true;
    error = "";
    errorCode = "";
    try {
      status = await api.githubStatus();
      if (mode === "clone") {
        remoteUrls = await api.knownRepoRemoteUrls();
        if (status.logged_in) {
          [protocol, repoList] = await Promise.all([
            api.githubGitProtocol(),
            loadCachedGithubRepos(Date.now(), () => api.githubRepositories(), refresh),
          ]);
        }
      } else if (status.logged_in) {
        [choices, protocol] = await Promise.all([
          api.githubChoices(),
          api.githubGitProtocol(),
        ]);
        owner = choices.owners.includes(status.login ?? "") ? status.login ?? "" : choices.owners[0] ?? "";
      }
    } catch (failure) {
      error = nativeError(failure).message;
    } finally {
      loading = false;
    }
  }

  function chooseRepo(repo: GithubRepo) {
    selectedRepo = repo;
    cloneUrl = protocol === "ssh" ? repo.sshUrl : repo.url;
  }

  function nameFromUrl(value: string) {
    const tail = value.split(/[/:]/).filter(Boolean).at(-1)?.replace(/\.git$/i, "") ?? "";
    return /^[A-Za-z0-9._-]{1,100}$/.test(tail) && tail !== "." && tail !== ".." ? tail : "repository";
  }

  async function prepareProjectsFolder() {
    await api.setProjectsDir(projectFolder);
    onProjectsDirChange(projectFolder);
    try {
      await api.ensureProjectsDir(false);
      return true;
    } catch (failure) {
      if (nativeError(failure).code !== "confirmation_required") throw failure;
      if (!window.confirm(`Create the projects folder?\n\n${projectFolder}`)) return false;
      await api.ensureProjectsDir(true);
      return true;
    }
  }

  async function clone(url: string, dirName: string) {
    busy = true;
    error = "";
    errorCode = "";
    try {
      if (!await prepareProjectsFolder()) return;
      const destination = await api.githubCloneDestination(dirName, url);
      if (destination.same_repo) {
        onOpen(destination.path);
        onClose();
        return;
      }
      const destinationName = destination.path.split(/[\\/]/).at(-1) ?? dirName;
      if (destinationName !== dirName
        && !window.confirm(`That folder already exists. Clone into ${destinationName} instead?`)) return;
      const path = await api.cloneGithubRepository(url, destinationName);
      onOpen(path);
      onClose();
    } catch (failure) {
      const native = nativeError(failure);
      error = native.message;
      errorCode = native.code;
    } finally {
      busy = false;
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!canSubmit) return;
    if (mode === "clone") {
      await clone(cloneUrl.trim(), selectedRepo?.nameWithOwner.split("/").at(-1) ?? nameFromUrl(cloneUrl));
      return;
    }
    if (mode === "publish" && repository) {
      busy = true;
      error = "";
      try {
        await api.publishToGithub(repository.repo_id, owner, name, description, privateRepo);
        onClose();
      } catch (failure) {
        error = nativeError(failure).message;
      } finally {
        busy = false;
      }
      return;
    }
    busy = true;
    error = "";
    createdClone = null;
    let cloneDirectoryName = name;
    try {
      if (!await prepareProjectsFolder()) return;
      const url = protocol === "ssh"
        ? `git@github.com:${owner}/${name}.git`
        : `https://github.com/${owner}/${name}.git`;
      const destination = await api.githubCloneDestination(name, url);
      if (destination.same_repo) {
        onOpen(destination.path);
        onClose();
        return;
      }
      cloneDirectoryName = destination.path.split(/[\\/]/).at(-1) ?? name;
      if (cloneDirectoryName !== name
        && !window.confirm(`That folder already exists. Clone into ${cloneDirectoryName} instead?`)) return;
      const path = await api.createAndCloneGithubRepository(
        owner,
        name,
        description,
        privateRepo,
        addReadme,
        gitignore || null,
        license || null,
        cloneDirectoryName,
      );
      onOpen(path);
      onClose();
    } catch (failure) {
      const native = nativeError(failure);
      error = native.message;
      errorCode = native.code;
      if (native.code === "created_clone_failed") {
        createdClone = {
          url: protocol === "ssh"
            ? `git@github.com:${owner}/${name}.git`
            : `https://github.com/${owner}/${name}.git`,
          name: cloneDirectoryName,
        };
      }
    } finally {
      busy = false;
    }
  }

  function onListKeydown(event: KeyboardEvent) {
    if (!["ArrowDown", "ArrowUp"].includes(event.key)) return;
    if (!filteredRepos.length || !listElement) return;
    event.preventDefault();
    const active = document.activeElement as HTMLButtonElement;
    const current = Number(active.dataset.index ?? -1);
    const next = event.key === "ArrowDown"
      ? (current + 1) % filteredRepos.length
      : (current <= 0 ? filteredRepos.length - 1 : current - 1);
    const scroll = listElement.querySelector<HTMLElement>(".virtual-list");
    if (scroll) scroll.scrollTop = next * 36;
    requestAnimationFrame(() => listElement?.querySelector<HTMLButtonElement>(`[data-index="${next}"]`)?.focus());
  }
</script>

<svelte:window onkeydown={dialogKeydown} />

<div class="github-dialog-backdrop" role="presentation" onclick={(event) => {
  if (event.target === event.currentTarget && !busy) onClose();
}}>
  <dialog open class="github-dialog" aria-labelledby="github-dialog-title">
    <header>
      <div>
        <span class="eyebrow">GITHUB</span>
        <h2 id="github-dialog-title">{mode === "clone" ? "Clone repository" : mode === "create" ? "New GitHub repository" : "Publish to GitHub"}</h2>
      </div>
      <button aria-label="Close dialog" disabled={busy} onclick={onClose}>×</button>
    </header>

    <form onsubmit={submit}>
    {#if status && (!status.installed || !status.logged_in)}
      <p class="github-setup-hint">{GITHUB_SETUP_HINT}</p>
    {/if}

    {#if mode === "clone"}
      <label class="github-field">
        <span>Projects folder</span>
        <input bind:value={projectFolder} aria-label="Projects folder" />
      </label>
      {#if status?.logged_in}
        <div class="github-repo-controls">
          <label class="github-field">
            <span>Filter repositories</span>
            <input bind:value={search} placeholder="Owner, name, or description" aria-label="Filter GitHub repositories" onkeydown={onListKeydown} />
          </label>
          <button type="button" class="github-refresh" aria-label="Refresh repositories" title="Refresh repository list" disabled={loading} onclick={() => { void loadDialogData(true); }}>↻</button>
        </div>
        <label class="github-toggle"><input type="checkbox" bind:checked={showArchived} /> Show archived repositories</label>
        <div class="github-repo-list" role="listbox" aria-label="GitHub repositories" tabindex="0" bind:this={listElement} onkeydown={onListKeydown}>
          <VirtualList items={filteredRepos} maxHeight={230}>
            {#snippet children(repo, index)}
            {@const existing = knownRepoForGithubRepo(repo, knownRepos, remoteUrls)}
            <button type="button" class="repo-result" data-index={index} title={safeRefLabel(repo.description ?? repo.nameWithOwner)} onclick={() => {
              if (existing) { onOpen(existing.path); onClose(); }
              else chooseRepo(repo);
            }} role="option" aria-selected={selectedRepo?.nameWithOwner === repo.nameWithOwner}>
              <span><strong>{safeRefLabel(repo.nameWithOwner)}</strong><small>{safeRefLabel(repo.description ?? (repo.isPrivate ? "Private repository" : "Public repository"))}</small></span>
              <span class:repo-selected={selectedRepo?.nameWithOwner === repo.nameWithOwner} class="repo-result-action">{existing ? "Open" : selectedRepo?.nameWithOwner === repo.nameWithOwner ? "Selected" : "Clone"}</span>
            </button>
            {/snippet}
          </VirtualList>
          {#if filteredRepos.length === 0}<p class="github-empty">{loading ? "Loading repositories…" : "No matching repositories."}</p>{/if}
        </div>
      {/if}
      <label class="github-field">
        <span>Clone URL</span>
        <input bind:value={cloneUrl} placeholder="https://github.com/owner/repository.git" aria-label="Clone URL" />
      </label>
    {:else}
      <label class="github-field">
        <span>Owner</span>
        <select bind:value={owner} disabled={!choices?.owners.length}>
          {#each choices?.owners ?? [] as choice (choice)}<option value={choice}>{safeRefLabel(choice)}</option>{/each}
        </select>
      </label>
      <label class="github-field">
        <span>Repository name</span>
        <input bind:value={name} maxlength="100" aria-label="Repository name" />
      </label>
      <label class="github-field">
        <span>Description</span>
        <textarea bind:value={description} maxlength="700" rows="2" aria-label="Description"></textarea>
      </label>
      <label class="github-field">
        <span>Visibility</span>
        <select bind:value={privateRepo}><option value={true}>Private</option><option value={false}>Public</option></select>
      </label>
      {#if mode === "create"}
        <label class="github-toggle"><input type="checkbox" bind:checked={addReadme} /> Add a README</label>
        <label class="github-field">
          <span>.gitignore template</span>
          <select bind:value={gitignore}><option value="">None</option>{#each choices?.gitignore_templates ?? [] as template (template)}<option value={template}>{safeRefLabel(template)}</option>{/each}</select>
        </label>
        <label class="github-field">
          <span>License</span>
          <select bind:value={license}><option value="">None</option>{#each choices?.licenses ?? [] as item (item)}<option value={item}>{safeRefLabel(item)}</option>{/each}</select>
        </label>
        <label class="github-field">
          <span>Projects folder</span>
          <input bind:value={projectFolder} aria-label="Projects folder" />
        </label>
      {/if}
    {/if}

    {#if error}
      <p class="github-error" role="alert">{safeRefLabel(error)}</p>
      {#if errorCode === "no_commits"}
        <button type="button" class="github-secondary" onclick={onCommitPanel}>Open commit panel</button>
      {/if}
    {/if}
    {#if createdClone}
      <button type="button" class="github-secondary" disabled={busy} onclick={() => { void clone(createdClone!.url, createdClone!.name); }}>Retry clone</button>
    {/if}
    <footer>
      <button type="button" class="github-secondary" disabled={busy} onclick={onClose}>Cancel</button>
      <button type="submit" class="github-primary" disabled={!canSubmit || loading}>
        {busy ? "Working…" : mode === "clone" ? "Clone" : mode === "create" ? "Create and clone" : "Publish"}
      </button>
    </footer>
    </form>
  </dialog>
</div>

<style>
  .github-dialog-backdrop {
    position: fixed; inset: 0; z-index: 50; display: grid; place-items: center;
    padding: 24px; background: #070b10b8; backdrop-filter: blur(4px);
  }
  .github-dialog {
    --panel: #1a1e27;
    --text: #c5cbd7;
    --background: #12151c;
    --hover: #ffffff08;
    --accent: var(--mint);
    width: min(620px, 100%); max-height: min(820px, 92vh); overflow: auto;
    border: 1px solid var(--border); border-radius: 12px; padding: 22px;
    color: var(--text); background: var(--panel); box-shadow: 0 24px 80px #0009;
  }
  header, footer, .github-repo-controls { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  header { margin-bottom: 18px; }
  h2 { margin: 4px 0 0; font-size: 19px; }
  header > button, .github-refresh { border: 0; background: transparent; color: var(--muted); font-size: 20px; cursor: pointer; }
  .github-field { display: grid; gap: 6px; margin: 12px 0; color: var(--muted); font-size: 12px; }
  .github-field input, .github-field select, .github-field textarea {
    width: 100%; min-width: 0; border: 1px solid var(--border); border-radius: 6px; padding: 9px 10px;
    color: var(--text); background: var(--background); font: inherit; font-size: 13px;
  }
  .github-repo-controls { align-items: end; }
  .github-repo-controls .github-field { flex: 1; }
  .github-refresh { height: 36px; width: 38px; margin-bottom: 12px; }
  .github-toggle { display: flex; align-items: center; gap: 8px; margin: 8px 0 10px; color: var(--muted); font-size: 12px; }
  .github-repo-list { max-height: 230px; overflow: hidden; margin: 6px 0 12px; border: 1px solid var(--border); border-radius: 7px; }
  .github-repo-list :global(.virtual-list) { max-height: 230px; }
  .repo-result { width: 100%; height: 36px; display: flex; justify-content: space-between; gap: 12px; align-items: center; padding: 3px 11px; border: 0; border-bottom: 1px solid var(--border); color: var(--text); background: transparent; text-align: left; cursor: pointer; }
  .repo-result:hover, .repo-result:focus { background: var(--hover); outline: none; }
  .repo-result strong, .repo-result small { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .repo-result small { max-width: 430px; margin-top: 3px; color: var(--muted); font-size: 11px; }
  .repo-result-action { flex: 0 0 auto; color: var(--accent); font-size: 11px; }
  .repo-selected { color: var(--muted); }
  .github-empty, .github-setup-hint, .github-error { padding: 8px 10px; font-size: 12px; }
  .github-setup-hint { border-radius: 6px; background: var(--background); color: var(--muted); }
  .github-error { color: var(--error, #ff8888); }
  footer { justify-content: flex-end; margin-top: 18px; }
  .github-primary, .github-secondary { border: 1px solid var(--border); border-radius: 6px; padding: 8px 12px; color: var(--text); background: var(--background); cursor: pointer; }
  .github-primary { border-color: var(--accent); color: #fff; background: var(--accent); }
  button:disabled { opacity: .5; cursor: not-allowed; }
</style>
