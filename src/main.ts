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

interface TreeNode {
  name: string;
  path: string;
  is_dir: boolean;
  children: TreeNode[];
}

interface ChatMessage {
  role: string;
  content: string;
}

interface ToolCall {
  tool: string;
  args: Record<string, unknown>;
}

interface ExecutedTool {
  tool: string;
  args: Record<string, unknown>;
  result: string;
  approved: boolean;
  blocked: boolean;
}

interface CopilotReply {
  done: boolean;
  answer: string;
  pending: ToolCall[];
  executed: ExecutedTool[];
  history: ChatMessage[];
}

interface CliStatus {
  installed: boolean;
  version: string | null;
  path: string | null;
}

const $ = (id: string) => document.getElementById(id) as HTMLElement;
const outputEl = $("output") as HTMLElement;
const problemsEl = $("problems") as HTMLElement;
const fileNameEl = $("file-name");
const statusEl = $("status-text");
const cursorPosEl = $("cursor-pos");
const fileTreeEl = $("file-tree");
const samplesEl = $("samples-list");
const sidebarEl = $("sidebar");
const panelEl = $("panel");
const startScreenEl = $("start-screen");
const workspaceEl = $("workspace");
const copilotEl = $("copilot");
const splitCopilotEl = $("split-copilot");

let view: EditorView;
let currentPath: string | null = null;
let dirty = false;
let currentFolder: string | null = null;
const expandedDirs = new Set<string>();

const languageCompartment = new Compartment();
const themeCompartment = new Compartment();

// ---------------------------------------------------------------------------
// Theme (light default, Xcode-like; dark mirrors the v1 palette)
// ---------------------------------------------------------------------------

const THEME_KEY = "nexa-studio-theme";
let currentTheme: "light" | "dark" =
  (localStorage.getItem(THEME_KEY) as "light" | "dark" | null) || "light";

function applyTheme(theme: "light" | "dark") {
  currentTheme = theme;
  document.documentElement.dataset.theme = theme;
  localStorage.setItem(THEME_KEY, theme);
  const btn = $("btn-theme") as HTMLButtonElement;
  btn.textContent = theme === "light" ? "◐ ダーク" : "◐ ライト";
  if (view) {
    view.dispatch({
      effects: themeCompartment.reconfigure(theme === "dark" ? oneDark : []),
    });
  }
}

function toggleTheme() {
  applyTheme(currentTheme === "light" ? "dark" : "light");
}

// ---------------------------------------------------------------------------
// Editor helpers
// ---------------------------------------------------------------------------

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
    if (currentFolder) await refreshFileList();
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

// ---------------------------------------------------------------------------
// File tree (recursive, expand/collapse, .nexa files only)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Start screen: recent projects (localStorage, max 10), screen switching
// ---------------------------------------------------------------------------

const RECENT_KEY = "nexa-studio-recent-projects";
const MAX_RECENT = 10;

function loadRecentProjects(): string[] {
  try {
    const raw = localStorage.getItem(RECENT_KEY);
    const arr = raw ? JSON.parse(raw) : [];
    return Array.isArray(arr)
      ? arr.filter((x): x is string => typeof x === "string")
      : [];
  } catch {
    return [];
  }
}

function recordRecentProject(path: string) {
  const list = loadRecentProjects().filter((p) => p !== path);
  list.unshift(path);
  localStorage.setItem(RECENT_KEY, JSON.stringify(list.slice(0, MAX_RECENT)));
  renderRecentList();
}

function projectDisplayName(path: string): string {
  const parts = path.replace(/[/\\]+$/, "").split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

function renderRecentList() {
  const listEl = $("recent-list");
  listEl.innerHTML = "";
  const recents = loadRecentProjects();
  if (recents.length === 0) {
    const empty = document.createElement("div");
    empty.className = "empty";
    empty.textContent = "まだプロジェクトを開いていません。";
    listEl.appendChild(empty);
    return;
  }
  for (const path of recents) {
    const row = document.createElement("div");
    row.className = "start-row";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = projectDisplayName(path);
    const sub = document.createElement("span");
    sub.className = "sub";
    sub.textContent = path;
    row.appendChild(name);
    row.appendChild(sub);
    row.addEventListener("click", () => openProjectFolder(path));
    listEl.appendChild(row);
  }
}

function renderStartSamples() {
  const listEl = $("start-samples");
  listEl.innerHTML = "";
  for (const sample of SAMPLES) {
    const row = document.createElement("div");
    row.className = "start-row";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = sample.name;
    const sub = document.createElement("span");
    sub.className = "sub";
    sub.textContent = sample.file;
    row.appendChild(name);
    row.appendChild(sub);
    row.addEventListener("click", () => openSample(sample));
    listEl.appendChild(row);
  }
}

function showStartScreen() {
  startScreenEl.hidden = false;
  workspaceEl.hidden = true;
  renderRecentList();
  renderStartSamples();
}

function showEditor() {
  startScreenEl.hidden = true;
  workspaceEl.hidden = false;
}

async function openProjectFolder(path: string) {
  currentFolder = path;
  await refreshFileList();
  recordRecentProject(path);
  showEditor();
  setStatus(path);
}

async function openFolder() {
  const selected = await openDialog({ directory: true });
  if (typeof selected !== "string") return;
  await openProjectFolder(selected);
}

// ---------------------------------------------------------------------------
// New project (CLI `nexa new`, with a local fallback when the CLI is missing)
// ---------------------------------------------------------------------------

async function createNewProject() {
  const name = window.prompt("プロジェクト名を入力してください", "my-nexa-app");
  if (!name || !name.trim()) return;
  const parent = await openDialog({
    directory: true,
    title: "プロジェクトを作る場所を選んでください",
  });
  if (typeof parent !== "string") return;
  setStatus("プロジェクトを作成中…");
  const trimmed = name.trim();
  try {
    let project: string;
    if (cliInstalled) {
      try {
        project = await invoke<string>("create_nexa_project", {
          name: trimmed,
          parent,
        });
      } catch (cliErr) {
        // The CLI exists but creation failed; try the local fallback before
        // giving up, and surface the fallback error if that fails too.
        project = await invoke<string>("create_nexa_project_fallback", {
          name: trimmed,
          parent,
        });
        setStatus(`CLI での作成に失敗したため、ローカルで作成しました: ${String(cliErr)}`);
      }
    } else {
      project = await invoke<string>("create_nexa_project_fallback", {
        name: trimmed,
        parent,
      });
    }
    await openProjectFolder(project);
    await loadFile(`${project.replace(/[/\\]$/, "")}/main.nexa`);
    setStatus(`プロジェクトを作成しました: ${project}`);
  } catch (e) {
    showOutput(`プロジェクトを作成できませんでした: ${String(e)}`);
    setStatus("プロジェクト作成に失敗しました");
  }
}

// ---------------------------------------------------------------------------
// nexa CLI status (status bar, click to install when missing)
// ---------------------------------------------------------------------------

let cliInstalled = false;

async function checkCli() {
  const el = $("cli-status");
  const startEl = $("start-cli");
  el.textContent = "CLI 確認中…";
  if (startEl) startEl.textContent = "CLI: 確認中…";
  try {
    const st = await invoke<CliStatus>("check_nexa_cli", {});
    cliInstalled = st.installed;
    if (st.installed) {
      el.textContent = `CLI v${st.version ?? "?"}`;
      el.title = `nexa CLI ${st.version ?? ""} (${st.path ?? ""})`;
      if (startEl) startEl.textContent = `nexa CLI v${st.version ?? "?"} がインストールされています`;
    } else {
      el.textContent = "CLI 未インストール";
      el.title = "nexa CLI が見つかりません。クリックでインストールします。";
      if (startEl) startEl.textContent = "nexa CLI は未インストールです（クリックでインストール）";
    }
  } catch {
    el.textContent = "CLI 未確認";
    if (startEl) startEl.textContent = "CLI: 未確認";
  }
}

async function installCli() {
  if (cliInstalled) return;
  if (
    !confirm(
      "nexa CLI (v1.1.0) をダウンロードして ~/.local/bin にインストールしますか？\n（GitHub のリリースアセットを使い、SHA-256 を検証します）",
    )
  ) {
    return;
  }
  setStatus("CLI をインストール中…");
  try {
    const st = await invoke<CliStatus>("install_nexa_cli", {});
    cliInstalled = st.installed;
    await checkCli();
    setStatus(
      st.installed
        ? `CLI をインストールしました (v${st.version ?? "?"})`
        : "CLI のインストールに失敗しました",
    );
  } catch (e) {
    setStatus("CLI のインストールに失敗しました");
    showOutput(`CLI のインストールに失敗しました: ${String(e)}`);
  }
}

function renderTree(nodes: TreeNode[], container: HTMLElement, depth: number) {
  for (const n of nodes) {
    const row = document.createElement("div");
    row.className = "tree-row" + (n.is_dir ? " dir" : " file");
    row.style.paddingLeft = `${8 + depth * 16}px`;
    if (n.is_dir) {
      const toggle = document.createElement("span");
      toggle.className = "tree-toggle";
      const open = expandedDirs.has(n.path);
      toggle.textContent = open ? "▾" : "▸";
      row.appendChild(toggle);
      const label = document.createElement("span");
      label.className = "tree-label";
      label.textContent = n.name;
      row.appendChild(label);
      const children = document.createElement("div");
      children.hidden = !open;
      row.addEventListener("click", () => {
        if (expandedDirs.has(n.path)) {
          expandedDirs.delete(n.path);
        } else {
          expandedDirs.add(n.path);
        }
        children.hidden = !expandedDirs.has(n.path);
        toggle.textContent = expandedDirs.has(n.path) ? "▾" : "▸";
      });
      container.appendChild(row);
      renderTree(n.children, children, depth + 1);
      container.appendChild(children);
    } else {
      const icon = document.createElement("span");
      icon.className = "file-icon";
      icon.textContent = "N";
      row.appendChild(icon);
      const label = document.createElement("span");
      label.className = "tree-label";
      label.textContent = n.name;
      row.appendChild(label);
      row.title = n.path;
      if (n.path === currentPath) row.classList.add("active");
      row.addEventListener("click", () => loadFile(n.path));
      container.appendChild(row);
    }
  }
}

async function refreshFileList() {
  fileTreeEl.innerHTML = "";
  if (!currentFolder) {
    fileTreeEl.textContent = "フォルダを開くと、.nexa ファイルがツリーに出ます。";
    return;
  }
  try {
    const tree = await invoke<TreeNode[]>("list_nexa_tree", { folder: currentFolder });
    if (tree.length === 0) {
      fileTreeEl.textContent = "このフォルダに .nexa ファイルはありません。";
      return;
    }
    renderTree(tree, fileTreeEl, 0);
  } catch (e) {
    fileTreeEl.textContent = `エラー: ${String(e)}`;
  }
}

function openSample(s: (typeof SAMPLES)[number]) {
  if (dirty && !confirm("保存していない変更があります。破棄しますか？")) return;
  currentPath = null;
  setEditorCode(s.code);
  setStatus(`サンプル: ${s.name}`);
  if (currentFolder) refreshFileList();
  showEditor();
}

function buildSamples() {
  for (const s of SAMPLES) {
    const row = document.createElement("div");
    row.className = "file-row";
    row.textContent = s.name;
    row.title = s.file;
    row.addEventListener("click", () => openSample(s));
    samplesEl.appendChild(row);
  }
}

// ---------------------------------------------------------------------------
// Resizable panels (pointer drag)
// ---------------------------------------------------------------------------

const SIDEBAR_KEY = "nexa-studio-sidebar-width";
const PANEL_KEY = "nexa-studio-panel-height";
const COPILOT_KEY = "nexa-studio-copilot-width";

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

function restoreSizes() {
  const sidebar = Number(localStorage.getItem(SIDEBAR_KEY));
  if (sidebar) sidebarEl.style.width = `${clamp(sidebar, 160, 420)}px`;
  const panel = Number(localStorage.getItem(PANEL_KEY));
  if (panel) panelEl.style.height = `${clamp(panel, 100, 420)}px`;
  const copilot = Number(localStorage.getItem(COPILOT_KEY));
  if (copilot) copilotEl.style.width = `${clamp(copilot, 260, 520)}px`;
}

function dragResize(
  el: HTMLElement,
  getStart: () => number,
  onChange: (value: number) => void,
  vertical: boolean,
  sign: number,
) {
  el.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    el.classList.add("dragging");
    const startPos = vertical ? e.clientY : e.clientX;
    const startValue = getStart();
    const onMove = (ev: PointerEvent) => {
      const delta = (vertical ? ev.clientY : ev.clientX) - startPos;
      onChange(startValue + sign * delta);
    };
    const onUp = () => {
      el.classList.remove("dragging");
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  });
}

function initSplitters() {
  dragResize(
    $("split-v"),
    () => sidebarEl.getBoundingClientRect().width,
    (v) => {
      const w = clamp(v, 160, 420);
      sidebarEl.style.width = `${w}px`;
      localStorage.setItem(SIDEBAR_KEY, String(w));
    },
    false,
    1,
  );
  dragResize(
    $("split-h"),
    () => panelEl.getBoundingClientRect().height,
    (v) => {
      const h = clamp(v, 100, 420);
      panelEl.style.height = `${h}px`;
      localStorage.setItem(PANEL_KEY, String(h));
    },
    true,
    -1,
  );
  dragResize(
    $("split-copilot"),
    () => copilotEl.getBoundingClientRect().width,
    (v) => {
      const w = clamp(v, 260, 520);
      copilotEl.style.width = `${w}px`;
      localStorage.setItem(COPILOT_KEY, String(w));
    },
    false,
    -1,
  );
}

// ---------------------------------------------------------------------------
// AI copilot (local Ollama model)
// ---------------------------------------------------------------------------

const OLLAMA_URL_KEY = "nexa-studio-ollama-url";
const OLLAMA_MODEL_KEY = "nexa-studio-ollama-model";
const COPILOT_OPEN_KEY = "nexa-studio-copilot-open";
const DEFAULT_OLLAMA_URL = "http://localhost:11434";
const DEFAULT_OLLAMA_MODEL = "qwen2.5-coder:7b";

const urlInput = $("ollama-url") as HTMLInputElement;
const modelInput = $("ollama-model") as HTMLInputElement;
const answerEl = $("copilot-answer") as HTMLElement;
const statusDot = $("copilot-status") as HTMLElement;
const askBtn = $("btn-ask") as HTMLButtonElement;
const copyBtn = $("btn-copy-answer") as HTMLButtonElement;
const insertBtn = $("btn-insert-answer") as HTMLButtonElement;

let copilotAnswer = "";
let copilotBusy = false;

// Tool-chat conversation state: the backend is stateless, the frontend
// keeps the history (user/assistant/tool turns; no system message).
let copilotHistory: ChatMessage[] = [];
let pendingTools: ToolCall[] = [];

const AUTO_APPROVE_KEY = "nexa-studio-copilot-auto-approve";
let autoApprove = localStorage.getItem(AUTO_APPROVE_KEY) === "1";

function ollamaUrl(): string {
  return (urlInput.value || DEFAULT_OLLAMA_URL).trim();
}

function ollamaModel(): string {
  return (modelInput.value || DEFAULT_OLLAMA_MODEL).trim();
}

function setCopilotOpen(open: boolean) {
  copilotEl.hidden = !open;
  splitCopilotEl.hidden = !open;
  localStorage.setItem(COPILOT_OPEN_KEY, open ? "1" : "0");
}

function setCopilotStatus(text: string, kind: "ok" | "bad" | "") {
  statusDot.textContent = text;
  statusDot.classList.toggle("ok", kind === "ok");
  statusDot.classList.toggle("bad", kind === "bad");
}

async function checkOllama() {
  setCopilotStatus("確認中…", "");
  try {
    const models = await invoke<string[]>("check_ollama", { ollamaUrl: ollamaUrl() });
    setCopilotStatus(`接続済み (${models.length}モデル)`, "ok");
    setStatus(`Ollama に接続しました: ${models.join(", ") || "モデルなし"}`);
  } catch (e) {
    setCopilotStatus("未接続", "bad");
    answerEl.textContent = `${String(e)}\n\nOllama を起動して、モデルを pull してください:\nollama pull ${ollamaModel()}`;
    setStatus("Ollama に接続できませんでした");
  }
}

function toolSummary(call: ToolCall): string {
  const a = call.args as Record<string, unknown>;
  const pick = (k: string) => (typeof a[k] === "string" ? (a[k] as string) : "");
  switch (call.tool) {
    case "read_file":
      return `読む: ${pick("path")}`;
    case "write_file":
      return `書く: ${pick("path")}`;
    case "list_files":
      return `一覧: ${pick("folder") || "プロジェクト"}`;
    case "nexa_check":
      return `チェック: ${pick("file_name") || "コード"}`;
    case "nexa_run":
      return `実行: ${pick("file_name") || "コード"}`;
    case "shell":
      return `シェル: ${pick("command")}`;
    default:
      return call.tool;
  }
}

function showApproval(pending: ToolCall[]) {
  const box = $("copilot-approval");
  const list = $("approval-list");
  list.innerHTML = "";
  pendingTools = pending;
  for (const call of pending) {
    const row = document.createElement("label");
    row.className = "approval-row";
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.checked = true;
    cb.dataset.tool = JSON.stringify(call);
    const text = document.createElement("span");
    text.textContent = `${call.tool} — ${toolSummary(call)}`;
    row.appendChild(cb);
    row.appendChild(text);
    list.appendChild(row);
  }
  box.hidden = false;
}

function hideApproval() {
  ($("copilot-approval") as HTMLElement).hidden = true;
}

function collectApproval(): { approved: ToolCall[]; denied: ToolCall[] } {
  const approved: ToolCall[] = [];
  const denied: ToolCall[] = [];
  const list = $("approval-list");
  for (const cb of list.querySelectorAll("input[type=checkbox]")) {
    const input = cb as HTMLInputElement;
    const call = JSON.parse(input.dataset.tool || "{}") as ToolCall;
    if (input.checked) approved.push(call);
    else denied.push(call);
  }
  return { approved, denied };
}

function renderExecutedLog(executed: ExecutedTool[]) {
  const log = $("copilot-log");
  for (const e of executed) {
    const row = document.createElement("div");
    row.className = "log-row" + (e.blocked ? " blocked" : "");
    const label = e.approved ? "実行" : "拒否";
    row.textContent = `${e.blocked ? "✕" : "✓"} ${e.tool} (${label}): ${e.result.slice(0, 200)}`;
    log.appendChild(row);
  }
  if (executed.length > 0) log.scrollTop = log.scrollHeight;
}

async function handleCopilotReply(reply: CopilotReply) {
  copilotHistory = reply.history;
  renderExecutedLog(reply.executed);
  if (reply.done) {
    hideApproval();
    copilotAnswer = reply.answer;
    answerEl.textContent = reply.answer;
    copyBtn.disabled = false;
    insertBtn.disabled = false;
    setStatus("コパイロットが回答しました");
  } else {
    answerEl.textContent = "コパイロットが操作の許可を求めています。";
    showApproval(reply.pending);
    setStatus("コパイロットの操作を確認してください");
  }
}

function copilotError(e: unknown) {
  copilotAnswer = "";
  answerEl.textContent = `${String(e)}\n\nモデルが無い場合は pull してください:\nollama pull ${ollamaModel()}`;
  copyBtn.disabled = true;
  insertBtn.disabled = true;
  setCopilotStatus("未接続", "bad");
  setStatus("コパイロットの回答に失敗しました");
}

async function askCopilot(question: string) {
  const q = question.trim();
  if (!q || copilotBusy) return;
  copilotBusy = true;
  askBtn.disabled = true;
  hideApproval();
  answerEl.textContent = "考え中…";
  answerEl.classList.add("loading");
  try {
    const reply = await invoke<CopilotReply>("copilot_chat", {
      ollamaUrl: ollamaUrl(),
      model: ollamaModel(),
      code: editorCode(),
      question: q,
      history: copilotHistory,
      autoApprove,
      projectDir: currentFolder,
    });
    await handleCopilotReply(reply);
  } catch (e) {
    copilotError(e);
  } finally {
    answerEl.classList.remove("loading");
    copilotBusy = false;
    askBtn.disabled = false;
  }
}

async function continueCopilot(approved: ToolCall[], denied: ToolCall[]) {
  if (copilotBusy) return;
  copilotBusy = true;
  askBtn.disabled = true;
  hideApproval();
  answerEl.textContent = "実行中…";
  answerEl.classList.add("loading");
  try {
    const reply = await invoke<CopilotReply>("copilot_continue", {
      ollamaUrl: ollamaUrl(),
      model: ollamaModel(),
      code: editorCode(),
      history: copilotHistory,
      approved,
      denied,
      autoApprove,
      projectDir: currentFolder,
    });
    await handleCopilotReply(reply);
  } catch (e) {
    copilotError(e);
  } finally {
    answerEl.classList.remove("loading");
    copilotBusy = false;
    askBtn.disabled = false;
  }
}

function extractCodeBlock(text: string): string | null {
  const start = text.indexOf("```");
  if (start === -1) return null;
  const afterFence = text.slice(start + 3);
  const nl = afterFence.indexOf("\n");
  const code = nl === -1 ? afterFence : afterFence.slice(nl + 1);
  const end = code.indexOf("```");
  return (end === -1 ? code : code.slice(0, end)).trim();
}

async function copyAnswer() {
  if (!copilotAnswer) return;
  try {
    await navigator.clipboard.writeText(copilotAnswer);
    setStatus("回答をコピーしました");
  } catch {
    setStatus("コピーに失敗しました");
  }
}

function insertAnswer() {
  if (!copilotAnswer) return;
  const code = extractCodeBlock(copilotAnswer) ?? copilotAnswer;
  const pos = view.state.selection.main.head;
  view.dispatch({
    changes: { from: pos, insert: code },
    selection: { anchor: pos + code.length },
  });
  view.focus();
  setStatus("エディタに挿入しました");
}

function initCopilot() {
  urlInput.value = localStorage.getItem(OLLAMA_URL_KEY) || DEFAULT_OLLAMA_URL;
  modelInput.value = localStorage.getItem(OLLAMA_MODEL_KEY) || DEFAULT_OLLAMA_MODEL;
  urlInput.addEventListener("change", () => {
    localStorage.setItem(OLLAMA_URL_KEY, urlInput.value);
  });
  modelInput.addEventListener("change", () => {
    localStorage.setItem(OLLAMA_MODEL_KEY, modelInput.value);
  });
  ($("btn-copilot") as HTMLButtonElement).addEventListener("click", () =>
    setCopilotOpen(copilotEl.hidden === true),
  );
  ($("btn-copilot-close") as HTMLButtonElement).addEventListener("click", () =>
    setCopilotOpen(false),
  );
  ($("btn-ollama-check") as HTMLButtonElement).addEventListener("click", checkOllama);
  ($("btn-ask") as HTMLButtonElement).addEventListener("click", () => {
    const q = ($("copilot-question") as HTMLTextAreaElement).value;
    askCopilot(q);
  });
  ($("btn-explain") as HTMLButtonElement).addEventListener("click", () =>
    askCopilot("このNEXAプログラムを日本語で説明してください。何をするプログラムか、処理の流れを簡潔に。"),
  );
  ($("btn-fix") as HTMLButtonElement).addEventListener("click", () =>
    askCopilot(
      "このNEXAプログラムのバグを見つけてください。バグがあれば修正したコード全体を1つのフェンス付きコードブロックで示し、変更点を日本語で説明してください。バグが無ければ「バグは見つかりませんでした」と答えてください。",
    ),
  );
  copyBtn.addEventListener("click", copyAnswer);
  insertBtn.addEventListener("click", insertAnswer);
  const autoApproveEl = $("copilot-auto-approve") as HTMLInputElement;
  autoApproveEl.checked = autoApprove;
  autoApproveEl.addEventListener("change", () => {
    autoApprove = autoApproveEl.checked;
    localStorage.setItem(AUTO_APPROVE_KEY, autoApprove ? "1" : "0");
    setStatus(autoApprove ? "コパイロットのコマンド自動許可をオンにしました" : "コパイロットのコマンド自動許可をオフにしました");
  });
  ($("btn-approve-run") as HTMLButtonElement).addEventListener("click", () => {
    const { approved, denied } = collectApproval();
    continueCopilot(approved, denied);
  });
  ($("btn-approve-deny") as HTMLButtonElement).addEventListener("click", () => {
    continueCopilot([], pendingTools);
  });
  if (localStorage.getItem(COPILOT_OPEN_KEY) === "1") {
    setCopilotOpen(true);
  }
}

// ---------------------------------------------------------------------------
// Editor init
// ---------------------------------------------------------------------------

function updateCursor() {
  const pos = view.state.selection.main.head;
  const line = view.state.doc.lineAt(pos);
  cursorPosEl.textContent = `${line.number}行 ${pos - line.from + 1}列${dirty ? " ●" : ""}`;
}

function initEditor() {
  const startState = EditorState.create({
    doc: SAMPLES[1].code,
    extensions: [
      lineNumbers(),
      history(),
      keymap.of([...defaultKeymap, ...historyKeymap, indentWithTab]),
      indentUnit.of("    "),
      themeCompartment.of(currentTheme === "dark" ? oneDark : []),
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
  applyTheme(currentTheme);
  restoreSizes();
  initEditor();
  buildSamples();
  setFileName();
  initSplitters();
  initCopilot();

  ($("btn-new") as HTMLButtonElement).addEventListener("click", newFile);
  ($("btn-open") as HTMLButtonElement).addEventListener("click", openFile);
  ($("btn-save") as HTMLButtonElement).addEventListener("click", saveFile);
  ($("btn-run") as HTMLButtonElement).addEventListener("click", runCode);
  ($("btn-check") as HTMLButtonElement).addEventListener("click", checkCode);
  ($("btn-folder") as HTMLButtonElement).addEventListener("click", openFolder);
  ($("btn-theme") as HTMLButtonElement).addEventListener("click", toggleTheme);
  ($("btn-home") as HTMLButtonElement).addEventListener("click", showStartScreen);
  ($("btn-new-project") as HTMLButtonElement).addEventListener("click", createNewProject);
  ($("btn-start-new") as HTMLButtonElement).addEventListener("click", createNewProject);
  ($("btn-start-open") as HTMLButtonElement).addEventListener("click", openFolder);
  ($("cli-status") as HTMLElement).addEventListener("click", installCli);
  ($("start-cli") as HTMLElement).addEventListener("click", installCli);
  checkCli();
  showStartScreen();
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
