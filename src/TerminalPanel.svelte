<script lang="ts">
  import { tick, untrack } from "svelte";
  import { Channel } from "@tauri-apps/api/core";
  import { Terminal } from "@xterm/xterm";
  import { FitAddon } from "@xterm/addon-fit";
  import { WebLinksAddon } from "@xterm/addon-web-links";
  import "@xterm/xterm/css/xterm.css";
  import { api, type Repository, type TerminalOutput } from "./lib/api";
  import { snackbarStore } from "./lib/snackbar";
  import {
    addTerminalTab,
    beginClose,
    confirmClose,
    focusTerminalTab,
    revertClose,
    terminalIsClosing,
    terminalOutputCanUpdateTab,
    terminalUrlAllowed,
    type ClosingTerminalTab,
    type TerminalTabState,
  } from "./lib/terminal";

  interface LaunchRequest {
    repoId: string;
    repoName: string;
    requestId: number;
  }

  interface TerminalView {
    terminal: import("@xterm/xterm").Terminal;
    fit: import("@xterm/addon-fit").FitAddon;
    terminalId: string | null;
    channel: Channel<TerminalOutput> | null;
    generation: number;
    queuedInput: number[];
  }

  let {
    activeRepository,
    repositories,
    open,
    height,
    onHeight,
    launchRequest,
  }: {
    activeRepository: Repository | null;
    open: boolean;
    repositories: Repository[];
    height: number;
    onHeight: (height: number) => void;
    launchRequest: LaunchRequest | null;
  } = $props();

  let tabs = $state<TerminalTabState[]>([]);
  let activeKey = $state<string | null>(null);
  let panelElement: HTMLElement;
  let message = $state<string | null>(null);
  let contextKey = $state<string | null>(null);
  let resizeOrigin: { y: number; height: number } | null = null;
  let handledLaunchRequest = 0;
  let wasOpen = false;
  let shellCount = 0;
  const views = new Map<string, TerminalView>();
  let closing: ReadonlyMap<string, ClosingTerminalTab> = new Map();

  const activeTab = $derived(tabs.find(tab => tab.key === activeKey) ?? null);

  function setTab(key: string, update: Partial<TerminalTabState>) {
    tabs = tabs.map(tab => tab.key === key ? { ...tab, ...update } : tab);
  }

  function isClosingTab(key: string): boolean {
    return !terminalOutputCanUpdateTab(closing, key);
  }

  function showTerminalFailure(key: string, failure: unknown) {
    if (isClosingTab(key)) return;
    message = typeof failure === "object" && failure !== null && "message" in failure
      ? String(failure.message)
      : String(failure);
  }

  function disposeView(key: string) {
    const view = views.get(key);
    if (!view) return;
    view.generation += 1;
    if (view.channel) {
      view.channel.onmessage = () => {};
      view.channel = null;
    }
    view.terminal.dispose();
    views.delete(key);
  }

  function createOutputChannel(key: string, view: TerminalView) {
    const generation = ++view.generation;
    const channel = new Channel<TerminalOutput>();
    view.channel = channel;
    channel.onmessage = event => {
      if (view.generation !== generation) return;
      if (event.data.length) view.terminal.write(Uint8Array.from(event.data));
      if (event.error && !isClosingTab(key)) message = event.error;
      if (event.exit_status !== null && !isClosingTab(key)) {
        setTab(key, { running: false, exitStatus: event.exit_status });
      }
    };
    return channel;
  }

  async function mountTerminal(key: string) {
    const existing = views.get(key);
    if (existing) return existing;
    const element = panelElement.querySelector<HTMLElement>(`[data-terminal-key="${key}"]`);
    if (!element) throw new Error("Terminal view is not available");

    const terminal = new Terminal({
      allowTransparency: false,
      cursorBlink: false,
      fontFamily: '"JetBrains Mono", monospace',
      fontSize: 12,
      scrollback: 10000,
      theme: {
        background: "#14171e",
        foreground: "#c5cbd7",
        cursor: "#66d7b6",
        selectionBackground: "#3d5868",
        black: "#14171e",
        red: "#e58b96",
        green: "#66d7b6",
        yellow: "#d8bc75",
        blue: "#82a9dc",
        magenta: "#b69ade",
        cyan: "#76c6c8",
        white: "#c5cbd7",
        brightBlack: "#6d788b",
        brightRed: "#f0a3ab",
        brightGreen: "#8ce2c8",
        brightYellow: "#ead394",
        brightBlue: "#a2c2ec",
        brightMagenta: "#c9aff0",
        brightCyan: "#91dada",
        brightWhite: "#eef2f8",
      },
    });
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.loadAddon(new WebLinksAddon((event, uri) => {
      if (!event.ctrlKey || !terminalUrlAllowed(uri)) return;
      void api.openUrl(uri).catch(failure => {
        message = typeof failure === "object" && failure !== null && "message" in failure
          ? String(failure.message)
          : String(failure);
      });
    }));
    terminal.open(element);
    const view: TerminalView = {
      terminal,
      fit,
      terminalId: null,
      channel: null,
      generation: 0,
      queuedInput: [],
    };
    views.set(key, view);
    terminal.onData(data => {
      const bytes = Array.from(new TextEncoder().encode(data));
      if (view.terminalId) {
        void api.terminalWrite(view.terminalId, bytes).catch(failure => {
          showTerminalFailure(key, failure);
        });
      } else {
        view.queuedInput.push(...bytes);
      }
    });
    terminal.attachCustomKeyEventHandler(event => {
      if (event.type !== "keydown" || !event.ctrlKey || !event.shiftKey) return true;
      if (event.key.toLowerCase() === "c") {
        const selection = terminal.getSelection();
        if (selection) {
          void navigator.clipboard.writeText(selection).catch(failure => {
            message = `Copy failed: ${String(failure)}`;
          });
        }
        return false;
      }
      if (event.key.toLowerCase() === "v") {
        void navigator.clipboard.readText().then(text => sendPaste(key, view, text)).catch(failure => {
          message = `Paste failed: ${String(failure)}`;
        });
        return false;
      }
      return true;
    });
    terminal.onResize(({ cols, rows }) => {
      if (view.terminalId) {
        void api.terminalResize(view.terminalId, cols, rows).catch(failure => {
          showTerminalFailure(key, failure);
        });
      }
    });
    fit.fit();
    terminal.focus();
    return view;
  }

  function sendPaste(key: string, view: TerminalView, text: string) {
    const bytes = Array.from(new TextEncoder().encode(text));
    if (view.terminalId) {
      void api.terminalWrite(view.terminalId, bytes).catch(failure => {
        showTerminalFailure(key, failure);
      });
    } else {
      view.queuedInput.push(...bytes);
    }
  }

  async function attachTerminal(key: string, operation: (channel: Channel<TerminalOutput>) => Promise<string>) {
    const view = await mountTerminal(key);
    const channel = createOutputChannel(key, view);
    const terminalId = await operation(channel);
    view.terminalId = terminalId;
    if (closing.has(key)) {
      const entry = closing.get(key);
      if (entry) {
        const nextClosing = new Map(confirmClose(closing, key));
        nextClosing.set(terminalId, {
          ...entry,
          id: terminalId,
          tab: { ...entry.tab, terminalId },
        });
        closing = nextClosing;
        try {
          await api.terminalClose(terminalId);
          confirmClosedTab(terminalId, key);
        } catch (failure) {
          restoreClosedTab(terminalId, failure);
        }
      }
      return;
    }
    setTab(key, { terminalId, running: true, exitStatus: null });
    await api.terminalResize(terminalId, view.terminal.cols, view.terminal.rows);
    if (view.queuedInput.length) {
      const queued = view.queuedInput.splice(0);
      await api.terminalWrite(terminalId, queued);
    }
    requestFit();
  }

  function createTab(repo: Repository, kind: "shell" | "launch") {
    const title = kind === "launch" ? `🚀 ${repo.name}` : `${repo.name} ${++shellCount}`;
    const key = `terminal-view-${Date.now()}-${Math.random().toString(36).slice(2)}`;
    const result = addTerminalTab(tabs, {
      key,
      terminalId: null,
      repoId: repo.repo_id,
      repoName: repo.name,
      title,
      kind,
      running: true,
      exitStatus: null,
    });
    tabs = result.tabs;
    activeKey = result.activeKey;
    if (result.existing) return result.activeKey;
    void tick().then(() => attachTerminal(key, channel =>
      kind === "launch"
        ? api.terminalLaunch(repo.repo_id, channel)
        : api.terminalOpen(repo.repo_id, channel),
    )).catch(failure => {
      if (closing.has(key)) {
        closing = confirmClose(closing, key);
        disposeView(key);
        return;
      }
      message = typeof failure === "object" && failure !== null && "message" in failure
        ? String(failure.message)
        : String(failure);
      setTab(key, { running: false, exitStatus: -1 });
    });
    return key;
  }

  function newShellTab() {
    message = null;
    if (!activeRepository) return;
    createTab(activeRepository, "shell");
  }

  function launch(repoId: string, repoName: string, requestId: number) {
    if (handledLaunchRequest === requestId) return;
    handledLaunchRequest = requestId;
    message = null;
    const existing = tabs.find(tab => tab.kind === "launch" && tab.repoId === repoId);
    if (existing) {
      activeKey = focusTerminalTab(tabs, existing.key);
      // A launch terminal's shell can still be alive after the app exits.
      // Run the command again instead of merely focusing that shell.
      if (existing.terminalId) {
        void restart(existing);
        return;
      }
      if (existing.running) return; // The initial terminal is still starting.
      // A failed start has no native terminal to restart; retry with a fresh tab.
      tabs = tabs.filter(tab => tab.key !== existing.key);
      disposeView(existing.key);
    }
    const repo = repositories.find(item => item.repo_id === repoId);
    if (!repo) {
      message = `Repository ${repoName} is no longer open.`;
      return;
    }
    createTab(repo, "launch");
  }

  async function restart(tab: TerminalTabState) {
    const view = views.get(tab.key);
    if (!view) return;
    const channel = createOutputChannel(tab.key, view);
    view.terminalId = null;
    setTab(tab.key, { running: true, exitStatus: null });
    try {
      let terminalId: string;
      if (tab.running && tab.terminalId) {
        terminalId = await api.terminalRestartLaunch(tab.repoId, tab.terminalId, channel);
      } else {
        if (tab.terminalId) await api.terminalClose(tab.terminalId);
        terminalId = await api.terminalLaunch(tab.repoId, channel);
      }
      view.terminalId = terminalId;
      setTab(tab.key, { terminalId, running: true, exitStatus: null });
      await api.terminalResize(terminalId, view.terminal.cols, view.terminal.rows);
      if (view.queuedInput.length) {
        const queued = view.queuedInput.splice(0);
        await api.terminalWrite(terminalId, queued);
      }
      requestFit();
    } catch (failure) {
      message = typeof failure === "object" && failure !== null && "message" in failure
        ? String(failure.message)
        : String(failure);
      setTab(tab.key, { running: false, exitStatus: -1 });
    }
  }

  function closeTab(key: string) {
    const tab = tabs.find(item => item.key === key);
    if (!tab) return;
    const closeId = tab.terminalId ?? tab.key;
    if (terminalIsClosing(closing, closeId)) return;
    const result = beginClose(tabs, closeId, activeKey, closing);
    if (!result.closing.has(closeId)) return;
    tabs = result.tabs;
    closing = result.closing;
    activeKey = result.activeKey;
    if (contextKey === key) contextKey = null;
    if (tab.terminalId) {
      void api.terminalClose(tab.terminalId).then(
        () => confirmClosedTab(closeId, key),
        failure => restoreClosedTab(closeId, failure),
      );
    }
  }

  function confirmClosedTab(closeId: string, key: string) {
    if (!closing.has(closeId)) return;
    closing = confirmClose(closing, closeId);
    disposeView(key);
  }

  function restoreClosedTab(closeId: string, failure: unknown) {
    const entry = closing.get(closeId);
    if (!entry || !repositories.some(repo => repo.repo_id === entry.tab.repoId)) return;
    const result = revertClose(tabs, closing, closeId);
    tabs = result.tabs;
    closing = result.closing;
    activeKey = result.activeKey;
    contextKey = null;
    const failureMessage = typeof failure === "object" && failure !== null && "message" in failure
      ? String(failure.message)
      : String(failure);
    snackbarStore.failed({
      job_id: `terminal-close-${Date.now()}-${Math.random().toString(36).slice(2)}`,
      repo_id: entry.tab.repoId,
      kind: "terminal-close",
      label: `Close terminal ${entry.tab.title}`,
      ok: false,
      message: `Couldn't close terminal ${entry.tab.title}: ${failureMessage}`,
      stderr_tail: "",
      background: false,
    }, entry.tab.repoName);
    void tick().then(() => {
      const view = views.get(entry.tab.key);
      const container = panelElement.querySelector<HTMLElement>(
        `[data-terminal-key="${entry.tab.key}"]`,
      );
      if (!view || !container) return;
      if (view.terminal.element && view.terminal.element.parentElement !== container) {
        container.append(view.terminal.element);
      }
      if (open && activeKey === entry.tab.key) {
        view.fit.fit();
        view.terminal.focus();
      }
    });
  }

  function requestFit() {
    const key = activeKey;
    if (!open || !key) return;
    void tick().then(() => {
      const view = views.get(key);
      if (!view) return;
      view.fit.fit();
      view.terminal.focus();
    });
  }

  function startResize(event: PointerEvent) {
    event.preventDefault();
    resizeOrigin = { y: event.clientY, height };
    window.addEventListener("pointermove", resizePanel);
    window.addEventListener("pointerup", stopResize, { once: true });
  }

  function resizePanel(event: PointerEvent) {
    if (!resizeOrigin) return;
    onHeight(Math.max(120, Math.min(600, resizeOrigin.height + resizeOrigin.y - event.clientY)));
  }

  function stopResize() {
    resizeOrigin = null;
    window.removeEventListener("pointermove", resizePanel);
  }

  $effect(() => {
    const request = launchRequest;
    if (request) untrack(() => launch(request.repoId, request.repoName, request.requestId));
  });

  $effect(() => {
    const visible = open;
    const repo = activeRepository;
    untrack(() => {
      if (visible && repo && !wasOpen && tabs.length === 0) newShellTab();
      // Wait for a repository if the panel was opened before one was available.
      wasOpen = visible && repo !== null;
    });
  });

  $effect(() => {
    const repoIds = new Set(repositories.map(repo => repo.repo_id));
    const closed = tabs.filter(tab => !repoIds.has(tab.repoId));
    for (const tab of closed) {
      disposeView(tab.key);
    }
    if (closed.length) {
      tabs = tabs.filter(tab => repoIds.has(tab.repoId));
      if (!tabs.some(tab => tab.key === activeKey)) activeKey = tabs[0]?.key ?? null;
    }
    for (const [id, entry] of closing) {
      if (!repoIds.has(entry.tab.repoId)) {
        closing = confirmClose(closing, id);
        disposeView(entry.tab.key);
      }
    }
  });

  $effect(() => {
    if (open && activeKey) {
      void tick().then(() => {
        const view = views.get(activeKey!);
        if (!view) return;
        view.fit.fit();
        view.terminal.focus();
      });
    }
  });
</script>

<section bind:this={panelElement} class="terminal-panel" class:hidden={!open} style:height="{height}px" aria-label="Built-in terminal">
  <div class="resize-handle" onpointerdown={startResize} role="separator" aria-orientation="horizontal" aria-label="Resize terminal panel"></div>
  <header class="terminal-toolbar">
    <div class="terminal-tabs" role="tablist" aria-label="Terminal tabs">
      {#each tabs as tab (tab.key)}
        <div class="terminal-tab" class:active={tab.key === activeKey} role="group" aria-label={tab.title}
          onauxclick={(event) => {
            if (event.button === 1) {
              event.preventDefault();
              closeTab(tab.key);
            }
          }}
          oncontextmenu={(event) => {
            event.preventDefault();
            contextKey = tab.key;
          }}>
          <button role="tab" aria-selected={tab.key === activeKey} title={tab.title} onclick={() => {
            activeKey = focusTerminalTab(tabs, tab.key);
            contextKey = null;
            requestFit();
          }}>{tab.title}{#if !tab.running && tab.exitStatus !== null}<small> exit {tab.exitStatus}</small>{/if}</button>
          <button class="close-tab" aria-label={`Close ${tab.title}`} onclick={() => { void closeTab(tab.key); }}>×</button>
          {#if contextKey === tab.key}
            <div class="tab-context" role="menu">
              {#if tab.kind === "launch"}<button role="menuitem" onclick={() => { contextKey = null; void restart(tab); }}>Restart</button>{/if}
              <button role="menuitem" onclick={() => { contextKey = null; closeTab(tab.key); }}>Close tab</button>
            </div>
          {/if}
        </div>
      {/each}
      <button class="new-terminal" disabled={!activeRepository} aria-label="New terminal" title={activeRepository ? `New shell in ${activeRepository.name}` : "Open a repository first"} onclick={newShellTab}>+</button>
    </div>
    <span class="terminal-active-path">{activeTab?.repoName ?? activeRepository?.path ?? "No repository"}</span>
  </header>
  {#if message}<div class="terminal-message" role="alert">{message}<button aria-label="Dismiss terminal error" onclick={() => { message = null; }}>×</button></div>{/if}
  <div class="terminal-views">
    {#each tabs as tab (tab.key)}
      <div class="terminal-view" class:shown={tab.key === activeKey} data-terminal-key={tab.key}></div>
    {/each}
    {#if tabs.length === 0}<div class="terminal-empty">Select + to open a shell in the active repository.</div>{/if}
  </div>
</section>

<style>
  .terminal-panel{position:relative;display:flex;flex-direction:column;flex-shrink:0;min-height:0;background:#14171e;border-top:1px solid #2a2e39;color:#c5cbd7}
  .terminal-panel.hidden{display:none}
  .resize-handle{position:absolute;z-index:2;top:-4px;left:0;right:0;height:8px;cursor:row-resize}
  .resize-handle:hover{background:#66d7b655}
  .terminal-toolbar{height:34px;flex-shrink:0;display:flex;align-items:center;justify-content:space-between;border-bottom:1px solid #2a2e39;background:#181b23;padding:0 10px 0 8px;gap:12px}
  .terminal-tabs{display:flex;align-items:center;gap:4px;min-width:0;overflow-x:auto}
  .terminal-tab{position:relative;display:flex;align-items:center;max-width:230px;border:1px solid transparent;border-radius:4px}
  .terminal-tab.active{background:#252b36;border-color:#394353}
  .terminal-tab button,.new-terminal{height:27px;padding:0 8px;border:0;background:transparent;color:#aeb8c9;font:inherit;font-size:10px;white-space:nowrap}
  .terminal-tab button:first-child{overflow:hidden;text-overflow:ellipsis}
  .terminal-tab button:hover,.new-terminal:hover:not(:disabled){color:#e1e6ef;background:#ffffff0b}
  .terminal-tab small{margin-left:5px;color:#d8bc75;font-size:9px}
  .terminal-tab .close-tab{padding:0 6px;color:#7d8699;font-size:15px}
  .new-terminal{width:28px;color:#8ce2c8;font-size:17px}
  .new-terminal:disabled{opacity:.35}
  .terminal-active-path{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:#707e94;font:10px "JetBrains Mono",monospace}
  .terminal-views{position:relative;flex:1;min-height:0;overflow:hidden}
  .terminal-view{position:absolute;inset:0;display:none;padding:7px 9px}
  .terminal-view.shown{display:block}
  .terminal-empty{height:100%;display:grid;place-items:center;color:#68768c;font-size:11px}
  .terminal-message{display:flex;align-items:center;gap:8px;padding:3px 10px;background:#432a30;color:#f0b5bf;font-size:10px}
  .terminal-message button{margin-left:auto;border:0;background:transparent;color:inherit}
  .tab-context{position:absolute;z-index:4;top:calc(100% + 2px);left:0;min-width:100px;padding:4px;background:#202632;border:1px solid #3a4351;border-radius:5px;box-shadow:0 8px 20px #0008}
  .tab-context button{width:100%;text-align:left}
  :global(.terminal-view .xterm){height:100%}
</style>
