<script lang="ts">
  import { onMount, tick } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import Tabs from "./Tabs.svelte";
  import GraphCanvas from "./GraphCanvas.svelte";
  import VirtualList from "./VirtualList.svelte";
  import Snackbar from "./Snackbar.svelte";
  import GithubDialog from "./GithubDialog.svelte";
  import ContextMenu from "./ContextMenu.svelte";
  import { api, desktop, nativeError, onExternalLaunchExited, onJobFinished, onJobProgress, onJobStarted, onOpenPath, onRepoChanged, onRepoError, onUpdateError, onUpdateFound, onUpdateProgress, onUpdateWaitingForPassword, onWindowVisibility, onWorktreeChanged, type AppConfig, type CommitDetail, type FileChange, type FileDiff, type FileDiffSource, type GraphRow, type KnownRepo, type NativeError, type OperationInfo, type RefInfo, type Repository, type StashInfo, type WorktreeStatus } from "./lib/api";
  import { editLaunch, launchClick, resetLaunch, type LaunchPopover } from "./lib/launch";
  import { closeTab, createTab, cycleTabs, MAX_TABS, openTab, restoreTabs, type RepoTab } from "./lib/tabs";
  import { PageCache, PAGE_SIZE, ROW_HEIGHT, pageOffsets, visibleRange } from "./lib/virtual";
  import { formatAheadBehind, formatOperationBanner, operationBannerActions } from "./lib/status";
  import { snackbarStore, type JobAction, type JobFinishedEvent, type JobProgressEvent, type JobStartedEvent, type SnackbarEntry } from "./lib/snackbar";
  import { branchMenuItems, commitMenuItems, hiddenLabelItems, labelIcons, mergeCommitRefLabels, refGroupMenuItems, refIcon, splitRowLabels, stashMenuItems, worktreeMenuItems, type CommitRefLabel, type MenuItem } from "./lib/menus";
  import { safeRefLabel } from "./lib/display";
  import { validateBranchName } from "./lib/refnames";
  import { formatRelativeDate } from "./lib/stashes";
  import { laneClass, laneColorProperty } from "./lib/graph";
  import { updateStore, type UpdateSnackbarEntry } from "./lib/update";
  import { createAutoFetchDebouncer, type AutoFetchReason } from "./lib/autoFetch";
  import { beginBackgroundFetch, finishFetch } from "./lib/autoFetchStatus";
  import {
    createPendingSelection,
    finishPendingSelection,
    pendingSelectionJobId,
    pendingSelectionStarted,
    resolvePendingSelection,
    type PendingSelection,
    type ResolvedSelection,
    type SelectionIntent,
  } from "./lib/pendingSelection";
  import { canCommit, discardConfirmationText, discardDisabled, groupWorktreeFiles, hasWorktreeChanges, selectFile, shouldConfirmDiscard, summaryTone, worktreeFileCount } from "./lib/worktree";
  import { terminalButtonEmoji, terminalEmojis, terminalSettingChoice, terminalToggleShortcut } from "./lib/terminal";
  import { createLaunchSpinner, type LaunchButton, type LaunchCompletion } from "./lib/launchSpinner";
  import {
    clampColumnWidths,
    clampDetailsWidth,
    clampGraphWidth,
    clampRefsWidth,
    clampSidebarWidth,
    DEFAULT_GRAPH_WIDTH,
    DEFAULT_REFS_WIDTH,
    keyboardColumnStep,
    graphWidthForKey,
    MAX_GRAPH_COLUMN_WIDTH,
    MIN_GRAPH_COLUMN_WIDTH,
    MAX_REFS_WIDTH,
    MIN_REFS_WIDTH,
    refsWidthForKey,
    resetColumnWidth,
    responsiveColumnDefaults,
    type ColumnName,
    type ColumnWidths,
  } from "./lib/columns";

  type MenuTarget = { kind: "ref"; ref: RefInfo } | { kind: "ref-group"; refs: RefInfo[] } | { kind: "commit"; oid: string; isMergeCommit: boolean } | { kind: "stash"; stash: StashInfo } | { kind: "worktree"; file: FileChange; staged: boolean; paths: string[] };
  type DiscardConfirmation = { repoId: string; files: FileChange[]; all: boolean; truncated: boolean; dontAskAgain: boolean };
  type PromptState = { kind: "create" | "rename"; x: number; y: number; ref?: RefInfo; oid: string; name: string; checkout: boolean; message: string };
  type StashTargetPrompt = { repoId: string; stash: StashInfo; action: "apply" | "pop"; name: string };
  type StashContinuePrompt = { repoId: string; kind: string; target: string; label: string; name: string; selectionIntent?: SelectionIntent };
  type ColumnDrag = {
    column: ColumnName;
    pointerId: number;
    startX: number;
    startWidths: ColumnWidths;
    pendingX: number;
  };
  const WIP_SELECTION = "__worktree__";

  let tabs = $state<RepoTab[]>([]);
  let activePath = $state<string | null>(null);
  let knownRepos = $state<KnownRepo[]>([]);
  let projectsDir = $state("");
  let pullsActive = $state(false);
  let PullsPage: typeof import("./PullRequestsPage.svelte").default | null = $state(null);
  let cloneRepo = $state<string | null>(null);
  let githubDialogMode = $state<"clone" | "create" | "publish" | null>(null);
  let launchCommands = $state<Record<string, string>>({});
  let activeTab = $derived(tabs.find(tab => tab.path === activePath) ?? null);
  let repository = $state<Repository | null>(null);
  let refs = $state<RefInfo[]>([]);
  let hasRemotes = $state(false);
  let stashes = $state<StashInfo[]>([]);
  let worktreeStatus = $state<WorktreeStatus | null>(null);
  let draftSummary = $state("");
  let draftDescription = $state("");
  let amend = $state(false);
  let selectedWorktreeFiles = $state<string[]>([]);
  let operation = $state<OperationInfo | null>(null);
  let conflictedFiles = $state(0);
  let stashConflict = $state(false);
  let filter = $state("");
  let collapsed = $state<Record<string, boolean>>({});
  let opening = $state(false);
  let choosing = $state(false);
  let pushMenuOpen = $state(false);
  let launchMenuOpen = $state(false);
  let launchPopover = $state<(LaunchPopover & { repoId: string; launchMode: "builtin" | "external" }) | null>(null);
  let launchBusy = $state(false);
  let launchStartingButtons = $state<Set<LaunchButton>>(new Set());
  let launchSpinningButtons = $state<ReadonlySet<LaunchButton>>(new Set());
  let launchSpinnerAppNames = $state<Partial<Record<LaunchButton, string>>>({});
  const launchSpinner = createLaunchSpinner();
  let launchFocusGeneration = 0;
  let launchModes = $state<Record<string, "builtin" | "external">>({});
  let externalTerminal = $state<string | null>(null);
  let externalTerminalEmoji = $state<string | null>(null);
  let confirmDiscardSingle = $state(true);
  let diffHighlighting = $state(true);
  let diffHighlightingRequest = 0;
  let externalTerminalChoices = $state<string[]>([]);
  let externalTerminalSettingsOpen = $state(false);
  let customTerminalOpen = $state(false);
  let customTerminalValue = $state("");
  let terminalPanelOpen = $state(false);
  let terminalPanelHeight = $state(280);
  let terminalLaunchRequest = $state<{ repoId: string; repoName: string; requestId: number } | null>(null);
  let TerminalPanelComponent: typeof import("./TerminalPanel.svelte").default | null = $state(null);
  let terminalPanelModulePromise: Promise<typeof import("./TerminalPanel.svelte")> | null = null;
  let terminalRequestId = 0;
  let forceConfirmation = $state<{ repoId: string; branch: string; remote: string } | null>(null);
  let discardConfirmation = $state<DiscardConfirmation | null>(null);
  let contextMenu = $state<{ x: number; y: number; target: MenuTarget } | null>(null);
  let labelPopup = $state<{ x: number; y: number; labels: CommitRefLabel[] } | null>(null);
  let inlinePrompt = $state<PromptState | null>(null);
  let remoteCheckoutPrompt = $state<{ local: RefInfo; remote: RefInfo; x: number; y: number } | null>(null);
  let stashPopover = $state(false);
  let stashIncludeUntracked = $state(false);
  let stashName = $state("");
  let stashTargetPrompt = $state<StashTargetPrompt | null>(null);
  let stashContinuePrompt = $state<StashContinuePrompt | null>(null);
  let conflictBannerElement = $state<HTMLDivElement | null>(null);
  let runningRepoIds = $state<string[]>([]);
  let requestingRepoIds = $state<string[]>([]);
  let backgroundFetchingRepoIds = $state<string[]>([]);
  let fetchWarnings = $state<Record<string, string>>({});
  let error = $state<NativeError | null>(null);
  let detailError = $state<NativeError | null>(null);
  let selected = $state<string | null>(null);
  let detail = $state<CommitDetail | null>(null);
  let detailLoading = $state(false);
  let fileDiff = $state<FileDiff | null>(null);
  let fileDiffSource = $state<FileDiffSource | null>(null);
  let fileDiffPath = $state<string | null>(null);
  let fileDiffOldPath = $state<string | null>(null);
  let fileDiffLoading = $state(false);
  let fileDiffError = $state<string | null>(null);
  let FileDiffViewComponent: typeof import("./FileDiffView.svelte").default | null = $state(null);
  let fileDiffViewPromise: Promise<void> | null = null;
  let fileDiffRequest = 0;
  let total = $state(0);
  let commitCount = $state(0);
  /** Whether the cached pages start with the virtual WIP row (see `keepRowsInPlace`). */
  let hasWip = false;
  let maxLane = $state(0);
  let initialLoaded = $state(false);
  let scrollTop = $state(0);
  let scrollLeft = $state(0);
  let viewportHeight = $state(600);
  let windowVisible = $state(true);
  let viewport: HTMLDivElement;
  let workspaceElement: HTMLDivElement;
  let windowWidth = $state(window.innerWidth);
  let columnWidths = $state(responsiveColumnDefaults(window.innerWidth));
  let columnsInitialized = $state(!desktop);
  let columnWidthsPersisted = $state(false);
  let columnDrag: ColumnDrag | null = null;
  let columnDragFrame = 0;
  let columnSaveTimer: ReturnType<typeof setTimeout>;
  let historyElement: HTMLElement;
  let refsWidth = $state(DEFAULT_REFS_WIDTH);
  let refsDrag: { pointerId: number; startX: number; startWidth: number; pendingX: number } | null = null;
  let refsDragFrame = 0;
  let refsSaveTimer: ReturnType<typeof setTimeout>;
  let graphWidth = $state(DEFAULT_GRAPH_WIDTH);
  let graphDrag: { pointerId: number; startX: number; startWidth: number; pendingX: number } | null = null;
  let graphDragFrame = 0;
  let graphSaveTimer: ReturnType<typeof setTimeout>;
  let revision = $state(0);
  let generation = 0;
  let eventGeneration = 0;
  let epoch = 0;
  let selectionEpoch = 0;
  let amendRequest = 0;
  let cache = new PageCache<GraphRow>();
  const caches = new Map<string, PageCache<GraphRow>>();
  const operationStates = new Map<string, { operation: OperationInfo | null; conflictedFiles: number; stashConflict: boolean }>();
  const pendingSelections = new Map<string, PendingSelection>();
  const pending = new Set<number>();
  const failed = new Set<number>();
  /** Repositories opened without a tab, only for one fetch. */
  const tablessRepos = new Map<string, string>();
  const openingTabs = new Map<number, Promise<void>>();
  const groups = [{ kind: "local", label: "Local", icon: "⑂" }, { kind: "remote", label: "Remote", icon: "◎" }, { kind: "tag", label: "Tags", icon: "◇" }];
  let initialized = false;
  let disposed = false;
  const runningJobs = new Map<string, string>();
  const autoFetchDebouncer = createAutoFetchDebouncer(
    (repoId, reason) => api.requestAutoFetch(repoId, reason),
    repoId => !disposed
      && windowVisible
      && document.visibilityState === "visible"
      && activeTab?.repository?.repo_id === repoId,
  );
  const activeRepoRunning = $derived(!!repository && (
    runningRepoIds.includes(repository.repo_id) || requestingRepoIds.includes(repository.repo_id)
  ));
  const activeRepoMutationsDisabled = $derived(activeRepoRunning || operation !== null);
  const hasUnmergedConflicts = $derived(conflictedFiles > 0);
  const conflictBannerMessage = $derived(
    stashConflict
      ? `Stash didn't apply cleanly: ${conflictedFiles} conflicted files`
      : `Unresolved conflicts — ${conflictedFiles} conflicted files`,
  );
  const currentBranch = $derived(refs.find(ref => ref.kind === "local" && ref.is_head)?.name ?? null);
  const wipSelected = $derived(selected === WIP_SELECTION);
  /** What `selected` holds when this history row is selected. */
  function rowSelectionId(row: GraphRow): string {
    return row.kind === "stash" ? row.stash_oid : row.kind === "wip" ? WIP_SELECTION : row.commit_id;
  }
  const changedFilesLabel = (count: number) => `${count} changed file${count === 1 ? "" : "s"}`;
  const selectedStash = $derived(stashes.find(stash => stash.oid === selected) ?? null);
  const changedFileCount = $derived(worktreeFileCount(worktreeStatus));
  const summaryCounterTone = $derived(summaryTone(draftSummary.length));
  const commitEnabled = $derived(canCommit(worktreeStatus, draftSummary));
  const worktreeGroups = $derived(groupWorktreeFiles(worktreeStatus));
  const unstagedFiles = $derived(worktreeGroups.unstaged);
  const stagedFiles = $derived(worktreeGroups.staged);
  const discardableFiles = $derived(unstagedFiles.filter(file => file.kind !== "conflicted"));
  const fileDiffSourceLabel = $derived.by(() => {
    if (!fileDiffSource) return "";
    if (fileDiffSource.kind === "commit") return `Commit ${fileDiffSource.oid.slice(0, 7)}`;
    return fileDiffSource.kind === "worktree_staged" ? "Staged changes" : "Unstaged changes";
  });
  const fileDiffSourceKey = $derived(
    fileDiffSource?.kind === "commit"
      ? `commit:${fileDiffSource.oid}`
      : fileDiffSource?.kind ?? "",
  );
  const contextItems = $derived.by(() => {
    if (!contextMenu) return [];
    if (contextMenu.target.kind === "stash") return stashMenuItems(activeRepoRunning, operation !== null);
    if (contextMenu.target.kind === "worktree") {
      const discardCount = contextMenu.target.staged
        ? 0
        : contextMenu.target.paths.filter(path =>
          unstagedFiles.some(file => file.path === path && !discardDisabled(file, false)),
        ).length;
      return worktreeMenuItems(
        contextMenu.target.file,
        contextMenu.target.staged,
        activeRepoMutationsDisabled,
        discardCount,
      );
    }
    if (contextMenu.target.kind === "commit") {
      return commitMenuItems({
        running: activeRepoRunning,
        currentBranch,
        operationInProgress: operation !== null,
        isMergeCommit: contextMenu.target.isMergeCommit,
      });
    }
    if (contextMenu.target.kind === "ref-group") return refGroupMenuItems(contextMenu.target.refs);
    const ref = contextMenu.target.ref;
    const counterpart = ref.kind === "local"
      ? refs.some(candidate => candidate.kind === "remote" && candidate.name.endsWith(`/${ref.name}`))
      : ref.kind === "remote" && refs.some(candidate =>
        candidate.kind === "local" && candidate.name === ref.name.slice(ref.name.indexOf("/") + 1),
      );
    return branchMenuItems({
      ref,
      running: activeRepoRunning,
      currentBranch,
      operationInProgress: operation !== null,
      hasLocalCounterpart: ref.kind === "remote" && counterpart,
      hasRemoteCounterpart: ref.kind === "local" && counterpart,
    });
  });
  const bannerActions = $derived(operation
    ? operationBannerActions(operation, conflictedFiles, activeRepoRunning)
    : null);
  let persistTimer: ReturnType<typeof setTimeout> | undefined;
  let worktreeRefreshTimer: ReturnType<typeof setTimeout> | undefined;
  const range = $derived(visibleRange(scrollTop, viewportHeight, total));
  const visibleRows = $derived.by(() => {
    void revision;
    return Array.from({ length: range.end - range.start }, (_, i) => cache.row(range.start + i));
  });
  $effect(() => {
    if (!columnsInitialized || columnWidthsPersisted) return;
    applyColumnWidths(responsiveColumnDefaults(windowWidth));
  });
  const filtered = $derived(refs.filter(ref => ref.name.toLowerCase().includes(filter.toLowerCase())));
  const head = $derived(refs.find(ref => ref.kind === "local" && ref.is_head)?.name ?? refs.find(ref => ref.is_head)?.name ?? "Detached HEAD");
  const date = (timestamp: number) => new Date(timestamp * 1000).toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" });

  function saveActiveTab() {
    const tab = tabs.find(item => item.path === activePath);
    if (!tab) return;
    tab.selected = selected;
    tab.detail = detail;
    tab.stashes = stashes;
    tab.worktreeStatus = worktreeStatus;
    tab.draftSummary = draftSummary;
    tab.draftDescription = draftDescription;
    tab.amend = amend;
    tab.total = total;
    tab.commitCount = commitCount;
    tab.hasWip = hasWip;
    tab.initialLoaded = initialLoaded;
    tab.maxLane = maxLane;
    tab.generation = generation;
    tab.eventGeneration = eventGeneration;
    tab.scrollTop = scrollTop;
    tab.scrollLeft = scrollLeft;
    if (cache.size) caches.set(tab.path, cache);
  }

  function showStashContextMenu(event: MouseEvent, stash: StashInfo) {
    showContextMenu(event, { kind: "stash", stash });
  }

  function scheduleAutoFetch(reason: AutoFetchReason) {
    const activeRepository = activeTab?.repository;
    if (!activeRepository || pullsActive || !windowVisible || document.visibilityState !== "visible") return;
    autoFetchDebouncer.schedule(activeRepository.repo_id, reason);
  }

  function activateView(tab: RepoTab | undefined) {
    ++selectionEpoch;
    pendingSelections.clear();
    closeFileDiff();
    discardConfirmation = null;
    amendRequest += 1;
    repository = tab?.repository ?? null;
    refs = tab?.refs ?? [];
    hasRemotes = tab?.hasRemotes ?? false;
    stashes = tab?.stashes ?? [];
    worktreeStatus = tab?.worktreeStatus ?? tab?.repository?.worktree_status ?? null;
    draftSummary = tab?.draftSummary ?? "";
    draftDescription = tab?.draftDescription ?? "";
    amend = tab?.amend ?? false;
    selectedWorktreeFiles = [];
    const status = tab ? operationStates.get(tab.path) : undefined;
    operation = status?.operation ?? null;
    conflictedFiles = status?.conflictedFiles ?? 0;
    stashConflict = status?.stashConflict ?? false;
    error = null;
    detailError = null;
    selected = tab?.selected ?? null;
    detail = tab?.detail ?? null;
    detailLoading = false;
    total = tab?.total ?? 0;
    commitCount = tab?.commitCount ?? 0;
    hasWip = tab?.hasWip ?? false;
    initialLoaded = tab?.initialLoaded ?? false;
    maxLane = tab?.maxLane ?? 0;
    generation = tab?.generation ?? 0;
    eventGeneration = tab?.eventGeneration ?? 0;
    scrollTop = tab?.scrollTop ?? 0;
    scrollLeft = tab?.scrollLeft ?? 0;
    cache = tab ? caches.get(tab.path) ?? new PageCache<GraphRow>() : new PageCache<GraphRow>();
    if (tab) caches.set(tab.path, cache);
    pending.clear();
    failed.clear();
    revision++;
    if (viewport) {
      viewport.scrollTop = scrollTop;
      viewport.scrollLeft = scrollLeft;
    }
    // An inactive tab only records that its repository changed; catch up now.
    if (tab?.repository && tab.staleGeneration > eventGeneration) {
      void refreshRepository({ repo_id: tab.repository.repo_id, generation: tab.staleGeneration });
    }
    if (tab?.path === activePath) scheduleAutoFetch("tab_activated");
  }

  function schedulePersist() {
    if (!initialized || !desktop) return;
    clearTimeout(persistTimer);
    persistTimer = setTimeout(() => {
      void api.setOpenTabs(tabs.map(tab => tab.path), activePath)
        .catch(failure => { error = nativeError(failure); });
    }, 500);
  }

  function applyColumnWidths(widths: ColumnWidths) {
    const rounded = {
      sidebar: Math.round(widths.sidebar),
      details: Math.round(widths.details),
    };
    columnWidths = rounded;
    workspaceElement?.style.setProperty("--sidebar-width", `${rounded.sidebar}px`);
    workspaceElement?.style.setProperty("--details-width", `${rounded.details}px`);
  }

  function scheduleColumnWidthsSave() {
    if (!desktop || !columnsInitialized) return;
    clearTimeout(columnSaveTimer);
    columnSaveTimer = setTimeout(() => {
      void api.setColumnWidths(columnWidths.sidebar, columnWidths.details)
        .catch(failure => { error = nativeError(failure); });
    }, 300);
  }

  function sidebarWidthMaximum() {
    return clampSidebarWidth(480, windowWidth, columnWidths.details);
  }

  function detailsWidthMaximum() {
    return Math.max(250, windowWidth - columnWidths.sidebar - 340);
  }

  function onColumnWindowResize() {
    const nextWindowWidth = window.innerWidth;
    windowWidth = nextWindowWidth;
    const nextWidths = columnWidthsPersisted
      ? clampColumnWidths(columnWidths, nextWindowWidth)
      : responsiveColumnDefaults(nextWindowWidth);
    const changed = nextWidths.sidebar !== columnWidths.sidebar
      || nextWidths.details !== columnWidths.details;
    if (changed) {
      applyColumnWidths(nextWidths);
      if (columnWidthsPersisted) scheduleColumnWidthsSave();
    }
  }

  function updateColumnDrag(drag: ColumnDrag, clientX: number) {
    const delta = clientX - drag.startX;
    const widths = drag.column === "sidebar"
      ? {
          ...drag.startWidths,
          sidebar: clampSidebarWidth(
            drag.startWidths.sidebar + delta,
            windowWidth,
            drag.startWidths.details,
          ),
        }
      : {
          ...drag.startWidths,
          details: clampDetailsWidth(
            drag.startWidths.details - delta,
            windowWidth,
            drag.startWidths.sidebar,
          ),
        };
    applyColumnWidths(widths);
  }

  function startColumnDrag(event: PointerEvent, column: ColumnName) {
    if (!columnsInitialized || event.button !== 0) return;
    event.preventDefault();
    const target = event.currentTarget as HTMLElement;
    columnDrag = {
      column,
      pointerId: event.pointerId,
      startX: event.clientX,
      startWidths: { ...columnWidths },
      pendingX: event.clientX,
    };
    columnWidthsPersisted = true;
    workspaceElement.classList.add("is-resizing-columns");
    target.setPointerCapture(event.pointerId);
  }

  function moveColumnDrag(event: PointerEvent) {
    if (!columnDrag || event.pointerId !== columnDrag.pointerId) return;
    columnDrag.pendingX = event.clientX;
    if (columnDragFrame) return;
    columnDragFrame = requestAnimationFrame(() => {
      columnDragFrame = 0;
      if (columnDrag) updateColumnDrag(columnDrag, columnDrag.pendingX);
    });
  }

  function finishColumnDrag(event: PointerEvent) {
    if (!columnDrag || event.pointerId !== columnDrag.pointerId) return;
    columnDrag.pendingX = event.clientX;
    if (columnDragFrame) {
      cancelAnimationFrame(columnDragFrame);
      columnDragFrame = 0;
    }
    updateColumnDrag(columnDrag, columnDrag.pendingX);
    columnDrag = null;
    workspaceElement.classList.remove("is-resizing-columns");
    scheduleColumnWidthsSave();
  }

  function resetWorkspaceColumn(column: ColumnName) {
    if (!columnsInitialized) return;
    applyColumnWidths(resetColumnWidth(
      column,
      columnWidths,
      windowWidth,
    ));
    columnWidthsPersisted = true;
    scheduleColumnWidthsSave();
  }

  function handleColumnKeydown(event: KeyboardEvent, column: ColumnName) {
    if (!columnsInitialized || (event.key !== "ArrowLeft" && event.key !== "ArrowRight")) return;
    event.preventDefault();
    event.stopPropagation();
    const step = keyboardColumnStep(event.shiftKey);
    const widths = column === "sidebar"
      ? {
          ...columnWidths,
          sidebar: clampSidebarWidth(
            columnWidths.sidebar + (event.key === "ArrowRight" ? step : -step),
            windowWidth,
            columnWidths.details,
          ),
        }
      : {
          ...columnWidths,
          details: clampDetailsWidth(
            columnWidths.details + (event.key === "ArrowLeft" ? step : -step),
            windowWidth,
            columnWidths.sidebar,
          ),
        };
    applyColumnWidths(widths);
    columnWidthsPersisted = true;
    scheduleColumnWidthsSave();
  }

  // Sets only the CSS variable, so dragging never touches reactive graph state.
  function showRefsWidth(width: number) {
    historyElement.style.setProperty("--refs-width", `${width}px`);
  }

  function commitRefsWidth(width: number, saveDelay = 0) {
    showRefsWidth(width);
    if (width === refsWidth) return;
    refsWidth = width;
    if (!desktop) return;
    clearTimeout(refsSaveTimer);
    refsSaveTimer = setTimeout(() => {
      void api.setRefsWidth(refsWidth).catch(failure => { error = nativeError(failure); });
    }, saveDelay);
  }

  function refsDragWidth(drag: { startX: number; startWidth: number; pendingX: number }) {
    return clampRefsWidth(drag.startWidth + drag.pendingX - drag.startX);
  }

  function startRefsDrag(event: PointerEvent) {
    if (!columnsInitialized || refsDrag || event.button !== 0) return;
    (event.currentTarget as HTMLElement).focus();
    event.preventDefault();
    refsDrag = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startWidth: refsWidth,
      pendingX: event.clientX,
    };
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  }

  function moveRefsDrag(event: PointerEvent) {
    if (!refsDrag || event.pointerId !== refsDrag.pointerId) return;
    refsDrag.pendingX = event.clientX;
    if (refsDragFrame) return;
    refsDragFrame = requestAnimationFrame(() => {
      refsDragFrame = 0;
      if (refsDrag) showRefsWidth(refsDragWidth(refsDrag));
    });
  }

  function finishRefsDrag(event: PointerEvent) {
    if (!refsDrag || event.pointerId !== refsDrag.pointerId) return;
    // Cancel and lost-capture events do not carry a reliable position.
    if (event.type === "pointerup") refsDrag.pendingX = event.clientX;
    cancelAnimationFrame(refsDragFrame);
    refsDragFrame = 0;
    const width = refsDragWidth(refsDrag);
    refsDrag = null;
    commitRefsWidth(width);
  }

  function handleRefsKeydown(event: KeyboardEvent) {
    if (!columnsInitialized || refsDrag) return;
    const width = refsWidthForKey(event.key, event.shiftKey, refsWidth);
    if (width === null) return;
    event.preventDefault();
    event.stopPropagation();
    // Holding a key repeats it; save once it settles.
    commitRefsWidth(width, 300);
  }

  function showGraphWidth(width: number) {
    historyElement.style.setProperty("--graph-width", `${width}px`);
  }

  function commitGraphWidth(width: number, saveDelay = 0) {
    showGraphWidth(width);
    if (width === graphWidth) return;
    graphWidth = width;
    if (!desktop) return;
    clearTimeout(graphSaveTimer);
    graphSaveTimer = setTimeout(() => {
      void api.setGraphWidth(graphWidth).catch(failure => { error = nativeError(failure); });
    }, saveDelay);
  }

  function graphDragWidth(drag: { startX: number; startWidth: number; pendingX: number }) {
    return clampGraphWidth(drag.startWidth + drag.pendingX - drag.startX);
  }

  function startGraphDrag(event: PointerEvent) {
    if (!columnsInitialized || graphDrag || event.button !== 0) return;
    (event.currentTarget as HTMLElement).focus();
    event.preventDefault();
    graphDrag = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startWidth: graphWidth,
      pendingX: event.clientX,
    };
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  }

  function moveGraphDrag(event: PointerEvent) {
    if (!graphDrag || event.pointerId !== graphDrag.pointerId) return;
    graphDrag.pendingX = event.clientX;
    if (graphDragFrame) return;
    graphDragFrame = requestAnimationFrame(() => {
      graphDragFrame = 0;
      if (graphDrag) showGraphWidth(graphDragWidth(graphDrag));
    });
  }

  function finishGraphDrag(event: PointerEvent) {
    if (!graphDrag || event.pointerId !== graphDrag.pointerId) return;
    if (event.type === "pointerup") graphDrag.pendingX = event.clientX;
    cancelAnimationFrame(graphDragFrame);
    graphDragFrame = 0;
    const width = graphDragWidth(graphDrag);
    graphDrag = null;
    commitGraphWidth(width);
  }

  function handleGraphKeydown(event: KeyboardEvent) {
    if (!columnsInitialized || graphDrag) return;
    const width = graphWidthForKey(event.key, event.shiftKey, graphWidth);
    if (width === null) return;
    event.preventDefault();
    event.stopPropagation();
    commitGraphWidth(width, 300);
  }

  function focusTab(path: string) {
    const tab = tabs.find(item => item.path === path);
    if (!tab) return;
    pullsActive = false;
    saveActiveTab();
    ++epoch;
    ++selectionEpoch;
    pushMenuOpen = false;
    launchMenuOpen = false;
    launchPopover = null;
    forceConfirmation = null;
    contextMenu = null;
    labelPopup = null;
    inlinePrompt = null;
    remoteCheckoutPrompt = null;
    activePath = tab.path;
    activateView(tab);
    opening = openingTabs.has(tab.tabId);
    schedulePersist();
    if (!tab.repository && !tab.error) void openRepositoryTab(tab, false);
    else scheduleWorktreeRefresh();
  }

  async function openPulls() {
    pullsActive = true;
    ++selectionEpoch;
    pendingSelections.clear();
    contextMenu = null;
    labelPopup = null;
    inlinePrompt = null;
    remoteCheckoutPrompt = null;
    try {
      PullsPage ??= (await import("./PullRequestsPage.svelte")).default;
    } catch (failure) {
      pullsActive = false;
      error = nativeError(failure);
    }
  }

  async function openRepoFromPulls(path: string): Promise<Repository> {
    await openTabPath(path, true);
    const id = tabs.find(item => item.path === path)?.tabId;
    if (id === undefined) throw error;
    await openingTabs.get(id);
    const tab = tabs.find(item => item.tabId === id) ?? tabs.find(item => item.path === path);
    if (!tab?.repository) throw tab?.error;
    return tab.repository;
  }

  async function fetchFromPulls(path: string, remote: string) {
    let repo = tabs.find(tab => tab.path === path)?.repository;
    try {
      if (!repo) {
        repo = await api.open(path);
        tablessRepos.set(repo.repo_id, repo.name);
      }
      await api.fetch(repo.repo_id, remote);
    } catch (failure) {
      if (repo) closeTabless(repo.repo_id);
      showOperationError(repo ?? { repo_id: path, name: path } as Repository, "fetch", `Fetch ${remote}`, failure);
    }
  }

  function closeTabless(repoId: string) {
    if (tablessRepos.delete(repoId)) void api.close(repoId).catch(() => {});
  }

  function openRepositoryTab(tab: RepoTab, remember: boolean) {
    let promise = openingTabs.get(tab.tabId);
    if (!promise) openingTabs.set(tab.tabId, promise = loadRepositoryTab(tab, remember));
    return promise;
  }

  async function loadRepositoryTab(tab: RepoTab, remember: boolean) {
    const openingPath = tab.path;
    if (activePath === openingPath) opening = true;
    let opened: Repository | null = null;
    try {
      const next = await api.open(openingPath);
      opened = next;
      if (disposed || !tabs.some(item => item.tabId === tab.tabId)) {
        void api.close(next.repo_id).catch(() => {});
        return;
      }
      const duplicate = tabs.find(item => item.tabId !== tab.tabId && item.path === next.path);
      if (duplicate) {
        void api.close(next.repo_id).catch(() => {});
        const closed = closeTab({ tabs, activePath }, openingPath);
        tabs = closed.tabs;
        if (activePath === openingPath) {
          activePath = duplicate.path;
          activateView(duplicate);
        }
        schedulePersist();
        return;
      }
      const oldPath = tab.path;
      tab.path = next.path;
      tab.name = next.name;
      tab.repository = next;
      tab.error = null;
      if (activePath === oldPath) activePath = next.path;
      const loaded = await api.refs(next.repo_id);
      tab.worktreeStatus = next.worktree_status;
      if (disposed || !tabs.some(item => item.tabId === tab.tabId)) {
        void api.close(next.repo_id).catch(() => {});
        opened = null;
        return;
      }
      opened = null;
      tab.refs = loaded.refs;
      tab.hasRemotes = loaded.has_remotes;
      tab.stashes = loaded.stashes;
      tab.generation = loaded.generation;
      tab.eventGeneration = loaded.generation;
      operationStates.set(next.path, {
        operation: loaded.operation,
        conflictedFiles: loaded.conflicted_files,
        stashConflict: loaded.stash_conflict,
      });
      if (activePath === next.path) activateView(tab);
      if (activePath === next.path) scheduleWorktreeRefresh();
      if (remember) {
        try {
          await api.addKnownRepo(next.path);
          applyConfig(await api.config());
        } catch (failure) { error = nativeError(failure); }
      }
      schedulePersist();
    } catch (failure) {
      if (opened) void api.close(opened.repo_id).catch(() => {});
      if (!disposed && tabs.some(item => item.tabId === tab.tabId)) {
        tab.error = nativeError(failure);
        tab.repository = null;
        if (activePath === openingPath || activePath === tab.path) {
          repository = null;
          refs = [];
          hasRemotes = false;
          stashes = [];
          opening = false;
        }
      }
    } finally {
      openingTabs.delete(tab.tabId);
      if (activeTab?.tabId === tab.tabId) opening = false;
    }
  }

  async function openTabPath(path: string, remember = false) {
    const existing = tabs.find(tab => tab.path === path);
    if (existing) {
      focusTab(existing.path);
      if (remember) {
        try {
          await api.addKnownRepo(existing.path);
          applyConfig(await api.config());
        } catch (failure) { error = nativeError(failure); }
      }
      return;
    }
    if (tabs.length >= MAX_TABS) {
      error = { code: "tab_limit", message: `Gitreal can keep up to ${MAX_TABS} repository tabs open.` };
      return;
    }
    pullsActive = false;
    const result = openTab({ tabs, activePath }, createTab(path));
    tabs = result.state.tabs;
    activePath = result.state.activePath;
    schedulePersist();
    const tab = tabs.find(item => item.path === path);
    if (!tab) return;
    activateView(tab);
    opening = true;
    void openRepositoryTab(tab, remember);
  }

  function closeRepositoryTab(path: string) {
    if (!tabs.some(item => item.path === path)) return;
    const wasActive = activePath === path;
    saveActiveTab();
    const tab = tabs.find(item => item.path === path);
    const next = closeTab({ tabs, activePath }, path);
    tabs = next.tabs;
    activePath = next.activePath;
    if (tab?.repository) void api.close(tab.repository.repo_id).catch(() => {});
    caches.delete(path);
    operationStates.delete(path);
    if (!wasActive) {
      schedulePersist();
      return;
    }
    ++epoch;
    ++selectionEpoch;
    activateView(tabs.find(item => item.path === activePath));
    opening = !!activeTab && openingTabs.has(activeTab.tabId);
    schedulePersist();
  }

  function cycleTabsInOrder(direction: 1 | -1) {
    // The pinned tab is first in the cycle and has the empty path.
    const current = pullsActive ? "" : activePath;
    const next = cycleTabs({ tabs: [createTab(""), ...tabs], activePath: current }, direction).activePath;
    if (next) focusTab(next);
    else if (tabs.length) void openPulls();
  }

  async function chooseRepository() {
    if (!desktop || choosing) return;
    choosing = true;
    try {
      const path = await open({ directory: true, multiple: false, title: "Open Git repository" });
      if (typeof path === "string") await openTabPath(path, true);
    } catch (failure) { error = nativeError(failure); }
    finally { choosing = false; }
  }

  async function restoreConfig() {
    try {
      const config = await api.config();
      applyConfig(config);
      const restored = restoreTabs(config.tabs, config.active_tab);
      const currentTabs = tabs;
      const currentActivePath = activePath;
      const mergedTabs = restored.tabs.map(
        tab => currentTabs.find(existing => existing.path === tab.path) ?? tab,
      );
      for (const tab of currentTabs) {
        if (!mergedTabs.some(existing => existing.path === tab.path)) mergedTabs.push(tab);
      }
      tabs = mergedTabs;
      activePath = currentActivePath && currentTabs.some(tab => tab.path === currentActivePath)
        ? currentActivePath
        : restored.activePath;
      initialized = true;
      activateView(tabs.find(tab => tab.path === activePath));
      schedulePersist();
      await Promise.all(tabs.map(tab => openRepositoryTab(tab, false)));
    } catch (failure) {
      initialized = true;
      columnsInitialized = true;
      error = nativeError(failure);
    }
  }

  function applyConfig(config: AppConfig) {
    knownRepos = config.repos;
    projectsDir = config.projects_dir;
    diffHighlighting = config.diff_highlighting;
    launchCommands = config.launch_commands ?? {};
    launchModes = config.launch_modes ?? {};
    externalTerminal = config.external_terminal ?? null;
    externalTerminalEmoji = config.external_terminal_emoji ?? null;
    confirmDiscardSingle = config.confirm_discard_single;
    columnWidthsPersisted = config.sidebar_width != null || config.details_width != null;
    const defaults = responsiveColumnDefaults(windowWidth);
    applyColumnWidths(clampColumnWidths({
      sidebar: config.sidebar_width ?? defaults.sidebar,
      details: config.details_width ?? defaults.details,
    }, windowWidth));
    // The config is re-read when tabs open; don't overwrite a drag or unsaved change.
    if (!columnsInitialized) {
      refsWidth = clampRefsWidth(config.refs_width ?? DEFAULT_REFS_WIDTH);
      graphWidth = clampGraphWidth(config.graph_width ?? DEFAULT_GRAPH_WIDTH);
    }
    columnsInitialized = true;
  }

  function setDiffHighlighting(enabled: boolean) {
    const previous = diffHighlighting;
    const request = ++diffHighlightingRequest;
    diffHighlighting = enabled;
    void api.setDiffHighlighting(enabled).catch(failure => {
      if (request === diffHighlightingRequest) diffHighlighting = previous;
      error = nativeError(failure);
    });
  }

  async function loadTerminalPanel() {
    if (!TerminalPanelComponent) {
      terminalPanelModulePromise ??= import("./TerminalPanel.svelte");
      TerminalPanelComponent = (await terminalPanelModulePromise).default;
    }
    terminalPanelOpen = true;
  }

  async function toggleTerminalPanel() {
    if (terminalPanelOpen) {
      terminalPanelOpen = false;
      return;
    }
    try {
      await loadTerminalPanel();
    } catch (failure) {
      error = nativeError(failure);
    }
  }

  async function openBuiltInLaunch(repo: Repository) {
    await loadTerminalPanel();
    terminalLaunchRequest = {
      repoId: repo.repo_id,
      repoName: repo.name,
      requestId: ++terminalRequestId,
    };
  }

  let searchOpen = $state(false);
  let searchQuery = $state("");
  let searchMatches = $state<string[]>([]);
  let searchIndex = $state(-1);
  let searchBusy = $state(false);
  let searchError = $state("");
  let searchInput = $state<HTMLInputElement>();
  let searchRequest = 0;

  async function openSearch() {
    searchOpen = true;
    await tick();
    searchInput?.focus();
    searchInput?.select();
  }

  function closeSearch() {
    searchOpen = false;
    searchQuery = "";
  }

  async function moveSearch(direction: number) {
    if (!repository || !activePath || searchBusy || !searchMatches.length) return;
    searchIndex = (searchIndex + direction + searchMatches.length) % searchMatches.length;
    await applyResolvedSelection(repository.repo_id, activePath,
      { kind: "commit", oid: searchMatches[searchIndex] }, selectionEpoch);
  }

  $effect(() => {
    const repo = repository;
    const query = searchQuery;
    const open = searchOpen;
    // Refresh matches when the repository's graph changes.
    void generation;
    const request = ++searchRequest;
    searchMatches = [];
    searchIndex = -1;
    searchError = "";
    searchBusy = Boolean(open && repo && query.trim());
    if (!open || !repo || !query.trim()) return;
    const timer = setTimeout(async () => {
      try {
        const matches = await api.searchCommits(repo.repo_id, query);
        if (request !== searchRequest) return;
        searchMatches = matches;
        searchBusy = false;
        if (matches.length) await moveSearch(1);
      } catch (failure) {
        if (request !== searchRequest) return;
        searchBusy = false;
        searchError = nativeError(failure).message;
      }
    }, 250);
    return () => { clearTimeout(timer); ++searchRequest; };
  });

  async function loadPage(repoId: string, offset: number, token: number) {
    pending.add(offset);
    try {
      const page = await api.page(repoId, offset, PAGE_SIZE);
      if (token !== epoch) return;
      if (page.generation < generation) return;
      generation = page.generation;
      // The WIP row shifts every other row by one; keep the user's rows where they were.
      const wipToggled = initialLoaded && page.has_wip !== hasWip;
      const scrollBefore = viewport?.scrollTop ?? scrollTop;
      hasWip = page.has_wip;
      cache.set(offset, page.rows);
      total = page.total;
      commitCount = page.commit_count;
      maxLane = page.max_lane;
      initialLoaded = true;
      saveActiveTab();
      if (wipToggled && scrollBefore > 0) void keepRowsInPlace(scrollBefore, page.has_wip ? ROW_HEIGHT : -ROW_HEIGHT);
    } catch (failure) {
      if (token !== epoch) return;
      failed.add(offset);
      error = nativeError(failure);
    } finally {
      if (token === epoch) { pending.delete(offset); revision++; }
    }
  }

  /** After the WIP row appears or disappears, scroll by its height so the same rows stay in view. At the very top the view stays put, so the WIP row is visible. */
  async function keepRowsInPlace(from: number, delta: number) {
    await tick();
    if (!viewport) return;
    const next = Math.max(0, from + delta);
    viewport.scrollTop = next;
    scrollTop = viewport.scrollTop;
    saveActiveTab();
  }

  $effect(() => {
    void revision;
    if (!windowVisible || !repository) return;
    const offsets = initialLoaded ? pageOffsets(range.start, range.end) : [0];
    for (const offset of offsets) {
      if (pending.size >= 3) break;
      if (!cache.has(offset) && !pending.has(offset) && !failed.has(offset)) {
        void loadPage(repository.repo_id, offset, epoch);
      }
    }
  });

  async function selectCommit(commitId: string) {
    if (!repository) return;
    closeFileDiff();
    const repoId = repository.repo_id;
    const token = ++selectionEpoch;
    const repoToken = epoch;
    selected = commitId; selectedWorktreeFiles = []; detail = null; detailError = null; detailLoading = true;
    saveActiveTab();
    try {
      const result = await api.detail(repoId, commitId);
      if (token === selectionEpoch && repoToken === epoch) { detail = result; saveActiveTab(); }
    } catch (failure) {
      if (token === selectionEpoch && repoToken === epoch) detailError = nativeError(failure);
    } finally {
      if (token === selectionEpoch && repoToken === epoch) detailLoading = false;
    }
  }

  async function refreshWorktree() {
    if (!repository) return;
    const repoId = repository.repo_id;
    try {
      const status = await api.worktreeStatus(repoId);
      if (repository?.repo_id !== repoId) return;
      worktreeStatus = status;
      const tab = tabs.find(item => item.repository?.repo_id === repoId);
      if (tab) tab.worktreeStatus = status;
      if (!hasWorktreeChanges(status) && selected === WIP_SELECTION) {
        selected = null;
        selectedWorktreeFiles = [];
      }
      saveActiveTab();
    } catch (failure) {
      if (repository?.repo_id === repoId) error = nativeError(failure);
    }
  }

  function scheduleWorktreeRefresh() {
    clearTimeout(worktreeRefreshTimer);
    worktreeRefreshTimer = setTimeout(() => { void refreshWorktree(); }, 150);
  }

  function selectWip() {
    if (!repository) return;
    closeFileDiff();
    ++selectionEpoch;
    selected = WIP_SELECTION;
    selectedWorktreeFiles = [];
    detail = null;
    detailError = null;
    detailLoading = false;
    saveActiveTab();
    void refreshWorktree();
  }

  async function applyResolvedSelection(
    repoId: string,
    path: string,
    target: ResolvedSelection,
    expectedSelectionEpoch: number,
  ) {
    if (
      repository?.repo_id !== repoId ||
      activePath !== path ||
      selectionEpoch !== expectedSelectionEpoch
    ) return;
    if (target.kind === "wip") {
      // The WIP row is row 0; bring it into view like a selected commit.
      if (viewport) viewport.scrollTop = 0;
      scrollTop = 0;
      revision++;
      selectWip();
      return;
    }

    let rowIndex: number | null;
    try {
      rowIndex = await api.rowOf(repoId, target.oid);
    } catch (failure) {
      if (repository?.repo_id === repoId && activePath === path && selectionEpoch === expectedSelectionEpoch) {
        error = nativeError(failure);
      }
      return;
    }
    if (
      repository?.repo_id !== repoId ||
      activePath !== path ||
      selectionEpoch !== expectedSelectionEpoch
    ) return;
    if (rowIndex === null) {
      error = { code: "unknown_commit", message: "The selected commit is not in the refreshed history." };
      return;
    }

    const repoToken = epoch;
    const offset = Math.floor(rowIndex / PAGE_SIZE) * PAGE_SIZE;
    if (!cache.has(offset)) await loadPage(repoId, offset, repoToken);
    if (
      repository?.repo_id !== repoId ||
      activePath !== path ||
      epoch !== repoToken ||
      selectionEpoch !== expectedSelectionEpoch
    ) return;
    const row = cache.row(rowIndex);
    if (!row || row.kind !== "commit" || row.commit_id !== target.oid) {
      error ??= { code: "history_page", message: "Could not load the selected commit's history row." };
      return;
    }

    const nextScrollTop = Math.max(
      0,
      rowIndex * ROW_HEIGHT - Math.floor((viewportHeight - ROW_HEIGHT) / 2),
    );
    if (viewport) viewport.scrollTop = nextScrollTop;
    scrollTop = nextScrollTop;
    revision++;
    void selectCommit(target.oid);
  }

  async function runStage(paths?: string[]) {
    if (!worktreeStatus) return;
    const selectedPaths = paths ?? [
      ...worktreeStatus.unstaged.map(file => file.path),
      ...worktreeStatus.untracked.map(file => file.path),
      ...worktreeStatus.conflicted.map(file => file.path),
    ];
    if (!selectedPaths.length) return;
    await enqueueCustom("stage", `Stage ${selectedPaths.length} file${selectedPaths.length === 1 ? "" : "s"}`, repoId =>
      api.stagePaths(repoId, selectedPaths),
    );
  }

  async function runStageAll() {
    await enqueueCustom("stage", "Stage all changes", repoId => api.stageAll(repoId));
  }

  async function runUnstage(paths?: string[]) {
    const selectedPaths = paths ?? worktreeStatus?.staged.map(file => file.path) ?? [];
    if (!selectedPaths.length) return;
    await enqueueCustom("unstage", `Unstage ${selectedPaths.length} file${selectedPaths.length === 1 ? "" : "s"}`, repoId =>
      api.unstagePaths(repoId, selectedPaths),
    );
  }

  async function runUnstageAll() {
    await enqueueCustom("unstage", "Unstage all changes", repoId => api.unstageAll(repoId));
  }

  async function requestDiscard(paths: string[], all = false) {
    if (!repository || !worktreeStatus || activeRepoMutationsDisabled) return;
    const requested = new Set(paths);
    const files = all
      ? discardableFiles
      : unstagedFiles.filter(file => requested.has(file.path) && file.kind !== "conflicted");
    if (!files.length) return;
    if (!shouldConfirmDiscard(files.length, all, confirmDiscardSingle)) {
      await enqueueCustom("discard", "Discard 1 file", repoId =>
        api.discardPaths(repoId, [files[0].path]),
      );
      return;
    }
    discardConfirmation = {
      repoId: repository.repo_id,
      files,
      all,
      truncated: all && worktreeStatus.truncated,
      dontAskAgain: false,
    };
  }

  async function confirmDiscardChanges() {
    const prompt = discardConfirmation;
    if (!prompt || repository?.repo_id !== prompt.repoId || activeRepoMutationsDisabled) return;
    discardConfirmation = null;
    if (!prompt.all && prompt.files.length === 1 && prompt.dontAskAgain) {
      confirmDiscardSingle = false;
      void api.setConfirmDiscardSingle(false).catch(failure => {
        showOperationError(repository!, "config", "Save discard preference", failure);
      });
    }
    const paths = prompt.files.map(file => file.path);
    const label = prompt.all
      ? `Discard all ${paths.length} unstaged files`
      : `Discard ${paths.length} file${paths.length === 1 ? "" : "s"}`;
    await enqueueCustom("discard", label, repoId => prompt.all
      ? api.discardAllUnstaged(repoId, paths)
      : api.discardPaths(repoId, paths),
    );
  }

  function chooseWorktreeFile(files: FileChange[], event: MouseEvent, file: FileChange) {
    selectedWorktreeFiles = selectFile(
      files,
      selectedWorktreeFiles,
      file.path,
      event.shiftKey,
      event.ctrlKey || event.metaKey,
    );
    saveActiveTab();
  }

  function navigateFileDiff(
    event: KeyboardEvent,
    files: Array<{ path: string; old_path: string | null }>,
    index: number,
    source: FileDiffSource,
  ) {
    const direction = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    const nextIndex = index + direction;
    const next = files[nextIndex];
    if (!direction || !next) return;
    event.preventDefault();

    const list = (event.currentTarget as HTMLElement).closest(".virtual-list");
    if (list instanceof HTMLElement) {
      const itemTop = nextIndex * 36;
      const itemBottom = itemTop + 36;
      const shouldScroll = itemTop < list.scrollTop || itemBottom > list.scrollTop + list.clientHeight;
      if (shouldScroll) list.scrollTop = itemTop < list.scrollTop ? itemTop : itemBottom - list.clientHeight;
      const focusNext = () => list.querySelector<HTMLElement>(`[data-file-index="${nextIndex}"]`)?.focus();
      if (shouldScroll) requestAnimationFrame(focusNext);
      else focusNext();
    }

    if (source.kind !== "commit") {
      selectedWorktreeFiles = [next.path];
      saveActiveTab();
    }
    void openFileDiff(next.path, source, next.old_path);
  }

  function closeFileDiff() {
    fileDiffRequest++;
    fileDiff = null;
    fileDiffSource = null;
    fileDiffPath = null;
    fileDiffOldPath = null;
    fileDiffLoading = false;
    fileDiffError = null;
  }

  function loadFileDiffView() {
    if (FileDiffViewComponent || fileDiffViewPromise) return;
    fileDiffViewPromise = import("./FileDiffView.svelte")
      .then(module => { FileDiffViewComponent = module.default; })
      .catch(failure => { fileDiffError = nativeError(failure).message; })
      .finally(() => { fileDiffViewPromise = null; });
  }

  async function openFileDiff(
    path: string,
    source: FileDiffSource,
    oldPath: string | null = null,
    force = false,
  ) {
    if (!repository) return;
    const repoId = repository.repo_id;
    const request = ++fileDiffRequest;
    fileDiff = null;
    fileDiffSource = source;
    fileDiffPath = path;
    fileDiffOldPath = oldPath;
    fileDiffLoading = true;
    fileDiffError = null;
    loadFileDiffView();
    try {
      const result = await api.fileDiff(repoId, source, path, oldPath, force);
      if (request === fileDiffRequest && repository?.repo_id === repoId) fileDiff = result;
    } catch (failure) {
      if (request === fileDiffRequest && repository?.repo_id === repoId) {
        fileDiffError = nativeError(failure).message;
      }
    } finally {
      if (request === fileDiffRequest && repository?.repo_id === repoId) fileDiffLoading = false;
    }
  }

  async function toggleAmend(enabled: boolean) {
    const request = ++amendRequest;
    const repo = repository;
    const tabId = activeTab?.tabId;
    if (!repo) return;
    amend = enabled;
    if (!enabled) {
      saveActiveTab();
      return;
    }
    const headOid = refs.find(ref => ref.is_head && ref.target)?.target;
    if (!headOid) {
      amend = false;
      return;
    }
    try {
      const detail = await api.detail(repo.repo_id, headOid);
      if (request !== amendRequest || !amend || repository?.repo_id !== repo.repo_id || activeTab?.tabId !== tabId) return;
      const [summary, ...description] = detail.message.trimEnd().split("\n");
      draftSummary = summary;
      draftDescription = description.join("\n").replace(/^\n/, "");
      saveActiveTab();
    } catch (failure) {
      if (request !== amendRequest || !amend || repository?.repo_id !== repo.repo_id || activeTab?.tabId !== tabId) return;
      amend = false;
      showOperationError(repo, "commit", "Amend previous commit", failure);
    }
  }

  async function runCommit() {
    if (!repository || !commitEnabled) return;
    const branch = refs.find(ref => ref.kind === "local" && ref.is_head);
    let allowAmendPushed = false;
    if (amend && branch?.upstream && branch.ahead === 0) {
      if (!window.confirm(
        `This commit is already on ${safeRefLabel(branch.upstream)}; amending will require a force push. Continue?`,
      )) return;
      allowAmendPushed = true;
    }
    const summary = draftSummary;
    const description = draftDescription;
    await enqueueCustom("commit", "Commit staged changes", repoId =>
      api.commit(repoId, summary, description, amend, allowAmendPushed),
    );
  }

  async function refreshRepository(event: { repo_id: string; generation: number }, force = false) {
    const owner = tabs.find(tab => tab.repository?.repo_id === event.repo_id);
    if (!windowVisible) {
      if (owner) {
        owner.staleGeneration = Math.max(owner.staleGeneration, event.generation);
        caches.delete(owner.path);
      }
      return;
    }
    if (owner && owner.repository?.repo_id !== repository?.repo_id) {
      // No work for inactive tabs: drop their cached pages and refresh on focus.
      owner.staleGeneration = Math.max(owner.staleGeneration, event.generation);
      caches.delete(owner.path);
      return;
    }
    if (!repository || event.repo_id !== repository.repo_id || (!force && event.generation <= eventGeneration)) return;
    const repoId = repository.repo_id;
    eventGeneration = Math.max(eventGeneration, event.generation);
    const token = ++epoch;
    const selectedAtRefresh = selected;
    const selectionToken = selectionEpoch;
    cache.clear(); pending.clear(); failed.clear(); revision++;
    error = null;
    detail = null;
    detailError = null;
    detailLoading = !!selectedAtRefresh && selectedAtRefresh !== WIP_SELECTION;
    try {
      const result = await api.refs(repoId);
      if (token !== epoch || repository?.repo_id !== repoId) return;
      refs = result.refs;
      hasRemotes = result.has_remotes;
      stashes = result.stashes;
      operation = result.operation;
      conflictedFiles = result.conflicted_files;
      stashConflict = result.stash_conflict;
      operationStates.set(repository.path, {
        operation: result.operation,
        conflictedFiles: result.conflicted_files,
        stashConflict: result.stash_conflict,
      });
      generation = Math.max(event.generation, result.generation);
      const tab = tabs.find(item => item.repository?.repo_id === repoId);
      if (tab) {
        tab.refs = result.refs;
        tab.hasRemotes = result.has_remotes;
        tab.stashes = result.stashes;
        tab.staleGeneration = 0;
      }
      saveActiveTab();
      opening = false;
      const pendingSelection = pendingSelections.get(repoId);
      if (pendingSelection) {
        const resolution = resolvePendingSelection(pendingSelection, {
          repoId,
          path: activePath ?? "",
          selectionEpoch,
          generation: result.generation,
          head: result.refs.find(ref => ref.kind === "head" && ref.is_head)?.target ?? null,
        });
        if (resolution.pending) pendingSelections.set(repoId, resolution.pending);
        else pendingSelections.delete(repoId);
        if (resolution.selection) {
          await applyResolvedSelection(
            repoId,
            pendingSelection.path,
            resolution.selection,
            pendingSelection.selectionEpoch,
          );
          return;
        }
      }
      if (selectedAtRefresh && selectedAtRefresh !== WIP_SELECTION && selectionToken === selectionEpoch) {
        try {
          const nextDetail = await api.detail(repoId, selectedAtRefresh);
          if (token !== epoch || selectionToken !== selectionEpoch) return;
          detail = nextDetail;
          detailError = null;
          detailLoading = false;
        } catch (failure) {
          if (token !== epoch || selectionToken !== selectionEpoch) return;
          const nextError = nativeError(failure);
          if (nextError.code === "unknown_commit") {
            selected = null;
            detail = null;
            detailError = null;
          } else {
            detail = null;
            detailError = nextError;
          }
          detailLoading = false;
        }
      }
    } catch (failure) {
      if (token === epoch) {
        error = nativeError(failure);
        opening = false;
        detailLoading = false;
      }
    } finally {
      if (token === epoch) revision++;
    }
  }

  function reportRepositoryError(event: { repo_id: string; message: string }) {
    if (repository?.repo_id === event.repo_id) {
      error = { code: "repo_error", message: event.message };
    }
  }

  function retry() { error = null; failed.clear(); revision++; }
  function reopenActiveTab() {
    if (!activeTab) return;
    activeTab.error = null;
    void openRepositoryTab(activeTab, false);
  }
  function onScroll() { scrollTop = viewport.scrollTop; scrollLeft = viewport.scrollLeft; saveActiveTab(); }

  function updateWindowVisibility(visible: boolean) {
    const wasVisible = windowVisible;
    windowVisible = visible;
    if (wasVisible && !visible) {
      stopLaunchSpinners();
      ++epoch;
      ++selectionEpoch;
      pending.clear();
      detailLoading = false;
    }
    if (!wasVisible && visible) {
      scheduleAutoFetch("window_focused");
      scheduleWorktreeRefresh();
      if (activeTab?.repository && activeTab.staleGeneration > eventGeneration) {
        void refreshRepository({
          repo_id: activeTab.repository.repo_id,
          generation: activeTab.staleGeneration,
        });
      } else if (repository && selected && !detail && !detailError) {
        void selectCommit(selected);
      }
    }
  }

  function handleShortcut(event: KeyboardEvent) {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "q") {
      event.preventDefault();
      void api.quit().catch(failure => { error = nativeError(failure); });
      return;
    }
    // The rest acts on the repository view, which the page covers.
    if (pullsActive) return;
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f" && repository) {
      event.preventDefault();
      void openSearch();
      return;
    }
    if (event.key === "Escape" && fileDiffSource) {
      event.preventDefault();
      closeFileDiff();
      return;
    }
    if (terminalToggleShortcut(event)) {
      event.preventDefault();
      void toggleTerminalPanel();
      return;
    }
    if ((event.ctrlKey || event.metaKey) && event.key === "Enter" && wipSelected) {
      event.preventDefault();
      void runCommit();
    }
  }

  function repositoryNameFor(repoId: string) {
    return tabs.find(tab => tab.repository?.repo_id === repoId)?.name ?? tablessRepos.get(repoId) ?? repoId;
  }

  function selectionIntentForJob(kind: string): SelectionIntent | null {
    if (kind === "cherry-pick-no-commit" || kind === "revert-no-commit") return { kind: "wip" };
    if (
      kind === "checkout" ||
      kind === "checkout-remote" ||
      kind === "checkout-commit" ||
      kind === "cherry-pick" ||
      kind === "revert" ||
      kind === "merge" ||
      kind === "rebase" ||
      kind === "stash-and-checkout"
    ) return { kind: "head" };
    return null;
  }

  function startJob(event: JobStartedEvent) {
    if (event.background) {
      backgroundFetchingRepoIds = beginBackgroundFetch(
        { fetchingRepoIds: backgroundFetchingRepoIds, warnings: fetchWarnings },
        event.repo_id,
      ).fetchingRepoIds;
      return;
    }
    requestingRepoIds = requestingRepoIds.filter(repoId => repoId !== event.repo_id);
    runningJobs.set(event.job_id, event.repo_id);
    runningRepoIds = [...new Set(runningJobs.values())];
    const intent = selectionIntentForJob(event.kind);
    if (
      intent &&
      repository?.repo_id === event.repo_id &&
      activePath
    ) {
      const current = pendingSelections.get(event.repo_id);
      if (current) {
        const attached = pendingSelectionStarted(current, event);
        if (attached.jobId === event.job_id) pendingSelections.set(event.repo_id, attached);
      } else {
        const pending = createPendingSelection({
          repoId: event.repo_id,
          path: activePath,
          jobKind: event.kind,
          selectionEpoch,
          beforeHead: refs.find(ref => ref.kind === "head" && ref.is_head)?.target ?? null,
          beforeGeneration: generation,
          intent,
        });
        pendingSelections.set(event.repo_id, pendingSelectionStarted(pending, event));
      }
    } else {
      const current = pendingSelections.get(event.repo_id);
      if (current) {
        const attached = pendingSelectionStarted(current, event);
        if (attached.jobId === event.job_id) pendingSelections.set(event.repo_id, attached);
      }
    }
    snackbarStore.jobStarted(event, repositoryNameFor(event.repo_id));
  }

  function finishJob(event: JobFinishedEvent) {
    if (!event.background) {
      requestingRepoIds = requestingRepoIds.filter(repoId => repoId !== event.repo_id);
      runningJobs.delete(event.job_id);
      runningRepoIds = [...new Set(runningJobs.values())];
    }
    snackbarStore.jobFinished(event, repositoryNameFor(event.repo_id));
    const pendingSelection = pendingSelections.get(event.repo_id);
    if (pendingSelection) {
      const selectConflicts = pendingSelection.intent.kind === "wip"
        && (event.kind === "cherry-pick-no-commit" || event.kind === "revert-no-commit")
        && !event.ok
        && event.message.includes("conflicted file");
      const completed = finishPendingSelection(pendingSelection, event, selectConflicts);
      if (completed === null) {
        pendingSelections.delete(event.repo_id);
      } else if (completed !== pendingSelection) {
        pendingSelections.set(event.repo_id, completed);
        if (completed.complete) {
          if (
            activePath === completed.path &&
            repository?.repo_id === event.repo_id &&
            selectionEpoch === completed.selectionEpoch &&
            !pullsActive
          ) {
            void refreshRepository({
              repo_id: event.repo_id,
              generation: Math.max(eventGeneration, completed.beforeGeneration),
            }, true);
          } else {
            pendingSelections.delete(event.repo_id);
          }
        }
      }
    }
    closeTabless(event.repo_id);
    if (event.kind === "discard" && event.ok && fileDiffSource?.kind === "worktree_unstaged") {
      const paths = Array.isArray(event.action?.payload?.paths)
        ? event.action.payload.paths.map(String)
        : [];
      if (fileDiffPath && paths.includes(fileDiffPath)) closeFileDiff();
    }
    const fetchState = finishFetch(
      { fetchingRepoIds: backgroundFetchingRepoIds, warnings: fetchWarnings },
      event,
    );
    backgroundFetchingRepoIds = fetchState.fetchingRepoIds;
    fetchWarnings = fetchState.warnings;
    if (event.kind === "commit" && event.ok) {
      const tab = tabs.find(item => item.repository?.repo_id === event.repo_id);
      if (tab) {
        tab.draftSummary = "";
        tab.draftDescription = "";
        tab.amend = false;
        if (tab.path === activePath) {
          draftSummary = "";
          draftDescription = "";
          amend = false;
          saveActiveTab();
        }
      }
    }
  }

  function updateJobProgress(event: JobProgressEvent) {
    snackbarStore.jobProgress(event);
  }

  function showOperationError(repo: Repository, kind: string, label: string, failure: unknown) {
    const native = nativeError(failure);
    const event: JobFinishedEvent = {
      job_id: `request-${Date.now()}-${Math.random().toString(36).slice(2)}`,
      repo_id: repo.repo_id,
      kind,
      label: safeRefLabel(label),
      ok: false,
      message: safeRefLabel(native.message),
      stderr_tail: "",
      background: false,
    };
    snackbarStore.failed(event, repo.name);
  }

  function showLaunchSuccess(repo: Repository, command: string, terminal: string) {
    snackbarStore.jobFinished({
      job_id: `launch-${Date.now()}-${Math.random().toString(36).slice(2)}`,
      repo_id: repo.repo_id,
      kind: "launch",
      label: command,
      ok: true,
      message: `Launched \`${command}\` in ${terminal}`,
      stderr_tail: "",
      background: false,
    }, repo.name);
  }

  function stopLaunchSpinners() {
    launchFocusGeneration++;
    launchSpinner.blur();
    launchStartingButtons = new Set();
  }

  function showLaunchExitFailure(completion: LaunchCompletion) {
    if (!completion.errorMessage) return;
    snackbarStore.failed({
      job_id: `external-launch-${completion.launchId}`,
      repo_id: completion.repoId ?? repository?.repo_id ?? "external-launch",
      kind: "external-launch",
      label: completion.appName,
      ok: false,
      message: completion.errorMessage,
      stderr_tail: "",
      background: false,
    }, completion.repoName ?? repository?.name ?? "Gitreal");
  }

  function displayLaunchAppName(appName: string, fallback: string) {
    if (!appName.trim()) return fallback;
    if (appName.toLowerCase() === "code") return "VSCode";
    return appName[0].toUpperCase() + appName.slice(1);
  }

  async function startExternalLaunch(
    button: LaunchButton,
    repo: Repository,
    fallbackAppName: string,
    failureKind: string,
    failureLabel: string,
    invoke: () => ReturnType<typeof api.launchRepo>,
    onStarted?: (appName: string) => void,
  ) {
    if (launchStartingButtons.has(button) || launchSpinner.isPending(button)) return;
    if (!launchSpinner.begin(button)) return;
    const focusGeneration = launchFocusGeneration;
    launchStartingButtons = new Set([...launchStartingButtons, button]);
    try {
      const started = await invoke();
      const appName = displayLaunchAppName(started.app_name, fallbackAppName);
      if (focusGeneration !== launchFocusGeneration) {
        onStarted?.(appName);
        return;
      }
      launchSpinnerAppNames = { ...launchSpinnerAppNames, [button]: appName };
      const completion = launchSpinner.start(button, started.launch_id, appName, {
        id: repo.repo_id,
        name: repo.name,
      });
      if (!launchSpinner.isPending(button)) {
        const appNames = { ...launchSpinnerAppNames };
        delete appNames[button];
        launchSpinnerAppNames = appNames;
      }
      if (completion?.errorMessage) showLaunchExitFailure(completion);
      else if (completion) onStarted?.(appName);
    } catch (failure) {
      launchSpinner.cancel(button);
      showOperationError(repo, failureKind, failureLabel, failure);
    } finally {
      const starting = new Set(launchStartingButtons);
      starting.delete(button);
      launchStartingButtons = starting;
    }
  }

  function reportExternalLaunchExit(event: { launch_id: string; success: boolean; code: number | null }) {
    const completion = launchSpinner.exit(event);
    if (completion?.errorMessage) showLaunchExitFailure(completion);
  }

  async function launchSavedCommand(repo: Repository, command: string) {
    launchBusy = true;
    launchPopover = null;
    try {
      if ((launchModes[repo.path] ?? "builtin") === "builtin") {
        await openBuiltInLaunch(repo);
      } else {
        await startExternalLaunch(
          "launch",
          repo,
          "external terminal",
          "launch",
          command,
          () => api.launchRepo(repo.repo_id),
          appName => showLaunchSuccess(repo, command, appName),
        );
      }
    } catch (failure) {
      showOperationError(repo, "launch", command, failure);
    } finally {
      launchBusy = false;
    }
  }

  async function requestLaunch(action: "click" | "edit" | "reset" = "click") {
    if (!repository || launchBusy) return;
    const repo = repository;
    launchMenuOpen = false;
    const savedCommand = launchCommands[repo.path];
    if (action === "click" && savedCommand) {
      await launchSavedCommand(repo, savedCommand);
      return;
    }

    launchBusy = true;
    try {
      const suggestion = await api.launchSuggestion(repo.repo_id);
      if (repository?.repo_id !== repo.repo_id) return;
      const launchMode = launchModes[repo.path] ?? "builtin";
      if (action === "reset") {
        await api.resetLaunchCommand(repo.repo_id);
        const commands = { ...launchCommands };
        delete commands[repo.path];
        launchCommands = commands;
        if (repository?.repo_id === repo.repo_id) {
          launchPopover = { repoId: repo.repo_id, launchMode, ...resetLaunch(suggestion) };
        }
      } else if (action === "edit") {
        launchPopover = { repoId: repo.repo_id, launchMode, ...editLaunch(savedCommand, suggestion) };
      } else {
        const choice = launchClick(savedCommand, suggestion);
        if (choice.kind === "configure") {
          launchPopover = { repoId: repo.repo_id, launchMode, ...choice.popover };
        }
      }
    } catch (failure) {
      showOperationError(repo, "launch", "Launch", failure);
    } finally {
      launchBusy = false;
    }
  }

  async function saveLaunchCommand(event: SubmitEvent) {
    event.preventDefault();
    const popover = launchPopover;
    const repo = tabs.find(tab => tab.repository?.repo_id === popover?.repoId)?.repository;
    if (!popover || !repo || !popover.command.trim() || launchBusy) return;
    const command = popover.command;
    launchBusy = true;
    try {
      await api.setLaunchCommand(repo.repo_id, command);
      await api.setLaunchMode(repo.repo_id, popover.launchMode);
      launchCommands = { ...launchCommands, [repo.path]: command };
      launchModes = { ...launchModes, [repo.path]: popover.launchMode };
      if (!tabs.some(tab => tab.repository?.repo_id === repo.repo_id)) return;
      launchPopover = null;
      if (popover.launchMode === "builtin") {
        await openBuiltInLaunch(repo);
      } else {
        await startExternalLaunch(
          "launch",
          repo,
          "external terminal",
          "launch",
          command,
          () => api.launchRepo(repo.repo_id),
          appName => showLaunchSuccess(repo, command, appName),
        );
      }
    } catch (failure) {
      showOperationError(repo, "launch", command, failure);
    } finally {
      launchBusy = false;
    }
  }

  async function openExternalTerminalSettings() {
    externalTerminalSettingsOpen = !externalTerminalSettingsOpen;
    if (!externalTerminalSettingsOpen || externalTerminalChoices.length) return;
    try {
      externalTerminalChoices = await api.externalTerminals();
    } catch (failure) {
      error = nativeError(failure);
    }
  }

  async function selectExternalTerminal(value: string) {
    const choice = terminalSettingChoice(value);
    if (choice.kind === "custom") {
      customTerminalOpen = true;
      customTerminalValue = externalTerminal ?? "";
      return;
    }
    const terminal = choice.terminal;
    try {
      await api.setExternalTerminal(terminal);
      externalTerminal = terminal;
      customTerminalOpen = false;
      if (terminal?.split("/").at(-1) === "ghostty") {
        await api.setExternalTerminalEmoji("👻");
        externalTerminalEmoji = "👻";
      }
    } catch (failure) {
      error = nativeError(failure);
    }
  }

  async function saveCustomTerminal(event: SubmitEvent) {
    event.preventDefault();
    const terminal = customTerminalValue.trim();
    if (!terminal) return;
    try {
      await api.setExternalTerminal(terminal);
      externalTerminal = terminal;
      customTerminalOpen = false;
      if (terminal.split("/").at(-1) === "ghostty") {
        await api.setExternalTerminalEmoji("👻");
        externalTerminalEmoji = "👻";
      }
    } catch (failure) {
      error = nativeError(failure);
    }
  }

  async function selectExternalTerminalEmoji(emoji: string) {
    try {
      await api.setExternalTerminalEmoji(emoji);
      externalTerminalEmoji = emoji;
    } catch (failure) {
      error = nativeError(failure);
    }
  }

  async function openExternalTerminalHere() {
    const repo = repository;
    if (!repo) return;
    await startExternalLaunch(
      "external-terminal",
      repo,
      "terminal",
      "external-terminal",
      "Open in terminal",
      () => api.openExternalTerminal(repo.repo_id),
    );
  }

  async function confirmForcePush() {
    if (!repository || !currentBranch || activeRepoMutationsDisabled) return;
    const repo = repository;
    const branch = currentBranch;
    pushMenuOpen = false;
    try {
      const remote = await api.pushRemote(repo.repo_id, branch);
      if (repository?.repo_id === repo.repo_id && currentBranch === branch) {
        forceConfirmation = { repoId: repo.repo_id, branch, remote };
      }
    } catch (failure) {
      showOperationError(repo, "force-push", `Force push ${safeRefLabel(branch)}`, failure);
    }
  }

  async function executeForcePush() {
    const confirmation = forceConfirmation;
    if (!confirmation) return;
    if (repository?.repo_id !== confirmation.repoId || currentBranch !== confirmation.branch) {
      forceConfirmation = null;
      return;
    }
    const repo = repository;
    try {
      const remote = await api.pushRemote(confirmation.repoId, confirmation.branch);
      if (remote !== confirmation.remote) {
        forceConfirmation = null;
        showOperationError(repo, "force-push", `Force push ${safeRefLabel(confirmation.branch)}`, {
          code: "push_target_changed",
          message: "The configured push remote changed; confirm the operation again",
        });
        return;
      }
      if (repository?.repo_id !== confirmation.repoId || currentBranch !== confirmation.branch) {
        forceConfirmation = null;
        return;
      }
      forceConfirmation = null;
      await runOperation("force-push", confirmation);
    } catch (failure) {
      forceConfirmation = null;
      showOperationError(repo, "force-push", `Force push ${safeRefLabel(confirmation.branch)}`, failure);
    }
  }

  async function runOperation(
    kind: "fetch" | "pull" | "push" | "force-push",
    expected?: { repoId: string; branch: string },
  ) {
    if (!repository || activeRepoMutationsDisabled) return;
    const repo = repository;
    if (expected && (repo.repo_id !== expected.repoId || currentBranch !== expected.branch)) return;
    const branch = expected?.branch ?? currentBranch;
    const label = safeRefLabel(kind === "force-push" ? `Force push ${branch ?? ""}` : `${kind[0].toUpperCase()}${kind.slice(1)}${kind === "push" ? ` ${branch ?? ""}` : ""}`);
    requestingRepoIds = [...new Set([...requestingRepoIds, repo.repo_id])];
    let enqueued = false;
    try {
      if (kind === "fetch") await api.fetch(repo.repo_id);
      else if (kind === "pull") await api.pull(repo.repo_id);
      else if (kind === "push" && branch) await api.push(repo.repo_id, branch);
      else if (kind === "force-push" && branch) await api.forcePush(repo.repo_id, branch);
      enqueued = true;
    } catch (failure) {
      showOperationError(repo, kind, label, failure);
    } finally {
      if (!enqueued) requestingRepoIds = requestingRepoIds.filter(repoId => repoId !== repo.repo_id);
    }
  }

  async function enqueueCustom(
    kind: string,
    label: string,
    enqueue: (repoId: string) => Promise<string>,
    allowDuringOperation = false,
    selectionIntent?: SelectionIntent,
  ) {
    if (!repository || activeRepoRunning || (operation !== null && !allowDuringOperation)) return;
    const repo = repository;
    label = safeRefLabel(label);
    const selectionPlan = selectionIntent && activePath
      ? createPendingSelection({
        repoId: repo.repo_id,
        path: activePath,
        jobKind: kind,
        selectionEpoch,
        beforeHead: refs.find(ref => ref.kind === "head" && ref.is_head)?.target ?? null,
        beforeGeneration: generation,
        intent: selectionIntent,
      })
      : null;
    if (selectionPlan) pendingSelections.set(repo.repo_id, selectionPlan);
    requestingRepoIds = [...new Set([...requestingRepoIds, repo.repo_id])];
    let enqueued = false;
    try {
      const jobId = await enqueue(repo.repo_id);
      enqueued = true;
      const current = pendingSelections.get(repo.repo_id);
      if (selectionPlan && current?.selectionEpoch === selectionPlan.selectionEpoch) {
        pendingSelections.set(repo.repo_id, pendingSelectionJobId(current, jobId));
      }
    } catch (failure) {
      const current = pendingSelections.get(repo.repo_id);
      if (selectionPlan && current?.selectionEpoch === selectionPlan.selectionEpoch) {
        pendingSelections.delete(repo.repo_id);
      }
      showOperationError(repo, kind, label, failure);
    } finally {
      if (!enqueued) requestingRepoIds = requestingRepoIds.filter(repoId => repoId !== repo.repo_id);
    }
  }

  function showContextMenu(event: MouseEvent, target: MenuTarget) {
    event.preventDefault();
    event.stopPropagation();
    contextMenu = { x: event.clientX, y: event.clientY, target };
    labelPopup = null;
    inlinePrompt = null;
    remoteCheckoutPrompt = null;
  }

  function showHiddenLabels(event: Event, labels: CommitRefLabel[]) {
    event.preventDefault();
    event.stopPropagation();
    const bounds = (event.currentTarget as HTMLElement).getBoundingClientRect();
    contextMenu = null;
    labelPopup = { x: bounds.left, y: bounds.bottom + 2, labels };
  }

  function activateHiddenLabel(id: string, event: Event) {
    const ref = labelPopup?.labels[Number(id)]?.refs[0];
    if (ref) doubleClickRef(event, ref);
    labelPopup = null;
  }

  function showHiddenLabelMenu(id: string, event: MouseEvent) {
    event.preventDefault();
    const refs = labelPopup?.labels[Number(id)]?.refs;
    if (refs?.length) {
      showContextMenu(event, refs.length > 1
        ? { kind: "ref-group", refs }
        : { kind: "ref", ref: refs[0] });
    }
  }

  function showWorktreeContextMenu(event: MouseEvent, file: FileChange, staged: boolean) {
    const paths = !staged && selectedWorktreeFiles.includes(file.path)
      ? selectedWorktreeFiles.filter(path => unstagedFiles.some(candidate => candidate.path === path))
      : [file.path];
    showContextMenu(event, { kind: "worktree", file, staged, paths });
  }

  function counterpartFor(ref: RefInfo) {
    if (ref.kind === "local") {
      return refs.find(candidate => candidate.kind === "remote" && candidate.name.endsWith(`/${ref.name}`));
    }
    if (ref.kind === "remote") {
      const branch = ref.name.slice(ref.name.indexOf("/") + 1);
      return refs.find(candidate => candidate.kind === "local" && candidate.name === branch);
    }
    return undefined;
  }

  function startRemoteCheckout(ref: RefInfo, event?: Event) {
    const local = counterpartFor(ref);
    if (local && local.target !== ref.target) {
      const bounds = event?.currentTarget instanceof HTMLElement
        ? event.currentTarget.getBoundingClientRect()
        : { left: 24, bottom: 120 };
      remoteCheckoutPrompt = { local, remote: ref, x: bounds.left, y: bounds.bottom };
      return;
    }
    void enqueueCustom(
      "checkout-remote",
      `Checkout ${safeRefLabel(ref.name)}`,
      repoId => api.checkoutRemote(repoId, ref.name),
      false,
      { kind: "head" },
    );
  }

  function doubleClickRef(event: Event, ref: RefInfo) {
    event.preventDefault();
    if (ref.kind === "local" && !ref.is_head) {
      void enqueueCustom(
        "checkout",
        `Checkout ${safeRefLabel(ref.name)}`,
        repoId => api.checkoutLocal(repoId, ref.name),
        false,
        { kind: "head" },
      );
    } else if (ref.kind === "remote") {
      startRemoteCheckout(ref, event);
    }
  }

  function startInlinePrompt(kind: "create" | "rename", target: MenuTarget) {
    const source = target.kind === "ref" ? target.ref : undefined;
    const bounds = contextMenu;
    inlinePrompt = {
      kind,
      x: bounds?.x ?? 100,
      y: bounds?.y ?? 100,
      ref: source,
      oid: target.kind === "commit" ? target.oid : source?.target ?? "",
      name: kind === "rename" ? source?.name ?? "" : "new-branch",
      checkout: true,
      message: "",
    };
  }

  async function submitInlinePrompt(event: SubmitEvent) {
    event.preventDefault();
    const prompt = inlinePrompt;
    if (!prompt || !repository) return;
    const validation = validateBranchName(prompt.name);
    if (validation) {
      inlinePrompt = { ...prompt, message: validation };
      return;
    }
    inlinePrompt = null;
    if (prompt.kind === "create") {
      await enqueueCustom("create-branch", `Create branch ${safeRefLabel(prompt.name)}`, repoId =>
        api.createBranch(repoId, prompt.name, prompt.oid, prompt.checkout),
        false,
        prompt.checkout ? { kind: "head" } : undefined,
      );
    } else if (prompt.ref?.kind === "local") {
      await enqueueCustom("rename-branch", `Rename ${safeRefLabel(prompt.ref.name)}`, repoId =>
        api.renameBranch(repoId, prompt.ref!.name, prompt.name),
      );
    }
  }

  function remoteBranchParts(ref: RefInfo) {
    const separator = ref.name.indexOf("/");
    return separator < 0
      ? null
      : { remote: ref.name.slice(0, separator), branch: ref.name.slice(separator + 1) };
  }

  async function selectContextMenuItem(id: string) {
    const menu = contextMenu;
    const target = menu?.target;
    if (target?.kind === "ref-group") {
      const index = Number(id.slice("ref:".length));
      const ref = id.startsWith("ref:") ? target.refs[index] : undefined;
      if (ref && menu) contextMenu = { ...menu, target: { kind: "ref", ref } };
      return;
    }
    contextMenu = null;
    if (!target || !repository) return;
    if (target.kind === "worktree") {
      if (id === "stage-file") await runStage([target.file.path]);
      else if (id === "unstage-file") await runUnstage([target.file.path]);
      else if (id === "discard-file") await requestDiscard(target.paths);
      else if (id === "copy-path") await navigator.clipboard.writeText(target.file.path).catch(() => {});
      else if (id === "open-file-in-vscode") await api.openInVSCode(repository.repo_id).catch(failure => {
        showOperationError(repository!, "open-in-vscode", "Open in VSCode", failure);
      });
      return;
    }
    if (target.kind === "stash") {
      const { stash } = target;
      if (id === "stash-apply") {
        await runStashTarget(stash, "apply");
      } else if (id === "stash-pop-at") {
        await runStashTarget(stash, "pop");
      } else if (id === "stash-drop" && window.confirm(`Drop stash '${stash.message}'?`)) {
        await enqueueCustom("stash-drop", `Drop stash ${stash.index}`, repoId =>
          api.stashDrop(repoId, stash.oid),
        );
      }
      return;
    }
    if (target.kind === "commit") {
      if (id === "checkout-commit" && window.confirm(`Checkout commit ${target.oid.slice(0, 7)} in detached HEAD?`)) {
        await enqueueCustom("checkout-commit", `Checkout commit ${target.oid.slice(0, 7)}`, repoId =>
          api.checkoutCommit(repoId, target.oid),
          false,
          { kind: "commit", oid: target.oid },
        );
      } else if (id === "create-branch") {
        startInlinePrompt("create", target);
      } else if (id === "cherry-pick") {
        await runHistoryOperation(
          "cherry-pick",
          target.oid,
          `Cherry-pick ${target.oid.slice(0, 7)}`,
          repoId => api.cherryPick(repoId, target.oid),
          { kind: "head" },
        );
      } else if (id === "cherry-pick-no-commit") {
        await runHistoryOperation(
          "cherry-pick-no-commit",
          target.oid,
          `Cherry-pick changes from ${target.oid.slice(0, 7)}`,
          repoId => api.cherryPickNoCommit(repoId, target.oid),
          { kind: "wip" },
        );
      } else if (id === "revert-commit") {
        await runHistoryOperation(
          "revert",
          target.oid,
          `Revert ${target.oid.slice(0, 7)}`,
          repoId => api.revert(repoId, target.oid),
          { kind: "head" },
        );
      } else if (id === "revert-no-commit") {
        await runHistoryOperation(
          "revert-no-commit",
          target.oid,
          `Revert changes from ${target.oid.slice(0, 7)}`,
          repoId => api.revertNoCommit(repoId, target.oid),
          { kind: "wip" },
        );
      } else if (id === "reset-soft" || id === "reset-mixed" || id === "reset-hard") {
        const mode = id.slice("reset-".length) as "soft" | "mixed" | "hard";
        const expectedHead = refs.find(ref => ref.is_head && ref.target)?.target;
        if (!expectedHead) return;
        if (mode === "hard" && !window.confirm(
          `Hard reset ${currentBranch ? safeRefLabel(currentBranch) : "HEAD"} to ${target.oid.slice(0, 7)}? Uncommitted changes will be lost.`,
        )) return;
        await enqueueCustom(`reset-${mode}`, `Reset ${currentBranch ? safeRefLabel(currentBranch) : "HEAD"} to ${target.oid.slice(0, 7)} (${mode})`, repoId =>
          api.resetCurrent(repoId, target.oid, mode, expectedHead),
        );
      } else if (id === "copy-commit") {
        await navigator.clipboard.writeText(target.oid).catch(() => {});
      }
      return;
    }
    const ref = target.ref;
    const local = ref.kind === "local" ? ref : counterpartFor(ref);
    const remote = ref.kind === "remote" ? ref : counterpartFor(ref);
    if (id === "merge-into-current" && (ref.kind === "local" || ref.kind === "remote")) {
      await runHistoryOperation(
        "merge",
        ref.name,
        `Merge ${safeRefLabel(ref.name)} into ${currentBranch ? safeRefLabel(currentBranch) : "current branch"}`,
        repoId => api.mergeIntoCurrent(repoId, ref.name),
        { kind: "head" },
      );
    } else if (id === "rebase-current-onto" && (ref.kind === "local" || ref.kind === "remote")) {
      await runHistoryOperation(
        "rebase",
        ref.name,
        `Rebase ${currentBranch ? safeRefLabel(currentBranch) : "current branch"} onto ${safeRefLabel(ref.name)}`,
        repoId => api.rebaseCurrentOnto(repoId, ref.name),
        { kind: "head" },
      );
    } else if (id === "checkout") {
      if (ref.kind === "local") {
        await enqueueCustom(
          "checkout",
          `Checkout ${safeRefLabel(ref.name)}`,
          repoId => api.checkoutLocal(repoId, ref.name),
          false,
          { kind: "head" },
        );
      } else if (ref.kind === "remote") {
        startRemoteCheckout(ref);
      }
    } else if (id === "create-branch" && ref.target) {
      startInlinePrompt("create", target);
    } else if (id === "rename" && ref.kind === "local") {
      startInlinePrompt("rename", target);
    } else if (id === "pull" && ref.kind === "local") {
      await runHistoryOperation(
        "pull",
        ref.name,
        `Pull ${safeRefLabel(ref.name)}`,
        repoId => api.pull(repoId),
      );
    } else if (id === "push" && ref.kind === "local") {
      await enqueueCustom("push", `Push ${safeRefLabel(ref.name)}`, repoId => api.push(repoId, ref.name));
    } else if (id === "delete-local" && ref.kind === "local") {
      if (window.confirm(`Delete local branch '${safeRefLabel(ref.name)}'?`)) {
        await enqueueCustom("delete-local", `Delete local branch ${safeRefLabel(ref.name)}`, repoId => api.deleteLocal(repoId, ref.name, false));
      }
    } else if (id === "delete-remote" && ref.kind === "remote") {
      const parts = remoteBranchParts(ref);
      if (parts && window.confirm(`Delete remote branch '${safeRefLabel(ref.name)}'?`)) {
        await enqueueCustom("delete-remote", `Delete remote branch ${safeRefLabel(ref.name)}`, repoId =>
          api.deleteRemote(repoId, parts.remote, parts.branch),
        );
      }
    } else if (id === "delete-both" && local && remote) {
      const parts = remoteBranchParts(remote);
      if (parts && window.confirm(`Delete local branch '${safeRefLabel(local.name)}' and remote branch '${safeRefLabel(remote.name)}'?`)) {
        await enqueueCustom("delete-local-and-remote", `Delete local and remote branch ${safeRefLabel(local.name)}`, repoId =>
          api.deleteLocalAndRemote(repoId, local.name, parts.remote, parts.branch),
        );
      }
    } else if (id === "reset-remote" && local && remote?.target && local.target) {
      if (window.confirm(`Reset local branch '${safeRefLabel(local.name)}' to remote branch '${safeRefLabel(remote.name)}'?`)) {
        await enqueueCustom("reset-local-to-remote", `Reset ${safeRefLabel(local.name)} to ${safeRefLabel(remote.name)}`, repoId =>
          api.resetLocalToRemote(repoId, local.name, remote.name, local.target!),
        );
      }
    } else if (id === "copy") {
      await navigator.clipboard.writeText(ref.name).catch(() => {});
    }
  }

  async function followUpAction(action: JobAction, entry: SnackbarEntry) {
    if (action.kind === "pull_after_push_rejection") {
      const target = tabs.find(tab => tab.repository?.repo_id === entry.repo_id)?.repository;
      if (!target || runningRepoIds.includes(target.repo_id) || requestingRepoIds.includes(target.repo_id)) return;
      snackbarStore.dismiss(entry.job_id);
      requestingRepoIds = [...new Set([...requestingRepoIds, target.repo_id])];
      try {
        await api.pull(target.repo_id);
      } catch (failure) {
        showOperationError(target, "pull", "Pull", failure);
      } finally {
        requestingRepoIds = requestingRepoIds.filter(repoId => repoId !== target.repo_id);
      }
    } else if (action.kind === "focus_conflict_banner") {
      conflictBannerElement?.focus();
      conflictBannerElement?.scrollIntoView({ block: "center", behavior: "smooth" });
    } else if (action.kind === "pop_stash") {
      const oid = String(action.payload?.oid ?? "");
      const tab = tabs.find(item => item.repository?.repo_id === entry.repo_id);
      const stash = tab?.stashes.find(item => item.oid === oid);
      if (stash && repository?.repo_id === entry.repo_id) {
        await runStashTarget(stash, "pop");
      } else if (oid) {
        try {
          await api.stashPop(entry.repo_id, oid);
        } catch (failure) {
          showOperationError(
            tab?.repository ?? { repo_id: entry.repo_id, name: entry.repo_name } as Repository,
            "stash-pop",
            "Pop stash",
            failure,
          );
        }
      }
    } else if (action.kind === "undo_discard") {
      const stashes = Array.isArray(action.payload?.stashes)
        ? action.payload.stashes.filter((stash): stash is string =>
          typeof stash === "string" && /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/i.test(stash),
        )
        : [];
      const patches = Array.isArray(action.payload?.patches)
        ? action.payload.patches.filter((patch): patch is string =>
          typeof patch === "string" && /^[0-9a-f]{16,64}$/i.test(patch),
        )
        : [];
      const target = tabs.find(tab => tab.repository?.repo_id === entry.repo_id)?.repository;
      if (!target || (!stashes.length && !patches.length)) {
        snackbarStore.dismiss(entry.job_id);
        return;
      }
      if (runningRepoIds.includes(target.repo_id) || requestingRepoIds.includes(target.repo_id)) return;
      snackbarStore.dismiss(entry.job_id);
      requestingRepoIds = [...new Set([...requestingRepoIds, target.repo_id])];
      try {
        await api.undoDiscard(target.repo_id, stashes, patches);
      } catch (failure) {
        showOperationError(target, "discard-undo", "Undo discard", failure);
      } finally {
        requestingRepoIds = requestingRepoIds.filter(repoId => repoId !== target.repo_id);
      }
    } else if (action.kind === "push") {
      const branch = String(action.payload?.branch ?? "");
      const target = tabs.find(tab => tab.repository?.repo_id === entry.repo_id)?.repository;
      if (branch && target) {
        requestingRepoIds = [...new Set([...requestingRepoIds, target.repo_id])];
        try {
          await api.push(target.repo_id, branch);
        } catch (failure) {
          showOperationError(target, "push", `Push ${safeRefLabel(branch)}`, failure);
        } finally {
          requestingRepoIds = requestingRepoIds.filter(repoId => repoId !== target.repo_id);
        }
      }
    } else if (action.kind === "open_in_vscode") {
      const repo = tabs.find(tab => tab.repository?.repo_id === entry.repo_id)?.repository;
      if (repo) {
        await startExternalLaunch(
          "vscode",
          repo,
          "VSCode",
          "open-in-vscode",
          action.label,
          () => api.openInVSCode(repo.repo_id),
        );
      } else {
        try {
          await api.openInVSCode(entry.repo_id);
        } catch (failure) {
          error = nativeError(failure);
        }
      }
    } else if (action.kind === "force_delete") {
      const branch = String(action.payload?.branch ?? "");
      if (branch && repository?.repo_id === entry.repo_id) {
        const remote = action.payload?.remote ? String(action.payload.remote) : undefined;
        const remoteBranch = action.payload?.remote_branch ? String(action.payload.remote_branch) : undefined;
        await enqueueCustom("delete-local", `Force delete local branch ${branch}`, async repoId => {
          const jobId = await api.deleteLocal(repoId, branch, true);
          if (remote && remoteBranch) await api.deleteRemote(repoId, remote, remoteBranch);
          return jobId;
        });
      }
    } else if (action.kind === "stash_and_retry") {
      const targetKind = String(action.payload?.target_kind ?? "");
      const target = String(action.payload?.target ?? "");
      if (targetKind && target && repository?.repo_id === entry.repo_id) {
        await enqueueCustom("stash-and-checkout", action.label, repoId =>
          api.stashAndCheckout(repoId, targetKind, target),
          false,
          { kind: "head" },
        );
      }
    }
  }

  function openStashPrompt() {
    stashName = "";
    stashPopover = !stashPopover;
  }

  function cancelStashPrompt() {
    stashPopover = false;
    stashName = "";
  }

  async function submitStashPrompt(event: SubmitEvent) {
    event.preventDefault();
    if (!repository) return;
    const message = stashName;
    stashPopover = false;
    stashName = "";
    await enqueueCustom("stash", "Stash changes", repoId =>
      api.stashPush(repoId, stashIncludeUntracked, message),
    );
  }

  async function runStashTarget(stash: StashInfo, action: "apply" | "pop") {
    if (!repository) return;
    if (worktreeStatus && hasWorktreeChanges(worktreeStatus)) {
      stashTargetPrompt = { repoId: repository.repo_id, stash, action, name: "" };
      return;
    }
    await enqueueCustom(
      action === "apply" ? "stash-apply" : "stash-pop",
      `${action === "apply" ? "Apply" : "Pop"} stash ${stash.index}`,
      repoId => action === "apply"
        ? api.stashApply(repoId, stash.oid)
        : api.stashPop(repoId, stash.oid),
    );
  }

  async function submitStashTargetPrompt(event: SubmitEvent) {
    event.preventDefault();
    const prompt = stashTargetPrompt;
    if (!prompt || repository?.repo_id !== prompt.repoId) {
      stashTargetPrompt = null;
      return;
    }
    stashTargetPrompt = null;
    await enqueueCustom(
      prompt.action === "apply" ? "stash-apply" : "stash-pop",
      `${prompt.action === "apply" ? "Apply" : "Pop"} stash ${prompt.stash.index}`,
      repoId => api.stashWithTarget(repoId, prompt.stash.oid, prompt.action === "pop", prompt.name),
    );
  }

  function requestStashContinue(
    kind: string,
    target: string,
    label: string,
    selectionIntent?: SelectionIntent,
  ) {
    if (!repository || hasUnmergedConflicts || !worktreeStatus || !hasWorktreeChanges(worktreeStatus)) return false;
    stashContinuePrompt = {
      repoId: repository.repo_id,
      kind,
      target,
      label,
      name: `Before ${kind} ${target}`,
      selectionIntent,
    };
    return true;
  }

  async function runHistoryOperation(
    kind: string,
    target: string,
    label: string,
    enqueue: (repoId: string) => Promise<string>,
    selectionIntent?: SelectionIntent,
  ) {
    if (requestStashContinue(kind, target, label, selectionIntent)) return;
    await enqueueCustom(kind, label, enqueue, false, selectionIntent);
  }

  async function submitStashContinuePrompt() {
    const prompt = stashContinuePrompt;
    if (!prompt || repository?.repo_id !== prompt.repoId) {
      stashContinuePrompt = null;
      return;
    }
    stashContinuePrompt = null;
    await enqueueCustom(prompt.kind, prompt.label, repoId =>
      api.stashAndContinue(repoId, prompt.kind, prompt.target, prompt.name),
      false,
      prompt.selectionIntent,
    );
  }

  async function runResolveConflicts(action: "resolve" | "undo") {
    if (!repository) return;
    await enqueueCustom(
      action === "resolve" ? "resolve-conflicts" : "undo-conflicts",
      action === "resolve" ? "Mark conflicts resolved" : "Undo conflicted changes",
      repoId => action === "resolve"
        ? api.resolveConflicts(repoId)
        : api.undoConflicts(repoId),
    );
  }

  async function runStashPop() {
    const newest = stashes[0];
    if (newest) await runStashTarget(newest, "pop");
  }

  async function runOperationControl(action: "continue" | "skip" | "abort") {
    if (!repository || !operation || activeRepoRunning) return;
    const kind = operation.kind;
    if (action === "skip" && kind !== "rebase" && kind !== "cherry-pick") return;
    const fn = action === "continue"
      ? api.continueOperation
      : action === "abort"
        ? api.abortOperation
        : api.skipOperation;
    await enqueueCustom(
      `${action}-${kind}`,
      `${action[0].toUpperCase()}${action.slice(1)} ${kind}`,
      repoId => fn(repoId, kind),
      true,
    );
  }

  async function openRepositoryInVSCode() {
    if (!repository) return;
    const repo = repository;
    await startExternalLaunch(
      "vscode",
      repo,
      "VSCode",
      "open-in-vscode",
      "Open in VSCode",
      () => api.openInVSCode(repo.repo_id),
    );
  }

  async function handleUpdateAction(update: UpdateSnackbarEntry) {
    if (!update.can_install) {
      try {
        await api.openReleasePage();
      } catch (failure) {
        updateStore.failed(nativeError(failure).message);
      }
      return;
    }
    updateStore.startInstall();
    try {
      await api.installUpdate();
    } catch (failure) {
      updateStore.failed(nativeError(failure).message);
    }
  }

  onMount(() => {
    let unlistenChanged: (() => void) | undefined;
    let unlistenError: (() => void) | undefined;
    let unlistenOpenPath: (() => void) | undefined;
    let unlistenVisibility: (() => void) | undefined;
    let unlistenLaunchExited: (() => void) | undefined;
    let unlistenWorktree: (() => void) | undefined;
    windowVisible = document.visibilityState === "visible";
    const onDocumentVisibility = () => updateWindowVisibility(document.visibilityState === "visible");
    const onWindowFocus = () => {
      scheduleAutoFetch("window_focused");
      scheduleWorktreeRefresh();
    };
    const onWindowBlur = stopLaunchSpinners;
    document.addEventListener("visibilitychange", onDocumentVisibility);
    window.addEventListener("focus", onWindowFocus);
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("resize", onColumnWindowResize);
    const unsubscribeLaunchSpinner = launchSpinner.subscribe(buttons => {
      const appNames = { ...launchSpinnerAppNames };
      for (const button of ["external-terminal", "vscode", "launch"] as const) {
        if (launchSpinningButtons.has(button) && !buttons.has(button)) delete appNames[button];
      }
      launchSpinnerAppNames = appNames;
      launchSpinningButtons = buttons;
    });
    let unlistenJobStarted: (() => void) | undefined;
    let unlistenJobFinished: (() => void) | undefined;
    let unlistenJobProgress: (() => void) | undefined;
    let unlistenUpdateFound: (() => void) | undefined;
    let unlistenUpdateProgress: (() => void) | undefined;
    let unlistenUpdateWaitingForPassword: (() => void) | undefined;
    let unlistenUpdateError: (() => void) | undefined;
    void onRepoChanged(event => { void refreshRepository(event); }).then(unlisten => {
      if (disposed) unlisten();
      else unlistenChanged = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onWorktreeChanged(event => {
      const owner = tabs.find(tab => tab.repository?.repo_id === event.repo_id);
      if (owner && owner.repository?.repo_id === repository?.repo_id && windowVisible) scheduleWorktreeRefresh();
      else if (owner) owner.worktreeStatus = null;
    }).then(unlisten => {
      if (disposed) unlisten();
      else unlistenWorktree = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onJobStarted(startJob).then(unlisten => {
      if (disposed) unlisten();
      else unlistenJobStarted = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onJobFinished(finishJob).then(unlisten => {
      if (disposed) unlisten();
      else unlistenJobFinished = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onJobProgress(updateJobProgress).then(unlisten => {
      if (disposed) unlisten();
      else unlistenJobProgress = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onExternalLaunchExited(reportExternalLaunchExit).then(unlisten => {
      if (disposed) unlisten();
      else unlistenLaunchExited = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onUpdateFound(update => { updateStore.found(update); }).then(unlisten => {
      if (disposed) unlisten();
      else unlistenUpdateFound = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onUpdateProgress(progress => { updateStore.progress(progress); }).then(unlisten => {
      if (disposed) unlisten();
      else unlistenUpdateProgress = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onUpdateWaitingForPassword(() => { updateStore.waitingForPassword(); }).then(unlisten => {
      if (disposed) unlisten();
      else unlistenUpdateWaitingForPassword = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onUpdateError(event => { updateStore.failed(event.message); }).then(unlisten => {
      if (disposed) unlisten();
      else unlistenUpdateError = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void onRepoError(reportRepositoryError).then(unlisten => {
      if (disposed) unlisten();
      else unlistenError = unlisten;
    }).catch(failure => { error = nativeError(failure); });
    void Promise.all([
      onOpenPath(path => { void openTabPath(path, true); }),
      onWindowVisibility(updateWindowVisibility),
    ]).then(async ([unlistenOpen, unlistenWindow]) => {
      if (disposed) {
        unlistenOpen();
        unlistenWindow();
        return;
      }
      unlistenOpenPath = unlistenOpen;
      unlistenVisibility = unlistenWindow;
      if (desktop) {
        await api.frontendReady();
        updateWindowVisibility(await api.windowVisible());
      }
    }).catch(failure => { error = nativeError(failure); });
    const observer = new ResizeObserver(() => {
      if (viewport.clientHeight > 0) viewportHeight = viewport.clientHeight;
    });
    observer.observe(viewport);
    viewportHeight = viewport.clientHeight;
    onColumnWindowResize();
    if (desktop) void restoreConfig();
    return () => {
      disposed = true;
      clearTimeout(persistTimer);
      clearTimeout(columnSaveTimer);
      clearTimeout(refsSaveTimer);
      clearTimeout(graphSaveTimer);
      cancelAnimationFrame(graphDragFrame);
      unlistenChanged?.();
      unlistenError?.();
      unlistenOpenPath?.();
      unlistenVisibility?.();
      unlistenLaunchExited?.();
      unlistenWorktree?.();
      document.removeEventListener("visibilitychange", onDocumentVisibility);
      window.removeEventListener("focus", onWindowFocus);
      window.removeEventListener("blur", onWindowBlur);
      window.removeEventListener("resize", onColumnWindowResize);
      unsubscribeLaunchSpinner();
      clearTimeout(worktreeRefreshTimer);
      autoFetchDebouncer.cancel();
      unlistenJobStarted?.();
      unlistenJobFinished?.();
      unlistenJobProgress?.();
      unlistenUpdateFound?.();
      unlistenUpdateProgress?.();
      unlistenUpdateWaitingForPassword?.();
      unlistenUpdateError?.();
      observer.disconnect();
      if (columnDragFrame) cancelAnimationFrame(columnDragFrame);
      cancelAnimationFrame(refsDragFrame);
      workspaceElement?.classList.remove("is-resizing-columns");
      ++epoch; ++selectionEpoch;
      for (const tab of tabs) {
        if (tab.repository) void api.close(tab.repository.repo_id).catch(() => {});
      }
    };
  });
</script>

<svelte:window onkeydown={handleShortcut} />
<svelte:head><title>{pullsActive ? "Pull requests · Gitreal" : repository ? `${repository.name} · Gitreal` : "Gitreal — Repository explorer"}</title></svelte:head>

<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (The focusable separator supports pointer and keyboard resizing.) -->
<div
  bind:this={workspaceElement}
  class="workspace"
  class:diff-open={fileDiffSource !== null}
  class:terminal-open={terminalPanelOpen}
  class:pulls-open={pullsActive}
  style:--sidebar-width="{columnWidths.sidebar}px"
  style:--details-width="{columnWidths.details}px"
  style:--terminal-panel-height="{terminalPanelHeight}px"
>
  <header class="topbar">
    <div class="brand"><span class="brand-mark">⑂</span> gitreal<span class="brand-caption">REPOSITORY EXPLORER</span></div>
    {#if repository && !hasRemotes && !pullsActive}
      <button class="publish-github-button" onclick={() => { githubDialogMode = "publish"; }}>Publish to GitHub…</button>
    {/if}
    {#if activeRepoRunning}<div class="job-indicator"><span class="snackbar-spinner"></span> Git operation running</div>{/if}
  </header>

  <Tabs
    {tabs}
    activePath={pullsActive ? null : activePath}
    {pullsActive}
    onPulls={openPulls}
    {backgroundFetchingRepoIds}
    {knownRepos}
    onFocus={focusTab}
    onClose={closeRepositoryTab}
    onOpenKnown={(path) => openTabPath(path, true)}
    onOpenFolder={chooseRepository}
    onOpenGithub={(mode) => { githubDialogMode = mode; }}
    onCycle={cycleTabsInOrder}
  />

  <div class="file-diff-main">
    {#if fileDiffSource}
      {#if FileDiffViewComponent}
        <FileDiffViewComponent
          diff={fileDiff}
          path={fileDiffPath ?? "File diff"}
          oldPath={fileDiffOldPath}
          sourceLabel={fileDiffSourceLabel}
          sourceKey={fileDiffSourceKey}
          highlightingEnabled={diffHighlighting}
          loading={fileDiffLoading}
          error={fileDiffError}
          onClose={closeFileDiff}
          onHighlightingChange={setDiffHighlighting}
          onShowAnyway={() => {
            if (fileDiff && fileDiffSource) {
              void openFileDiff(fileDiff.path, fileDiffSource, fileDiff.old_path, true);
            }
          }}
        />
      {:else if fileDiffError}
        <div class="file-diff-view"><div class="file-diff-message" role="alert">{safeRefLabel(fileDiffError)}</div></div>
      {:else}
        <div class="file-diff-view"><div class="file-diff-message" role="status">Loading file diff…</div></div>
      {/if}
    {/if}
  </div>

  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (The focusable separator supports pointer and keyboard resizing.) -->
  <div
    class="column-splitter sidebar-splitter"
    role="separator"
    aria-orientation="vertical"
    aria-label="Resize sidebar"
    aria-controls="sidebar-panel"
    aria-valuenow={columnWidths.sidebar}
    aria-valuemin={160}
    aria-valuemax={sidebarWidthMaximum()}
    aria-disabled={!columnsInitialized}
    tabindex={columnsInitialized ? 0 : -1}
    onpointerdown={(event) => startColumnDrag(event, "sidebar")}
    onpointermove={moveColumnDrag}
    onpointerup={finishColumnDrag}
    onpointercancel={finishColumnDrag}
    onlostpointercapture={finishColumnDrag}
    ondblclick={() => resetWorkspaceColumn("sidebar")}
    onkeydown={(event) => handleColumnKeydown(event, "sidebar")}
  ></div>
  <aside id="sidebar-panel" class="sidebar">
    <div class="repository-block">
      <span class="eyebrow">WORKSPACE</span>
      <h1 title={repository?.path ?? activeTab?.path}><span class="repo-icon">▣</span> {repository?.name ?? activeTab?.name ?? "No repository"}</h1>
      <p title={repository?.path}>{repository?.path ?? "Your history, in perspective."}</p>
    </div>
    <div class="sidebar-heading">REFERENCES <span>{refs.length}</span></div>
    <label class="filter"><span aria-hidden="true">⌕</span><input aria-label="Filter references" placeholder="Filter references…" bind:value={filter} disabled={!repository} /></label>
    <nav aria-label="Repository references">
      {#each groups as group}
        {@const items = filtered.filter(ref => ref.kind === group.kind || (group.kind === "local" && ref.kind === "head"))}
        <section class="ref-group">
          <button class="group-toggle" aria-expanded={!collapsed[group.kind]} onclick={() => { collapsed[group.kind] = !collapsed[group.kind]; }}>
            <span class:closed={collapsed[group.kind]} class="chevron">⌄</span><span class="group-icon">{group.icon}</span>{group.label}<span class="count">{items.length}</span>
          </button>
          {#if !collapsed[group.kind]}
            <VirtualList {items} maxHeight={216}>
              {#snippet children(ref)}
                <button class="ref-item" class:current={ref.is_head}
                  title={safeRefLabel(ref.upstream ? `${ref.full_name} · upstream ${ref.upstream}${ref.upstream_gone ? " (gone)" : ""}` : ref.full_name)}
                  disabled={!ref.target}
                  onclick={() => { if (ref.target) void selectCommit(ref.target); }}
                  ondblclick={(event) => doubleClickRef(event, ref)}
                  oncontextmenu={(event) => showContextMenu(event, { kind: "ref", ref })}>
                  <span class="ref-line" aria-hidden="true">{refIcon(ref.kind)}</span><span class="truncate">{safeRefLabel(ref.kind === "remote" ? ref.name.slice(ref.name.indexOf("/") + 1) : ref.name)}</span>
                  {#if ref.kind === "local" && ref.upstream_gone}<span class="upstream-gone">gone</span>{/if}
                  {#if ref.kind === "local"}
                    {@const badge = formatAheadBehind(ref.ahead, ref.behind, ref.truncated)}
                    {#if badge}<span class="upstream-counts" title={ref.truncated ? "Upstream counts truncated at 10,000 commits" : safeRefLabel(`Upstream ${ref.upstream ?? ""}`)}>{badge}</span>{/if}
                  {/if}
                  {#if ref.is_head}<span class="head-dot" title="HEAD"></span>{/if}
                </button>
              {/snippet}
            </VirtualList>
            {#if items.length === 0}<p class="no-refs">{filter ? "No matching references" : `No ${group.label.toLowerCase()}`}</p>{/if}
          {/if}
        </section>
      {/each}
      <section class="ref-group stash-group">
        <button class="group-toggle" aria-expanded={!collapsed.stashes} onclick={() => { collapsed.stashes = !collapsed.stashes; }}>
          <span class:closed={collapsed.stashes} class="chevron">⌄</span><span class="group-icon">▱</span>Stashes<span class="count">{stashes.length}</span>
        </button>
        {#if !collapsed.stashes}
          {#if stashes.length}
            <VirtualList items={stashes} maxHeight={216}>
              {#snippet children(stash)}
                <button class="ref-item stash-item" class:selected-stash={selected === stash.oid}
                  title={`${stash.branch ? `Branch: ${stash.branch} · ` : ""}${stash.message} · ${new Date(stash.timestamp * 1000).toLocaleString()}`}
                  disabled={!repository}
                  onclick={() => { void selectCommit(stash.oid); }}
                  oncontextmenu={(event) => showStashContextMenu(event, stash)}>
                  <span class="ref-line" aria-hidden="true">▱</span>
                  <span class="truncate">{stash.message}</span>
                  <span class="stash-date">{formatRelativeDate(stash.timestamp)}</span>
                </button>
              {/snippet}
            </VirtualList>
          {:else}
            <p class="no-refs">No stashes</p>
          {/if}
        {/if}
      </section>
    </nav>
    <div class="sidebar-bottom"><span class="status-dot"></span> Git on disk is source of truth.<small>Watching Git metadata · No polling</small></div>
  </aside>

  <main class="history" bind:this={historyElement} style:--refs-width="{refsWidth}px" style:--graph-width="{graphWidth}px">
    <div class="history-toolbar">
      <div><span class="eyebrow">REPOSITORY HISTORY</span><h2>{repository ? safeRefLabel(head) : "Commit graph"}<span class="snapshot">LIVE</span></h2></div>
      <div class="history-actions">
        <button disabled={!repository} title="Search commit messages (Ctrl/Cmd+F)" onclick={() => { void openSearch(); }}>Search</button>
        <span class="commit-count">{initialLoaded ? commitCount.toLocaleString() : "—"} <span>commits</span></span>
        <div class="operation-toolbar">
          <div class="stash-menu">
            <button disabled={!repository || activeRepoMutationsDisabled} onclick={openStashPrompt}>Stash</button>
            {#if stashPopover}
              <form class="stash-popover" onsubmit={submitStashPrompt} onkeydown={(event) => {
                if (event.key === "Escape") { event.preventDefault(); cancelStashPrompt(); }
              }}>
                <label>Stash name<input bind:value={stashName} placeholder="WIP" /></label>
                <label><input type="checkbox" bind:checked={stashIncludeUntracked} /> Include untracked files</label>
                <div><button type="button" onclick={cancelStashPrompt}>Cancel</button><button type="submit" disabled={!repository || activeRepoMutationsDisabled}>Stash changes</button></div>
              </form>
            {/if}
          </div>
          <button disabled={!repository || !stashes.length || activeRepoMutationsDisabled} onclick={() => { void runStashPop(); }}>Pop</button>
          <div class="launch-control">
            <div class="launch-button-group">
              <button class="launch-button"
                disabled={!repository || launchBusy || launchStartingButtons.has("launch") || launchSpinningButtons.has("launch")}
                title={launchStartingButtons.has("launch") || launchSpinningButtons.has("launch")
                  ? `Opening ${launchSpinnerAppNames.launch ?? "external terminal"}…`
                  : repository ? launchCommands[repository.path] ?? "Set up launch command" : "Set up launch command"}
                onclick={() => { void requestLaunch(); }}>
                {#if launchStartingButtons.has("launch") || launchSpinningButtons.has("launch")}
                  <span class="launch-spinner" aria-hidden="true"></span>
                {:else}🚀{/if} Launch
              </button>
              <button class="push-menu-toggle" aria-label="Launch options" aria-expanded={launchMenuOpen}
                disabled={!repository || launchBusy} onclick={() => { launchMenuOpen = !launchMenuOpen; }}>⌄</button>
            </div>
            {#if launchMenuOpen}
              <div class="push-menu-panel launch-menu-panel">
                <button onclick={() => { void requestLaunch("edit"); }}>Edit launch command…</button>
                <button onclick={() => { void requestLaunch("reset"); }}>Reset to detected</button>
              </div>
            {/if}
            {#if launchPopover && repository?.repo_id === launchPopover.repoId}
              <form class="launch-popover" aria-label="Set launch command" onsubmit={saveLaunchCommand}>
                <strong>{launchPopover.mode === "edit" ? "Edit launch command" : "Launch command"}</strong>
                <p>{launchPopover.reason}</p>
                <input aria-label="Launch command" bind:value={launchPopover.command} required />
                <label class="launch-mode">Launch in
                  <select bind:value={launchPopover.launchMode}>
                    <option value="builtin">Built-in terminal</option>
                    <option value="external">External terminal</option>
                  </select>
                </label>
                <div>
                  <button type="button" onclick={() => { launchPopover = null; }}>Cancel</button>
                  <button type="submit" disabled={!launchPopover.command.trim() || launchBusy}>Launch</button>
                </div>
              </form>
            {/if}
          </div>
          <button
            class="terminal-toggle"
            aria-expanded={terminalPanelOpen}
            title="Toggle built-in terminal (Ctrl+`)"
            onclick={() => { void toggleTerminalPanel(); }}
          >⌨</button>
          <div class="external-terminal-control">
            <div class="launch-button-group">
              <button
                title={launchStartingButtons.has("external-terminal") || launchSpinningButtons.has("external-terminal")
                  ? `Opening ${launchSpinnerAppNames["external-terminal"] ?? "terminal"}…`
                  : "Open in terminal"}
                aria-label="Open in external terminal"
                disabled={!repository || launchStartingButtons.has("external-terminal") || launchSpinningButtons.has("external-terminal")}
                oncontextmenu={(event) => {
                  event.preventDefault();
                  if (!externalTerminalSettingsOpen) void openExternalTerminalSettings();
                }}
                onclick={() => { void openExternalTerminalHere(); }}
              >{#if launchStartingButtons.has("external-terminal") || launchSpinningButtons.has("external-terminal")}
                <span class="launch-spinner" aria-hidden="true"></span>
              {:else}{terminalButtonEmoji(externalTerminal, externalTerminalEmoji)}{/if}</button>
              <button class="push-menu-toggle" aria-label="External terminal settings" aria-expanded={externalTerminalSettingsOpen}
                disabled={!repository} onclick={() => { void openExternalTerminalSettings(); }}>⌄</button>
            </div>
            {#if externalTerminalSettingsOpen}
              <div class="terminal-settings" role="dialog" aria-label="External terminal settings">
                <label>Terminal
                  <select value={externalTerminal ?? ""} onchange={(event) => { void selectExternalTerminal(event.currentTarget.value); }}>
                    <option value="">Automatic</option>
                    {#each externalTerminalChoices as terminal}
                      <option value={terminal}>{terminal}</option>
                    {/each}
                    {#if externalTerminal && !externalTerminalChoices.includes(externalTerminal)}
                      <option value={externalTerminal}>{externalTerminal}</option>
                    {/if}
                    <option value="__custom__">Custom…</option>
                  </select>
                </label>
                {#if customTerminalOpen}
                  <form onsubmit={saveCustomTerminal}>
                    <input aria-label="Custom terminal executable" bind:value={customTerminalValue} placeholder="Executable name or absolute path" />
                    <button type="submit" disabled={!customTerminalValue.trim()}>Save</button>
                  </form>
                {/if}
                <label>Emoji
                  <select value={externalTerminalEmoji ?? terminalButtonEmoji(externalTerminal, null)}
                    onchange={(event) => { void selectExternalTerminalEmoji(event.currentTarget.value); }}>
                    {#each terminalEmojis as emoji}<option value={emoji}>{emoji}</option>{/each}
                  </select>
                </label>
                <button onclick={() => { externalTerminalSettingsOpen = false; }}>Done</button>
              </div>
            {/if}
          </div>
          <button
            class="vscode-toolbar-button"
            title={launchStartingButtons.has("vscode") || launchSpinningButtons.has("vscode")
              ? `Opening ${launchSpinnerAppNames.vscode ?? "VSCode"}…`
              : repository ? "Open in VSCode" : "Open a repository to use VSCode"}
            aria-label="Open in VSCode"
            disabled={!repository || launchStartingButtons.has("vscode") || launchSpinningButtons.has("vscode")}
            onclick={() => { void openRepositoryInVSCode(); }}
          >{#if launchStartingButtons.has("vscode") || launchSpinningButtons.has("vscode")}
            <span class="launch-spinner" aria-hidden="true"></span>
          {:else}🧩{/if}</button>
          <button
            disabled={!repository || activeRepoMutationsDisabled}
            title={repository ? fetchWarnings[repository.repo_id] ?? "Fetch remotes" : "Fetch remotes"}
            onclick={() => runOperation("fetch")}
          >
            {#if repository && backgroundFetchingRepoIds.includes(repository.repo_id)}
              <span class="tab-fetch-spinner" aria-label="Fetching"></span>
            {:else if repository && fetchWarnings[repository.repo_id]}
              <span class="fetch-warning" aria-label="Background fetch failed">!</span>
            {/if}
            Fetch
          </button>
          <button disabled={!repository || !currentBranch || activeRepoMutationsDisabled} onclick={() => runOperation("pull")}>Pull</button>
          <button disabled={!repository || !currentBranch || activeRepoMutationsDisabled} onclick={() => runOperation("push")}>Push</button>
          <div class="push-menu">
            <button class="push-menu-toggle" aria-label="More push options" aria-expanded={pushMenuOpen} disabled={!repository || !currentBranch || activeRepoMutationsDisabled} onclick={() => { pushMenuOpen = !pushMenuOpen; }}>⌄</button>
            {#if pushMenuOpen}
              <div class="push-menu-panel">
                <button disabled={activeRepoMutationsDisabled} onclick={() => { void confirmForcePush(); }}>Force push with lease…</button>
              </div>
            {/if}
            {#if forceConfirmation}
              <div class="force-confirm" role="dialog" aria-label="Confirm force push">
                <p>Force push {safeRefLabel(forceConfirmation.branch)} to {safeRefLabel(forceConfirmation.remote)} with lease?</p>
                <div><button onclick={() => { forceConfirmation = null; }}>Cancel</button><button class="force-confirm-action" disabled={activeRepoMutationsDisabled} onclick={() => { void executeForcePush(); }}>Force push</button></div>
              </div>
            {/if}
          </div>
        </div>
      </div>
    </div>
    {#if operation || hasUnmergedConflicts}
      <div bind:this={conflictBannerElement} class="operation-banner" role="status" tabindex="-1">
        <span>{safeRefLabel(operation
          ? formatOperationBanner(operation, conflictedFiles)
          : conflictBannerMessage)}</span>
        <div class="operation-controls">
          {#if operation}
            <button disabled={bannerActions?.continueDisabled} title={conflictedFiles > 0 ? "Resolve conflicts before continuing" : undefined} onclick={() => { void runOperationControl("continue"); }}>Continue</button>
            {#if bannerActions?.skipVisible}<button disabled={bannerActions.otherActionsDisabled} onclick={() => { void runOperationControl("skip"); }}>Skip</button>{/if}
            <button disabled={bannerActions?.otherActionsDisabled} onclick={() => { void runOperationControl("abort"); }}>Abort</button>
          {:else}
            <button disabled={!repository || activeRepoRunning || !worktreeStatus || worktreeStatus.conflicted_markers} title={worktreeStatus?.conflicted_markers ? "Remove conflict markers before marking resolved" : undefined} onclick={() => { void runResolveConflicts("resolve"); }}>Mark resolved</button>
            <button disabled={!repository || activeRepoRunning} onclick={() => { void runResolveConflicts("undo"); }}>Undo</button>
          {/if}
          <button class="vscode-link" disabled={!repository} onclick={() => { void openRepositoryInVSCode(); }}>Open in VSCode</button>
        </div>
      </div>
    {/if}
    {#if error}
      <div class="error-banner" role="alert"><div><strong>{error.code}</strong> {safeRefLabel(error.message)}</div><button onclick={retry}>Retry pages</button>{#if repository}<button onclick={reopenActiveTab}>Reopen</button>{/if}<button aria-label="Dismiss error" onclick={() => { error = null; }}>×</button></div>
    {/if}
    {#if searchOpen && repository}
      <div class="commit-search" role="search" aria-label="Search commit messages">
        <input bind:this={searchInput} bind:value={searchQuery} aria-label="Search commit titles and descriptions"
          placeholder="Search commit messages…" onkeydown={(event) => {
            if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); closeSearch(); }
            if (event.key === "Enter") { event.preventDefault(); void moveSearch(event.shiftKey ? -1 : 1); }
          }} />
        <span role="status">{searchError || (searchBusy ? "Searching…" : searchQuery.trim() ? searchMatches.length ? `${searchIndex + 1} of ${searchMatches.length}` : "No matches" : "Titles and descriptions")}</span>
        <button disabled={searchBusy || !searchMatches.length} aria-label="Previous match" title="Previous match (Shift+Enter)" onclick={() => { void moveSearch(-1); }}>↑</button>
        <button disabled={searchBusy || !searchMatches.length} aria-label="Next match" title="Next match (Enter)" onclick={() => { void moveSearch(1); }}>↓</button>
        <button aria-label="Close search" title="Close search (Escape)" onclick={closeSearch}>×</button>
      </div>
    {/if}
    <div class="column-clip"><div class="column-head" style:transform="translateX(-{scrollLeft}px)"><span>REFERENCES
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (The focusable separator supports pointer and keyboard resizing.) -->
      <span
        class="column-splitter refs-splitter"
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize references column"
        aria-valuenow={refsWidth}
        aria-valuemin={MIN_REFS_WIDTH}
        aria-valuemax={MAX_REFS_WIDTH}
        aria-disabled={!columnsInitialized}
        tabindex={columnsInitialized ? 0 : -1}
        onpointerdown={startRefsDrag}
        onpointermove={moveRefsDrag}
        onpointerup={finishRefsDrag}
        onpointercancel={finishRefsDrag}
        onlostpointercapture={finishRefsDrag}
        ondblclick={() => { if (columnsInitialized) commitRefsWidth(DEFAULT_REFS_WIDTH); }}
        onkeydown={handleRefsKeydown}
      ></span></span><span class="graph-column-heading">GRAPH
        <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (The focusable separator supports pointer and keyboard resizing.) -->
        <span
          class="column-splitter graph-splitter"
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize graph column"
          aria-valuenow={graphWidth}
          aria-valuemin={MIN_GRAPH_COLUMN_WIDTH}
          aria-valuemax={MAX_GRAPH_COLUMN_WIDTH}
          aria-disabled={!columnsInitialized}
          tabindex={columnsInitialized ? 0 : -1}
          onpointerdown={startGraphDrag}
          onpointermove={moveGraphDrag}
          onpointerup={finishGraphDrag}
          onpointercancel={finishGraphDrag}
          onlostpointercapture={finishGraphDrag}
          ondblclick={() => { if (columnsInitialized) commitGraphWidth(DEFAULT_GRAPH_WIDTH); }}
          onkeydown={handleGraphKeydown}
        ></span>
      </span><span>COMMIT MESSAGE</span><span>AUTHOR</span><span>DATE</span></div></div>
    <div class="history-scroll" bind:this={viewport} onscroll={onScroll} aria-label="Commit history" aria-busy={opening || (!!repository && !initialLoaded)}>
      {#if !repository}
        <div class="empty-state">
          <div class="empty-graph" aria-hidden="true"><i></i><i></i><i></i><span>⑂</span></div>
          <span class="eyebrow">A CLEARER VIEW OF YOUR CODE</span>
          <h2>{opening ? "Opening repository…" : activeTab?.error ? "Repository unavailable." : "Every commit tells a story."}</h2>
          <p>{activeTab?.error ? safeRefLabel(activeTab.error.message) : desktop ? "Open a local Git repository to explore its branches, commits, and connections." : "Gitreal is a desktop Git explorer. Open the desktop app to browse a local repository."}</p>
          {#if activeTab?.error}<button class="primary-button" onclick={reopenActiveTab}>Try again</button>{/if}
          {#if desktop}<button class="primary-button" onclick={chooseRepository} disabled={opening || choosing}>▱ &nbsp; Open repository</button>{:else}<span class="desktop-note">DESKTOP APP REQUIRED</span>{/if}
          <div class="empty-features"><span>○ Virtualized history</span><span>⑂ Branch topology</span><span>◇ Commit details</span></div>
        </div>
      {:else if initialLoaded && total === 0}
        <div class="empty-state"><h2>A fresh beginning.</h2><p>This repository has no commits yet.</p></div>
      {:else}
        <div class="history-spacer" style:height="{total * ROW_HEIGHT}px" style:--graph-width="{graphWidth}px">
          {#each visibleRows as row, i (range.start + i)}
            <button class="commit-row {row ? laneClass(row.lane) : ''}" class:search-match={searchOpen && !!row && row.kind === "commit" && searchMatches.includes(row.commit_id)} class:stash-row={row?.kind === "stash"} class:wip-row={row?.kind === "wip"} class:selected={row && rowSelectionId(row) === selected} class:placeholder={!row}
              style:top="{(range.start + i) * ROW_HEIGHT}px" disabled={!row}
              aria-label={row ? (row.kind === "wip" ? `Working tree, ${changedFilesLabel(changedFileCount)}` : `${row.kind === "stash" ? `Stash ${row.index + 1}, ` : ""}${safeRefLabel(row.summary)}, ${safeRefLabel(row.author)}, ${rowSelectionId(row).slice(0, 7)}`) : "Loading history row"}
              aria-pressed={!!row && rowSelectionId(row) === selected}
              onclick={() => { if (row?.kind === "wip") selectWip(); else if (row) void selectCommit(rowSelectionId(row)); }}
              oncontextmenu={(event) => {
                if (!row || row.kind === "wip") return;
                if (row.kind === "stash") {
                  const stash = stashes.find(item => item.oid === row.stash_oid);
                  if (stash) showStashContextMenu(event, stash);
                } else {
                  showContextMenu(event, {
                    kind: "commit",
                    oid: row.commit_id,
                    isMergeCommit: row.parents.length > 1,
                  });
                }
              }}
              ondblclick={(event) => {
                if (row?.kind !== "stash") return;
                event.preventDefault();
                event.stopPropagation();
                const stash = stashes.find(item => item.oid === row.stash_oid);
                if (stash) void runStashTarget(stash, "apply");
              }}>
              <span class="row-refs">{#if row?.kind === "wip"}<span class="wip-label">// WIP</span>{:else if row}{@const labels = splitRowLabels(mergeCommitRefLabels(row.ref_labels, refs))}{#each labels.shown as label}
                <span class="ref-badge" class:branch-ref={label.kinds.some(kind => kind === "local" || kind === "remote")} class:tag={label.kinds.every(kind => kind === "tag")} class:current={label.currentBranch} style:--lane-color={label.kinds.some(kind => kind === "local" || kind === "remote") ? laneColorProperty(row.lane) : undefined} role="button" tabindex="0" aria-label={label.currentBranch ? `${label.name}, current branch` : `Checkout ${label.name}`} title={`${label.fullNames.join(", ")}${label.currentBranch ? " (current branch)" : ""}`}
                  onkeydown={(event) => {
                    if (event.key === "Enter" || event.key === " ") {
                      event.preventDefault();
                      event.stopPropagation();
                      const ref = label.refs[0];
                      if (ref) doubleClickRef(event, ref);
                    }
                  }}
                  ondblclick={(event) => { event.stopPropagation(); const ref = label.refs[0]; if (ref) doubleClickRef(event, ref); }}
                  oncontextmenu={(event) => {
                    if (label.refs.length > 1) showContextMenu(event, { kind: "ref-group", refs: label.refs });
                    else if (label.refs[0]) showContextMenu(event, { kind: "ref", ref: label.refs[0] });
                  }}>
                  {#each labelIcons(label) as icon}<span class="ref-icon" aria-hidden="true">{icon}</span>{/each}
                  <span>{label.name}</span>
                  {#if label.remoteCount > 1}<small class="ref-count">×{label.remoteCount}</small>{/if}
                </span>
              {/each}{#if labels.hidden.length}
                <span class="ref-badge ref-more" role="button" tabindex="0" aria-haspopup="menu"
                  aria-label={`Show ${labels.hidden.length} more reference${labels.hidden.length === 1 ? "" : "s"}`}
                  title={labelPopup ? undefined : labels.hidden.flatMap(label => label.fullNames).join("\n")}
                  onclick={(event) => showHiddenLabels(event, labels.hidden)}
                  onkeydown={(event) => { if (event.key === "Enter" || event.key === " ") showHiddenLabels(event, labels.hidden); }}>+{labels.hidden.length}</span>
              {/if}{/if}</span>
              <span></span><span class="commit-message">{#if row?.kind === "wip"}✎ &nbsp; {changedFilesLabel(changedFileCount)}{:else}{safeRefLabel(row?.summary ?? "Loading history…")}{/if}{#if row?.kind === "commit" && row.parents.length > 1}<span class="merge-label">MERGE</span>{/if}</span>
              <span class="commit-author">{safeRefLabel(row?.author ?? "")}</span><span class="commit-date">{row && row.kind !== "wip" ? date(row.date) : ""}</span>
            </button>
          {/each}
        </div>
        <div class="canvas-position" style:width="var(--graph-width)" style:top="{scrollTop}px">
          <GraphCanvas rows={visibleRows} start={range.start} {scrollTop} height={viewportHeight} {selected} {wipSelected} width={graphWidth} {maxLane} {refs} visible={windowVisible} />
        </div>
        {#if !initialLoaded}<div class="loading-history">Loading repository history…</div>{/if}
      {/if}
    </div>
    <footer class="history-footer"><span><span class="status-dot"></span>{repository ? "Live repository history" : "Ready when you are"}</span><span>{total ? `${(Math.floor(scrollTop / ROW_HEIGHT) + 1).toLocaleString()}–${Math.min(total, Math.ceil((scrollTop + viewportHeight) / ROW_HEIGHT)).toLocaleString()} of ${total.toLocaleString()}` : "No repository loaded"}</span></footer>
  </main>

  <div
    class="column-splitter details-splitter"
    role="separator"
    aria-orientation="vertical"
    aria-label="Resize details panel"
    aria-controls="details-panel"
    aria-valuenow={columnWidths.details}
    aria-valuemin={250}
    aria-valuemax={detailsWidthMaximum()}
    aria-disabled={!columnsInitialized || windowWidth <= 800}
    tabindex={columnsInitialized && windowWidth > 800 ? 0 : -1}
    onpointerdown={(event) => startColumnDrag(event, "details")}
    onpointermove={moveColumnDrag}
    onpointerup={finishColumnDrag}
    onpointercancel={finishColumnDrag}
    onlostpointercapture={finishColumnDrag}
    ondblclick={() => resetWorkspaceColumn("details")}
    onkeydown={(event) => handleColumnKeydown(event, "details")}
  ></div>
  <aside id="details-panel" class="details" aria-label="Commit details" aria-busy={detailLoading}>
    <div class="details-heading"><span>{wipSelected ? "WORKTREE CHANGES" : selectedStash ? "STASH DETAILS" : "COMMIT DETAILS"}</span><span class="detail-symbol">{wipSelected ? "✎" : selectedStash ? "▱" : "⌘"}</span></div>
    {#if wipSelected}
      <div class="worktree-panel">
        <div class="worktree-files">
        <section>
          <div class="paths-heading"><span class="eyebrow">Unstaged Files ({unstagedFiles.length})</span><div class="paths-actions"><button disabled={!unstagedFiles.length || activeRepoMutationsDisabled} onclick={() => runStageAll()}>Stage All Changes</button><button class="discard-all" disabled={!discardableFiles.length || activeRepoMutationsDisabled} onclick={() => { void requestDiscard(discardableFiles.map(file => file.path), true); }}>Discard All…</button></div></div>
          {#if unstagedFiles.length}
            <VirtualList items={unstagedFiles} maxHeight={220}>
              {#snippet children(file, index)}
                <div class="worktree-file" data-file-index={index}
                  class:selected={selectedWorktreeFiles.includes(file.path) || (fileDiffSource?.kind === "worktree_unstaged" && fileDiffPath === file.path)}
                  role="button" tabindex="0"
                  title={safeRefLabel(file.path)}
                  onclick={(event) => { event.currentTarget.focus(); chooseWorktreeFile(unstagedFiles, event, file); void openFileDiff(file.path, { kind: "worktree_unstaged" }, file.old_path); }}
                  ondblclick={(event) => { event.preventDefault(); void runStage([file.path]); }}
                  onkeydown={(event) => {
                    if (event.key === "ArrowUp" || event.key === "ArrowDown") {
                      navigateFileDiff(event, unstagedFiles, index, { kind: "worktree_unstaged" });
                    } else if (event.key === "Enter" || event.key === " ") {
                      event.preventDefault();
                      void openFileDiff(file.path, { kind: "worktree_unstaged" }, file.old_path);
                    }
                  }}
                  oncontextmenu={(event) => showWorktreeContextMenu(event, file, false)}>
                  <span class="file-status" class:added={file.kind === "added" || file.kind === "untracked"} class:deleted={file.kind === "deleted"}>{file.kind.slice(0, 1).toUpperCase()}</span>
                  <span class="truncate">{safeRefLabel(file.path)}</span><button class="file-action" disabled={activeRepoMutationsDisabled} onclick={(event) => { event.stopPropagation(); void runStage([file.path]); }}>Stage</button><button class="file-action discard-action" aria-label="Discard changes" disabled={discardDisabled(file, activeRepoMutationsDisabled)} title={file.kind === "conflicted" ? "Resolve or abort the merge first" : discardDisabled(file, false) ? "This change kind cannot be discarded" : "Discard changes…"} onclick={(event) => { event.stopPropagation(); void requestDiscard([file.path]); }}>🗑 Discard</button>
                </div>
              {/snippet}
            </VirtualList>
          {:else}<p class="root-label">No unstaged files</p>{/if}
        </section>
        <section>
          <div class="paths-heading"><span class="eyebrow">Staged Files ({stagedFiles.length})</span><button disabled={!stagedFiles.length || activeRepoMutationsDisabled} onclick={() => runUnstageAll()}>Unstage All</button></div>
          {#if stagedFiles.length}
            <VirtualList items={stagedFiles} maxHeight={220}>
              {#snippet children(file, index)}
                <div class="worktree-file" data-file-index={index}
                  class:selected={selectedWorktreeFiles.includes(file.path) || (fileDiffSource?.kind === "worktree_staged" && fileDiffPath === file.path)}
                  role="button" tabindex="0"
                  title={safeRefLabel(file.path)}
                  onclick={(event) => { event.currentTarget.focus(); chooseWorktreeFile(stagedFiles, event, file); void openFileDiff(file.path, { kind: "worktree_staged" }, file.old_path); }}
                  ondblclick={(event) => { event.preventDefault(); void runUnstage([file.path]); }}
                  onkeydown={(event) => {
                    if (event.key === "ArrowUp" || event.key === "ArrowDown") {
                      navigateFileDiff(event, stagedFiles, index, { kind: "worktree_staged" });
                    } else if (event.key === "Enter" || event.key === " ") {
                      event.preventDefault();
                      void openFileDiff(file.path, { kind: "worktree_staged" }, file.old_path);
                    }
                  }}
                  oncontextmenu={(event) => showWorktreeContextMenu(event, file, true)}>
                  <span class="file-status" class:added={file.kind === "added"} class:deleted={file.kind === "deleted"}>{file.kind.slice(0, 1).toUpperCase()}</span>
                  <span class="truncate">{safeRefLabel(file.path)}</span><button class="file-action" disabled={activeRepoMutationsDisabled} onclick={(event) => { event.stopPropagation(); void runUnstage([file.path]); }}>Unstage</button>
                </div>
              {/snippet}
            </VirtualList>
          {:else}<p class="root-label">No staged files</p>{/if}
        </section>
        {#if worktreeStatus?.truncated}<p class="worktree-truncated">Showing the first 5,000 changed entries.</p>{/if}
        </div>
        <section class="commit-form">
          <label class="eyebrow" for="commit-summary">Commit summary</label>
          <input id="commit-summary" class:warning={summaryCounterTone === "warning"} class:error={summaryCounterTone === "error"}
            bind:value={draftSummary} oninput={saveActiveTab} placeholder="Commit summary" disabled={activeRepoMutationsDisabled} />
          <small class:warning={summaryCounterTone === "warning"} class:error={summaryCounterTone === "error"}>{draftSummary.length}/72</small>
          <label class="eyebrow" for="commit-description">Description</label>
          <textarea id="commit-description" bind:value={draftDescription} oninput={saveActiveTab} placeholder="Description (optional)" disabled={activeRepoMutationsDisabled}></textarea>
          <label class="amend-option"><input type="checkbox" checked={amend} disabled={!refs.some(ref => ref.is_head && ref.target) || activeRepoMutationsDisabled} onchange={(event) => { void toggleAmend(event.currentTarget.checked); }} /> Amend previous commit</label>
          <button class="commit-button" disabled={!commitEnabled || activeRepoMutationsDisabled} onclick={() => runCommit()}>Commit {stagedFiles.length} file{stagedFiles.length === 1 ? "" : "s"}</button>
        </section>
      </div>
    {:else if detailLoading}
      <div class="details-empty"><span class="details-icon">◷</span><h3>Loading commit…</h3></div>
    {:else if detailError}
      <div class="detail-error" role="alert"><strong>{detailError.code}</strong><p>{safeRefLabel(detailError.message)}</p><button onclick={() => { if (selected) void selectCommit(selected); }}>Try again</button></div>
    {:else if detail}
      <div class="detail-content">
        <span class="eyebrow">COMMIT</span><code class="full-hash">{detail.commit_id}</code>
        <h2 class="detail-summary">{safeRefLabel(detail.summary)}</h2>
        <div class="author-card"><span class="avatar">{safeRefLabel(detail.author.slice(0, 1).toUpperCase())}</span><div><strong>{safeRefLabel(detail.author)}</strong><small>{safeRefLabel(detail.author_email)}</small></div></div>
        <p class="detail-date">{new Date(detail.date * 1000).toLocaleString()}</p>
        {#if detail.message !== detail.summary}<pre class="commit-body">{safeRefLabel(detail.message)}</pre>{/if}
        <div class="parent-section"><span class="eyebrow">PARENTS · {detail.parents.length}</span>
          <VirtualList items={detail.parents} maxHeight={108}>
            {#snippet children(parent)}<button class="parent-link" onclick={() => selectCommit(parent)} title={parent}>⑂ &nbsp; {parent.slice(0, 12)} <span>↗</span></button>{/snippet}
          </VirtualList>
          {#if !detail.parents.length}<p class="root-label">Initial commit</p>{/if}
        </div>
        <div class="paths-heading"><span class="eyebrow">CHANGED FILES</span><span class="count">{detail.changed_paths.length}</span></div>
        <VirtualList items={detail.changed_paths} maxHeight={360}>
          {#snippet children(change, index)}<button class="changed-path" data-file-index={index}
            class:selected={fileDiffSource?.kind === "commit" && fileDiffSource.oid === detail?.commit_id && fileDiffPath === change.path}
            title={safeRefLabel(change.old_path ? `${change.old_path} → ${change.path}` : change.path)}
            onclick={() => { void openFileDiff(change.path, { kind: "commit", oid: detail!.commit_id }, change.old_path); }}
            onkeydown={(event) => {
              if (detail && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
                navigateFileDiff(event, detail.changed_paths, index, { kind: "commit", oid: detail.commit_id });
              }
            }}>
            <span class="file-status" class:added={change.status === "added"} class:deleted={change.status === "deleted"}>{change.status.slice(0, 1).toUpperCase()}</span><span class="truncate">{safeRefLabel(change.path)}</span>
          </button>{/snippet}
        </VirtualList>
        {#if !detail.changed_paths.length}<p class="root-label">No changed files</p>{/if}
      </div>
    {:else}
      <div class="details-empty"><span class="details-icon">◇</span><h3>The details matter.</h3><p>Select a commit to explore its author, message, parents, and changed files.</p><span class="keyboard-hint">CLICK A COMMIT TO INSPECT</span></div>
    {/if}
  </aside>
  {#if TerminalPanelComponent}
    <div class="terminal-host">
      <TerminalPanelComponent
        activeRepository={repository}
        repositories={tabs.flatMap(tab => tab.repository ? [tab.repository] : [])}
        open={terminalPanelOpen}
        height={terminalPanelHeight}
        onHeight={(value) => { terminalPanelHeight = value; }}
        launchRequest={terminalLaunchRequest}
      />
    </div>
  {/if}
  {#if pullsActive && PullsPage}
    <div class="pulls-host">
      <PullsPage
        {windowVisible}
        openPaths={tabs.map(tab => tab.path)}
        onOpenRepo={openRepoFromPulls}
        onFetchRepo={fetchFromPulls}
        onClone={(repo) => { cloneRepo = repo; githubDialogMode = "clone"; }}
        onOperationError={showOperationError}
      />
    </div>
  {/if}
  <Snackbar
    onAction={followUpAction}
    onUpdateAction={handleUpdateAction}
    onCancel={(entry) => { void api.cancelGithubJob(entry.repo_id, entry.job_id).catch(failure => { error = nativeError(failure); }); }}
  />
  {#if stashTargetPrompt}
    <div class="discard-confirm-backdrop">
      <div class="discard-confirm stash-safety-dialog" role="dialog" aria-modal="true" aria-labelledby="stash-target-title" tabindex="-1"
        onkeydown={(event) => {
          if (event.key === "Escape") { event.preventDefault(); stashTargetPrompt = null; }
        }}>
        <h2 id="stash-target-title">You have uncommitted changes. Stash them first?</h2>
        <form onsubmit={submitStashTargetPrompt}>
          <label>Stash name<input bind:value={stashTargetPrompt.name} placeholder="WIP" /></label>
          <div>
            <button type="button" onclick={() => { stashTargetPrompt = null; }}>Cancel</button>
            <button class="discard-confirm-action" type="submit" disabled={activeRepoMutationsDisabled}>Stash &amp; apply</button>
          </div>
        </form>
      </div>
    </div>
  {/if}
  {#if stashContinuePrompt}
    <div class="discard-confirm-backdrop">
      <div class="discard-confirm stash-safety-dialog" role="dialog" aria-modal="true" aria-labelledby="stash-continue-title" tabindex="-1"
        onkeydown={(event) => {
          if (event.key === "Escape") { event.preventDefault(); stashContinuePrompt = null; }
        }}>
        <h2 id="stash-continue-title">You have uncommitted changes. Stash them first?</h2>
        <p>Gitreal will save them as “{safeRefLabel(stashContinuePrompt.name)}”, run the operation, then restore them.</p>
        <div>
          <button onclick={() => { stashContinuePrompt = null; }}>Cancel</button>
          <button class="discard-confirm-action" disabled={activeRepoMutationsDisabled} onclick={() => { void submitStashContinuePrompt(); }}>Stash &amp; continue</button>
        </div>
      </div>
    </div>
  {/if}
  {#if githubDialogMode}
    <GithubDialog
      mode={githubDialogMode}
      {cloneRepo}
      {knownRepos}
      {repository}
      {projectsDir}
      onOpen={(path) => { void openTabPath(path, true); }}
      onClose={() => { githubDialogMode = null; cloneRepo = null; }}
      onCommitPanel={() => { githubDialogMode = null; selectWip(); }}
      onProjectsDirChange={(path) => { projectsDir = path; }}
    />
  {/if}
  {#if contextMenu}
    <ContextMenu x={contextMenu.x} y={contextMenu.y} items={contextItems} onSelect={selectContextMenuItem} onClose={() => { contextMenu = null; }} />
  {/if}
  {#if labelPopup}
    <ContextMenu x={labelPopup.x} y={labelPopup.y} items={hiddenLabelItems(labelPopup.labels)} label="More references"
      onActivate={activateHiddenLabel} onItemContextMenu={showHiddenLabelMenu} onClose={() => { labelPopup = null; }} />
  {/if}
  {#if inlinePrompt}
    <form class="branch-prompt" style:left="{inlinePrompt.x}px" style:top="{inlinePrompt.y}px" onsubmit={submitInlinePrompt}>
      <label>{inlinePrompt.kind === "rename" ? "Rename local branch" : "Create branch"}<input bind:value={inlinePrompt.name} /><small>{safeRefLabel(inlinePrompt.name)}</small></label>
      {#if inlinePrompt.kind === "create"}<label class="prompt-check"><input type="checkbox" bind:checked={inlinePrompt.checkout} /> Check out after creating</label>{/if}
      {#if inlinePrompt.message}<p role="alert">{inlinePrompt.message}</p>{/if}
      <div><button type="button" onclick={() => { inlinePrompt = null; }}>Cancel</button><button type="submit" disabled={activeRepoMutationsDisabled}>Save</button></div>
    </form>
  {/if}
  {#if remoteCheckoutPrompt}
    <div class="branch-prompt remote-checkout-prompt" style:left="{remoteCheckoutPrompt.x}px" style:top="{remoteCheckoutPrompt.y}px" role="dialog" aria-label="Choose remote branch checkout">
      <p>Local {safeRefLabel(remoteCheckoutPrompt.local.name)} is at {remoteCheckoutPrompt.local.target?.slice(0, 7)}, {safeRefLabel(remoteCheckoutPrompt.remote.name)} is at {remoteCheckoutPrompt.remote.target?.slice(0, 7)}.</p>
      <div>
        <button disabled={activeRepoMutationsDisabled} onclick={() => { const local = remoteCheckoutPrompt!.local; remoteCheckoutPrompt = null; void enqueueCustom("checkout", `Checkout ${safeRefLabel(local.name)}`, repoId => api.checkoutLocal(repoId, local.name), false, { kind: "head" }); }}>Checkout local</button>
        <button disabled={activeRepoMutationsDisabled} onclick={() => { const prompt = remoteCheckoutPrompt!; remoteCheckoutPrompt = null; void enqueueCustom("reset-and-checkout", `Reset ${safeRefLabel(prompt.local.name)} to ${safeRefLabel(prompt.remote.name)} and check it out`, repoId => api.resetAndCheckout(repoId, prompt.local.name, prompt.remote.name, prompt.local.target!), false, { kind: "head" }); }}>Reset local to {safeRefLabel(remoteCheckoutPrompt.remote.name)} and check out</button>
        <button onclick={() => { remoteCheckoutPrompt = null; }}>Cancel</button>
      </div>
    </div>
  {/if}
  {#if discardConfirmation}
    <div class="discard-confirm-backdrop">
      <div class="discard-confirm" role="dialog" aria-modal="true" aria-labelledby="discard-title">
        <h2 id="discard-title">Confirm discard</h2>
        <p>{discardConfirmationText(discardConfirmation.files, discardConfirmation.all, discardConfirmation.truncated)}</p>
        <ul>
          {#each discardConfirmation.files.slice(0, 5) as file (file.path)}
            <li>{safeRefLabel(file.path)}</li>
          {/each}
          {#if discardConfirmation.files.length > 5}
            <li>and {discardConfirmation.files.length - 5} more</li>
          {/if}
        </ul>
        {#if !discardConfirmation.all && discardConfirmation.files.length === 1}
          <label class="discard-confirm-check"><input type="checkbox" bind:checked={discardConfirmation.dontAskAgain} /> Don’t ask again for single files</label>
        {/if}
        <div>
          <button onclick={() => { discardConfirmation = null; }}>Cancel</button>
          <button class="discard-confirm-action" disabled={activeRepoMutationsDisabled} onclick={() => { void confirmDiscardChanges(); }}>Discard</button>
        </div>
      </div>
    </div>
  {/if}
</div>
