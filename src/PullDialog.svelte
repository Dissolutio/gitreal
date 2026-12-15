<script module lang="ts">
  import type { MergeMethod, PullDetails, PullRequest } from "./lib/api";
  import type { RiskyFiles } from "./lib/pulls";

  export interface PullDialogState {
    kind: "merge" | "approve" | "close";
    pull: PullRequest;
    /** Reading the changed files and waiting runs. */
    loading: boolean;
    details: PullDetails | null;
    risks: RiskyFiles;
    loadError: string;
    /** The list is out of date, so this must not be confirmed. */
    stale: boolean;
    busy: boolean;
    error: string;
  }
</script>

<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { safeRefLabel } from "./lib/display";
  import { authorNote, checksSummary } from "./lib/pulls";

  let { dialog, viewer, onConfirm, onCancel, onOpenChecks }: {
    dialog: PullDialogState;
    viewer: string | null;
    onConfirm: (method: MergeMethod, deleteBranch: boolean) => void;
    onCancel: () => void;
    onOpenChecks: () => void;
  } = $props();

  const SHOWN_FILES = 10;
  const methodLabels: Record<MergeMethod, string> = {
    merge: "Create a merge commit",
    squash: "Squash and merge",
    rebase: "Rebase and merge",
  };
  let cancelButton: HTMLButtonElement;
  // The page makes a new dialog for every pull request.
  let method = $state(untrack(() => dialog.pull.merge_methods[0]));
  let deleteBranch = $state(false);

  const pull = $derived(dialog.pull);
  const runs = $derived(dialog.details?.run_ids.length ?? 0);
  const heading = $derived({
    merge: "Merge pull request", approve: "Approve and run workflows", close: "Close pull request",
  }[dialog.kind]);
  const confirmLabel = $derived(dialog.busy ? "Working…" : { merge: "Merge", approve: "Approve and run", close: "Close PR" }[dialog.kind]);
  const canConfirm = $derived(!dialog.busy && !dialog.loading && !dialog.stale && (dialog.kind !== "approve" || runs > 0));

  // Not the confirm button: a stray Enter must not merge anything.
  onMount(() => { cancelButton.focus(); });
</script>

<svelte:window onkeydown={(event) => {
  if (event.key !== "Escape" || dialog.busy) return;
  event.preventDefault();
  onCancel();
}} />

{#snippet riskyFiles(files: string[], tone: string, banner: string)}
  {#if files.length}
    <section class="risk {tone}">
      <strong>{banner}</strong>
      <ul>
        {#each files.slice(0, SHOWN_FILES) as file}<li>{safeRefLabel(file)}</li>{/each}
        {#if files.length > SHOWN_FILES}<li>+{files.length - SHOWN_FILES} more</li>{/if}
      </ul>
    </section>
  {/if}
{/snippet}

<div class="discard-confirm-backdrop">
  <div class="discard-confirm pull-dialog" role="dialog" aria-modal="true" aria-labelledby="pull-dialog-title">
    <h2 id="pull-dialog-title">{heading}</h2>
    <p><strong>{safeRefLabel(pull.title)}</strong> #{pull.number}</p>
    <p class="quiet">{safeRefLabel(pull.repo)} · {safeRefLabel(pull.base)} ← {safeRefLabel(pull.head)}{pull.fork ? " (from a fork)" : ""}</p>
    <p class:outsider={dialog.kind === "approve" && pull.author !== viewer} class:quiet={dialog.kind !== "approve"}>{authorNote(pull, viewer)}</p>

    {#if dialog.kind === "merge"}
      <p class="quiet">{checksSummary(pull).title}</p>
      <fieldset disabled={dialog.busy}>
        {#each pull.merge_methods as allowed (allowed)}
          <label><input type="radio" name="merge-method" value={allowed} bind:group={method} /> {methodLabels[allowed]}</label>
        {/each}
        <label class="delete"><input type="checkbox" bind:checked={deleteBranch} /> Delete the branch on GitHub</label>
      </fieldset>
    {:else if dialog.kind === "close"}
      <p>The pull request is closed without merging. Its branch is kept.</p>
    {/if}

    {#if dialog.loading}
      <p class="quiet" role="status">Checking {dialog.kind === "approve" ? "waiting runs and " : ""}changed files…</p>
    {:else if dialog.loadError}
      <p class="problem" role="alert">{safeRefLabel(dialog.loadError)}</p>
    {:else if dialog.details}
      {#if dialog.kind === "approve"}
        <p>{runs ? `${runs} workflow run${runs === 1 ? "" : "s"} will start.` : "No workflow runs are waiting for approval any more."}</p>
      {/if}
      {@render riskyFiles(dialog.risks.red, "red", "This PR changes what CI runs or trusts")}
      {@render riskyFiles(dialog.risks.amber, "amber", "This PR changes code that runs during install or build")}
      {#if dialog.details.files_error}
        <p class="problem">The changed files could not be checked: {safeRefLabel(dialog.details.files_error)}</p>
      {:else if dialog.details.files_truncated}
        <p class="problem">Only the first {dialog.details.files.length.toLocaleString()} changed files were checked.</p>
      {:else if !dialog.risks.red.length && !dialog.risks.amber.length}
        <p class="quiet">No sensitive files changed</p>
      {/if}
    {/if}

    {#if dialog.error}
      <p class="problem" role="alert">{safeRefLabel(dialog.error)}</p>
      {#if dialog.kind === "approve"}<p><button class="link" onclick={onOpenChecks}>Open the checks page on GitHub</button></p>{/if}
    {/if}
    <div>
      <button bind:this={cancelButton} disabled={dialog.busy} onclick={onCancel}>Cancel</button>
      <button class={dialog.kind === "close" ? "discard-confirm-action" : "confirm"} disabled={!canConfirm} onclick={() => onConfirm(method, deleteBranch)}>{confirmLabel}</button>
    </div>
  </div>
</div>

<style>
  .pull-dialog { width: min(520px, calc(100vw - 32px)); max-height: calc(100vh - 32px); overflow-y: auto; }
  .pull-dialog p { margin: 0 0 6px; }
  .pull-dialog .quiet { color: #9ba6b7; font-size: 10px; }
  .pull-dialog .outsider { color: #e0c48f; }
  .pull-dialog .problem { color: #e7adb4; }
  fieldset { display: grid; gap: 8px; margin: 12px 0; padding: 0; border: 0; font-size: 11px; }
  fieldset label { display: flex; align-items: center; gap: 7px; }
  .delete { margin-top: 4px; }
  .risk { margin: 10px 0; padding: 9px 11px; border: 1px solid; border-radius: 5px; font-size: 11px; }
  .risk.red { border-color: #a4505c; background: #4a2830; color: #ffd4d8; }
  .risk.amber { border-color: #8a6d35; background: #3a3122; color: #f0d9a8; }
  .pull-dialog .risk ul { max-height: 190px; margin: 6px 0 0; color: inherit; }
  .pull-dialog .confirm { border-color: #4c8b76; background: #2f5c4e; color: #d4f7ea; }
  .pull-dialog .link { padding: 0; border: 0; color: #98d9c2; text-decoration: underline; }
</style>
