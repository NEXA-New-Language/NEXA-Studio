// Integration test for NEXA Studio's Ollama copilot (check_ollama / copilot_ask).
//
// Runs against a tiny mock Ollama server (tests/mock_ollama.py) so no real
// model is needed. If python3 is unavailable, the tests pass vacuously
// (same pattern as the NEXA win64/macos tests without a toolchain).
// Ports are chosen to not clash with Ncode's mock ports (11435-11437).

use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const CHECK_PORT: u16 = 11438;
const ASK_PORT: u16 = 11439;
// 11440 is intentionally left with nothing listening, for the "Ollama down" test.
const DOWN_PORT: u16 = 11440;

fn mock_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

fn mock_script_path() -> String {
    format!("{}/../tests/mock_ollama.py", env!("CARGO_MANIFEST_DIR"))
}

fn python_available() -> bool {
    Command::new("python3")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn start_mock(port: u16) -> Option<Child> {
    let child = Command::new("python3")
        .arg(mock_script_path())
        .arg(port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    // Wait until the server accepts connections.
    for _ in 0..50 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Some(child);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child;
    None
}

fn stop_mock(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test]
async fn check_ollama_lists_models() {
    if !python_available() {
        eprintln!("python3 not available; skipping mock Ollama test");
        return;
    }
    let Some(mock) = start_mock(CHECK_PORT) else {
        eprintln!("mock Ollama server did not start; skipping");
        return;
    };
    let models = nexa_studio_lib::list_ollama_models(&mock_url(CHECK_PORT))
        .await
        .expect("check_ollama should succeed against the mock");
    assert!(models.contains(&"qwen2.5-coder:7b".to_string()));
    assert!(models.contains(&"qwen2.5-coder:1.5b".to_string()));
    stop_mock(mock);
}

#[tokio::test]
async fn copilot_ask_returns_answer() {
    if !python_available() {
        eprintln!("python3 not available; skipping mock Ollama test");
        return;
    }
    let Some(mock) = start_mock(ASK_PORT) else {
        eprintln!("mock Ollama server did not start; skipping");
        return;
    };
    let answer = nexa_studio_lib::copilot_ask_via_ollama(
        &mock_url(ASK_PORT),
        "qwen2.5-coder:7b",
        "print(fib(10))\n",
        "Explain this code",
    )
    .await
    .expect("copilot_ask should succeed against the mock");
    // The mock answers in English; the answer text is returned as-is.
    assert!(answer.contains("Fibonacci"), "unexpected answer: {answer}");
    assert!(answer.contains("```nexa"), "answer should carry a code block: {answer}");
    stop_mock(mock);
}

#[tokio::test]
async fn copilot_ask_fails_clearly_when_ollama_is_down() {
    // Port 11440 has nothing listening, so this must fail with a clear message.
    let err = nexa_studio_lib::copilot_ask_via_ollama(
        &mock_url(DOWN_PORT),
        "qwen2.5-coder:7b",
        "print(1)",
        "Explain this code",
    )
    .await
    .expect_err("copilot_ask should fail when Ollama is down");
    assert!(err.contains("Ollama"), "error should name Ollama: {err}");
    assert!(
        err.contains("ollama pull qwen2.5-coder:7b") || err.contains("ollama serve"),
        "error should guide the user: {err}"
    );
}

// --- Tool-calling flow (v2 addition 1) ---
// The mock answers tool calls (see mock_ollama.py): it returns a read_file
// call when the question names a /tmp/... path, a write_file call when the
// question says "write it", and a final answer once a tool result exists.

const TOOL_READ_PORT: u16 = 11441;
const TOOL_PENDING_PORT: u16 = 11442;
const TOOL_APPROVE_PORT: u16 = 11443;
const TOOL_DENY_PORT: u16 = 11444;
const TOOL_AUTO_WRITE_PORT: u16 = 11445;

fn unique_tool_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "nexa-studio-tool-test-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ))
}

#[tokio::test]
async fn copilot_chat_auto_approve_reads_file() {
    if !python_available() {
        eprintln!("python3 not available; skipping");
        return;
    }
    let Some(mock) = start_mock(TOOL_READ_PORT) else {
        eprintln!("mock did not start; skipping");
        return;
    };
    let dir = unique_tool_dir("read");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("hello.nexa");
    std::fs::write(&path, "print(\"from the file\")\n").unwrap();
    let question = format!("Read this file: {}", path.to_string_lossy());
    let reply = nexa_studio_lib::copilot_chat_via_ollama(
        &mock_url(TOOL_READ_PORT),
        "qwen2.5-coder:7b",
        "print(1)\n",
        &question,
        vec![],
        true,
        Some(dir.to_string_lossy().to_string()),
    )
    .await
    .expect("copilot_chat should succeed against the mock");
    assert!(reply.done, "tool loop should finish with the final answer");
    assert!(reply.pending.is_empty());
    assert_eq!(reply.executed.len(), 1, "one tool should have run: {:?}", reply.executed);
    assert_eq!(reply.executed[0].tool, "read_file");
    assert!(
        reply.executed[0].result.contains("from the file"),
        "tool result should carry the file content: {}",
        reply.executed[0].result
    );
    assert!(reply.answer.contains("Done"), "final answer: {}", reply.answer);
    let _ = std::fs::remove_dir_all(&dir);
    stop_mock(mock);
}

#[tokio::test]
async fn copilot_chat_auto_approve_writes_file() {
    if !python_available() {
        eprintln!("python3 not available; skipping");
        return;
    }
    let Some(mock) = start_mock(TOOL_AUTO_WRITE_PORT) else {
        eprintln!("mock did not start; skipping");
        return;
    };
    let dir = unique_tool_dir("autowrite");
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("out.nexa");
    let question = format!("Write it to this file: {}", out.to_string_lossy());
    let reply = nexa_studio_lib::copilot_chat_via_ollama(
        &mock_url(TOOL_AUTO_WRITE_PORT),
        "qwen2.5-coder:7b",
        "print(1)\n",
        &question,
        vec![],
        true,
        Some(dir.to_string_lossy().to_string()),
    )
    .await
    .expect("copilot_chat should succeed against the mock");
    assert!(reply.done);
    assert_eq!(reply.executed.len(), 1);
    assert_eq!(reply.executed[0].tool, "write_file");
    assert!(out.exists(), "auto-approved write_file should have run");
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "print(\"copilot wrote this\")\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
    stop_mock(mock);
}

#[tokio::test]
async fn copilot_chat_pending_without_approval() {
    if !python_available() {
        eprintln!("python3 not available; skipping");
        return;
    }
    let Some(mock) = start_mock(TOOL_PENDING_PORT) else {
        eprintln!("mock did not start; skipping");
        return;
    };
    let dir = unique_tool_dir("pending");
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("out.nexa");
    let question = format!("Write it to this file: {}", out.to_string_lossy());
    let reply = nexa_studio_lib::copilot_chat_via_ollama(
        &mock_url(TOOL_PENDING_PORT),
        "qwen2.5-coder:7b",
        "print(1)\n",
        &question,
        vec![],
        false,
        Some(dir.to_string_lossy().to_string()),
    )
    .await
    .expect("copilot_chat should succeed against the mock");
    assert!(!reply.done, "without approval the turn must wait for the user");
    assert_eq!(reply.pending.len(), 1);
    assert_eq!(reply.pending[0].tool, "write_file");
    assert!(reply.executed.is_empty(), "nothing should run before approval");
    assert!(!out.exists(), "the file must not exist before approval");
    assert!(!reply.history.is_empty(), "history must carry the turn so continue can resume");
    let _ = std::fs::remove_dir_all(&dir);
    stop_mock(mock);
}

#[tokio::test]
async fn copilot_continue_approve_writes_file() {
    if !python_available() {
        eprintln!("python3 not available; skipping");
        return;
    }
    let Some(mock) = start_mock(TOOL_APPROVE_PORT) else {
        eprintln!("mock did not start; skipping");
        return;
    };
    let dir = unique_tool_dir("approve");
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("out.nexa");
    let question = format!("Write it to this file: {}", out.to_string_lossy());
    let first = nexa_studio_lib::copilot_chat_via_ollama(
        &mock_url(TOOL_APPROVE_PORT),
        "qwen2.5-coder:7b",
        "print(1)\n",
        &question,
        vec![],
        false,
        Some(dir.to_string_lossy().to_string()),
    )
    .await
    .expect("copilot_chat should succeed against the mock");
    assert_eq!(first.pending.len(), 1);
    let reply = nexa_studio_lib::copilot_continue_via_ollama(
        &mock_url(TOOL_APPROVE_PORT),
        "qwen2.5-coder:7b",
        "print(1)\n",
        first.history,
        first.pending,
        vec![],
        false,
        Some(dir.to_string_lossy().to_string()),
    )
    .await
    .expect("copilot_continue should succeed");
    assert!(reply.done);
    assert!(out.exists(), "the approved write_file should have run");
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "print(\"copilot wrote this\")\n"
    );
    assert!(
        reply.executed.iter().any(|e| e.tool == "write_file" && e.approved),
        "executed log should show the approved write: {:?}",
        reply.executed
    );
    let _ = std::fs::remove_dir_all(&dir);
    stop_mock(mock);
}

#[tokio::test]
async fn copilot_continue_deny_does_not_write() {
    if !python_available() {
        eprintln!("python3 not available; skipping");
        return;
    }
    let Some(mock) = start_mock(TOOL_DENY_PORT) else {
        eprintln!("mock did not start; skipping");
        return;
    };
    let dir = unique_tool_dir("deny");
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("out.nexa");
    let question = format!("Write it to this file: {}", out.to_string_lossy());
    let first = nexa_studio_lib::copilot_chat_via_ollama(
        &mock_url(TOOL_DENY_PORT),
        "qwen2.5-coder:7b",
        "print(1)\n",
        &question,
        vec![],
        false,
        Some(dir.to_string_lossy().to_string()),
    )
    .await
    .expect("copilot_chat should succeed against the mock");
    assert_eq!(first.pending.len(), 1);
    let reply = nexa_studio_lib::copilot_continue_via_ollama(
        &mock_url(TOOL_DENY_PORT),
        "qwen2.5-coder:7b",
        "print(1)\n",
        first.history,
        vec![],
        first.pending,
        false,
        Some(dir.to_string_lossy().to_string()),
    )
    .await
    .expect("copilot_continue should succeed");
    assert!(reply.done);
    assert!(!out.exists(), "the denied write_file must not run");
    assert!(
        reply.executed.iter().any(|e| e.tool == "write_file" && !e.approved),
        "executed log should show the denial: {:?}",
        reply.executed
    );
    let _ = std::fs::remove_dir_all(&dir);
    stop_mock(mock);
}
