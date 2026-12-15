# Gitreal

Gitreal is a lightweight, always-open Linux desktop app for seeing your Git
history as a branch graph, with tabs for your repositories. You can do everyday
Git work wherever you are: fetch, pull and push; manage branches; merge, rebase,
cherry-pick, revert or reset; stage and commit; and inspect diffs. The interface
shows changes only after Git confirms them. It is for Linux developers who want
a fast, low-resource Git view that stays open.

- Light on memory and CPU, including when you are not using it.
- Predictable: destructive actions ask first, and force pushes use a lease.
- Uses your Git, SSH agent and credential helpers, so your usual setup works.
- Secure by default, with a small webview permission surface.

![Gitreal](docs/screenshot.png)
<!-- Owner: add a real screenshot at docs/screenshot.png; do not invent one. -->

## Install

### .deb (recommended on Pop!_OS and Ubuntu)

Download the `.deb` from [Gitreal Releases](https://github.com/Dissolutio/gitreal/releases/latest), then install it:

```sh
sudo apt install ./Gitreal_*.deb
```

### AppImage

Download the AppImage, then make it executable and run it from its download
folder:

```sh
chmod +x Gitreal_*.AppImage
./Gitreal_*.AppImage
```

AppImage needs FUSE support. On Pop!_OS or Ubuntu 22.04, install `libfuse2`:

```sh
sudo apt install libfuse2
```

On Pop!_OS or Ubuntu 24.04, install `libfuse2t64` instead:

```sh
sudo apt install libfuse2t64
```

### Updates

Gitreal checks for updates about 30 seconds after launch and every six hours.
Choose **Check for updates** in the tray to check now, or turn off **Check for
updates automatically** there. When an update is available, choose **Update &
restart**. AppImage updates in place; a `.deb` update asks for your password to
install the package.

## Using Gitreal

### Command line

| Command | What it does |
| --- | --- |
| `gitreal` | Show the window. |
| `gitreal open [PATH]` | Open the repository containing `PATH` (default: current directory) in a tab. |
| `gitreal --toggle` | Show or hide the window, for a keyboard shortcut. |
| `gitreal --hidden` | Start in the tray (used by autostart). |
| `gitreal --help`, `-h` | Print usage and exit. |
| `gitreal --version`, `-V` | Print the version and exit. |

Unknown or extra arguments print an error and exit with code 2.

### Open repositories and switch tabs

Use the **+** button to choose a repository, or run `gitreal open .` from its
directory in a terminal. The `.deb` adds `gitreal` to your path; if you use the
AppImage, make its executable available on your path as `gitreal` first. Each
repository gets a tab. Use **Ctrl+T** to open a tab, **Ctrl+Tab** and
**Ctrl+Shift+Tab** to move between tabs, and **Ctrl+W** to close the current
tab.

### Read the graph

Follow the lanes to see how branches connect. Local branches, remote branches
and tags have distinct icons and labels; local branches also show **↑** ahead
and **↓** behind counts when an upstream is configured. The **WIP** row marks
uncommitted changes. Select a commit to inspect its message, author, parents and
changed files.

### Work with branches and commits

Use **Fetch**, **Pull** and **Push** for the current branch. Pull only
fast-forwards. Force push is available from the push menu and always asks you
to confirm the remote and branch before using a lease. Right-click a branch or
commit for more actions; double-click a branch to check it out. Branch menus
include merge and rebase, while commit menus include cherry-pick, revert and
reset. You can also create, rename and delete branches, and apply, pop or drop
stashes.

### Stage, commit and review changes

Choose **WIP** to see staged, unstaged and untracked files. Select a file to
view its changes, then stage or unstage it. Discard unstaged changes per file
or use **Discard All**; Gitreal confirms first, keeps staged changes, and offers
**Undo**. Add a summary and optional description to commit; you can also amend
the previous commit.

### Resolve an interrupted merge or rebase

If Git stops on conflicts, Gitreal shows a banner with the operation and
conflicted-file count. Resolve the files, then choose **Continue**; you can
**Skip** a step when offered, **Abort** the operation, or open the repository
in VSCode.

### Auto-fetch

Auto-fetch checks remote updates when you activate a repository tab or bring
the window back into focus. It fetches remote-tracking refs only; it never
pulls, because pulling changes your branch. Turn it off with **Auto-fetch** in
the tray menu.

### GitHub features

Install the [GitHub CLI (`gh`)](https://cli.github.com/) and run
`gh auth login` to use GitHub repository autocomplete, create a GitHub
repository, or publish a local repository. From the **+** menu, choose
**Clone repository…** to find and clone a repository you can access, or paste
any HTTPS/SSH Git URL (public repositories can be cloned without `gh`).
**New GitHub repository…** creates a repository and clones it into your
projects folder. **Publish to GitHub…** creates a GitHub repository for an
existing local repository and pushes its current branch. Gitreal never reads,
stores, or passes around your GitHub token; GitHub authentication stays inside
the `gh` CLI.

The pinned **Pull requests** tab lists your open pull requests across GitHub,
grouped by what they need next: ones you opened, are assigned to or asked to
review, and ones in your own repositories. From there you can open one on
GitHub, open its repository in Gitreal, or check out its branch. You can also
merge it, approve workflow runs that wait for approval, or close it, each after
a confirmation. Merging and approving point out changed files that affect CI,
installs or builds; set the patterns with `pulls_risk_red` and `pulls_risk_amber`
in the configuration file. The list
refreshes only while the tab is open and the window is focused.

### Terminals and project commands

Press **Ctrl+`** to show or hide the built-in terminal. The **🚀 Launch** button
can suggest a development command from project files; review and confirm a
suggestion before its first run so Gitreal never guesses and executes a
command on its own. You can edit or reset the saved command and choose whether
it runs in the built-in or an external terminal.

The terminal button opens your chosen external terminal in the repository. Use
its settings menu to select a terminal (for example, Ghostty) and choose the
button emoji. **Open in VSCode** opens the repository in VSCode. Gitreal
resolves your login-shell environment in the background for VSCode, external
terminals, launches and Git jobs; use **Reload shell environment** in the tray
menu after changing shell startup settings.

### Make room for your work

Drag the dividers to resize the sidebar and details panel. Their widths are
remembered, and the diff view can widen the details panel when you need more
space.

### Keep Gitreal close at hand

Choose **Start at login** in the tray to start Gitreal with your session.
Closing the window hides it in the tray; choose **Quit** there to exit. You can
bind a system shortcut to `gitreal --toggle`: on Pop!_OS 22.04, use **Settings
→ Keyboard → Custom Shortcuts**; on Pop!_OS 24.04, use **COSMIC Settings →
Keyboard → Custom Shortcuts**.

## Developing Gitreal

### Prerequisites

On Pop!_OS or Ubuntu 22.04, install the native build dependencies used by CI,
along with the common build tools:

```sh
sudo apt-get update
sudo apt-get install -y build-essential curl file git pkg-config \
  libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev
```

Install Rust with [rustup](https://rustup.rs/), then install the stable toolchain
and the components CI checks:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
rustup default stable
rustup component add rustfmt clippy
```

Install Node.js LTS with a version manager such as [nvm](https://github.com/nvm-sh/nvm). If your Node installation does not include Corepack, install it with `npm install --global corepack`. Then activate the pnpm version pinned by this project:

```sh
nvm install --lts
corepack enable
corepack prepare pnpm@10.34.9 --activate
```

### Get started

```sh
git clone https://github.com/Dissolutio/gitreal.git
cd gitreal
pnpm install
pnpm tauri:dev
```

`pnpm tauri:dev` starts **Gitreal Dev**: a development build with its own app
identity (window title "Gitreal (dev)"), so it runs next to an installed
Gitreal instead of handing off to it. It keeps its settings separately in
`~/.config/gitreal-dev/config.toml`, so experiments don't touch your real tabs
or preferences. The command keeps running while the app is open (it rebuilds
when you change code); stop it with Ctrl+C or by quitting the app.

Plain `pnpm tauri dev` uses the installed app's identity. If Gitreal is already
running, the development build hands its request to that window and exits
immediately; quit Gitreal from the tray first if you use it.

### Checks

Run these commands from the repository root; they are the frontend and
dependency checks used by CI:

```sh
pnpm install --frozen-lockfile
pnpm audit --prod --audit-level high
pnpm check:versions
pnpm check
pnpm test
pnpm build
```

From `src-tauri/`, CI runs the Rust checks:

```sh
cargo audit
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

To run one frontend test, select its file and test name:

```sh
pnpm test src/lib/display.test.ts -t "leaves plain ASCII and emoji unchanged"
```

### Project layout

| Path | What you will find |
| --- | --- |
| `src/` | Svelte interface, graph canvas, terminals and frontend helpers. |
| `src-tauri/src/` | Rust desktop backend and typed native commands. |
| `src-tauri/src/repo/` | Git repository reads, graph layout, and queued operations. |
| `docs/` | Architecture and native API reference. |

For module boundaries, data flow and the detailed native API, see
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

### How work flows

Branch from `dev` and open a pull request into `dev`. CI must be green before
the change is ready. `main` is release-only: every push to `main` triggers a
signed release.

### Releases and signing

The release workflow builds and publishes signed AppImage and `.deb` packages;
the signing keys are stored in repository secrets and must never be committed.
Pull requests that change the release workflow, bundle settings, desktop entry
or icons run the Bundle check, which builds and verifies both packages.

### Contributing

- Put performance first: avoid polling, keep idle work to a minimum, and measure
  before adding background work.
- Do not interpolate untrusted values into shell commands. Validate Git names
  and paths, and pass Git arguments without a shell.
- Do not add webview permissions or render repository content as HTML without
  security review.
- Keep automatic Git work from executing repository-configured helpers; status
  reads, for example, disable the configured fsmonitor command.
- Keep pull requests small and focused, and add tests for behavior you change.

## License

License information will be added when the owner chooses a license.
<!-- Owner: add a LICENSE file and link it here after choosing a license. -->
