// NEXA Studio backend: compile and run NEXA code with the real NEXA
// compiler (the `nexa` crate, pinned to the v1.1.0 release), plus file I/O
// for the editor.
//
// Run flow mirrors the `nexa run` CLI: compile the source to a temporary
// native binary, execute it, capture its output, remove the binary.
// A runaway program (e.g. `while true`) is killed after RUN_TIMEOUT_SECS.
// UI programs are launched detached instead — their window is the point,
// not their stdout.

use serde::Serialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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

/// Check a program: parse + semantic analysis, then lint. Returns every
/// error and warning with its line and column.
#[tauri::command]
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
/// the exit code, and any compile diagnostics.
#[tauri::command]
fn run_nexa(file_name: String, source: String) -> RunResult {
    let bin = temp_bin_path();
    let bin_str = bin.to_string_lossy().to_string();
    if let Err(diag) = nexa::compile_to_binary(&file_name, &source, &bin_str) {
        return RunResult {
            compiled: false,
            output: String::new(),
            exit_code: None,
            timed_out: false,
            launched_ui: false,
            diagnostics: vec![to_diag(&diag, &source, &file_name)],
        };
    }

    // UI programs open a window; launch detached and return at once.
    if nexa::source_has_ui_app(&source) {
        match Command::new(&bin).spawn() {
            Ok(_) => {
                return RunResult {
                    compiled: true,
                    output: "UIアプリを起動しました。ウィンドウを閉じると終了します。".to_string(),
                    exit_code: None,
                    timed_out: false,
                    launched_ui: true,
                    diagnostics: vec![],
                };
            }
            Err(e) => {
                let _ = std::fs::remove_file(&bin);
                return RunResult {
                    compiled: true,
                    output: format!("UIアプリの起動に失敗しました: {e}"),
                    exit_code: None,
                    timed_out: false,
                    launched_ui: false,
                    diagnostics: vec![],
                };
            }
        }
    }

    let result = run_binary_with_timeout(&bin);
    let _ = std::fs::remove_file(&bin);
    result
}

fn run_binary_with_timeout(bin: &Path) -> RunResult {
    let mut child = match Command::new(bin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            return RunResult {
                compiled: true,
                output: format!("プログラムの起動に失敗しました: {e}"),
                exit_code: None,
                timed_out: false,
                launched_ui: false,
                diagnostics: vec![],
            };
        }
    };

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
                if start.elapsed() > Duration::from_secs(RUN_TIMEOUT_SECS) {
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
            "\n[実行が {RUN_TIMEOUT_SECS} 秒を超えたため停止しました]"
        ));
    }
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
        .map_err(|e| format!("フォルダを開けませんでした ({folder}): {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.extension().map(|e| e == "nexa").unwrap_or(false) {
            files.push(path.to_string_lossy().to_string());
        }
    }
    files.sort();
    Ok(files)
}

#[tauri::command]
fn read_file(path: String) -> Result<String, String> {
    std::fs::read_to_string(&path).map_err(|e| format!("読めませんでした ({path}): {e}"))
}

#[tauri::command]
fn write_file(path: String, content: String) -> Result<(), String> {
    std::fs::write(&path, content).map_err(|e| format!("保存できませんでした ({path}): {e}"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            check_nexa,
            run_nexa,
            list_nexa_files,
            read_file,
            write_file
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
        assert!(r.output.contains("10 秒"));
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
}
