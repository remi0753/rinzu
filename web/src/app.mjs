import "@fontsource-variable/comfortaa";
import "@fontsource-variable/source-sans-3";
import { setupDocumentation } from "./docs.mjs";
import { createWorkspace } from "./editor.mjs";
import { examples } from "./examples.mjs";
import { setupNativeWasmFiles } from "./native-wasm.mjs";

const run = document.querySelector("#run");
const runLabel = document.querySelector("#run-label");
const runShortcut = document.querySelector("#run-shortcut");
const examplePicker = document.querySelector("#example");
const stop = document.querySelector("#stop");
const status = document.querySelector("#status");
const terminal = document.querySelector("#console");
const output = document.querySelector("#output");
const emptyOutput = document.querySelector("#empty-output");
const clear = document.querySelector("#clear-output");
for (const { id, title } of examples) examplePicker.add(new Option(title, id));
let activeExample = examples[0];
const workspace = await createWorkspace(activeExample, scheduleSyntax);
const nativeWasm = setupNativeWasmFiles(activeExample);
setupDocumentation();

let worker;
let runVersions;
let syntaxTimer;
let syntaxRequest;
let nextSyntaxId = 0;

function scheduleSyntax() {
  clearTimeout(syntaxTimer);
  syntaxRequest = undefined;
  if (!worker || run.disabled) return;
  syntaxTimer = setTimeout(() => {
    const { project, versions } = workspace.snapshot();
    const id = ++nextSyntaxId;
    syntaxRequest = { id, versions };
    worker.postMessage({ type: "checkSyntax", id, project });
  }, 180);
}

function setStatus(message, state) {
  status.textContent = message;
  status.dataset.state = state;
}

function resetOutput(message) {
  output.replaceChildren();
  emptyOutput.textContent = message;
  emptyOutput.hidden = false;
  clear.disabled = true;
}

function appendOutput(value) {
  const follow =
    terminal.scrollHeight - terminal.scrollTop - terminal.clientHeight < 8;
  emptyOutput.hidden = true;
  clear.disabled = false;
  output.append(value);
  if (follow) terminal.scrollTop = terminal.scrollHeight;
}

function appendMessage(message) {
  const last = output.lastChild?.textContent;
  appendOutput(`${last && !last.endsWith("\n") ? "\n" : ""}${message}\n`);
}

function showDiagnostics(diagnostics) {
  workspace.annotate(diagnostics, runVersions, "run");
  for (const diagnostic of diagnostics) {
    const sourceExists = workspace.hasFile(diagnostic.file);
    const row = document.createElement(sourceExists ? "button" : "span");
    row.className = "diagnostic";
    if (sourceExists) {
      row.type = "button";
      row.addEventListener("click", () => workspace.reveal(diagnostic));
    }
    const location = document.createElement("span");
    location.className = "diagnostic-location";
    location.textContent = `${diagnostic.file}:${diagnostic.line}:${diagnostic.column}`;
    row.append(location, ` ${diagnostic.code} ${diagnostic.message}`);
    appendOutput(row);
  }
}

function showRunControls(running) {
  examplePicker.disabled = running;
  const previous = running ? run : stop;
  const next = running ? stop : run;
  const transferFocus = document.activeElement === previous;
  previous.hidden = true;
  next.hidden = false;
  if (transferFocus) next.focus();
}

function finish(message, state) {
  runVersions = undefined;
  run.disabled = false;
  showRunControls(false);
  setStatus(message, state);
}

function unavailable(message) {
  clearTimeout(syntaxTimer);
  syntaxRequest = undefined;
  worker?.terminate();
  worker = undefined;
  finish("Compiler unavailable", "error");
  runLabel.textContent = "Retry";
  run.title = "Reload the compiler";
  appendMessage(message);
}

function startWorker(afterStop = false) {
  clearTimeout(syntaxTimer);
  syntaxRequest = undefined;
  runLabel.textContent = "Run";
  run.title = "Compile and run main.rinzu";
  run.disabled = true;
  examplePicker.disabled = true;
  setStatus(
    afterStop ? "Stopped · Reloading compiler…" : "Loading compiler…",
    "loading",
  );

  let current;
  try {
    current = new Worker(new URL("./worker.mjs", import.meta.url), {
      type: "module",
    });
  } catch (error) {
    unavailable(error.message);
    return;
  }
  worker = current;
  current.addEventListener("message", ({ data }) => {
    if (worker !== current) return;
    switch (data.type) {
      case "ready":
        run.disabled = false;
        examplePicker.disabled = false;
        setStatus(afterStop ? "Stopped" : "", afterStop ? "stopped" : "ready");
        scheduleSyntax();
        break;
      case "syntax":
        if (data.id !== syntaxRequest?.id) break;
        if (data.diagnostics)
          workspace.annotate(
            data.diagnostics,
            syntaxRequest.versions,
            "syntax",
          );
        else console.error("Rinzu syntax check failed", data.message);
        syntaxRequest = undefined;
        break;
      case "running":
        setStatus("Running…", "loading");
        break;
      case "stdout":
        if (data.text || data.newline)
          appendOutput(data.text + (data.newline ? "\n" : ""));
        break;
      case "diagnostics": {
        showDiagnostics(data.diagnostics);
        const count = data.diagnostics.length;
        finish(
          `${count} compiler ${count === 1 ? "error" : "errors"}`,
          "error",
        );
        break;
      }
      case "done":
        if (data.exitStatus) {
          appendMessage(`Exit status ${data.exitStatus}`);
          finish(`Exit status ${data.exitStatus}`, "error");
        } else {
          if (!emptyOutput.hidden)
            emptyOutput.textContent = "No output to display.";
          finish("Run complete", "ready");
          clear.disabled = false;
        }
        break;
      case "failure":
        appendMessage(data.message);
        finish("Run failed", "error");
        break;
      case "unavailable":
        unavailable(data.message);
        break;
    }
  });
  current.addEventListener("error", (error) => {
    if (worker === current)
      unavailable(error.message || "Could not start the Rinzu compiler.");
  });
}

function runProject() {
  if (run.disabled || run.hidden) return;
  if (!worker) {
    resetOutput("Run your code to see its output.");
    startWorker();
    return;
  }
  const snapshot = workspace.snapshot();
  runVersions = snapshot.versions;
  workspace.clearRunDiagnostics();
  resetOutput("Waiting for output…");
  showRunControls(true);
  setStatus("Compiling…", "loading");
  worker.postMessage({
    type: "run",
    project: snapshot.project,
    nativeWasm: nativeWasm.snapshot(),
  });
}

const appleKeys = /Mac|iPhone|iPad/.test(navigator.platform);
runShortcut.textContent = appleKeys ? "⌘ ↵" : "Ctrl ↵";
run.setAttribute(
  "aria-keyshortcuts",
  appleKeys ? "Meta+Enter" : "Control+Enter",
);
document.addEventListener(
  "keydown",
  (event) => {
    if (
      event.key !== "Enter" ||
      !(event.ctrlKey || event.metaKey) ||
      event.repeat ||
      event.isComposing
    )
      return;
    event.preventDefault();
    runProject();
  },
  true,
);
examplePicker.addEventListener("change", () => {
  const selected = examples.find(({ id }) => id === examplePicker.value);
  if (examplePicker.disabled || !selected || selected === activeExample) {
    examplePicker.value = activeExample.id;
    return;
  }
  activeExample = selected;
  workspace.showExample(selected);
  nativeWasm.showExample(selected);
  scheduleSyntax();
  if (worker) {
    resetOutput("Run your code to see its output.");
    setStatus("", "ready");
  }
});
run.addEventListener("click", runProject);
stop.addEventListener("click", () => {
  worker.terminate();
  worker = undefined;
  appendMessage("Stopped.");
  finish("Stopped", "stopped");
  startWorker(true);
});
clear.addEventListener("click", () => {
  resetOutput(run.hidden ? "Waiting for output…" : "Output cleared.");
  if (worker && !run.hidden && !run.disabled) setStatus("", "ready");
  terminal.focus();
});

startWorker();
