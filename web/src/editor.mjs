import * as monaco from "monaco-editor/editor/editor.api";
import "monaco-editor/features/codicon/register";
import "monaco-editor/editor/browser/coreCommands";
import "monaco-editor/editor/contrib/bracketMatching/browser/bracketMatching";
import "monaco-editor/editor/contrib/comment/browser/comment";
import "monaco-editor/editor/contrib/contextmenu/browser/contextmenu";
import "monaco-editor/editor/contrib/find/browser/findController";
import "monaco-editor/editor/contrib/folding/browser/folding";
import "monaco-editor/editor/contrib/hover/browser/hoverContribution";
import "monaco-editor/editor/contrib/linesOperations/browser/linesOperations";
import "monaco-editor/editor/contrib/toggleTabFocusMode/browser/toggleTabFocusMode";
import oniguruma from "vscode-oniguruma";
import textmate from "vscode-textmate";
import onigWasm from "vscode-oniguruma/release/onig.wasm";
import grammarSource from "../../tools/vscode-rinzu/syntaxes/rinzu.tmLanguage.json";
import languageConfiguration from "../../tools/vscode-rinzu/language-configuration.json";

const language = "rinzu";
const theme = "rinzu-playground";
const markerOwner = "rinzu-compiler";

async function registerRinzu() {
  const response = await fetch(new URL(onigWasm, import.meta.url));
  if (!response.ok)
    throw new Error("Could not load Rinzu syntax highlighting.");
  await oniguruma.loadWASM(await response.arrayBuffer());

  const registry = new textmate.Registry({
    onigLib: Promise.resolve({
      createOnigScanner: oniguruma.createOnigScanner,
      createOnigString: oniguruma.createOnigString,
    }),
  });
  const grammar = await registry.addGrammar(grammarSource);
  monaco.languages.register({ id: language, extensions: [".rinzu"] });
  monaco.languages.setLanguageConfiguration(language, languageConfiguration);
  monaco.languages.setTokensProvider(language, {
    getInitialState: () => textmate.INITIAL,
    tokenize(line, state) {
      const { tokens, ruleStack } = grammar.tokenizeLine(line, state);
      return {
        endState: ruleStack,
        tokens: tokens.map(({ startIndex, scopes }) => ({
          startIndex,
          scopes: scopes.at(-1),
        })),
      };
    },
  });

  monaco.editor.defineTheme(theme, {
    base: "vs-dark",
    inherit: true,
    rules: [
      { token: "comment", foreground: "8998AF", fontStyle: "italic" },
      { token: "keyword", foreground: "C9A9FA" },
      { token: "storage", foreground: "C9A9FA" },
      { token: "string", foreground: "F0CAA0" },
      { token: "punctuation.definition.string", foreground: "F0CAA0" },
      { token: "constant", foreground: "F5AA8F" },
      { token: "support", foreground: "80E4CF" },
      { token: "punctuation", foreground: "A1AEC2" },
      { token: "punctuation.section.interpolation", foreground: "C9A9FA" },
      { token: "invalid", foreground: "FFAAA9" },
    ],
    colors: {
      "editor.background": "#111620",
      "editor.foreground": "#E6EAF2",
      "editorCursor.foreground": "#80E4CF",
      "editorLineNumber.foreground": "#8491A7",
      "editorLineNumber.activeForeground": "#CFD8E6",
      "editor.lineHighlightBackground": "#1B2330",
      "editor.lineHighlightBorder": "#1B2330",
      "editor.selectionBackground": "#35515F",
      "editor.inactiveSelectionBackground": "#2D3B4C",
      "editorIndentGuide.background1": "#2A3443",
      "editorIndentGuide.activeBackground1": "#55677D",
      "editorWidget.background": "#191F2A",
      "editorWidget.border": "#354254",
    },
  });
}

export function highlightExample(code) {
  return monaco.editor.colorizeElement(code, { mimeType: language, theme });
}

function positionIn(model, { line, column }) {
  const lineNumber = Math.max(1, Math.min(line, model.getLineCount()));
  // The compiler counts Unicode scalars. Monaco positions count UTF-16 units.
  const prefix = Array.from(model.getLineContent(lineNumber))
    .slice(0, column - 1)
    .join("");
  return { lineNumber, column: prefix.length + 1 };
}

function fileButton(path, onSelect) {
  const button = document.createElement("button");
  button.type = "button";
  button.title = path;
  const icon = document.createElement("span");
  icon.className = "codicon codicon-file-code";
  icon.setAttribute("aria-hidden", "true");
  const label = document.createElement("span");
  label.className = "file-label";
  label.textContent = path;
  button.append(icon, label);
  button.addEventListener("click", () => onSelect(path));
  return button;
}

function showMarkers(file) {
  const { model, syntaxMarkers, runMarkers } = file;
  monaco.editor.setModelMarkers(
    model,
    markerOwner,
    syntaxMarkers.length ? syntaxMarkers : runMarkers,
  );
}

export async function createWorkspace(initialExample, onSourceChange) {
  globalThis.MonacoEnvironment = {
    getWorker: () =>
      new Worker(new URL("./monaco.worker.mjs", import.meta.url), {
        type: "module",
      }),
  };
  await registerRinzu();

  const host = document.querySelector("#editor");
  const editor = monaco.editor.create(host, {
    model: null,
    theme,
    automaticLayout: true,
    ariaLabel: "Rinzu source",
    fontFamily: '"SFMono-Regular", Consolas, "Liberation Mono", monospace',
    fontSize: 14,
    lineHeight: 24,
    lineNumbersMinChars: 3,
    minimap: { enabled: false },
    padding: { top: 14, bottom: 14 },
    renderLineHighlight: "all",
    scrollBeyondLastLine: false,
    wordWrap: "on",
  });
  document.querySelector("#editor-placeholder").remove();

  const filesPanel = document.querySelector("#files-panel");
  const toggleFiles = document.querySelector("#toggle-files");
  const fileList = document.querySelector("#files");
  const tabs = document.querySelector("#tabs");
  const remove = document.querySelector("#remove-file");
  const newFile = document.querySelector("#new-file");
  const form = document.querySelector("#add-file");
  const input = document.querySelector("#file-path");
  const fileError = document.querySelector("#file-error");
  const cursor = document.querySelector("#cursor-position");
  const drafts = new Map();
  let project;
  let active;

  function setFilesOpen(open) {
    filesPanel.toggleAttribute("data-open", open);
    toggleFiles.setAttribute("aria-expanded", String(open));
  }

  function showCursor() {
    const position = editor.getPosition();
    cursor.textContent = `Ln ${position.lineNumber}, Col ${position.column}`;
  }

  function selectFile(path, focus = true) {
    const file = project.files.get(path);
    if (active !== file) {
      if (active) {
        active.viewState = editor.saveViewState();
        active.row.removeAttribute("aria-current");
        active.tab.removeAttribute("aria-current");
      }
      active = file;
      project.activePath = path;
      editor.setModel(file.model);
      if (file.viewState) editor.restoreViewState(file.viewState);
      file.row.setAttribute("aria-current", "true");
      file.tab.setAttribute("aria-current", "true");
      remove.hidden = path === project.entry;
      showCursor();
    }
    if (focus) {
      setFilesOpen(false);
      file.tab.scrollIntoView({ block: "nearest", inline: "nearest" });
      editor.focus();
    }
  }

  function addFile(project, path, source = "") {
    const uri = monaco.Uri.from({
      scheme: "inmemory",
      authority: "rinzu",
      path: `/${project.id}/${path}`,
    });
    const model = monaco.editor.createModel(source, language, uri);
    model.updateOptions({ tabSize: 4, insertSpaces: true });

    const row = fileButton(path, selectFile);
    const item = document.createElement("li");
    item.append(row);
    const tab = fileButton(path, selectFile);
    const file = {
      path,
      model,
      row,
      item,
      tab,
      syntaxMarkers: [],
      runMarkers: [],
    };
    model.onDidChangeContent(() => {
      file.syntaxMarkers = [];
      file.runMarkers = [];
      showMarkers(file);
      onSourceChange();
    });
    project.files.set(path, file);
    return file;
  }

  function clearRunDiagnostics() {
    for (const file of project.files.values()) {
      if (!file.runMarkers.length) continue;
      file.runMarkers = [];
      showMarkers(file);
    }
  }

  function showExample({ id, entry, files: initialFiles }) {
    let draft = drafts.get(id);
    if (!draft) {
      draft = { id, entry, files: new Map(), activePath: entry };
      for (const [path, source] of Object.entries(initialFiles))
        addFile(draft, path, source);
      drafts.set(id, draft);
    }
    project = draft;
    clearRunDiagnostics();
    const files = [...project.files.values()];
    fileList.replaceChildren(...files.map(({ item }) => item));
    tabs.replaceChildren(...files.map(({ tab }) => tab));
    setFormOpen(false);
    selectFile(project.activePath, false);
  }

  function setFileError(message) {
    fileError.textContent = message;
    fileError.hidden = message === "";
    input.setAttribute("aria-invalid", String(message !== ""));
  }

  function setFormOpen(open) {
    form.hidden = !open;
    newFile.setAttribute("aria-expanded", String(open));
    setFileError("");
    if (open) input.focus();
    else form.reset();
  }

  function cancelNewFile() {
    setFormOpen(false);
    newFile.focus();
  }

  showExample(initialExample);
  cursor.hidden = false;
  editor.onDidChangeCursorPosition(showCursor);
  newFile.disabled = false;
  toggleFiles.disabled = false;

  toggleFiles.addEventListener("click", () =>
    setFilesOpen(!filesPanel.hasAttribute("data-open")),
  );
  newFile.addEventListener("click", () => setFormOpen(form.hidden));
  document
    .querySelector("#cancel-file")
    .addEventListener("click", cancelNewFile);
  form.addEventListener("keydown", (event) => {
    if (event.key === "Escape") cancelNewFile();
  });
  input.addEventListener("input", () => setFileError(""));
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const path = input.value.trim();
    if (
      !path.endsWith(".rinzu") ||
      path
        .split("/")
        .some((part) => ["", ".", "..", ".rinzu"].includes(part)) ||
      /[\\\p{Cc}]/u.test(path)
    ) {
      setFileError("Enter a relative .rinzu path.");
      input.focus();
      return;
    }
    if (project.files.has(path)) {
      setFileError("That file already exists.");
      input.focus();
      return;
    }
    const file = addFile(project, path);
    fileList.append(file.item);
    tabs.append(file.tab);
    setFormOpen(false);
    selectFile(path);
    onSourceChange();
  });
  remove.addEventListener("click", () => {
    if (active.path === project.entry) return;
    const file = active;
    selectFile(project.entry);
    project.files.delete(file.path);
    file.item.remove();
    file.tab.remove();
    file.model.dispose();
    onSourceChange();
  });

  return {
    showExample,
    clearRunDiagnostics,
    snapshot() {
      const sources = [];
      const versions = new Map();
      for (const [path, { model }] of project.files) {
        versions.set(path, { model, version: model.getVersionId() });
        sources.push([
          path,
          model.getValue(monaco.editor.EndOfLinePreference.LF, true),
        ]);
      }
      return {
        project: { entry: project.entry, files: Object.fromEntries(sources) },
        versions,
      };
    },
    annotate(diagnostics, versions, kind) {
      const byFile = new Map();
      for (const diagnostic of diagnostics) {
        if (!diagnostic.range) continue;
        const { start, end } = diagnostic.range;
        const markers = byFile.get(diagnostic.file) ?? [];
        markers.push({
          code: diagnostic.code,
          message: diagnostic.message,
          severity: monaco.MarkerSeverity.Error,
          startLineNumber: start.line + 1,
          endLineNumber: end.line + 1,
          startColumn: start.character + 1,
          endColumn: end.character + 1,
        });
        byFile.set(diagnostic.file, markers);
      }
      for (const [path, { model, version }] of versions) {
        const file = project.files.get(path);
        if (file?.model !== model || model.getVersionId() !== version) continue;
        const markers = byFile.get(path) ?? [];
        if (kind === "syntax") file.syntaxMarkers = markers;
        else file.runMarkers = markers;
        showMarkers(file);
      }
    },
    hasFile: (path) => project.files.has(path),
    reveal(diagnostic) {
      const file = project.files.get(diagnostic.file);
      if (!file) return;
      selectFile(file.path);
      const position = positionIn(file.model, diagnostic);
      editor.setPosition(position);
      editor.revealPositionInCenterIfOutsideViewport(position);
    },
  };
}
