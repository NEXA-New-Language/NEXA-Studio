// NEXA Studio backend: compile and run NEXA code with the real NEXA
// compiler (the `nexa` crate, pinned by rev to the v2.0.0
// release commit), plus file I/O for the editor.
//
// Run flow mirrors the `ilico run` CLI: compile the source to a temporary
// native binary, execute it, capture its output, remove the binary.
// A runaway program (e.g. `while true`) is killed after RUN_TIMEOUT_SECS.
// UI programs are launched detached instead — their window is the point,
// not their stdout.

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tauri::Emitter;
use tauri::Manager;

/// Seconds before a running program is killed (CLI programs only).
const RUN_TIMEOUT_SECS: u64 = 10;

#[derive(Serialize, Clone, Debug)]
struct Diag {
    line: usize,
    col: usize,
    kind: String,
    severity: String,
    message: String,
    rendered: String,
    file_name: String,
    hint: Option<String>,
}

#[derive(Serialize)]
struct CheckResult {
    ok: bool,
    diagnostics: Vec<Diag>,
}

#[derive(Serialize)]
struct RunResult {
    compiled: bool,
    output: String,
    exit_code: Option<i32>,
    timed_out: bool,
    launched_ui: bool,
    diagnostics: Vec<Diag>,
}

fn to_diag(diag: &nexa::diagnostics::Diagnostic, source: &str, file_name: &str) -> Diag {
    let rendered = nexa::render_diagnostic(diag, source, Path::new(file_name));
    Diag {
        line: diag.span.line,
        col: diag.span.col,
        kind: diag.kind.clone(),
        severity: format!("{:?}", diag.severity),
        message: diag.message.clone(),
        rendered,
        file_name: diag.file_name.clone(),
        hint: diag.hint.clone(),
    }
}

fn temp_bin_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "nexa-studio-run-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ))
}

/// True when the source has a top-level `import` (file or package).
/// Bare-source APIs reject imports, so those programs go through the
/// file-based compiler API instead.
fn source_has_import(source: &str) -> bool {
    source.lines().any(|line| {
        let t = line.trim_start();
        t.starts_with("import ") || t.starts_with("import\t") || t.starts_with("import\"")
    })
}

/// Build the package import context for a file/project, the same way the
/// CLI does: walk up to ilico.toml, load the manifest, resolve
/// `[dependencies]`. Any failure falls back to file imports only.
fn import_context_for(
    file_path: Option<&str>,
    project_dir: Option<&str>,
) -> nexa::imports::ImportContext {
    let start = file_path
        .and_then(|p| Path::new(p).parent().map(|d| d.to_path_buf()))
        .or_else(|| project_dir.map(PathBuf::from));
    let Some(mut dir) = start else {
        return nexa::imports::ImportContext::empty();
    };
    loop {
        if dir.join("ilico.toml").is_file() {
            if let Ok((manifest, _)) = nexa::project::Manifest::load_from_dir(&dir) {
                if let Ok(resolved) =
                    nexa::project::DependencyManager::resolve_all(&manifest, &dir)
                {
                    return nexa::imports::ImportContext {
                        packages: resolved
                            .iter()
                            .map(|d| (d.name.clone(), d.entry.clone()))
                            .collect(),
                    };
                }
            }
            return nexa::imports::ImportContext::empty();
        }
        if !dir.pop() {
            return nexa::imports::ImportContext::empty();
        }
    }
}

/// Write the editor buffer to a hidden temp file beside the real file
/// (so relative imports resolve exactly as they would for the real file,
/// including unsaved changes), run `f` on it, then remove it.
fn with_buffer_file<T>(
    file_path: &str,
    source: &str,
    f: impl FnOnce(&Path) -> T,
) -> Result<T, String> {
    let real = Path::new(file_path);
    let dir = real
        .parent()
        .ok_or_else(|| format!("Invalid file path: {file_path}"))?;
    let buffer = dir.join(format!(
        ".nexa-studio-buffer-{}-{}.nexa",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::write(&buffer, source)
        .map_err(|e| format!("Could not write a temporary buffer file: {e}"))?;
    let result = f(&buffer);
    let _ = std::fs::remove_file(&buffer);
    Ok(result)
}

fn plain_diag(file_name: &str, message: String) -> Diag {
    Diag {
        line: 1,
        col: 1,
        kind: "Studio".to_string(),
        severity: "Error".to_string(),
        message: message.clone(),
        rendered: message,
        file_name: file_name.to_string(),
        hint: None,
    }
}

/// Check with project context: programs with `import` are checked through
/// the file-based API (imports and packages resolved, unsaved buffer
/// included); everything else uses the bare-source API.
fn check_nexa_ctx(
    file_name: String,
    source: String,
    file_path: Option<String>,
    project_dir: Option<String>,
) -> CheckResult {
    if source_has_import(&source) {
        let Some(path) = file_path.as_deref() else {
            return CheckResult {
                ok: false,
                diagnostics: vec![plain_diag(
                    &file_name,
                    "This program uses import. Save it to a file first so imports can be resolved."
                        .to_string(),
                )],
            };
        };
        let ctx = import_context_for(Some(path), project_dir.as_deref());
        let checked = with_buffer_file(path, &source, |buffer| {
            let mut diagnostics: Vec<Diag> = nexa::check_file(buffer, &ctx)
                .iter()
                .map(|d| {
                    let mut diag = to_diag(d, &source, &buffer.to_string_lossy());
                    if diag.file_name == buffer.to_string_lossy() {
                        diag.file_name = path.to_string();
                    }
                    diag
                })
                .collect();
            if diagnostics.is_empty() {
                if let Ok(warnings) = nexa::lint_file(buffer, &ctx) {
                    for w in &warnings {
                        let mut diag = to_diag(w, &source, &buffer.to_string_lossy());
                        if diag.file_name == buffer.to_string_lossy() {
                            diag.file_name = path.to_string();
                        }
                        diagnostics.push(diag);
                    }
                }
            }
            diagnostics
        });
        return match checked {
            Ok(diagnostics) => CheckResult {
                ok: diagnostics.is_empty(),
                diagnostics,
            },
            Err(e) => CheckResult {
                ok: false,
                diagnostics: vec![plain_diag(&file_name, e)],
            },
        };
    }
    check_nexa(file_name, source)
}

#[tauri::command(rename = "check_nexa")]
fn check_nexa_command(
    file_name: String,
    source: String,
    file_path: Option<String>,
    project_dir: Option<String>,
) -> CheckResult {
    check_nexa_ctx(file_name, source, file_path, project_dir)
}

/// Check a program: parse + semantic analysis, then lint. Returns every
/// error and warning with its line and column.
fn check_nexa(file_name: String, source: String) -> CheckResult {
    let mut diagnostics = Vec::new();
    match nexa::analyze_source(&file_name, &source) {
        Ok(_) => {}
        Err(diag) => {
            diagnostics.push(to_diag(&diag, &source, &file_name));
            return CheckResult {
                ok: false,
                diagnostics,
            };
        }
    }
    match nexa::lint_source(&file_name, &source) {
        Ok(warnings) => {
            for w in warnings {
                diagnostics.push(to_diag(&w, &source, &file_name));
            }
        }
        Err(diag) => {
            diagnostics.push(to_diag(&diag, &source, &file_name));
            return CheckResult {
                ok: false,
                diagnostics,
            };
        }
    }
    CheckResult {
        ok: diagnostics.is_empty(),
        diagnostics,
    }
}

/// Compile and run a program. Returns the captured output (stdout + stderr),
/// the exit code, and any compile diagnostics. The Tauri command below is a
/// thin wrapper so tests can pass an explicit CLI path (see `run_nexa_impl`).
/// Bare-source run (tests and simple callers); the Tauri command is
/// `run_nexa_command`, which adds project context.
#[cfg(test)]
fn run_nexa(file_name: String, source: String) -> RunResult {
    run_nexa_impl(file_name, source, None)
}

#[tauri::command(rename = "run_nexa")]
fn run_nexa_command(
    file_name: String,
    source: String,
    file_path: Option<String>,
    project_dir: Option<String>,
) -> RunResult {
    run_nexa_ctx(file_name, source, file_path, project_dir)
}

/// Run with project context. The embedded compiler is the newest NEXA
/// (v2.0.0), so it always wins over an installed CLI, which may be
/// older and reject newer programs. Programs with `import` compile
/// through the file-based API so file imports and packages resolve.
fn run_nexa_ctx(
    file_name: String,
    source: String,
    file_path: Option<String>,
    project_dir: Option<String>,
) -> RunResult {
    if source_has_import(&source) {
        let Some(path) = file_path.as_deref() else {
            return RunResult {
                compiled: false,
                output: String::new(),
                exit_code: None,
                timed_out: false,
                launched_ui: false,
                diagnostics: vec![plain_diag(
                    &file_name,
                    "This program uses import. Save it to a file first so imports can be resolved."
                        .to_string(),
                )],
            };
        };
        let ctx = import_context_for(Some(path), project_dir.as_deref());
        let ui = nexa::source_has_ui_app(&source);
        let bin = temp_bin_path();
        let bin_str = bin.to_string_lossy().to_string();
        let compiled = with_buffer_file(path, &source, |buffer| {
            nexa::compile_file_to_binary_for_target(
                buffer,
                &bin_str,
                &ctx,
                nexa::Target::host(),
            )
        });
        match compiled {
            Ok(Ok(())) => return launch_or_run_binary(&bin, ui),
            Ok(Err(diag)) => {
                let mut d = to_diag(&diag, &source, path);
                if d.file_name.contains(".nexa-studio-buffer-") {
                    d.file_name = path.to_string();
                }
                return RunResult {
                    compiled: false,
                    output: String::new(),
                    exit_code: None,
                    timed_out: false,
                    launched_ui: false,
                    diagnostics: vec![d],
                };
            }
            Err(e) => {
                return RunResult {
                    compiled: false,
                    output: String::new(),
                    exit_code: None,
                    timed_out: false,
                    launched_ui: false,
                    diagnostics: vec![plain_diag(&file_name, e)],
                };
            }
        }
    }
    run_nexa_via_library(&file_name, &source)
}

fn run_nexa_impl(file_name: String, source: String, cli_override: Option<PathBuf>) -> RunResult {
    // Test seam only: an explicit CLI path runs through that CLI (the
    // fake-CLI tests). Production passes None and always uses the
    // embedded compiler, which is newer than any installed CLI release.
    if let Some(cli) = cli_override {
        if !nexa::source_has_ui_app(&source) {
            return run_nexa_via_cli(&cli, &file_name, &source);
        }
    }
    run_nexa_via_library(&file_name, &source)
}

/// Launch a compiled UI binary detached (its window is the point), or
/// run a CLI binary with the timeout and capture its output.
fn launch_or_run_binary(bin: &Path, ui: bool) -> RunResult {
    if ui {
        match Command::new(bin).spawn() {
            Ok(_) => RunResult {
                compiled: true,
                output: "Launched the UI app in its own window. Close its window to quit."
                    .to_string(),
                exit_code: None,
                timed_out: false,
                launched_ui: true,
                diagnostics: vec![],
            },
            Err(e) => {
                let _ = std::fs::remove_file(bin);
                RunResult {
                    compiled: true,
                    output: format!("Failed to launch the UI app: {e}"),
                    exit_code: None,
                    timed_out: false,
                    launched_ui: false,
                    diagnostics: vec![],
                }
            }
        }
    } else {
        let result = run_binary_with_timeout(bin);
        let _ = std::fs::remove_file(bin);
        result
    }
}

/// The original library path: compile with the embedded nexa crate and run.
fn run_nexa_via_library(file_name: &str, source: &str) -> RunResult {
    let bin = temp_bin_path();
    let bin_str = bin.to_string_lossy().to_string();
    // Host target, not the x86-64 Linux default: Studio runs the binary
    // it just built, on whatever machine Studio itself is running on.
    if let Err(diag) =
        nexa::compile_to_binary_for_target(file_name, source, &bin_str, nexa::Target::host())
    {
        return RunResult {
            compiled: false,
            output: String::new(),
            exit_code: None,
            timed_out: false,
            launched_ui: false,
            diagnostics: vec![to_diag(&diag, source, file_name)],
        };
    }

    // UI programs open their own window; CLI programs run captured.
    launch_or_run_binary(&bin, nexa::source_has_ui_app(source))
}

/// Run an already-spawned child with a timeout, capturing stdout + stderr.
/// Returns (combined output, exit code, timed_out). Shared by the library
/// runner and the shell tool.
fn run_child_with_timeout(
    mut child: Child,
    timeout_secs: u64,
) -> (String, Option<i32>, bool) {
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut err = Vec::new();
        if let Some(mut p) = stdout_pipe.take() {
            let _ = p.read_to_end(&mut out);
        }
        if let Some(mut p) = stderr_pipe.take() {
            let _ = p.read_to_end(&mut err);
        }
        let _ = tx.send((out, err));
    });

    let start = Instant::now();
    let mut timed_out = false;
    let mut exit_code: Option<i32> = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => {
                if start.elapsed() > Duration::from_secs(timeout_secs) {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => break,
        }
    }

    let (out, err) = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let mut output = String::from_utf8_lossy(&out).to_string();
    let stderr = String::from_utf8_lossy(&err);
    if !stderr.is_empty() {
        output.push_str(&stderr);
    }
    if timed_out {
        output.push_str(&format!(
            "\n[Stopped: execution exceeded {timeout_secs} seconds]"
        ));
    }
    (output, exit_code, timed_out)
}

fn run_binary_with_timeout(bin: &Path) -> RunResult {
    let child = match Command::new(bin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            return RunResult {
                compiled: true,
                output: format!("Failed to start the program: {e}"),
                exit_code: None,
                timed_out: false,
                launched_ui: false,
                diagnostics: vec![],
            };
        }
    };

    let (output, exit_code, timed_out) = run_child_with_timeout(child, RUN_TIMEOUT_SECS);
    RunResult {
        compiled: true,
        output,
        exit_code,
        timed_out,
        launched_ui: false,
        diagnostics: vec![],
    }
}

/// List .nexa files in a folder (top level only, sorted by name).
#[tauri::command]
fn list_nexa_files(folder: String) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    let entries = std::fs::read_dir(&folder)
        .map_err(|e| format!("Could not open folder ({folder}): {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.extension().map(|e| e == "nexa").unwrap_or(false) {
            files.push(path.to_string_lossy().to_string());
        }
    }
    files.sort();
    Ok(files)
}

/// A node of the folder tree: a directory (with children) or a file
/// (.nexa or ilico.toml).
#[derive(Serialize, Debug)]
struct TreeNode {
    name: String,
    path: String,
    is_dir: bool,
    children: Vec<TreeNode>,
}

fn is_skipped_dir(name: &str) -> bool {
    // Hidden folders, build output, and dependency trees never belong in
    // the file explorer.
    name.starts_with('.') || name == "target" || name == "node_modules" || name == "dist"
}

/// Recursively collect .nexa files and ilico.toml under `dir`. A directory
/// is included only when its subtree contains at least one of them. Depth
/// is capped so a deep tree cannot hang the UI.
fn collect_tree(dir: &Path, depth: usize) -> Vec<TreeNode> {
    if depth > 6 {
        return Vec::new();
    }
    let mut entries: Vec<_> = match std::fs::read_dir(dir) {
        Ok(rd) => rd.flatten().collect(),
        Err(_) => return Vec::new(),
    };
    entries.sort_by_key(|e| e.file_name());
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if is_skipped_dir(&name) {
                continue;
            }
            let children = collect_tree(&path, depth + 1);
            if !children.is_empty() {
                dirs.push(TreeNode {
                    name,
                    path: path.to_string_lossy().to_string(),
                    is_dir: true,
                    children,
                });
            }
        } else if path.is_file()
            && (path.extension().map(|e| e == "nexa").unwrap_or(false) || name == "ilico.toml")
        {
            files.push(TreeNode {
                name,
                path: path.to_string_lossy().to_string(),
                is_dir: false,
                children: Vec::new(),
            });
        }
    }
    dirs.append(&mut files);
    dirs
}

/// List the folder as a tree of directories, .nexa files, and ilico.toml
/// (recursive, sorted, directories first). Empty directories are omitted.
#[tauri::command]
fn list_nexa_tree(folder: String) -> Result<Vec<TreeNode>, String> {
    let root = Path::new(&folder);
    if !root.is_dir() {
        return Err(format!("Could not open folder ({folder})"));
    }
    Ok(collect_tree(root, 0))
}

#[tauri::command]
fn read_file(path: String) -> Result<String, String> {
    std::fs::read_to_string(&path).map_err(|e| format!("Could not read ({path}): {e}"))
}

#[tauri::command]
fn write_file(path: String, content: String) -> Result<(), String> {
    std::fs::write(&path, content).map_err(|e| format!("Could not save ({path}): {e}"))
}

// ---------------------------------------------------------------------------
// AI copilot: ask a local Ollama model about the code in the editor.
// Same approach as Ncode: the local model runs on the user's machine
// (default http://localhost:11434). No API key is needed and no code ever
// leaves the machine. The `pub async fn`s below are the real implementation
// (callable from tests); the `#[tauri::command]` wrappers are thin shells
// around them (the macro and `pub` conflict — see Ncode's E0255).
// ---------------------------------------------------------------------------

// A compact reference of the NEXA language, embedded in every copilot
// prompt so the local model answers about NEXA correctly. See
// NEXA-Grammar.doc for the full grammar.
const NEXA_GRAMMAR: &str = r#"NEXA (version 2.0.0) — a small, statically checked language that compiles to native code. No VM, no GC (reference counting).

RULES
- One statement per line. No semicolons. Line comments start with //.
- No type annotations. Types are inferred.
- Types: Int (64-bit), Float (64-bit), String, Bool, Array(T), Struct, Enum.
- Bindings: `let name = value` (immutable), `var name = value` (mutable), `const name = value` (immutable).
- Arithmetic: + - * / %. Comparisons: == != < <= > >=. Logic: and or not (&& || ! also work).
- String concatenation with +. String equality == != compares content.
- if / else / else if: `if cond { ... } else if cond { ... } else { ... }` — no parentheses around the condition.
- while: `while cond { ... }`. repeat: `repeat count { ... }` — runs the block count times. for: `for item in items { ... }` or `for item, i in items { ... }` (arrays only). `break` and `continue` work in loops.
- Actions (functions): `action name(param1, param2) { ... }`. No parameter types, no return type annotation.
- Return: `return expr` hands a value back; bare `return` exits a void action early. A valued action must return on every path.
- Overloading: several actions may share one name, told apart by inferred parameter types.
- Arrays: `[1, 2, 3]`, `a[i]` reads, `a[i] = v` writes, `len(a)`, `append(a, v)` (in place, returns nothing), `remove_at(a, i)`. Indexing is bounds-checked. `var xs = []` then append infers the element type.
- Structs: `struct Point { x: Int, y: Int }` (fields one per line or comma-separated), literal `Point { x: 10, y: 20 }`, field access `p.x`. Field types: Int, Float, String, Bool, another struct, or an enum. Structs print and compare with ==.
- Enums: `enum Screen { List  Detail  Settings }` with one variant per line (commas optional); variants may carry payloads, e.g. `Circle(Float)`, built as `Shape.Circle(2.0)` and bound in match arms. Values are `Screen.List`. `print` shows `Screen.List`; == and != compare tags and payloads. Built-in generic `Option` (`Option.Some(v)` / `Option.None`) and `Result` (`Result.Ok(v)` / `Result.Err(e)`) work the same way.
- match is a statement (not an expression) and must be exhaustive:
  match screen {
      List { print("list") }
      Detail { print("detail") }
      _ { print("other") }
  }
  `_` is allowed only as the last arm. Missing variants are a compile error listing them.
- Import: `import "utils.nexa"` (file, relative to the importing file) or `import math` (package declared in ilico.toml [dependencies]; add with `ilico add math`). Imported top-level code runs at the import point. One shared namespace; circular imports are an error.
- Builtins: print(value), assert(condition), len(x), append, remove_at, split(s, sep), substring(s, start, length), char_at(s, i), to_string(value), parse_int(s), parse_float(s) (parse failure gives 0 / 0.0; strings are byte-indexed), save_text(path, text), load_text(path).
- Datetime: now(), today(), format_datetime(ts).
- JSON (top-level keys only): json_has(text, key), json_get_string/int/float/bool(text, key), json_escape(s). Missing or wrong-typed keys give "" / 0 / 0.0 / false.
- HTTP (needs system curl): http_get(url), http_post(url, body), http_get_headers(url, ["Authorization: Bearer TOKEN"]), http_post_headers(url, body, headers), then http_status() for the last status code. Only http/https. Put secrets in Authorization, not custom headers.
- Declarative UI: `app("Name") { state count = 0  Window { title("Name")  size(480, 320)  Column { Text(count)  Button("Increment") { on_click { count = count + 1 } } } } }`. Widgets: Window, Column, Row, Container, Text, Button, TextField, Checkbox, Spacer, Divider, Image, Tabs, Scroll. Checkbox takes a label: `Checkbox("Agree", agreed)`. ForEach(item, i in items) { ... } (index required). if/else works inside the UI tree. Tabs(screen, ["List", "Stats"]) binds a String state. Props include spacing, padding, color, font_size, bold. State can hold arrays, structs, and enums.
- Project: ilico.toml with [project], [language] version = "1.1", [build] entry = "src/main.nexa", [dependencies]. CLI: ilico new / run / check / build / add / search.
- There is NO: semicolons, type annotations, ++, --, +=, ternary ?:, switch, exceptions. Use `i = i + 1`, not `i++`.

EXAMPLE
enum Screen {
    List
    Detail
}

action describe(screen) {
    match screen {
        List { return "the list" }
        Detail { return "the detail" }
    }
    return "unknown"
}

print(describe(Screen.List))
"#;

#[derive(Serialize, Deserialize, Clone)]
pub struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
    stream: bool,
}

#[derive(Deserialize)]
struct ChatMessageOut {
    content: String,
}

#[derive(Deserialize)]
struct ChatResponse {
    message: ChatMessageOut,
}

#[derive(Deserialize)]
struct TagsResponse {
    models: Vec<TagModel>,
}

#[derive(Deserialize)]
struct TagModel {
    name: String,
}

fn build_copilot_prompt(code: &str, question: &str) -> String {
    format!(
        r#"You are an AI copilot inside NEXA Studio, a desktop IDE for the NEXA language. Answer in English, clearly and concisely.

NEXA REFERENCE:
{grammar}

CURRENT NEXA PROGRAM:
```nexa
{code}
```

USER QUESTION:
{question}"#,
        grammar = NEXA_GRAMMAR,
        code = code,
        question = question,
    )
}

/// One round of chat with the model. Returns the raw reply text.
async fn call_ollama_chat(
    ollama_url: &str,
    model: &str,
    messages: &[ChatMessage],
) -> Result<String, String> {
    let client = reqwest::Client::new();
    let url = format!("{}/api/chat", ollama_url.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .json(&ChatRequest {
            model: model.to_string(),
            messages: messages.to_vec(),
            stream: false,
        })
        .send()
        .await
        .map_err(|e| {
            format!(
                "Could not connect to Ollama ({url}). Check that Ollama is running (ollama serve). Details: {e}",
                url = url,
                e = e
            )
        })?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "Ollama returned an error ({status}). Check that model '{model}' is pulled (ollama pull {model}). {body}",
            status = status,
            model = model,
            body = body,
        ));
    }
    let parsed: ChatResponse = resp
        .json()
        .await
        .map_err(|e| format!("Could not read Ollama's response: {e}"))?;
    let answer = parsed.message.content.trim().to_string();
    if answer.is_empty() {
        return Err("The model returned an empty response. Please try again.".to_string());
    }
    Ok(answer)
}

/// Ask the local Ollama model a question about the given NEXA code.
/// Callable from tests. The Tauri command below is a thin wrapper.
pub async fn copilot_ask_via_ollama(
    ollama_url: &str,
    model: &str,
    code: &str,
    question: &str,
) -> Result<String, String> {
    let prompt = build_copilot_prompt(code, question);
    call_ollama_chat(
        ollama_url,
        model,
        &[ChatMessage {
            role: "user".to_string(),
            content: prompt,
        }],
    )
    .await
}

/// List the models Ollama has available. Callable from tests.
pub async fn list_ollama_models(ollama_url: &str) -> Result<Vec<String>, String> {
    let client = reqwest::Client::new();
    let url = format!("{}/api/tags", ollama_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| {
            format!(
                "Could not connect to Ollama ({url}). Start Ollama (ollama serve). Details: {e}",
                url = url,
                e = e
            )
        })?;
    if !resp.status().is_success() {
        return Err(format!(
            "Ollama returned an error ({})",
            resp.status()
        ));
    }
    let parsed: TagsResponse = resp
        .json()
        .await
        .map_err(|e| format!("Could not read Ollama's response: {e}"))?;
    Ok(parsed.models.into_iter().map(|m| m.name).collect())
}

#[tauri::command]
async fn check_ollama(ollama_url: String) -> Result<Vec<String>, String> {
    list_ollama_models(&ollama_url).await
}

#[tauri::command]
async fn copilot_ask(
    ollama_url: String,
    model: String,
    code: String,
    question: String,
) -> Result<String, String> {
    copilot_ask_via_ollama(&ollama_url, &model, &code, &question).await
}

// ---------------------------------------------------------------------------
// Copilot tool calling (v2 addition 1).
//
// The model may answer in plain text, or return JSON tool calls:
//   {"tool_calls": [{"tool": "read_file", "args": {"path": "..."}}]}
// Tools run only after the user approves them (frontend approval dialog),
// unless "auto approve" is on. The loop runs at most 5 model turns.
// The backend is stateless: the frontend keeps the chat history.
// ---------------------------------------------------------------------------

const COPILOT_MAX_TOOL_ROUNDS: usize = 5;
const TOOL_RESULT_LIMIT: usize = 4000;

const TOOL_SPEC: &str = r#"TOOLS — when the task needs an action (not just an answer), reply with ONLY a JSON object in this shape, nothing else:
{"tool_calls": [{"tool": "read_file", "args": {"path": "..."}}]}
Available tools:
- read_file(path): read a file, returns its content.
- write_file(path, content): write a file (creates parent folders as needed).
- list_files(folder): list .nexa files under a folder as a tree.
- ilico_check(file_name, source): run NEXA check (parse + analyze + lint) on the given source, returns diagnostics.
- ilico_run(file_name, source): compile and run the given NEXA source (10s timeout), returns its output.
- shell(command, cwd): run a shell command inside the project folder, returns stdout + stderr + exit code.
Rules:
- Use tools only when the task needs an action; otherwise answer in plain text.
- shell runs only inside the project folder. Destructive commands are rejected.
- Put file paths exactly as given; do not invent paths.
"#;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ToolCall {
    pub tool: String,
    pub args: serde_json::Value,
}

#[derive(Serialize, Clone, Debug)]
pub struct ExecutedTool {
    pub tool: String,
    pub args: serde_json::Value,
    pub result: String,
    pub approved: bool,
    pub blocked: bool,
}

#[derive(Serialize)]
pub struct CopilotReply {
    pub done: bool,
    pub answer: String,
    pub pending: Vec<ToolCall>,
    pub executed: Vec<ExecutedTool>,
    pub history: Vec<ChatMessage>,
}

fn copilot_system_message(code: &str) -> ChatMessage {
    ChatMessage {
        role: "system".to_string(),
        content: format!(
            r#"You are an AI copilot inside NEXA Studio, a desktop IDE for the NEXA language. Answer in English, clearly and concisely.

NEXA REFERENCE:
{grammar}

CURRENT NEXA PROGRAM (in the editor):
```nexa
{code}
```

{tools}"#,
            grammar = NEXA_GRAMMAR,
            code = code,
            tools = TOOL_SPEC,
        ),
    }
}

/// Parse a model reply as JSON tool calls. Accepts a bare JSON object or a
/// ```json fenced block. Returns None for a plain-text answer.
fn parse_tool_calls(reply: &str) -> Option<Vec<ToolCall>> {
    let trimmed = reply.trim();
    let json_text = if let Some(start) = trimmed.find("```") {
        let after = &trimmed[start + 3..];
        let body_start = after.find('\n').map(|i| i + 1).unwrap_or(0);
        let body = &after[body_start..];
        match body.find("```") {
            Some(end) => &body[..end],
            None => body,
        }
    } else {
        trimmed
    };
    if !json_text.trim_start().starts_with('{') {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(json_text).ok()?;
    let calls = parsed.get("tool_calls")?.as_array()?;
    let mut out = Vec::new();
    for c in calls {
        let tool = c.get("tool")?.as_str()?.to_string();
        let args = c.get("args").cloned().unwrap_or(serde_json::Value::Null);
        out.push(ToolCall { tool, args });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn truncate_result(text: &str) -> String {
    if text.chars().count() > TOOL_RESULT_LIMIT {
        let mut t: String = text.chars().take(TOOL_RESULT_LIMIT).collect();
        t.push_str("\n…(truncated)");
        t
    } else {
        text.to_string()
    }
}

fn arg_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    args.get(key)?.as_str()
}

fn format_tree(nodes: &[TreeNode], depth: usize) -> String {
    let mut out = String::new();
    for n in nodes {
        out.push_str(&"  ".repeat(depth));
        if n.is_dir {
            out.push_str(&format!("{}/\n", n.name));
            out.push_str(&format_tree(&n.children, depth + 1));
        } else {
            out.push_str(&format!("{}\n", n.name));
        }
    }
    out
}

/// Commands that must never run through the shell tool (case-insensitive
/// substring match on the whole command line).
const SHELL_BLOCKED: &[&str] = &[
    "rm -rf /",
    "rm -rf ~",
    "rm -rf /*",
    "rm -rf .",
    "rm -rf ..",
    "rm -rf $home",
    "rm -rf ${home}",
    "mkfs",
    "dd if=",
    "dd of=/dev",
    "> /dev/",
    ">/dev/",
    "shutdown",
    "reboot",
    "poweroff",
    "halt",
    ":(){",
    "sudo ",
    "| sh",
    "| bash",
    "| zsh",
    "chmod -r /",
    "chmod -r ~",
    "chmod -R /",
    "chmod -R ~",
    "chown -r /",
    "chown -r ~",
    "chown -R /",
    "chown -R ~",
];

/// Validate a shell command: it must be inside the project folder and must
/// not match the destructive-command blocklist. Callable from tests.
pub fn validate_shell_command(
    command: &str,
    cwd: &Path,
    project_dir: &Path,
) -> Result<(), String> {
    if command.trim().is_empty() {
        return Err("Cannot run an empty command.".to_string());
    }
    let lower = command.to_lowercase();
    for pat in SHELL_BLOCKED {
        if lower.contains(pat) {
            return Err(format!("Refusing to run a dangerous command: {pat}"));
        }
    }
    let base = project_dir
        .canonicalize()
        .unwrap_or_else(|_| project_dir.to_path_buf());
    let cwd_abs = if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        base.join(cwd)
    };
    let cwd_canon = cwd_abs.canonicalize().unwrap_or(cwd_abs);
    if !cwd_canon.starts_with(&base) {
        return Err("Shell commands can only run inside the project folder.".to_string());
    }
    Ok(())
}

fn run_shell_command(command: &str, cwd: &Path) -> String {
    #[cfg(windows)]
    let mut cmd = Command::new("cmd");
    #[cfg(windows)]
    cmd.arg("/C");
    #[cfg(not(windows))]
    let mut cmd = Command::new("sh");
    #[cfg(not(windows))]
    cmd.arg("-c");
    let child = match cmd
        .arg(command)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return format!("Failed to start the shell: {e}"),
    };
    let (output, exit_code, timed_out) = run_child_with_timeout(child, 10);
    let mut s = output;
    if !timed_out {
        s.push_str(&format!(
            "[exit code {}]",
            exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "?".to_string())
        ));
    }
    truncate_result(&s)
}

/// Execute one tool call. `project_dir` is the opened project folder (None
/// when no folder is open — the shell tool then refuses to run).
fn execute_tool(call: &ToolCall, project_dir: &Option<String>) -> ExecutedTool {
    let args = &call.args;
    let (result, blocked) = match call.tool.as_str() {
        "read_file" => match arg_str(args, "path") {
            Some(p) => match std::fs::read_to_string(p) {
                Ok(c) => (truncate_result(&c), false),
                Err(e) => (format!("Could not read ({p}): {e}"), false),
            },
            None => ("read_file needs a path.".to_string(), false),
        },
        "write_file" => match (arg_str(args, "path"), arg_str(args, "content")) {
            (Some(p), Some(c)) => {
                let path = Path::new(p);
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                }
                match std::fs::write(path, c) {
                    Ok(()) => (format!("Saved: {p}"), false),
                    Err(e) => (format!("Could not save ({p}): {e}"), false),
                }
            }
            _ => ("write_file needs a path and content.".to_string(), false),
        },
        "list_files" => {
            let folder = arg_str(args, "folder")
                .map(|s| s.to_string())
                .or_else(|| project_dir.clone())
                .unwrap_or_else(|| ".".to_string());
            match std::fs::metadata(&folder) {
                Ok(m) if m.is_dir() => {
                    let tree = collect_tree(Path::new(&folder), 0);
                    (truncate_result(&format_tree(&tree, 0)), false)
                }
                _ => (format!("Could not open folder ({folder})"), false),
            }
        }
        "ilico_check" => {
            let file_name = arg_str(args, "file_name").unwrap_or("copilot.nexa");
            let source = arg_str(args, "source").unwrap_or("");
            let r = check_nexa(file_name.to_string(), source.to_string());
            if r.ok {
                ("Check OK: no problems.".to_string(), false)
            } else {
                let mut out = String::new();
                for d in &r.diagnostics {
                    out.push_str(&format!("{} {}:{} — {}\n", d.severity, d.line, d.col, d.message));
                }
                (truncate_result(&out), false)
            }
        }
        "ilico_run" => {
            let file_name = arg_str(args, "file_name").unwrap_or("copilot.nexa");
            let source = arg_str(args, "source").unwrap_or("");
            let r = run_nexa_impl(file_name.to_string(), source.to_string(), None);
            if !r.compiled {
                let mut out = String::from("Compile error:\n");
                for d in &r.diagnostics {
                    out.push_str(&format!("{} {}:{} — {}\n", d.severity, d.line, d.col, d.message));
                }
                (truncate_result(&out), false)
            } else {
                (truncate_result(&r.output), false)
            }
        }
        "shell" => {
            let command = match arg_str(args, "command") {
                Some(c) if !c.trim().is_empty() => c,
                _ => {
                    return ExecutedTool {
                        tool: call.tool.clone(),
                        args: args.clone(),
                        result: "shell needs a command.".to_string(),
                        approved: true,
                        blocked: false,
                    }
                }
            };
            let Some(proj) = project_dir.as_deref() else {
                return ExecutedTool {
                    tool: call.tool.clone(),
                    args: args.clone(),
                    result: "Open a project folder to use the shell.".to_string(),
                    approved: true,
                    blocked: false,
                };
            };
            let cwd_arg = arg_str(args, "cwd").unwrap_or(".");
            let cwd = Path::new(proj).join(cwd_arg);
            match validate_shell_command(command, &cwd, Path::new(proj)) {
                Err(reason) => {
                    return ExecutedTool {
                        tool: call.tool.clone(),
                        args: args.clone(),
                        result: reason,
                        approved: true,
                        blocked: true,
                    }
                }
                Ok(()) => {}
            }
            (run_shell_command(command, &cwd), false)
        }
        other => (format!("Unknown tool: {other}"), false),
    };
    ExecutedTool {
        tool: call.tool.clone(),
        args: args.clone(),
        result,
        approved: true,
        blocked,
    }
}

fn tool_results_message(executed: &[ExecutedTool]) -> ChatMessage {
    let mut s = String::from("Tool results:\n");
    for e in executed {
        s.push_str(&format!("- {}: {}\n", e.tool, e.result));
    }
    ChatMessage {
        role: "tool".to_string(),
        content: s,
    }
}

fn count_tool_rounds(history: &[ChatMessage]) -> usize {
    history.iter().filter(|m| m.role == "tool").count()
}

/// The returned history never carries the system message: the frontend stores
/// only user/assistant/tool turns, and each call prepends a fresh system
/// message with the current editor code.
fn strip_system_message(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    match messages.first() {
        Some(m) if m.role == "system" => messages.into_iter().skip(1).collect(),
        _ => messages,
    }
}

/// Run the model loop: ask the model, execute approved tool calls, feed the
/// results back, repeat (at most `max_rounds` model calls). When the model
/// asks for tools and auto-approve is off, stop and return the calls as
/// `pending` so the frontend can ask the user.
async fn copilot_turns(
    ollama_url: &str,
    model: &str,
    mut messages: Vec<ChatMessage>,
    auto_approve: bool,
    project_dir: &Option<String>,
    max_rounds: usize,
) -> Result<CopilotReply, String> {
    let mut executed: Vec<ExecutedTool> = Vec::new();
    for _ in 0..max_rounds {
        let reply = call_ollama_chat(ollama_url, model, &messages).await?;
        let Some(calls) = parse_tool_calls(&reply) else {
            messages.push(ChatMessage {
                role: "assistant".to_string(),
                content: reply.clone(),
            });
            return Ok(CopilotReply {
                done: true,
                answer: reply,
                pending: vec![],
                executed,
                history: strip_system_message(messages),
            });
        };
        messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: reply,
        });
        if auto_approve {
            let mut round_results = Vec::new();
            for call in &calls {
                round_results.push(execute_tool(call, project_dir));
            }
            executed.extend(round_results.iter().cloned());
            messages.push(tool_results_message(&round_results));
        } else {
            return Ok(CopilotReply {
                done: false,
                answer: String::new(),
                pending: calls,
                executed,
                history: strip_system_message(messages),
            });
        }
    }
    Ok(CopilotReply {
        done: true,
        answer: "Tool-call limit (5 turns) reached; stopping here.".to_string(),
        pending: vec![],
        executed,
        history: strip_system_message(messages),
    })
}

/// Start a copilot turn (tool-calling chat). Callable from tests.
pub async fn copilot_chat_via_ollama(
    ollama_url: &str,
    model: &str,
    code: &str,
    question: &str,
    history: Vec<ChatMessage>,
    auto_approve: bool,
    project_dir: Option<String>,
) -> Result<CopilotReply, String> {
    let mut messages = vec![copilot_system_message(code)];
    messages.extend(history);
    messages.push(ChatMessage {
        role: "user".to_string(),
        content: question.to_string(),
    });
    copilot_turns(
        ollama_url,
        model,
        messages,
        auto_approve,
        &project_dir,
        COPILOT_MAX_TOOL_ROUNDS,
    )
    .await
}

/// Continue a copilot turn after the user approved/denied pending tool calls.
/// The approved calls run now; denied ones are reported to the model as
/// refused. Callable from tests.
pub async fn copilot_continue_via_ollama(
    ollama_url: &str,
    model: &str,
    code: &str,
    history: Vec<ChatMessage>,
    approved: Vec<ToolCall>,
    denied: Vec<ToolCall>,
    auto_approve: bool,
    project_dir: Option<String>,
) -> Result<CopilotReply, String> {
    let mut messages = vec![copilot_system_message(code)];
    messages.extend(history);
    let mut round_results = Vec::new();
    for call in &approved {
        round_results.push(execute_tool(call, &project_dir));
    }
    for call in &denied {
        round_results.push(ExecutedTool {
            tool: call.tool.clone(),
            args: call.args.clone(),
            result: "The user declined.".to_string(),
            approved: false,
            blocked: false,
        });
    }
    let mut executed = round_results.clone();
    messages.push(tool_results_message(&round_results));
    let remaining = COPILOT_MAX_TOOL_ROUNDS
        .saturating_sub(count_tool_rounds(&messages))
        .max(1);
    let mut reply = copilot_turns(
        ollama_url,
        model,
        messages,
        auto_approve,
        &project_dir,
        remaining,
    )
    .await?;
    let mut all = std::mem::take(&mut executed);
    all.extend(std::mem::take(&mut reply.executed));
    reply.executed = all;
    Ok(reply)
}

#[tauri::command]
async fn copilot_chat(
    ollama_url: String,
    model: String,
    code: String,
    question: String,
    history: Vec<ChatMessage>,
    auto_approve: bool,
    project_dir: Option<String>,
) -> Result<CopilotReply, String> {
    copilot_chat_via_ollama(
        &ollama_url,
        &model,
        &code,
        &question,
        history,
        auto_approve,
        project_dir,
    )
    .await
}

#[tauri::command]
async fn copilot_continue(
    ollama_url: String,
    model: String,
    code: String,
    history: Vec<ChatMessage>,
    approved: Vec<ToolCall>,
    denied: Vec<ToolCall>,
    auto_approve: bool,
    project_dir: Option<String>,
) -> Result<CopilotReply, String> {
    copilot_continue_via_ollama(
        &ollama_url,
        &model,
        &code,
        history,
        approved,
        denied,
        auto_approve,
        project_dir,
    )
    .await
}

// ---------------------------------------------------------------------------
// ilico CLI integration (v2 addition 2).
//
// Studio works without the CLI (the embedded nexa crate), but when the CLI
// is installed it is used for `ilico new` project creation and for `ilico run`
// of non-UI programs. The CLI is installed from the v2.0.0 release assets
// into ~/.local/bin.
// ---------------------------------------------------------------------------

const ILICO_CLI_RELEASE_BASE: &str =
    "https://github.com/NEXA-New-Language/nexa/releases/download/v2.0.0";

#[derive(Serialize, Clone, Debug)]
pub struct CliStatus {
    pub installed: bool,
    pub version: Option<String>,
    pub path: Option<String>,
}

fn ilico_binary_name() -> &'static str {
    if cfg!(windows) {
        "ilico.exe"
    } else {
        "ilico"
    }
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

/// The CLI install directory (~/.local/bin on Unix, %USERPROFILE%\.local\bin
/// on Windows) — where install_nexa_cli_from_release installs the binary,
/// and the directory the terminal prepends to the shell's PATH.
/// Test seam: NEXA_STUDIO_CLI_DIR overrides it (tests only; production
/// never sets this variable).
fn cli_install_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("NEXA_STUDIO_CLI_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".local").join("bin"))
}

/// Search PATH (plus ~/.local/bin) for the `ilico` binary.
pub fn find_nexa_cli() -> Option<PathBuf> {
    let name = ilico_binary_name();
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        dirs.push(PathBuf::from(home).join(".local").join("bin"));
    }
    for dir in dirs {
        let candidate = dir.join(name);
        if candidate.is_file() && is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Read a CLI binary's version via `ilico --version` (e.g. "ilico 2.0.0" -> "2.0.0").
/// Returns None when the binary cannot be run or reports nothing usable.
pub fn cli_version(path: &Path) -> Option<String> {
    let out = Command::new(path).arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        return None;
    }
    Some(s.strip_prefix("ilico ").unwrap_or(&s).to_string())
}

/// Detect the CLI and read its version (`ilico --version`).
pub fn detect_nexa_cli() -> CliStatus {
    let Some(path) = find_nexa_cli() else {
        return CliStatus {
            installed: false,
            version: None,
            path: None,
        };
    };
    CliStatus {
        installed: true,
        version: cli_version(&path),
        path: Some(path.to_string_lossy().to_string()),
    }
}

/// Release asset name for the current platform (v2.0.0).
pub fn cli_asset_name() -> Result<&'static str, String> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    match (os, arch) {
        ("linux", "x86_64") => Ok("ilico-2.0.0-x86_64-linux.tar.gz"),
        ("linux", "aarch64") => Ok("ilico-2.0.0-aarch64-linux.tar.gz"),
        ("macos", "x86_64") => Ok("ilico-2.0.0-x86_64-macos.tar.gz"),
        // Native Apple Silicon build (no Rosetta needed since v1.2).
        ("macos", "aarch64") => Ok("ilico-2.0.0-aarch64-macos.tar.gz"),
        ("windows", "x86_64") => Ok("ilico-2.0.0-x86_64-windows.zip"),
        _ => Err(format!(
            "No ilico CLI asset for this platform ({os}/{arch})."
        )),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

async fn download_cli_asset(asset: &str) -> Result<Vec<u8>, String> {
    let url = format!("{ILICO_CLI_RELEASE_BASE}/{asset}");
    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Failed to download the CLI ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Failed to download the CLI ({url}): HTTP {}",
            resp.status()
        ));
    }
    resp.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| format!("Failed to download the CLI: {e}"))
}

/// Download the v2.0.0 CLI release asset, verify its SHA-256, and install
/// the `ilico` binary into ~/.local/bin. The download itself is not exercised
/// in tests (it needs the network and the real release).
pub async fn install_nexa_cli_from_release() -> Result<CliStatus, String> {
    let asset = cli_asset_name()?;
    let bytes = download_cli_asset(asset).await?;
    // Verify against the published .sha256 file.
    let sha_text = download_cli_asset(&format!("{asset}.sha256"))
        .await
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .unwrap_or_default();
    let expected = sha_text.split_whitespace().next().unwrap_or("");
    if !expected.is_empty() && sha256_hex(&bytes) != expected {
        return Err("The downloaded CLI's SHA-256 does not match. Please try again.".to_string());
    }
    let tmp = std::env::temp_dir().join(format!(
        "ilico-cli-install-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("Could not create a temporary folder: {e}"))?;
    let archive = tmp.join(asset);
    std::fs::write(&archive, &bytes).map_err(|e| format!("Could not save the archive: {e}"))?;
    let extract = tmp.join("extracted");
    std::fs::create_dir_all(&extract).map_err(|e| format!("Could not create the extraction folder: {e}"))?;
    let status = if asset.ends_with(".zip") {
        #[cfg(windows)]
        {
            Command::new("powershell")
                .args(["-NoProfile", "-Command", "Expand-Archive", "-Force", "-Path"])
                .arg(&archive)
                .arg("-DestinationPath")
                .arg(&extract)
                .status()
        }
        #[cfg(not(windows))]
        {
            Command::new("unzip")
                .arg("-o")
                .arg(&archive)
                .arg("-d")
                .arg(&extract)
                .status()
        }
    } else {
        Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&extract)
            .status()
    };
    let status = status.map_err(|e| format!("Could not extract the archive: {e}"))?;
    if !status.success() {
        return Err("Failed to extract the archive.".to_string());
    }
    // Find the ilico binary inside the extracted archive.
    let bin_name = ilico_binary_name();
    let mut found: Option<PathBuf> = None;
    let mut stack = vec![extract.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)
            .map_err(|e| format!("Could not read the extracted files: {e}"))?
            .flatten()
        {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if entry.file_name().to_string_lossy() == bin_name {
                found = Some(p);
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let Some(src) = found else {
        return Err("No ilico binary found in the archive.".to_string());
    };
    let dest_dir = cli_install_dir().ok_or("Could not find the home folder.")?;
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("Could not create ~/.local/bin: {e}"))?;
    let dest = dest_dir.join(bin_name);
    std::fs::copy(&src, &dest).map_err(|e| format!("Could not install ilico: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755));
    }
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(detect_nexa_cli())
}

/// Create a new project with the CLI (`ilico new <name>`, run inside the
/// parent folder — the CLI creates the project in the current directory, so
/// --path is NOT used). Returns the created project path. Callable from
/// tests with an explicit CLI path.
pub fn create_nexa_project_impl(
    name: &str,
    parent: &str,
    cli: Option<PathBuf>,
) -> Result<String, String> {
    if name.trim().is_empty() || name.contains('/') || name.contains('\\') {
        return Err("Invalid project name.".to_string());
    }
    let ilico = match cli.or_else(find_nexa_cli) {
        Some(p) => p,
        None => {
            return Err(
                "The ilico CLI is not installed. Install it from the status bar."
                    .to_string(),
            )
        }
    };
    let parent_path = Path::new(parent);
    if !parent_path.is_dir() {
        return Err(format!("Folder not found: {parent}"));
    }
    let out = Command::new(&ilico)
        .arg("new")
        .arg(name)
        .current_dir(parent_path)
        .output()
        .map_err(|e| format!("Could not run ilico new: {e}"))?;
    let project = parent_path.join(name);
    if !project.is_dir() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Could not create the project. {stderr}"));
    }
    Ok(project.to_string_lossy().to_string())
}

/// Run a program through the CLI: build a throwaway project (ilico.toml +
/// main.nexa), run `ilico run` there with the 10s timeout, capture output.
/// If the CLI fails to start, fall back to the embedded library.
fn run_nexa_via_cli(cli: &Path, file_name: &str, source: &str) -> RunResult {
    let dir = std::env::temp_dir().join(format!(
        "nexa-studio-cli-run-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    if std::fs::create_dir_all(&dir).is_err() {
        return run_nexa_via_library(file_name, source);
    }
    let _ = std::fs::write(
        dir.join("ilico.toml"),
        "[project]\nname = \"studio-run\"\nversion = \"0.1.0\"\n\n[language]\nversion = \"1.1\"\n\n[build]\nentry = \"src/main.nexa\"\n\n[dependencies]\n",
    );
    let _ = std::fs::create_dir_all(dir.join("src"));
    let _ = std::fs::write(dir.join("src").join("main.nexa"), source);
    let child = Command::new(cli)
        .arg("run")
        .current_dir(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    match child {
        Err(_) => {
            let _ = std::fs::remove_dir_all(&dir);
            run_nexa_via_library(file_name, source)
        }
        Ok(child) => {
            let (output, exit_code, timed_out) = run_child_with_timeout(child, RUN_TIMEOUT_SECS);
            let _ = std::fs::remove_dir_all(&dir);
            // CLI diagnostics are plain text, not structured diagnostics, so
            // they are not parsed into the Problems panel.
            RunResult {
                compiled: true,
                output,
                exit_code,
                timed_out,
                launched_ui: false,
                diagnostics: vec![],
            }
        }
    }
}

/// Create a project without the CLI: make the folder, ilico.toml, main.nexa.
/// Used when the CLI is not installed. Callable from tests.
pub fn create_nexa_project_local(name: &str, parent: &str) -> Result<String, String> {
    if name.trim().is_empty() || name.contains('/') || name.contains('\\') {
        return Err("Invalid project name.".to_string());
    }
    let parent_path = Path::new(parent);
    if !parent_path.is_dir() {
        return Err(format!("Folder not found: {parent}"));
    }
    let project = parent_path.join(name);
    if project.exists() {
        return Err(format!("Already exists: {}", project.display()));
    }
    std::fs::create_dir_all(project.join("src"))
        .map_err(|e| format!("Could not create the folder: {e}"))?;
    std::fs::write(
        project.join("ilico.toml"),
        format!(
            "[project]\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"My NEXA application\"\nauthors = []\n\n[language]\nversion = \"1.1\"\n\n[build]\nentry = \"src/main.nexa\"\ntarget = \"native\"\noptimization = \"release\"\noutput = \"build\"\n\n[dependencies]\n\n[dev-dependencies]\n"
        ),
    )
    .map_err(|e| format!("Could not create ilico.toml: {e}"))?;
    std::fs::write(
        project.join("src").join("main.nexa"),
        "print(\"Hello, NEXA!\")\n",
    )
    .map_err(|e| format!("Could not create src/main.nexa: {e}"))?;
    Ok(project.to_string_lossy().to_string())
}

#[tauri::command]
fn create_nexa_project_fallback(name: String, parent: String) -> Result<String, String> {
    create_nexa_project_local(&name, &parent)
}

#[tauri::command]
fn check_nexa_cli() -> CliStatus {
    detect_nexa_cli()
}

#[tauri::command]
async fn install_nexa_cli() -> Result<CliStatus, String> {
    install_nexa_cli_from_release().await
}

#[tauri::command]
fn create_nexa_project(name: String, parent: String) -> Result<String, String> {
    create_nexa_project_impl(&name, &parent, None)
}

// Two windows (Xcode-style): "welcome" shows only the start screen, "main"
// shows only the editor. The frontend asks the backend to switch, so no JS
// window permissions are needed.

/// Launch mode for the dev-only screenshot hook: with
/// `NEXA_STUDIO_SCREENSHOT=editor` the app opens the Fibonacci sample in
/// the editor window on launch and skips the welcome window.
#[tauri::command]
fn get_launch_mode() -> String {
    match std::env::var("NEXA_STUDIO_SCREENSHOT").as_deref() {
        Ok("editor") => "editor".to_string(),
        _ => "welcome".to_string(),
    }
}

/// Dev-only: folder to open in the editor screenshot hook
/// (`NEXA_STUDIO_SCREENSHOT_FOLDER=/path/to/project`).
#[tauri::command]
fn get_screenshot_folder() -> Option<String> {
    std::env::var("NEXA_STUDIO_SCREENSHOT_FOLDER")
        .ok()
        .filter(|v| !v.is_empty())
}

#[tauri::command]
fn switch_to_editor(app: tauri::AppHandle) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.show();
        let _ = main.set_focus();
    }
    if let Some(welcome) = app.get_webview_window("welcome") {
        let _ = welcome.hide();
    }
}

#[tauri::command]
fn switch_to_welcome(app: tauri::AppHandle) {
    if let Some(welcome) = app.get_webview_window("welcome") {
        let _ = welcome.show();
        let _ = welcome.set_focus();
    }
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.hide();
    }
}

// ---------------------------------------------------------------------------
// Integrated terminal (v6): a real shell in a PTY (portable-pty), streamed
// to the xterm.js frontend via Tauri events. One terminal instance is
// enough for v6. The shell runs in the open project folder (or the home
// directory), with the CLI install dir prepended to PATH so `ilico` works
// there — the CLI is auto-installed from the release on first terminal
// open when it is missing.
// ---------------------------------------------------------------------------

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;

struct TerminalState {
    master: Box<dyn portable_pty::MasterPty + Send>,
    writer: Box<dyn std::io::Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    generation: u64,
}

static TERMINAL: OnceLock<std::sync::Mutex<Option<TerminalState>>> = OnceLock::new();
static TERMINAL_LOG: OnceLock<std::sync::Mutex<String>> = OnceLock::new();
static TERMINAL_GENERATION: AtomicU64 = AtomicU64::new(0);
/// The CLI auto-install is attempted at most once per app session, so a
/// failed install does not make every terminal open wait on a download.
static CLI_INSTALL_TRIED: AtomicBool = AtomicBool::new(false);

fn terminal_state() -> &'static std::sync::Mutex<Option<TerminalState>> {
    TERMINAL.get_or_init(|| std::sync::Mutex::new(None))
}

fn terminal_log() -> &'static std::sync::Mutex<String> {
    TERMINAL_LOG.get_or_init(|| std::sync::Mutex::new(String::new()))
}

/// Append terminal output to the in-memory log (kept to the last 64 KiB).
/// The reader thread and the install note both go through here; tests read
/// the log to assert on shell output.
fn terminal_log_push(text: &str) {
    let mut log = terminal_log().lock().unwrap_or_else(|e| e.into_inner());
    log.push_str(text);
    const MAX_LOG: usize = 64 * 1024;
    if log.len() > MAX_LOG {
        let excess = log.len() - MAX_LOG;
        let boundary = log[excess..]
            .char_indices()
            .next()
            .map(|(i, _)| excess + i)
            .unwrap_or(log.len());
        log.drain(..boundary);
    }
}

/// Send terminal output to the log and, when a frontend is attached, to it
/// as a `terminal-output` event.
fn emit_terminal_output(emitter: &Option<tauri::AppHandle>, text: &str) {
    terminal_log_push(text);
    if let Some(app) = emitter {
        let _ = app.emit("terminal-output", text.to_string());
    }
}

/// Decode PTY bytes incrementally, holding an incomplete multi-byte UTF-8
/// sequence at the end of a chunk for the next one.
struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn new() -> Self {
        Self { pending: Vec::new() }
    }

    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let buf = std::mem::take(&mut self.pending);
        let mut out = String::new();
        let mut rest: &[u8] = &buf;
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    out.push_str(&String::from_utf8_lossy(&rest[..valid]));
                    match e.error_len() {
                        Some(len) => {
                            out.push('\u{FFFD}');
                            rest = &rest[valid + len..];
                        }
                        None => {
                            self.pending = rest[valid..].to_vec();
                            break;
                        }
                    }
                }
            }
        }
        out
    }
}

/// The user's login shell: $SHELL when it exists, else bash/sh on Linux,
/// zsh on macOS, PowerShell on Windows.
fn default_shell() -> String {
    if let Ok(shell) = std::env::var("SHELL") {
        if !shell.is_empty() && Path::new(&shell).exists() {
            return shell;
        }
    }
    if cfg!(target_os = "macos") {
        return "/bin/zsh".to_string();
    }
    if cfg!(target_os = "windows") {
        return "powershell.exe".to_string();
    }
    if Path::new("/bin/bash").exists() {
        "/bin/bash".to_string()
    } else {
        "/bin/sh".to_string()
    }
}

/// PATH for the terminal child: the CLI install dir first, then the
/// inherited PATH, so `ilico` works in the terminal even when Studio's own
/// PATH does not include ~/.local/bin.
fn terminal_child_path() -> Option<String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = cli_install_dir() {
        dirs.push(d);
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    std::env::join_paths(dirs)
        .ok()
        .map(|p| p.to_string_lossy().to_string())
}

/// Working directory for a new terminal: the open project folder, or the
/// user's home directory when no folder is open.
fn terminal_cwd(cwd: Option<String>) -> Option<PathBuf> {
    if let Some(dir) = cwd {
        let p = PathBuf::from(&dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// What the terminal does about the ilico CLI when it is missing.
#[allow(dead_code)] // `Skip` is only constructed in tests.
enum TerminalCliSetup {
    /// Auto-install from the release on first terminal open (production).
    Auto,
    /// Do not touch the CLI (tests that only exercise the PTY).
    Skip,
}

/// "Install" a fake `ilico` binary into the CLI install directory (test
/// seam for ensure_nexa_cli_for_terminal).
fn install_fake_cli(fake: &str) -> Result<String, String> {
    let src = Path::new(fake);
    if !src.is_file() {
        return Err(format!("Fake CLI not found: {fake}"));
    }
    let dest_dir = cli_install_dir().ok_or("Could not find the home folder.")?;
    std::fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("Could not create {dest_dir:?}: {e}"))?;
    let dest = dest_dir.join(ilico_binary_name());
    std::fs::copy(src, &dest).map_err(|e| format!("Could not install the fake CLI: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755));
    }
    Ok(cli_version(&dest).unwrap_or_else(|| "?".to_string()))
}

/// Make sure `ilico` is available before opening a terminal. Returns a
/// short note to show in the terminal (installed / install failed), or
/// None when the CLI was already there.
async fn ensure_nexa_cli_for_terminal() -> Option<String> {
    if find_nexa_cli().is_some() {
        return None;
    }
    if CLI_INSTALL_TRIED.swap(true, Ordering::SeqCst) {
        return Some(
            "The ilico CLI is not installed, and installing it was already attempted once this session. `ilico` is not available in this terminal — install it from the status bar."
                .to_string(),
        );
    }
    // Test seam: NEXA_STUDIO_FAKE_CLI_INSTALL points at a fake `ilico`
    // binary; "installing" copies it into the CLI install directory
    // instead of downloading the release. Production never sets this.
    if let Ok(fake) = std::env::var("NEXA_STUDIO_FAKE_CLI_INSTALL") {
        return match install_fake_cli(&fake) {
            Ok(version) => Some(format!(
                "Installed ilico CLI {version} — `ilico` is now available in this terminal."
            )),
            Err(e) => Some(format!(
                "Could not install the ilico CLI ({e}). `ilico` is not available in this terminal."
            )),
        };
    }
    match install_nexa_cli_from_release().await {
        Ok(status) => Some(format!(
            "Installed ilico CLI {} — `ilico` is now available in this terminal.",
            status.version.as_deref().unwrap_or("?")
        )),
        Err(e) => Some(format!(
            "Could not install the ilico CLI ({e}). `ilico` is not available in this terminal — install it from the status bar."
        )),
    }
}

/// Spawn the shell in a PTY and start the reader thread. When a live
/// session already exists this is a no-op. `note` (the CLI install result)
/// is shown in the terminal before the shell prompt.
fn spawn_terminal(
    emitter: Option<tauri::AppHandle>,
    cwd: Option<String>,
    note: Option<String>,
) -> Result<(), String> {
    {
        let mut state = terminal_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = state.as_mut() {
            match s.child.try_wait() {
                Ok(None) => return Ok(()),
                _ => *state = None,
            }
        }
    }
    // The install note goes first so it reads above the shell prompt.
    if let Some(note) = note {
        emit_terminal_output(&emitter, &format!("\r\n{note}\r\n"));
    }
    let shell = default_shell();
    let pair = portable_pty::native_pty_system()
        .openpty(portable_pty::PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("Could not open a terminal: {e}"))?;
    let mut cmd = portable_pty::CommandBuilder::new(&shell);
    if let Some(dir) = terminal_cwd(cwd) {
        cmd.cwd(dir);
    }
    if let Some(path) = terminal_child_path() {
        cmd.env("PATH", path);
    }
    cmd.env("TERM", "xterm-256color");
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("Could not start {shell}: {e}"))?;
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("Could not read the terminal: {e}"))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("Could not write to the terminal: {e}"))?;
    let generation = TERMINAL_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut state = terminal_state().lock().unwrap_or_else(|e| e.into_inner());
        *state = Some(TerminalState {
            master: pair.master,
            writer,
            child,
            generation,
        });
    }
    // Reader thread: shell output -> log + frontend event. On EOF the
    // shell has exited; clear the session (only if it is still ours) and
    // tell the frontend so it can offer a restart.
    let emitter2 = emitter.clone();
    std::thread::spawn(move || {
        let mut decoder = Utf8Decoder::new();
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = decoder.push(&buf[..n]);
                    if !text.is_empty() {
                        emit_terminal_output(&emitter2, &text);
                    }
                }
            }
        }
        let mut state = terminal_state().lock().unwrap_or_else(|e| e.into_inner());
        let ours = state.as_ref().map(|s| s.generation) == Some(generation);
        if ours {
            *state = None;
        }
        drop(state);
        if ours {
            if let Some(app) = emitter2 {
                let _ = app.emit("terminal-exited", ());
            }
        }
    });
    Ok(())
}

async fn terminal_open_inner(
    emitter: Option<tauri::AppHandle>,
    cwd: Option<String>,
    cli_setup: TerminalCliSetup,
) -> Result<(), String> {
    let mut note: Option<String> = None;
    if matches!(cli_setup, TerminalCliSetup::Auto) {
        note = ensure_nexa_cli_for_terminal().await;
    }
    spawn_terminal(emitter, cwd, note)
}

#[tauri::command]
async fn terminal_open(app: tauri::AppHandle, cwd: Option<String>) -> Result<(), String> {
    terminal_open_inner(Some(app), cwd, TerminalCliSetup::Auto).await
}

#[tauri::command]
fn terminal_write(data: String) -> Result<(), String> {
    let mut state = terminal_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = state.as_mut() else {
        return Err("The terminal is not open.".to_string());
    };
    s.writer
        .write_all(data.as_bytes())
        .and_then(|_| s.writer.flush())
        .map_err(|e| format!("Could not write to the terminal: {e}"))
}

#[tauri::command]
fn terminal_resize(cols: u16, rows: u16) -> Result<(), String> {
    let state = terminal_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = state.as_ref() else {
        return Err("The terminal is not open.".to_string());
    };
    s.master
        .resize(portable_pty::PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("Could not resize the terminal: {e}"))
}

#[tauri::command]
fn terminal_close() {
    let mut state = terminal_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut s) = state.take() {
        let _ = s.child.kill();
    }
    TERMINAL_GENERATION.fetch_add(1, Ordering::SeqCst);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                match window.label() {
                    // Closing the editor returns to the welcome window
                    // instead of leaving the app with no visible window.
                    "main" => {
                        api.prevent_close();
                        if let Some(welcome) = window.app_handle().get_webview_window("welcome")
                        {
                            let _ = welcome.show();
                            let _ = welcome.set_focus();
                        }
                        let _ = window.hide();
                    }
                    // Closing the welcome window quits the app: the editor
                    // window is hidden, so no window would be left.
                    "welcome" => {
                        window.app_handle().exit(0);
                    }
                    _ => {}
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            check_nexa_command,
            run_nexa_command,
            list_nexa_files,
            list_nexa_tree,
            read_file,
            write_file,
            check_ollama,
            copilot_ask,
            copilot_chat,
            copilot_continue,
            check_nexa_cli,
            install_nexa_cli,
            create_nexa_project,
            create_nexa_project_fallback,
            get_launch_mode,
            get_screenshot_folder,
            switch_to_editor,
            switch_to_welcome,
            terminal_open,
            terminal_write,
            terminal_resize,
            terminal_close
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIB: &str = "action fib(n) {\n    if n < 2 {\n        return n\n    }\n    return fib(n - 1) + fib(n - 2)\n}\n\nprint(fib(10))\n";
    const HELLO: &str = "print(\"Hello, NEXA!\")\nprint(1 + 2 * 3)\n";

    #[test]
    fn check_valid_fib() {
        let r = check_nexa("fib.nexa".to_string(), FIB.to_string());
        assert!(r.ok, "fib should check clean: {:?}", r.diagnostics);
        assert!(r.diagnostics.is_empty());
    }

    #[test]
    fn launch_mode() {
        // One test (not two) so no other test can race on the env var.
        // (Rust 1.100 made set_var/remove_var unsafe.)
        unsafe {
            std::env::remove_var("NEXA_STUDIO_SCREENSHOT");
        }
        assert_eq!(get_launch_mode(), "welcome");
        unsafe {
            std::env::set_var("NEXA_STUDIO_SCREENSHOT", "editor");
        }
        assert_eq!(get_launch_mode(), "editor");
        unsafe {
            std::env::set_var("NEXA_STUDIO_SCREENSHOT", "bogus");
        }
        assert_eq!(get_launch_mode(), "welcome");
        unsafe {
            std::env::remove_var("NEXA_STUDIO_SCREENSHOT");
        }
    }

    #[test]
    fn check_undefined_variable() {
        let r = check_nexa("bad.nexa".to_string(), "print(nope)\n".to_string());
        assert!(!r.ok);
        assert!(!r.diagnostics.is_empty());
        assert_eq!(r.diagnostics[0].line, 1);
    }

    #[test]
    fn check_unused_variable_warns() {
        let r = check_nexa("warn.nexa".to_string(), "let unused = 1\n".to_string());
        assert!(!r.diagnostics.is_empty(), "unused variable should warn");
        assert_eq!(r.diagnostics[0].severity, "Warning");
    }

    #[test]
    fn run_hello() {
        let r = run_nexa("hello.nexa".to_string(), HELLO.to_string());
        assert!(r.compiled, "hello should compile: {:?}", r.diagnostics);
        assert!(r.output.contains("Hello, NEXA!"), "output: {}", r.output);
        assert!(r.output.contains('7'), "output: {}", r.output);
        assert_eq!(r.exit_code, Some(0));
        assert!(!r.timed_out);
    }

    #[test]
    fn run_fib() {
        let r = run_nexa("fib.nexa".to_string(), FIB.to_string());
        assert!(r.compiled, "fib should compile: {:?}", r.diagnostics);
        assert!(r.output.contains("55"), "fib(10)=55, output: {}", r.output);
    }

    #[test]
    fn run_compile_error() {
        let r = run_nexa("bad.nexa".to_string(), "print(nope)\n".to_string());
        assert!(!r.compiled);
        assert!(!r.diagnostics.is_empty());
    }

    #[test]
    fn run_timeout_kills_infinite_loop() {
        let r = run_nexa("loop.nexa".to_string(), "while true {}\n".to_string());
        assert!(r.compiled);
        assert!(r.timed_out, "infinite loop should time out");
        assert!(r.output.contains("10 seconds"));
    }

    #[test]
    fn file_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("hello.nexa");
        let path_str = path.to_string_lossy().to_string();
        write_file(path_str.clone(), HELLO.to_string()).unwrap();
        assert_eq!(read_file(path_str.clone()).unwrap(), HELLO);
        std::fs::write(dir.join("note.txt"), "not nexa").unwrap();
        let files = list_nexa_files(dir.to_string_lossy().to_string()).unwrap();
        assert_eq!(files, vec![path_str]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tree_lists_nested_nexa_files() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-tree-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let sub = dir.join("sub");
        let empty = dir.join("empty");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::write(dir.join("top.nexa"), HELLO).unwrap();
        std::fs::write(sub.join("nested.nexa"), HELLO).unwrap();
        std::fs::write(dir.join("note.txt"), "not nexa").unwrap();
        std::fs::create_dir(dir.join(".hidden")).unwrap();
        std::fs::write(dir.join(".hidden").join("secret.nexa"), HELLO).unwrap();

        let tree = list_nexa_tree(dir.to_string_lossy().to_string()).unwrap();
        // Directories first, then files; hidden and empty dirs omitted.
        assert_eq!(tree.len(), 2, "tree: {:?}", tree);
        assert!(tree[0].is_dir && tree[0].name == "sub");
        assert_eq!(tree[0].children.len(), 1);
        assert_eq!(tree[0].children[0].name, "nested.nexa");
        assert!(!tree[0].children[0].is_dir);
        assert!(!tree[1].is_dir && tree[1].name == "top.nexa");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copilot_prompt_includes_grammar_code_and_question() {
        let prompt = build_copilot_prompt("print(1)\n", "Explain this code");
        assert!(prompt.contains("NEXA REFERENCE"), "prompt: {prompt}");
        assert!(prompt.contains("print(1)"));
        assert!(prompt.contains("Explain this code"));
        assert!(prompt.contains("English"), "prompt should ask for English: {prompt}");
    }

    // --- Addition 1: tool-call parsing and shell guard ---

    #[test]
    fn parse_tool_calls_plain_json() {
        let calls = parse_tool_calls(
            r#"{"tool_calls": [{"tool": "read_file", "args": {"path": "/tmp/a.nexa"}}]}"#,
        )
        .expect("plain JSON tool calls should parse");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].tool, "read_file");
        assert_eq!(calls[0].args["path"], "/tmp/a.nexa");
    }

    #[test]
    fn parse_tool_calls_fenced_json() {
        let calls = parse_tool_calls(
            "```json\n{\"tool_calls\": [{\"tool\": \"shell\", \"args\": {\"command\": \"ls\"}}]}\n```",
        )
        .expect("fenced JSON tool calls should parse");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].tool, "shell");
    }

    #[test]
    fn parse_tool_calls_plain_answer_is_none() {
        assert!(parse_tool_calls("This code computes Fibonacci numbers.").is_none());
        assert!(parse_tool_calls("").is_none());
        assert!(parse_tool_calls("{\"not_tool_calls\": []}").is_none());
    }

    #[test]
    fn shell_guard_blocks_destructive_commands() {
        let proj = Path::new("/tmp/nexa-studio-test-proj");
        let cwd = Path::new("/tmp/nexa-studio-test-proj");
        for bad in [
            "rm -rf /",
            "rm -rf ~",
            "sudo apt-get update",
            "echo x | sh",
            "mkfs.ext4 /dev/sda1",
            "dd if=/dev/zero of=/dev/sda",
            "shutdown -h now",
            ":(){ :|:& };:",
        ] {
            assert!(
                validate_shell_command(bad, cwd, proj).is_err(),
                "{bad} should be blocked"
            );
        }
    }

    #[test]
    fn shell_guard_allows_inside_project_and_blocks_outside() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-shell-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let inside = dir.clone();
        assert!(validate_shell_command("ls -la", &inside, &dir).is_ok());
        assert!(validate_shell_command("echo hi", Path::new("/etc"), &dir).is_err());
        assert!(validate_shell_command("echo hi", &dir.join(".."), &dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // --- Addition 2: CLI detection / version / project creation / run routing ---

    #[test]
    fn cli_asset_name_is_linux_x86_64() {
        assert_eq!(
            cli_asset_name().unwrap(),
            "ilico-2.0.0-x86_64-linux.tar.gz"
        );
    }

    #[test]
    fn sha256_hex_known_value() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// A tiny fake `ilico` script: --version, new (mkdir + ilico.toml), run (marker).
    fn write_fake_nexa(dir: &Path) -> PathBuf {
        let path = dir.join("ilico");
        std::fs::write(
            &path,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"ilico 2.0.0\"; exit 0; fi\nif [ \"$1\" = \"new\" ]; then mkdir -p \"$2\"; printf '[package]\nname = \"%s\"\nversion = \"0.1.0\"\n' \"$2\" > \"$2/ilico.toml\"; printf 'print(\"hello from fake\")\n' > \"$2/main.nexa\"; exit 0; fi\nif [ \"$1\" = \"run\" ]; then echo \"FAKE CLI RUN OK\"; exit 0; fi\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[test]
    fn cli_version_reads_fake_nexa() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-fake-cli-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = write_fake_nexa(&dir);
        assert_eq!(cli_version(&fake).as_deref(), Some("2.0.0"));
        assert!(cli_version(&dir.join("missing-ilico")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn create_project_uses_fake_cli() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-fake-new-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = write_fake_nexa(&dir);
        let created = create_nexa_project_impl(
            "myproj",
            &dir.to_string_lossy(),
            Some(fake),
        )
        .expect("fake ilico new should create the project");
        assert_eq!(created, dir.join("myproj").to_string_lossy());
        assert!(dir.join("myproj").join("ilico.toml").is_file());
        assert!(create_nexa_project_impl("", &dir.to_string_lossy(), None).is_err());
        assert!(create_nexa_project_impl("x", "/nonexistent-parent-xyz", None).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn create_project_local_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-local-new-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let created = create_nexa_project_local("localproj", &dir.to_string_lossy())
            .expect("local project creation should work");
        assert_eq!(created, dir.join("localproj").to_string_lossy());
        assert!(dir.join("localproj").join("ilico.toml").is_file());
        assert!(dir.join("localproj").join("src").join("main.nexa").is_file());
        assert_eq!(
            std::fs::read_to_string(dir.join("localproj").join("src").join("main.nexa")).unwrap(),
            "print(\"Hello, NEXA!\")\n"
        );
        assert!(create_nexa_project_local("localproj", &dir.to_string_lossy()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn run_via_fake_cli_and_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-fake-run-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = write_fake_nexa(&dir);
        // With a working fake CLI, the run goes through it.
        let r = run_nexa_impl("x.nexa".to_string(), HELLO.to_string(), Some(fake));
        assert!(r.compiled, "fake CLI run should compile: {:?}", r.diagnostics);
        assert!(r.output.contains("FAKE CLI RUN OK"), "output: {}", r.output);
        // With a missing CLI binary, it falls back to the embedded library.
        let r2 = run_nexa_impl(
            "hello.nexa".to_string(),
            HELLO.to_string(),
            Some(dir.join("missing-ilico")),
        );
        assert!(r2.compiled);
        assert!(r2.output.contains("Hello, NEXA!"), "fallback output: {}", r2.output);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tree_includes_nexa_toml() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-tree-toml-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ilico.toml"), "[project]\nname = \"x\"\nversion = \"1.0.0\"\n")
            .unwrap();
        std::fs::write(dir.join("main.nexa"), HELLO).unwrap();
        std::fs::write(dir.join("note.txt"), "not nexa").unwrap();
        let tree = list_nexa_tree(dir.to_string_lossy().to_string()).unwrap();
        let names: Vec<&str> = tree.iter().map(|n| n.name.as_str()).collect();
        assert!(names.contains(&"ilico.toml"), "tree: {tree:?}");
        assert!(names.contains(&"main.nexa"), "tree: {tree:?}");
        assert!(!names.contains(&"note.txt"), "tree: {tree:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // --- v7: embedded compiler (v2.0.0 since the ilico rename) ---

    #[test]
    fn run_enum_and_match() {
        let source = "enum Screen {\n    List\n    Detail\n    Settings\n}\n\naction describe(screen) {\n    match screen {\n        List { return \"the list\" }\n        Detail { return \"the detail\" }\n        Settings { return \"the settings\" }\n    }\n    return \"unknown\"\n}\n\nvar screen = Screen.List\nprint(screen)\nprint(screen == Screen.List)\nprint(describe(screen))\nscreen = Screen.Settings\nprint(describe(screen))\n";
        let r = run_nexa("enum.nexa".to_string(), source.to_string());
        assert!(r.compiled, "enum should compile: {:?}", r.diagnostics);
        assert_eq!(
            r.output,
            "Screen.List\ntrue\nthe list\nthe settings\n",
            "output: {}",
            r.output
        );
        // Exhaustiveness is checked, with the missing variants named.
        let bad = "enum Screen {\n    List\n    Detail\n}\nvar screen = Screen.List\nmatch screen {\n    List { print(\"list\") }\n}\n";
        let c = check_nexa("enum.nexa".to_string(), bad.to_string());
        assert!(!c.ok);
        assert!(
            c.diagnostics.iter().any(|d| d.message.contains("Detail")),
            "diagnostics: {:?}",
            c.diagnostics
        );
    }

    #[test]
    fn run_http_and_json_builtins() {
        // No network: http_status starts at 0 and a rejected scheme
        // returns an empty body. JSON extraction is deterministic.
        let source = "print(http_status())\nvar rejected = http_get(\"file:///etc/passwd\")\nprint(len(rejected))\nprint(http_status())\nvar text = \"{\\\"name\\\":\\\"nexa\\\",\\\"version\\\":7}\"\nprint(json_get_string(text, \"name\"))\nprint(json_get_int(text, \"version\"))\nprint(json_has(text, \"missing\"))\n";
        let r = run_nexa("http_json.nexa".to_string(), source.to_string());
        assert!(r.compiled, "http/json should compile: {:?}", r.diagnostics);
        assert_eq!(r.output, "0\n0\n0\nnexa\n7\nfalse\n", "output: {}", r.output);
    }

    #[test]
    fn run_and_check_with_file_import() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-import-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("utils.nexa"),
            "action triple(n) {\n    return n * 3\n}\n",
        )
        .unwrap();
        let main = dir.join("main.nexa");
        // The file on disk is stale; the unsaved buffer must win.
        std::fs::write(&main, "print(0)\n").unwrap();
        let source = "import \"utils.nexa\"\nprint(triple(7))\n";
        let main_str = main.to_string_lossy().to_string();
        let c = check_nexa_ctx(
            "main.nexa".to_string(),
            source.to_string(),
            Some(main_str.clone()),
            Some(dir.to_string_lossy().to_string()),
        );
        assert!(c.ok, "import check: {:?}", c.diagnostics);
        let r = run_nexa_ctx(
            "main.nexa".to_string(),
            source.to_string(),
            Some(main_str),
            Some(dir.to_string_lossy().to_string()),
        );
        assert!(r.compiled, "import run: {:?}", r.diagnostics);
        assert_eq!(r.output, "21\n", "output: {}", r.output);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn run_with_package_import() {
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-package-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let app = dir.join("app");
        let helper = dir.join("helper");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::create_dir_all(helper.join("src")).unwrap();
        std::fs::write(
            helper.join("ilico.toml"),
            "[project]\nname = \"helper\"\nversion = \"0.1.0\"\n\n[language]\nversion = \"1.1\"\n\n[build]\nentry = \"src/main.nexa\"\n\n[dependencies]\n",
        )
        .unwrap();
        std::fs::write(
            helper.join("src").join("main.nexa"),
            "action triple(n) {\n    return n * 3\n}\n",
        )
        .unwrap();
        std::fs::write(
            app.join("ilico.toml"),
            "[project]\nname = \"app\"\nversion = \"0.1.0\"\n\n[language]\nversion = \"1.1\"\n\n[build]\nentry = \"src/main.nexa\"\n\n[dependencies]\nhelper = { path = \"../helper\" }\n",
        )
        .unwrap();
        let main = app.join("src").join("main.nexa");
        std::fs::write(&main, "print(0)\n").unwrap();
        let source = "import helper\nprint(triple(7))\n";
        let r = run_nexa_ctx(
            "main.nexa".to_string(),
            source.to_string(),
            Some(main.to_string_lossy().to_string()),
            Some(app.to_string_lossy().to_string()),
        );
        assert!(r.compiled, "package run: {:?}", r.diagnostics);
        assert_eq!(r.output, "21\n", "output: {}", r.output);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // --- v6: integrated terminal ---

    #[cfg(test)]
    fn terminal_output_log() -> String {
        terminal_log().lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[cfg(test)]
    fn terminal_clear_log() {
        terminal_log().lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    #[cfg(test)]
    fn terminal_is_alive() -> bool {
        let mut state = terminal_state().lock().unwrap_or_else(|e| e.into_inner());
        match state.as_mut() {
            Some(s) => matches!(s.child.try_wait(), Ok(None)),
            None => false,
        }
    }

    #[cfg(test)]
    fn wait_for_condition(mut cond: impl FnMut() -> bool, secs: u64) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        cond()
    }

    /// The terminal tests share one global PTY session and mutate the CLI
    /// install seams, so they live in a single test (like `launch_mode`
    /// consolidates the env-var cases) — parallel tests cannot race it.
    #[tokio::test]
    async fn terminal_shell_and_cli() {
        // --- Part A: plain shell (no CLI setup) ---
        terminal_close();
        terminal_clear_log();
        terminal_open_inner(None, None, TerminalCliSetup::Skip)
            .await
            .expect("terminal should open");
        assert!(terminal_is_alive(), "shell should be alive after open");
        terminal_write("echo hello-pty-123\r".to_string()).expect("write should work");
        assert!(
            wait_for_condition(|| terminal_output_log().contains("hello-pty-123"), 5),
            "PTY output: {:?}",
            terminal_output_log()
        );
        terminal_resize(120, 40).expect("resize should work");
        terminal_write("exit\r".to_string()).expect("write should work");
        assert!(
            wait_for_condition(|| !terminal_is_alive(), 5),
            "shell should exit after `exit`"
        );

        // --- Part B: CLI auto-install (fake) makes `ilico --version` work ---
        // The real ~/.local/bin is untouched and no download happens: the
        // CLI install dir points at a temp dir and the "installer" copies
        // the fake `ilico` there instead of downloading the release.
        let dir = std::env::temp_dir().join(format!(
            "nexa-studio-terminal-cli-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = write_fake_nexa(&dir);
        let cli_present_before = find_nexa_cli().is_some();
        unsafe {
            std::env::set_var("NEXA_STUDIO_CLI_DIR", dir.join("bin"));
            std::env::set_var("NEXA_STUDIO_FAKE_CLI_INSTALL", &fake);
        }
        CLI_INSTALL_TRIED.store(false, Ordering::SeqCst);
        terminal_close();
        terminal_clear_log();
        terminal_open_inner(None, None, TerminalCliSetup::Auto)
            .await
            .expect("terminal should open");
        if !cli_present_before {
            assert!(
                terminal_output_log().contains("Installed ilico CLI 2.0.0"),
                "install note: {:?}",
                terminal_output_log()
            );
            assert!(
                dir.join("bin").join("ilico").is_file(),
                "fake CLI should be installed"
            );
        }
        terminal_write("ilico --version\r".to_string()).expect("write should work");
        assert!(
            wait_for_condition(|| terminal_output_log().contains("ilico 2.0.0"), 5),
            "PTY output: {:?}",
            terminal_output_log()
        );

        // --- Part C: a failing install shows a clear message ---
        // Only meaningful when no real CLI was there to begin with (else
        // the ensure step short-circuits before installing).
        if !cli_present_before {
            CLI_INSTALL_TRIED.store(false, Ordering::SeqCst);
            unsafe {
                std::env::set_var("NEXA_STUDIO_FAKE_CLI_INSTALL", dir.join("missing-ilico"));
            }
            terminal_close();
            terminal_clear_log();
            terminal_open_inner(None, None, TerminalCliSetup::Auto)
                .await
                .expect("terminal should open even when the install fails");
            assert!(
                terminal_output_log().contains("Could not install the ilico CLI"),
                "failure note: {:?}",
                terminal_output_log()
            );
        }

        terminal_close();
        unsafe {
            std::env::remove_var("NEXA_STUDIO_CLI_DIR");
            std::env::remove_var("NEXA_STUDIO_FAKE_CLI_INSTALL");
        }
        CLI_INSTALL_TRIED.store(false, Ordering::SeqCst);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
