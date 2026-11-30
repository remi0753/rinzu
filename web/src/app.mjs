const source = document.querySelector("#source");
const run = document.querySelector("#run");
const stop = document.querySelector("#stop");
const status = document.querySelector("#status");
const output = document.querySelector("#output");
const picker = document.querySelector("#files");
const remove = document.querySelector("#remove-file");
const add = document.querySelector("#add-file");
const filePath = document.querySelector("#file-path");

const entry = "main.rinzu";
const files = new Map([[entry, source.value]]);
let currentFile = entry;

let worker;
let consoleText = "";

function selectFile(path) {
  currentFile = path;
  picker.value = path;
  source.value = files.get(path);
  remove.disabled = path === entry;
}

picker.addEventListener("change", () => {
  files.set(currentFile, source.value);
  selectFile(picker.value);
});

add.addEventListener("submit", (event) => {
  event.preventDefault();
  const path = filePath.value.trim();
  if (
    !path.endsWith(".rinzu") ||
    path.split("/").some((part) => ["", ".", "..", ".rinzu"].includes(part)) ||
    /[\\\p{Cc}]/u.test(path) ||
    files.has(path)
  ) {
    filePath.setCustomValidity("Enter a unique relative .rinzu path.");
    filePath.reportValidity();
    return;
  }
  files.set(currentFile, source.value);
  files.set(path, "");
  picker.add(new Option(path));
  selectFile(path);
  filePath.value = "";
  source.focus();
});
filePath.addEventListener("input", () => filePath.setCustomValidity(""));

remove.addEventListener("click", () => {
  files.delete(currentFile);
  picker.remove(picker.selectedIndex);
  selectFile(entry);
});

function finish() {
  if (consoleText) console.log(consoleText);
  consoleText = "";
  run.disabled = false;
  stop.disabled = true;
  status.textContent = "";
}

function unavailable(message) {
  worker.terminate();
  run.disabled = true;
  stop.disabled = true;
  status.textContent = message;
}

function startWorker() {
  run.disabled = true;
  stop.disabled = true;
  const current = new Worker(new URL("./worker.mjs", import.meta.url), {
    type: "module",
  });
  worker = current;
  current.addEventListener("message", ({ data }) => {
    if (worker !== current) return;
    switch (data.type) {
      case "ready":
        run.disabled = false;
        status.textContent = "";
        break;
      case "stdout":
        output.append(data.text + (data.newline ? "\n" : ""));
        consoleText += data.text;
        if (data.newline) {
          console.log(consoleText);
          consoleText = "";
        }
        break;
      case "diagnostics":
        for (const error of data.diagnostics) {
          const location = error.file + ":" + error.line + ":" + error.column;
          output.append(
            location + " " + error.code + " " + error.message + "\n",
          );
        }
        finish();
        break;
      case "done":
        finish();
        if (data.exitStatus)
          output.append("Exit status " + data.exitStatus + "\n");
        break;
      case "failure":
        finish();
        output.append(data.message + "\n");
        break;
      case "unavailable":
        unavailable(data.message);
        break;
    }
  });
  current.addEventListener("error", (error) => {
    if (worker !== current) return;
    unavailable(error.message || "Could not start the Rinzu compiler");
  });
}

run.addEventListener("click", () => {
  output.textContent = "";
  run.disabled = true;
  stop.disabled = false;
  status.textContent = "Running…";
  files.set(currentFile, source.value);
  worker.postMessage({ entry, files: Object.fromEntries(files) });
});

stop.addEventListener("click", () => {
  worker.terminate();
  finish();
  output.append("Stopped.\n");
  status.textContent = "Loading compiler…";
  startWorker();
});

startWorker();
