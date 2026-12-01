# NEXA Studio

The IDE for [NEXA](https://github.com/NEXA-New-Language/nexa) — write, check, and run NEXA programs in one place.

## Screenshots

![Welcome window](docs/screenshots/screenshot-welcome.png)
*The welcome window — NEXA logo, new project, recent projects, samples.*

![Editor window](docs/screenshots/screenshot-editor.png)
*The editor — Fibonacci sample with the integrated terminal open.*

## Features

- **Editor** — NEXA syntax highlighting (CodeMirror 6), line numbers, 4-space indent, undo/redo.
- **Run** — compiles the program with the real NEXA compiler and runs it; output appears in the Output pane. A runaway program is stopped after 10 seconds. UI programs launch their window.
- **Check** — parse, semantic analysis, and lint; errors and warnings appear in the Problems pane with line and column. Click a problem to jump to it.
- **Two windows** — the welcome screen and the editor are separate windows (Xcode-style). On launch only the welcome window shows: a dark screen with the NEXA logo, actions (new project, open folder), recent projects (up to 10, remembered locally), and quick links to the built-in samples. Opening anything shows the editor window and hides the welcome window. The Home button returns to the welcome window; closing the editor window does the same, and closing the welcome window quits the app.
- **Files** — New / Open / Save (Ctrl+S), folder tree for `.nexa` files and `nexa.toml` (expand/collapse), built-in samples.
- **Terminal** — an integrated terminal in the bottom panel (Output / Problems / Terminal, Ctrl+` to toggle). It runs your real shell in the project folder, so you can run `nexa run`, `nexa check`, `ls`, and anything else there. `nexa` works in the terminal right away: the terminal puts `~/.local/bin` on PATH, and if the CLI is not installed it is installed automatically the first time you open the terminal (same SHA-256-verified download as the one-click install in the status bar; if the install fails, the terminal says so plainly).
- **Xcode-style UI** — clean toolbar with grouped actions and icons, resizable sidebar / output panels (drag the splitters), light and dark themes (toolbar toggle, dark by default). The UI is in English; a language toggle is a possible future addition.
- **AI Copilot** — ask a local Ollama model about the code in the editor (right panel). Quick actions: explain the code, find and fix bugs. Answers can be copied or inserted into the editor. The model runs on your machine, so code never leaves it. The copilot can also *do* things: read/write files, list project files, run `nexa check` / `nexa run`, and run shell commands — each action asks for your approval first (see below).
- **nexa CLI integration** — Studio detects the `nexa` CLI, shows its version in the status bar, installs it on one click when missing, and uses it for `nexa new` and `nexa run` when available (falling back to the embedded compiler otherwise).
- **Shortcuts** — Ctrl/Cmd+S saves, Ctrl/Cmd+Enter runs, Ctrl/Cmd+` toggles the terminal.

## AI Copilot

The copilot talks to [Ollama](https://ollama.com/) on your machine (default `http://localhost:11434`, model `qwen2.5-coder:7b`). Set the URL and model in the copilot panel — they are remembered for next time.

```bash
# One-time setup on your machine:
ollama serve
ollama pull qwen2.5-coder:7b
```

Then open the Copilot panel in the toolbar, click Check Connection, and ask away. If Ollama is not running or the model is not pulled, the panel shows what to do.

### Copilot tools (commands)

When a task needs an action, the model replies with JSON tool calls and Studio runs them in a loop (up to 5 turns):

- `read_file` / `write_file` — read or write a file (parent folders are created as needed).
- `list_files` — list `.nexa` files in a folder as a tree.
- `nexa_check` / `nexa_run` — check or run NEXA source (10s timeout for runs).
- `shell` — run a shell command inside the project folder.

**Approval (on by default):** before any tool runs, the panel lists the requested operations with a checkbox each — check what to allow and click Run Selected, or Deny All to refuse them all. Nothing runs without your approval unless you turn on Auto-approve commands in the copilot settings. Executed commands and their results are shown in the panel log.

**Safety:** shell commands run only inside the opened project folder, and destructive commands (`rm -rf /`, `sudo`, pipes into a shell, fork bombs, …) are rejected by a blocklist. Tool results are truncated to 4000 characters.

## nexa CLI integration

Studio embeds the NEXA compiler as a library, so it works with no CLI at all. When the `nexa` CLI is installed, Studio prefers it:

- **Detection** — the status bar shows `CLI v1.1.0` (or `CLI not installed`). The CLI is found on `PATH` and in `~/.local/bin`.
- **Install** — click the status-bar indicator (or the CLI line on the start screen) to download the v1.1.0 release asset for your platform from GitHub, verify its SHA-256, and place the binary in `~/.local/bin`. Linux x86_64 / aarch64, macOS x86_64 (Apple Silicon runs it through Rosetta 2), and Windows x86_64 are supported.
- **New project** — New Project uses `nexa new`; when the CLI is missing (or its creation fails), Studio creates the folder, `nexa.toml`, and `main.nexa` itself instead.
- **Run** — for non-UI programs, Run uses `nexa run` in a temporary project when the CLI is available; otherwise it uses the embedded library. UI programs always use the embedded library (detached launch).

One limitation: when a run goes through the CLI, its diagnostics are plain text, so they are shown in the Output pane but not parsed into the Problems pane (the embedded library path still fills Problems).

## Welcome window and editor window

Studio has two windows, like Xcode: a welcome window and an editor window. They never share a screen — the welcome window has no toolbar, Run button, or terminal, and the editor window has no welcome content.

On launch only the welcome window shows:

- **NEXA logo** — the glowing NEXA "Code Beyond" logo as the hero.
- **Actions** — Create a New Project and Open a Project or Folder, each with an icon and a one-line description.
- **Recent projects** — folders you opened or created, most recent first (up to 10, stored in localStorage). Click one to open it. When there are none yet, the pane says so plainly.
- **Samples** — open one of the five built-in samples (Hello, World / Fibonacci / Arrays & Loops / Structs / Counter (UI)) straight into the editor.

Opening a project, a folder, or a sample shows the editor window and hides the welcome window. The Home button in the toolbar returns to the welcome window at any time, and so does closing the editor window. Closing the welcome window quits the app.

## How it works

NEXA Studio is a [Tauri](https://tauri.app/) desktop app (Rust + TypeScript/Vite). The Rust backend depends on the `nexa` compiler crate itself (pinned to the v1.1.0 release), so the code you run in Studio is compiled by the same compiler as the `nexa` CLI. Running a program compiles it to a temporary native binary, executes it, captures the output, and removes the binary.

## Requirements

- A C compiler for linking (e.g. `gcc` on Linux) — the same requirement as the `nexa` CLI.
- For UI programs: GTK3 (same as the `nexa` CLI).

## Development

```bash
npm install
npm run tauri dev
```

## Build

```bash
npm run tauri build
```

### Screenshots (dev-only)

The GitHub Actions workflow "UI Screenshots" captures two screenshots on every push to main: the welcome window (`screenshot-welcome.png`) and the editor (`screenshot-editor.png`).

To capture the editor view locally, launch with `NEXA_STUDIO_SCREENSHOT=editor` — the app skips the welcome window and opens the Fibonacci sample in the editor instead, with the terminal open. This is a dev-only hook; it does nothing in normal use.

## Notes

- The NEXA compiler version is pinned in `src-tauri/Cargo.toml` (`nexa = { git = ..., tag = "v1.1.0" }`). Bump the tag to track a newer NEXA release.
- The NEXA syntax highlighting lives in `src/nexa-lang.ts` and follows the [NEXA grammar documentation](https://github.com/NEXA-New-Language/NEXA-Grammar.doc).
