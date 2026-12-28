import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { EditorView, keymap, lineNumbers, placeholder } from "@codemirror/view";
import { EditorState, Compartment } from "@codemirror/state";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { indentUnit, syntaxHighlighting, defaultHighlightStyle } from "@codemirror/language";
import { oneDark } from "@codemirror/theme-one-dark";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { nexaLanguage } from "./nexa-lang";
import { SAMPLES } from "./samples";

interface Diag {
  line: number;
  col: number;
  kind: string;
  severity: string;
  message: string;
  rendered: string;
  file_name: string;
  hint: string | null;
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
const terminalEl = $("terminal") as HTMLElement;
const fileNameEl = $("file-name");
const statusEl = $("status-text");
const cursorPosEl = $("cursor-pos");
const fileTreeEl = $("file-tree");
const samplesEl = $("samples-list");
const sidebarEl = $("sidebar");
const panelEl = $("panel");
const copilotEl = $("copilot");
const splitCopilotEl = $("split-copilot");

// ---------------------------------------------------------------------------
// Two windows, one bundle (Xcode-style)
// ---------------------------------------------------------------------------
// The welcome window ("welcome" label) shows ONLY the start screen; the
// editor window ("main" label) shows ONLY the editor. The label is also
// stamped as a class on <html> before first paint by the inline script in
// index.html, so CSS enforces the split with no flash.
const IS_WELCOME = document.documentElement.classList.contains("window-welcome");

// Cross-window messages (welcome -> editor) via localStorage: both windows
// share one origin, so a `storage` event fires in the editor window when
// the welcome window writes. No Tauri event permissions needed.
const OPEN_MSG_KEY = "nexa-studio-open";

interface OpenMessage {
  kind: "folder" | "sample" | "project";
  path?: string;
  folder?: string;
  file?: string;
  index?: number;
  ts: number;
}

function sendToEditor(msg: Omit<OpenMessage, "ts">) {
  localStorage.setItem(OPEN_MSG_KEY, JSON.stringify({ ...msg, ts: Date.now() }));
}

// Window switching is done by the Rust backend (no JS window permissions
// needed): show one window, hide the other.
async function switchToEditor() {
  await invoke("switch_to_editor");
}

async function switchToWelcome() {
  await invoke("switch_to_welcome");
}

let view: EditorView;
let currentPath: string | null = null;
let dirty = false;
let currentFolder: string | null = null;
const expandedDirs = new Set<string>();

const languageCompartment = new Compartment();
const themeCompartment = new Compartment();
const lightEditorTheme = syntaxHighlighting(defaultHighlightStyle);

// Inline SVG icons (24x24 viewBox, stroke/fill: currentColor).
const ICON_MOON =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/></svg>';
const ICON_SUN =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="5"/><path d="M12 1v2M12 21v2M4.22 4.22l1.42 1.42M18.36 18.36l1.42 1.42M1 12h2M21 12h2M4.22 19.78l1.42-1.42M18.36 5.64l1.42-1.42"/></svg>';
const ICON_FOLDER =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/></svg>';
const ICON_FILE =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/></svg>';

// ---------------------------------------------------------------------------
// Theme (light default, Xcode-like; dark is available via the toggle)
// ---------------------------------------------------------------------------

const THEME_KEY = "nexa-studio-theme-v2";
let currentTheme: "light" | "dark" =
  (localStorage.getItem(THEME_KEY) as "light" | "dark" | null) || "light";

function applyTheme(theme: "light" | "dark") {
  currentTheme = theme;
  document.documentElement.dataset.theme = theme;
  localStorage.setItem(THEME_KEY, theme);
  const btn = $("btn-theme") as HTMLButtonElement;
  btn.innerHTML =
    theme === "light"
      ? `${ICON_MOON}<span>Dark</span>`
      : `${ICON_SUN}<span>Light</span>`;
  if (view) {
    view.dispatch({
      effects: themeCompartment.reconfigure(theme === "dark" ? oneDark : lightEditorTheme),
    });
  }
  if (term) {
    term.options.theme = terminalTheme();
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

function showTab(tab: "output" | "problems" | "terminal") {
  ($("tab-output") as HTMLElement).classList.toggle("active", tab === "output");
  ($("tab-problems") as HTMLElement).classList.toggle("active", tab === "problems");
  ($("tab-terminal") as HTMLElement).classList.toggle("active", tab === "terminal");
  outputEl.classList.toggle("active", tab === "output");
  problemsEl.classList.toggle("active", tab === "problems");
  terminalEl.classList.toggle("active", tab === "terminal");
  if (tab === "terminal") {
    void ensureTerminal().then(() => {
      fitTerminal();
      term?.focus();
    });
  }
}

function toggleTerminalTab() {
  const active = ($("tab-terminal") as HTMLElement).classList.contains("active");
  showTab(active ? "output" : "terminal");
}

// ---------------------------------------------------------------------------
// Integrated terminal (xterm.js + a real shell in a PTY, via the backend)
// ---------------------------------------------------------------------------

let term: Terminal | null = null;
let fitAddon: FitAddon | null = null;
let terminalStarted = false;
let terminalDead = false;
let terminalStartPromise: Promise<boolean> | null = null;

function terminalTheme() {
  return currentTheme === "dark"
    ? {
        background: "#0c0c0e",
        foreground: "#e6e6e6",
        cursor: "#0a84ff",
        selectionBackground: "#264f78",
      }
    : {
        background: "#ffffff",
        foreground: "#1a1a1a",
        cursor: "#007aff",
        selectionBackground: "#b3d7ff",
      };
}

function fitTerminal() {
  if (!term || !fitAddon || !terminalEl.classList.contains("active")) return;
  try {
    fitAddon.fit();
    const dims = fitAddon.proposeDimensions();
    if (dims) {
      void invoke("terminal_resize", { cols: dims.cols, rows: dims.rows }).catch(() => {});
    }
  } catch {
    // The terminal is not laid out yet; the ResizeObserver retries.
  }
}

function createTerminal() {
  term = new Terminal({
    theme: terminalTheme(),
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
    fontSize: 13,
    cursorBlink: true,
    scrollback: 5000,
  });
  fitAddon = new FitAddon();
  term.loadAddon(fitAddon);
  term.open(terminalEl);
  term.onData((data) => {
    if (terminalDead) {
      // The shell exited; any key restarts it.
      void restartTerminal();
      return;
    }
    void invoke("terminal_write", { data }).catch(() => {
      terminalDead = true;
    });
  });
  term.attachCustomKeyEventHandler((e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "`") {
      toggleTerminalTab();
      return true;
    }
    return false;
  });
  new ResizeObserver(() => fitTerminal()).observe(terminalEl);
}

async function startTerminal(): Promise<boolean> {
  if (terminalStarted) return true;
  try {
    await invoke("terminal_open", { cwd: currentFolder });
    terminalStarted = true;
    // Opening the terminal may have auto-installed the CLI; refresh the
    // status bar so it shows the new version right away.
    void checkCli();
    fitTerminal();
    // Re-fit shortly after, once the panel has settled.
    setTimeout(() => fitTerminal(), 500);
  } catch (e) {
    term?.writeln(`\r\nFailed to open the terminal: ${String(e)}`);
    return false;
  }
  return true;
}

async function ensureTerminal(): Promise<boolean> {
  if (terminalStarted) return true;
  if (terminalStartPromise) return terminalStartPromise;
  if (!term) createTerminal();
  terminalStartPromise = startTerminal().finally(() => {
    terminalStartPromise = null;
  });
  return terminalStartPromise;
}

async function restartTerminal() {
  terminalDead = false;
  terminalStarted = false;
  term?.clear();
  await ensureTerminal();
  term?.focus();
}

async function initTerminalEvents() {
  await listen<string>("terminal-output", (e) => {
    term?.write(e.payload);
  });
  await listen("terminal-exited", () => {
    terminalStarted = false;
    terminalDead = true;
    term?.writeln("\r\n[Process exited. Press any key to restart.]");
  });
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
    problemsEl.textContent = "No problems.";
    return;
  }
  for (const d of diagnostics) {
    const row = document.createElement("div");
    row.className = `problem ${d.severity.toLowerCase()}`;
    const where =
      d.file_name && currentPath && d.file_name !== currentPath
        ? `${d.file_name.split(/[\\/]/).pop()} `
        : "";
    row.textContent = `${d.severity === "Error" ? "Error" : "Warning"} ${where}${d.line}:${d.col} — ${d.message}${d.hint ? ` (Hint: ${d.hint})` : ""}`;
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
    showOutput("The code is empty.");
    return;
  }
  setStatus("Compiling…");
  showOutput("Running…");
  try {
    const result = await invoke<RunResult>("run_nexa", {
      fileName: fileName(),
      source: code,
      filePath: currentPath,
      projectDir: currentFolder,
    });
    if (!result.compiled) {
      showProblems(result.diagnostics);
      setStatus("Compile error");
      return;
    }
    showProblems([]);
    showOutput(result.output || "(no output)");
    if (result.launched_ui) {
      setStatus("Launched the UI app");
    } else if (result.timed_out) {
      setStatus("Timed out (10 seconds)");
    } else {
      setStatus(`Exit code ${result.exit_code ?? "?"}`);
    }
  } catch (e) {
    showOutput(`Error: ${String(e)}`);
    setStatus("Error");
  }
}

async function checkCode() {
  const code = editorCode();
  setStatus("Checking…");
  try {
    const result = await invoke<CheckResult>("check_nexa", {
      fileName: fileName(),
      source: code,
      filePath: currentPath,
      projectDir: currentFolder,
    });
    showProblems(result.diagnostics);
    setStatus(result.ok ? "No problems" : result.diagnostics.length === 1 ? "1 problem" : `${result.diagnostics.length} problems`);
  } catch (e) {
    showOutput(`Error: ${String(e)}`);
    setStatus("Error");
  }
}

async function newFile() {
  if (dirty && !confirm("You have unsaved changes. Discard them?")) return;
  currentPath = null;
  setEditorCode("");
  setStatus("New file");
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
    showOutput(`Error: ${String(e)}`);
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
    setStatus(`Saved: ${currentPath}`);
  } catch (e) {
    showOutput(`Error: ${String(e)}`);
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
// File tree (recursive, expand/collapse, .nexa files and ilico.toml)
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
    const title = document.createElement("div");
    title.className = "empty-title";
    title.textContent = "No Recent Projects";
    const sub = document.createElement("div");
    sub.className = "empty-sub";
    sub.textContent = "Projects you open will show up here.";
    empty.appendChild(title);
    empty.appendChild(sub);
    listEl.appendChild(empty);
    return;
  }
  for (const path of recents) {
    const row = document.createElement("div");
    row.className = "start-row";
    const icon = document.createElement("span");
    icon.className = "row-icon";
    icon.innerHTML = ICON_FOLDER;
    const text = document.createElement("div");
    text.className = "row-text";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = projectDisplayName(path);
    const sub = document.createElement("span");
    sub.className = "sub";
    sub.textContent = path;
    text.appendChild(name);
    text.appendChild(sub);
    row.appendChild(icon);
    row.appendChild(text);
    row.addEventListener("click", () => openFolderPath(path));
    listEl.appendChild(row);
  }
}

function renderStartSamples() {
  const listEl = $("start-samples");
  listEl.innerHTML = "";
  for (const sample of SAMPLES) {
    const row = document.createElement("div");
    row.className = "start-row";
    const icon = document.createElement("span");
    icon.className = "row-icon";
    icon.innerHTML = ICON_FILE;
    const text = document.createElement("div");
    text.className = "row-text";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = sample.name;
    const sub = document.createElement("span");
    sub.className = "sub";
    sub.textContent = sample.file;
    text.appendChild(name);
    text.appendChild(sub);
    row.appendChild(icon);
    row.appendChild(text);
    row.addEventListener("click", () => openSample(sample));
    listEl.appendChild(row);
  }
}

// The welcome window shows the start screen; the editor window shows the
// workspace. Both are already enforced by CSS (window-welcome / window-main
// classes), so this only refreshes the lists.
function showStartScreen() {
  renderRecentList();
  renderStartSamples();
}

async function goHome() {
  // Back to the welcome window (Xcode-style: the project window closes back
  // to the welcome window).
  await switchToWelcome();
}

// Open a folder from the welcome window: hand it to the editor window.
async function openFolderPath(path: string) {
  if (IS_WELCOME) {
    recordRecentProject(path);
    await switchToEditor();
    sendToEditor({ kind: "folder", path });
  } else {
    await openProjectFolder(path);
  }
}

async function openProjectFolder(path: string) {
  currentFolder = path;
  await refreshFileList();
  recordRecentProject(path);
  setStatus(path);
}

async function openFolder() {
  const selected = await openDialog({ directory: true });
  if (typeof selected !== "string") return;
  await openFolderPath(selected);
}

// ---------------------------------------------------------------------------
// New project (CLI `ilico new`, with a local fallback when the CLI is missing)
// ---------------------------------------------------------------------------

async function createNewProject() {
  const name = window.prompt("Enter a project name", "my-nexa-app");
  if (!name || !name.trim()) return;
  const parent = await openDialog({
    directory: true,
    title: "Choose where to create the project",
  });
  if (typeof parent !== "string") return;
  setStatus("Creating project…");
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
        setStatus(`CLI creation failed, so the project was created locally: ${String(cliErr)}`);
      }
    } else {
      project = await invoke<string>("create_nexa_project_fallback", {
        name: trimmed,
        parent,
      });
    }
    const mainFile = `${project.replace(/[/\\]$/, "")}/src/main.nexa`;
    if (IS_WELCOME) {
      recordRecentProject(project);
      await switchToEditor();
      sendToEditor({ kind: "project", folder: project, file: mainFile });
    } else {
      await openProjectFolder(project);
      await loadFile(mainFile);
    }
    setStatus(`Created project: ${project}`);
  } catch (e) {
    showOutput(`Could not create the project: ${String(e)}`);
    setStatus("Failed to create the project");
  }
}

// ---------------------------------------------------------------------------
// ilico CLI status (status bar, click to install when missing)
// ---------------------------------------------------------------------------

let cliInstalled = false;

async function checkCli() {
  const el = $("cli-status");
  const startEl = $("start-cli");
  el.textContent = "Checking CLI…";
  if (startEl) startEl.textContent = "CLI: Checking…";
  try {
    const st = await invoke<CliStatus>("check_nexa_cli", {});
    cliInstalled = st.installed;
    if (st.installed) {
      el.textContent = `CLI v${st.version ?? "?"}`;
      el.title = `ilico CLI ${st.version ?? ""} (${st.path ?? ""})`;
      if (startEl) startEl.textContent = `ilico CLI v${st.version ?? "?"} is installed`;
    } else {
      el.textContent = "CLI not installed";
      el.title = "ilico CLI not found. Click to install.";
      if (startEl) startEl.textContent = "ilico CLI is not installed (click to install)";
    }
  } catch {
    el.textContent = "CLI unknown";
    if (startEl) startEl.textContent = "CLI: unknown";
  }
}

async function installCli() {
  if (cliInstalled) return;
  if (
    !confirm(
      "Download ilico CLI (v2.0.0) and install it to ~/.local/bin?\n(It uses the GitHub release asset and verifies its SHA-256.)",
    )
  ) {
    return;
  }
  setStatus("Installing CLI…");
  try {
    const st = await invoke<CliStatus>("install_nexa_cli", {});
    cliInstalled = st.installed;
    await checkCli();
    setStatus(
      st.installed
        ? `Installed the CLI (v${st.version ?? "?"})`
        : "Failed to install the CLI",
    );
  } catch (e) {
    setStatus("Failed to install the CLI");
    showOutput(`Failed to install the CLI: ${String(e)}`);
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
      const folderIcon = document.createElement("span");
      folderIcon.className = "tree-icon folder";
      folderIcon.innerHTML = ICON_FOLDER;
      row.appendChild(folderIcon);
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
      icon.className = "tree-icon file";
      icon.innerHTML = ICON_FILE;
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
    fileTreeEl.textContent = "Open a folder to see its files.";
    return;
  }
  try {
    const tree = await invoke<TreeNode[]>("list_nexa_tree", { folder: currentFolder });
    if (tree.length === 0) {
      fileTreeEl.textContent = "No .nexa files or ilico.toml in this folder.";
      return;
    }
    // Top-level folders start expanded (VS Code-style): the project
    // layout is visible without a first click.
    for (const node of tree) {
      if (node.is_dir) expandedDirs.add(node.path);
    }
    renderTree(tree, fileTreeEl, 0);
  } catch (e) {
    fileTreeEl.textContent = `Error: ${String(e)}`;
  }
}

function openSample(s: (typeof SAMPLES)[number]) {
  if (IS_WELCOME) {
    // Hand the sample to the editor window (switch first so the window is
    // visible before any confirm dialog can appear).
    const index = SAMPLES.indexOf(s);
    void switchToEditor().then(() => sendToEditor({ kind: "sample", index }));
    return;
  }
  if (dirty && !confirm("You have unsaved changes. Discard them?")) return;
  currentPath = null;
  setEditorCode(s.code);
  setStatus(`Sample: ${s.name}`);
  if (currentFolder) refreshFileList();
}

function buildSamples() {
  for (const s of SAMPLES) {
    const row = document.createElement("div");
    row.className = "file-row";
    const icon = document.createElement("span");
    icon.className = "tree-icon file";
    icon.innerHTML = ICON_FILE;
    row.appendChild(icon);
    const label = document.createElement("span");
    label.className = "tree-label";
    label.textContent = s.name;
    row.appendChild(label);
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
  setCopilotStatus("Checking…", "");
  try {
    const models = await invoke<string[]>("check_ollama", { ollamaUrl: ollamaUrl() });
    setCopilotStatus(`Connected (${models.length} ${models.length === 1 ? "model" : "models"})`, "ok");
    setStatus(`Connected to Ollama: ${models.join(", ") || "no models"}`);
  } catch (e) {
    setCopilotStatus("Not connected", "bad");
    answerEl.textContent = `${String(e)}\n\nStart Ollama and pull the model:\nollama pull ${ollamaModel()}`;
    setStatus("Could not connect to Ollama");
  }
}

function toolSummary(call: ToolCall): string {
  const a = call.args as Record<string, unknown>;
  const pick = (k: string) => (typeof a[k] === "string" ? (a[k] as string) : "");
  switch (call.tool) {
    case "read_file":
      return `Read: ${pick("path")}`;
    case "write_file":
      return `Write: ${pick("path")}`;
    case "list_files":
      return `List: ${pick("folder") || "project"}`;
    case "ilico_check":
      return `Check: ${pick("file_name") || "code"}`;
    case "ilico_run":
      return `Run: ${pick("file_name") || "code"}`;
    case "shell":
      return `Shell: ${pick("command")}`;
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
    const label = e.approved ? "Ran" : "Declined";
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
    setStatus("Copilot answered");
  } else {
    answerEl.textContent = "The copilot is asking for permission to run operations.";
    showApproval(reply.pending);
    setStatus("Review the copilot's requested operations");
  }
}

function copilotError(e: unknown) {
  copilotAnswer = "";
  answerEl.textContent = `${String(e)}\n\nIf the model is missing, pull it:\nollama pull ${ollamaModel()}`;
  copyBtn.disabled = true;
  insertBtn.disabled = true;
  setCopilotStatus("Not connected", "bad");
  setStatus("Copilot failed to answer");
}

async function askCopilot(question: string) {
  const q = question.trim();
  if (!q || copilotBusy) return;
  copilotBusy = true;
  askBtn.disabled = true;
  hideApproval();
  answerEl.textContent = "Thinking…";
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
  answerEl.textContent = "Running…";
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
    setStatus("Copied the answer");
  } catch {
    setStatus("Failed to copy");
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
  setStatus("Inserted into the editor");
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
    askCopilot("Explain this NEXA program in English. What does it do? Describe the flow briefly."),
  );
  ($("btn-fix") as HTMLButtonElement).addEventListener("click", () =>
    askCopilot(
      "Find the bugs in this NEXA program.If there are any, show the full corrected code in a single fenced code block and explain the changes in English. If there are none, answer 'No bugs found.'.",
    ),
  );
  copyBtn.addEventListener("click", copyAnswer);
  insertBtn.addEventListener("click", insertAnswer);
  const autoApproveEl = $("copilot-auto-approve") as HTMLInputElement;
  autoApproveEl.checked = autoApprove;
  autoApproveEl.addEventListener("change", () => {
    autoApprove = autoApproveEl.checked;
    localStorage.setItem(AUTO_APPROVE_KEY, autoApprove ? "1" : "0");
    setStatus(autoApprove ? "Copilot auto-approve turned on" : "Copilot auto-approve turned off");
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
// Cross-window messages + screenshot hook (editor window only)
// ---------------------------------------------------------------------------

function initCrossWindow() {
  if (IS_WELCOME) return;
  window.addEventListener("storage", (e) => {
    if (e.key !== OPEN_MSG_KEY || !e.newValue) return;
    let msg: OpenMessage;
    try {
      msg = JSON.parse(e.newValue) as OpenMessage;
    } catch {
      return;
    }
    if (msg.kind === "folder" && msg.path) {
      void openProjectFolder(msg.path);
    } else if (msg.kind === "sample" && typeof msg.index === "number") {
      const sample = SAMPLES[msg.index];
      if (sample) openSample(sample);
    } else if (msg.kind === "project" && msg.folder && msg.file) {
      const file = msg.file;
      void openProjectFolder(msg.folder).then(() => loadFile(file));
    }
  });
}

// Dev-only screenshot hook: launching with NEXA_STUDIO_SCREENSHOT=editor
// opens the editor window (skipping welcome) with the Enum & Match
// sample run, so the CI workflow can capture both screens
// deterministically. NEXA_STUDIO_SCREENSHOT_FOLDER opens a real project
// instead (file tree + run output).
async function initScreenshotHook() {
  let mode = "welcome";
  try {
    mode = await invoke<string>("get_launch_mode");
  } catch {
    mode = "welcome";
  }
  if (mode !== "editor") return;
  await switchToEditor();
  if (IS_WELCOME) return;
  // With NEXA_STUDIO_SCREENSHOT_FOLDER set, open that project (file tree
  // visible), load src/main.nexa, and run it so the Output pane shows a
  // real result. Without it, show the Enum & Match sample.
  let folder: string | null = null;
  try {
    folder = await invoke<string | null>("get_screenshot_folder");
  } catch {
    folder = null;
  }
  if (folder) {
    await openProjectFolder(folder);
    await loadFile(`${folder.replace(/[/\\]$/, "")}/src/main.nexa`);
    await runCode();
  } else {
    const sample = SAMPLES.find((s) => s.file === "enum.nexa") ?? SAMPLES[1];
    openSample(sample);
    await runCode();
  }
}

// ---------------------------------------------------------------------------
// Editor init
// ---------------------------------------------------------------------------

function updateCursor() {
  const pos = view.state.selection.main.head;
  const line = view.state.doc.lineAt(pos);
  cursorPosEl.textContent = `Ln ${line.number}, Col ${pos - line.from + 1}${dirty ? " ●" : ""}`;
}

function initEditor() {
  // Start empty: nothing is open yet. Samples are opened explicitly from
  // the welcome screen or the sidebar, never pre-filled.
  const startState = EditorState.create({
    doc: "",
    extensions: [
      lineNumbers(),
      placeholder("Open a project, pick a sample, or start writing NEXA code…"),
      history(),
      keymap.of([...defaultKeymap, ...historyKeymap, indentWithTab]),
      indentUnit.of("    "),
      themeCompartment.of(currentTheme === "dark" ? oneDark : lightEditorTheme),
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
  checkCli();

  if (IS_WELCOME) {
    // Welcome window: start screen only (no toolbar, no editor, no panels).
    showStartScreen();
    ($("btn-start-new") as HTMLButtonElement).addEventListener("click", createNewProject);
    ($("btn-start-open") as HTMLButtonElement).addEventListener("click", openFolder);
    ($("start-cli") as HTMLElement).addEventListener("click", installCli);
    // Re-render when the window is shown again (e.g. after going Home from
    // the editor): recent projects may have changed since launch.
    window.addEventListener("focus", () => showStartScreen());
    void initScreenshotHook();
    return;
  }

  // Editor window: toolbar, folder tree, editor, panels, copilot.
  restoreSizes();
  initEditor();
  buildSamples();
  setFileName();
  initSplitters();
  initCopilot();
  initCrossWindow();

  ($("btn-new") as HTMLButtonElement).addEventListener("click", newFile);
  ($("btn-open") as HTMLButtonElement).addEventListener("click", openFile);
  ($("btn-save") as HTMLButtonElement).addEventListener("click", saveFile);
  ($("btn-run") as HTMLButtonElement).addEventListener("click", runCode);
  ($("btn-check") as HTMLButtonElement).addEventListener("click", checkCode);
  ($("btn-folder") as HTMLButtonElement).addEventListener("click", openFolder);
  ($("btn-theme") as HTMLButtonElement).addEventListener("click", toggleTheme);
  ($("btn-home") as HTMLButtonElement).addEventListener("click", goHome);
  ($("btn-new-project") as HTMLButtonElement).addEventListener("click", createNewProject);
  ($("cli-status") as HTMLElement).addEventListener("click", installCli);
  ($("tab-output") as HTMLElement).addEventListener("click", () => showTab("output"));
  ($("tab-problems") as HTMLElement).addEventListener("click", () => showTab("problems"));
  ($("tab-terminal") as HTMLElement).addEventListener("click", () => showTab("terminal"));
  void initTerminalEvents();

  // Ctrl/Cmd+S saves, Ctrl/Cmd+Enter runs, Ctrl/Cmd+` toggles the terminal.
  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "s") {
      e.preventDefault();
      saveFile();
    } else if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
      e.preventDefault();
      runCode();
    } else if ((e.ctrlKey || e.metaKey) && e.key === "`") {
      e.preventDefault();
      toggleTerminalTab();
    }
  });

  void initScreenshotHook();
});
