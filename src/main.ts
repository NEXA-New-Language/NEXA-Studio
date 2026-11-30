import { invoke } from "@tauri-apps/api/core";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { EditorView, keymap, lineNumbers } from "@codemirror/view";
import { EditorState, Compartment } from "@codemirror/state";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { indentUnit } from "@codemirror/language";
import { oneDark } from "@codemirror/theme-one-dark";
import { nexaLanguage } from "./nexa-lang";
import { SAMPLES } from "./samples";

interface Diag {
  line: number;
  col: number;
  kind: string;
  severity: string;
  message: string;
  rendered: string;
}

interface CheckResult {
  ok: boolean;
  diagnostics: Diag[];
}

interface RunResult {
  compiled: boolean;
  output: string;
  exit_code: number | null;
  timed_out: boolean;
  launched_ui: boolean;
  diagnostics: Diag[];
}

const $ = (id: string) => document.getElementById(id) as HTMLElement;
const outputEl = $("output") as HTMLElement;
const problemsEl = $("problems") as HTMLElement;
const fileNameEl = $("file-name");
const statusEl = $("status-text");
const fileListEl = $("file-list");
const samplesEl = $("samples-list");

let view: EditorView;
let currentPath: string | null = null;
let dirty = false;
let currentFolder: string | null = null;

const languageCompartment = new Compartment();

function setFileName() {
  const name = currentPath ? currentPath.split(/[\\/]/).pop() : "untitled.nexa";
  fileNameEl.textContent = name + (dirty ? " ●" : "");
  document.title = `NEXA Studio — ${name}${dirty ? " ●" : ""}`;
}

function setStatus(text: string) {
  statusEl.textContent = text;
}

function editorCode(): string {
  return view.state.doc.toString();
}

function setEditorCode(code: string) {
  view.dispatch({
    changes: { from: 0, to: view.state.doc.length, insert: code },
  });
  dirty = false;
  setFileName();
}

function gotoLine(line: number, col: number) {
  const doc = view.state.doc;
  const lineNo = Math.min(Math.max(line, 1), doc.lines);
  const lineObj = doc.line(lineNo);
  const pos = Math.min(lineObj.from + Math.max(col - 1, 0), lineObj.to);
  view.dispatch({
    selection: { anchor: pos },
    scrollIntoView: true,
  });
  view.focus();
}

function showTab(tab: "output" | "problems") {
  ($("tab-output") as HTMLElement).classList.toggle("active", tab === "output");
  ($("tab-problems") as HTMLElement).classList.toggle("active", tab === "problems");
  outputEl.classList.toggle("active", tab === "output");
  problemsEl.classList.toggle("active", tab === "problems");
}

function showOutput(text: string) {
  outputEl.textContent = text;
  showTab("output");
}

function showProblems(diagnostics: Diag[]) {
  problemsEl.innerHTML = "";
  const badge = $("problems-badge") as HTMLElement;
  badge.textContent = diagnostics.length > 0 ? String(diagnostics.length) : "";
  if (diagnostics.length === 0) {
    problemsEl.textContent = "問題はありません。";
    return;
  }
  for (const d of diagnostics) {
    const row = document.createElement("div");
    row.className = `problem ${d.severity.toLowerCase()}`;
    row.textContent = `${d.severity === "Error" ? "エラー" : "警告"} ${d.line}:${d.col} — ${d.message}`;
    row.title = d.rendered;
    row.addEventListener("click", () => gotoLine(d.line, d.col));
    problemsEl.appendChild(row);
  }
  showTab("problems");
}

function fileName(): string {
  return currentPath ? currentPath.split(/[\\/]/).pop() || "untitled.nexa" : "untitled.nexa";
}

async function runCode() {
  const code = editorCode();
  if (!code.trim()) {
    showOutput("コードが空です。");
    return;
  }
  setStatus("コンパイル中…");
  showOutput("実行中…");
  try {
    const result = await invoke<RunResult>("run_nexa", {
      fileName: fileName(),
      source: code,
    });
    if (!result.compiled) {
      showProblems(result.diagnostics);
      setStatus("コンパイルエラー");
      return;
    }
    showProblems([]);
    showOutput(result.output || "(出力なし)");
    if (result.launched_ui) {
      setStatus("UIアプリを起動しました");
    } else if (result.timed_out) {
      setStatus("実行がタイムアウトしました (10秒)");
    } else {
      setStatus(`終了コード ${result.exit_code ?? "?"}`);
    }
  } catch (e) {
    showOutput(`エラー: ${String(e)}`);
    setStatus("エラー");
  }
}

async function checkCode() {
  const code = editorCode();
  setStatus("チェック中…");
  try {
    const result = await invoke<CheckResult>("check_nexa", {
      fileName: fileName(),
      source: code,
    });
    showProblems(result.diagnostics);
    setStatus(result.ok ? "問題ありません" : `${result.diagnostics.length}件の問題`);
  } catch (e) {
    showOutput(`エラー: ${String(e)}`);
    setStatus("エラー");
  }
}

async function newFile() {
  if (dirty && !confirm("保存していない変更があります。破棄しますか？")) return;
  currentPath = null;
  setEditorCode("");
  setStatus("新規ファイル");
}

async function openFile() {
  const selected = await openDialog({
    filters: [{ name: "NEXA", extensions: ["nexa"] }],
  });
  if (typeof selected !== "string") return;
  await loadFile(selected);
}

async function loadFile(path: string) {
  try {
    const content = await invoke<string>("read_file", { path });
    currentPath = path;
    setEditorCode(content);
    setStatus(path);
  } catch (e) {
    showOutput(`エラー: ${String(e)}`);
  }
}

async function saveFile() {
  if (!currentPath) {
    await saveFileAs();
    return;
  }
  try {
    await invoke("write_file", { path: currentPath, content: editorCode() });
    dirty = false;
    setFileName();
    setStatus(`保存しました: ${currentPath}`);
  } catch (e) {
    showOutput(`エラー: ${String(e)}`);
  }
}

async function saveFileAs() {
  const selected = await saveDialog({
    filters: [{ name: "NEXA", extensions: ["nexa"] }],
    defaultPath: fileName(),
  });
  if (typeof selected !== "string") return;
  currentPath = selected;
  await saveFile();
}

async function openFolder() {
  const selected = await openDialog({ directory: true });
  if (typeof selected !== "string") return;
  currentFolder = selected;
  await refreshFileList();
}

async function refreshFileList() {
  fileListEl.innerHTML = "";
  if (!currentFolder) {
    fileListEl.textContent = "フォルダを開くと、.nexa ファイルが一覧に出ます。";
    return;
  }
  try {
    const files = await invoke<string[]>("list_nexa_files", { folder: currentFolder });
    if (files.length === 0) {
      fileListEl.textContent = "このフォルダに .nexa ファイルはありません。";
      return;
    }
    for (const f of files) {
      const name = f.split(/[\\/]/).pop() || f;
      const row = document.createElement("div");
      row.className = "file-row";
      row.textContent = name;
      row.title = f;
      if (f === currentPath) row.classList.add("active");
      row.addEventListener("click", () => loadFile(f));
      fileListEl.appendChild(row);
    }
  } catch (e) {
    fileListEl.textContent = `エラー: ${String(e)}`;
  }
}

function buildSamples() {
  for (const s of SAMPLES) {
    const row = document.createElement("div");
    row.className = "file-row";
    row.textContent = s.name;
    row.title = s.file;
    row.addEventListener("click", () => {
      if (dirty && !confirm("保存していない変更があります。破棄しますか？")) return;
      currentPath = null;
      setEditorCode(s.code);
      setStatus(`サンプル: ${s.name}`);
    });
    samplesEl.appendChild(row);
  }
}

function updateCursor() {
  const pos = view.state.selection.main.head;
  const line = view.state.doc.lineAt(pos);
  statusEl.textContent = `${currentPath || "untitled.nexa"} — ${line.number}行 ${pos - line.from + 1}列${dirty ? " ●" : ""}`;
}

function initEditor() {
  const startState = EditorState.create({
    doc: SAMPLES[1].code,
    extensions: [
      lineNumbers(),
      history(),
      keymap.of([...defaultKeymap, ...historyKeymap, indentWithTab]),
      indentUnit.of("    "),
      oneDark,
      languageCompartment.of(nexaLanguage),
      EditorView.updateListener.of((update) => {
        if (update.docChanged) {
          dirty = true;
          setFileName();
        }
        if (update.selectionSet) updateCursor();
      }),
    ],
  });
  view = new EditorView({
    state: startState,
    parent: $("editor") as HTMLElement,
  });
  updateCursor();
}

window.addEventListener("DOMContentLoaded", () => {
  initEditor();
  buildSamples();
  setFileName();

  ($("btn-new") as HTMLButtonElement).addEventListener("click", newFile);
  ($("btn-open") as HTMLButtonElement).addEventListener("click", openFile);
  ($("btn-save") as HTMLButtonElement).addEventListener("click", saveFile);
  ($("btn-run") as HTMLButtonElement).addEventListener("click", runCode);
  ($("btn-check") as HTMLButtonElement).addEventListener("click", checkCode);
  ($("btn-folder") as HTMLButtonElement).addEventListener("click", openFolder);
  ($("tab-output") as HTMLElement).addEventListener("click", () => showTab("output"));
  ($("tab-problems") as HTMLElement).addEventListener("click", () => showTab("problems"));

  // Ctrl/Cmd+S saves, Ctrl/Cmd+Enter runs.
  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "s") {
      e.preventDefault();
      saveFile();
    } else if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
      e.preventDefault();
      runCode();
    }
  });
});
