# NEXA Studio

The IDE for [NEXA](https://github.com/NEXA-New-Language/nexa) — write declarative UI, ship a native app, in an instant. Even on a weak PC, together with AI, verified by the compiler.

**Version 0.2.0** — embedded compiler updated to NEXA v2.0.0 (the tool is `ilico`, projects use `ilico.toml`; payload enums, `Option`/`Result`, foundation builtins, `break`/`continue`/`for`, Checkbox labels), packages and file imports resolved in Check/Run, HTTP/JSON/datetime builtins, a bright redesign with the new wave-N logo (flat blue/violet on white/light-grey, simple Xcode-style welcome window, light theme by default), and new Enum & Match / HTTP & JSON samples.

## Screenshots

![Welcome window](docs/screenshots/screenshot-welcome.png)
*The welcome window — NEXA logo, new project, recent projects, samples.*

![Editor window](docs/screenshots/screenshot-editor.png)
*The editor — Enum & Match sample with its output.*

## Features

- **Editor** — NEXA syntax highlighting (CodeMirror 6), line numbers, 4-space indent, undo/redo.
- **Run** — compiles the program with the embedded NEXA compiler (v2.0.0) and runs it; output appears in the Output pane. A runaway program is stopped after 10 seconds. UI programs launch in their own separate window. Programs with `import` resolve file imports and `ilico.toml` packages, including unsaved editor changes.
- **Check** — parse, semantic analysis, and lint (imports and packages resolved); errors and warnings appear in the Problems pane with file, line, column, and hints. Click a problem to jump to it.
- **Two windows** — the welcome screen and the editor are separate windows (Xcode-style). On launch only the welcome window shows: a bright screen with the NEXA logo, actions (new project, open folder), recent projects (up to 10, remembered locally), and quick links to the built-in samples. Opening anything shows the editor window and hides the welcome window. The Home button returns to the welcome window; closing the editor window does the same, and closing the welcome window quits the app.
- **Files** — New / Open / Save (Ctrl+S), VS Code-style folder tree for `.nexa` files and `ilico.toml` (expand/collapse, click to open and edit), built-in samples (Hello, World / Fibonacci / Arrays & Loops / Structs / Enum & Match / HTTP & JSON / Counter (UI)).
- **Terminal** — an integrated terminal in the bottom panel (Output / Problems / Terminal, Ctrl+` to toggle). It runs your real shell in the project folder, so you can run `ilico run`, `ilico check`, `ls`, and anything else there. `ilico` works in the terminal right away: the terminal puts `~/.local/bin` on PATH, and if the CLI is not installed it is installed automatically the first time you open the terminal (same SHA-256-verified download as the one-click install in the status bar; if the install fails, the terminal says so plainly).
- **Xcode-style UI, NEXA identity** — bright, simple Xcode-style welcome window (wave-N logo and version on the left, plain action rows on the right), light editor theme by default with the logo's blue/violet accents, gradient Run button, resizable sidebar / output panels (drag the splitters), light and dark themes (toolbar toggle, light by default). The UI is in English; a language toggle is a possible future addition.
- **AI Copilot** — ask a local Ollama model about the code in the editor (right panel). Quick actions: explain the code, find and fix bugs. Answers can be copied or inserted into the editor. The model runs on your machine, so code never leaves it. The copilot can also *do* things: read/write files, list project files, run `ilico check` / `ilico run`, and run shell commands — each action asks for your approval first (see below).
- **ilico CLI integration** — Studio detects the `ilico` CLI, shows its version in the status bar, installs v2.0.0 on one click when missing, and uses it for `ilico new` and in the integrated terminal. Check/Run always use the embedded compiler, so they work even with no CLI installed.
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
- `ilico_check` / `ilico_run` — check or run NEXA source (10s timeout for runs).
- `shell` — run a shell command inside the project folder.

**Approval (on by default):** before any tool runs, the panel lists the requested operations with a checkbox each — check what to allow and click Run Selected, or Deny All to refuse them all. Nothing runs without your approval unless you turn on Auto-approve commands in the copilot settings. Executed commands and their results are shown in the panel log.

**Safety:** shell commands run only inside the opened project folder, and destructive commands (`rm -rf /`, `sudo`, pipes into a shell, fork bombs, …) are rejected by a blocklist. Tool results are truncated to 4000 characters.

## ilico CLI integration

Studio embeds the NEXA compiler as a library, so it works with no CLI at all. When the `ilico` CLI is installed, Studio prefers it:

- **Detection** — the status bar shows `CLI v2.0.0` (or `CLI not installed`). The CLI is found on `PATH` and in `~/.local/bin`.
- **Install** — click the status-bar indicator (or the CLI line on the start screen) to download the v2.0.0 release asset for your platform from GitHub, verify its SHA-256, and place the binary in `~/.local/bin`. Linux x86_64 / aarch64, macOS x86_64, macOS Apple Silicon (native), and Windows x86_64 are supported.
- **New project** — New Project uses `ilico new`; when the CLI is missing (or its creation fails), Studio creates the folder, `ilico.toml`, and `main.nexa` itself instead.
- **Run / Check** — always the embedded compiler (v2.0.0). The CLI is for `ilico new`, the terminal, and use outside Studio. (Since NEXA v2.0.0 the tool is `ilico` and the project file is `ilico.toml`; there is no `nexa` command.)

Programs with `import` must be saved to a file first so imports can be resolved; Studio says so plainly instead of failing obscurely.

## Welcome window and editor window

Studio has two windows, like Xcode: a welcome window and an editor window. They never share a screen — the welcome window has no toolbar, Run button, or terminal, and the editor window has no welcome content.

On launch only the welcome window shows:

- **NEXA logo** — the wave-N mark in flat blue/violet, with the app name and version under it.
- **Actions** — Create a New Project and Open a Project or Folder, each with an icon and a one-line description.
- **Recent projects** — folders you opened or created, most recent first (up to 10, stored in localStorage). Click one to open it. When there are none yet, the pane says so plainly.
- **Samples** — open one of the seven built-in samples (Hello, World / Fibonacci / Arrays & Loops / Structs / Enum & Match / HTTP & JSON / Counter (UI)) straight into the editor.

Opening a project, a folder, or a sample shows the editor window and hides the welcome window. The Home button in the toolbar returns to the welcome window at any time, and so does closing the editor window. Closing the welcome window quits the app.

## How it works

NEXA Studio is a [Tauri](https://tauri.app/) desktop app (Rust + TypeScript/Vite). The Rust backend depends on the `nexa` compiler crate itself (pinned by rev to the v2.0.0 release commit; the package is named `ilico`, the library crate keeps the language name), so the code you run in Studio is compiled by the newest NEXA compiler. Running a program compiles it to a temporary native binary, executes it, captures the output, and removes the binary.

## Requirements

- A C compiler for linking (e.g. `gcc` on Linux) — the same requirement as the `ilico` CLI.
- For UI programs: GTK3 (same as the `ilico` CLI).

## Development

```bash
npm install
npm run tauri dev
```

The canonical logo is `src/assets/nexa-logo.svg` (wave-N, flat blue `#0071FF` /
violet `#7D31F8`). Regenerate every app icon from it with `npm run icons`;
`tauri build` also runs this first, so bundled icons never drift from the mark.

## Build

```bash
npm run tauri build
```

### Screenshots (dev-only)

The GitHub Actions workflow "UI Screenshots" captures two screenshots on every push to main: the welcome window (`screenshot-welcome.png`) and the editor (`screenshot-editor.png`), and uploads them as the `ui-screenshots` artifact. It does not commit them back, so the images under `docs/screenshots/` are refreshed from that artifact when the UI changes.

To capture the editor view locally, launch with `NEXA_STUDIO_SCREENSHOT=editor` — the app skips the welcome window and opens the Enum & Match sample in the editor instead. This is a dev-only hook; it does nothing in normal use.

## Notes

- The NEXA compiler version is pinned in `src-tauri/Cargo.toml` (`nexa = { package = "ilico", git = ..., rev = "39c64af..." }`, the v2.0.0 release commit). Bump the rev to track newer NEXA releases.
- The NEXA syntax highlighting lives in `src/nexa-lang.ts` and follows the [NEXA grammar documentation](https://github.com/NEXA-New-Language/NEXA-Grammar.doc).
