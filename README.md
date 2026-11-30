# NEXA Studio

The IDE for [NEXA](https://github.com/NEXA-New-Language/nexa) — write, check, and run NEXA programs in one place.

## Features

- **Editor** — NEXA syntax highlighting (CodeMirror 6), line numbers, 4-space indent, undo/redo.
- **Run** — compiles the program with the real NEXA compiler and runs it; output appears in the Output pane. A runaway program is stopped after 10 seconds. UI programs launch their window.
- **Check** — parse, semantic analysis, and lint; errors and warnings appear in the Problems pane with line and column. Click a problem to jump to it.
- **Files** — New / Open / Save (Ctrl+S), folder explorer for `.nexa` files, built-in samples.
- **Shortcuts** — Ctrl/Cmd+S saves, Ctrl/Cmd+Enter runs.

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

## Notes

- The NEXA compiler version is pinned in `src-tauri/Cargo.toml` (`nexa = { git = ..., tag = "v1.1.0" }`). Bump the tag to track a newer NEXA release.
- The NEXA syntax highlighting lives in `src/nexa-lang.ts` and follows the [NEXA grammar documentation](https://github.com/NEXA-New-Language/NEXA-Grammar.doc).
