export function setupNativeWasmFiles(initialExample) {
  const upload = document.querySelector("#upload-wasm");
  const input = document.querySelector("#wasm-input");
  const list = document.querySelector("#wasm-files");
  const error = document.querySelector("#wasm-error");
  const help = document.querySelector("#show-wasm-help");
  const helpDialog = document.querySelector("#wasm-help");
  const drafts = new Map();
  let files;

  function addRow(name) {
    const row = document.createElement("li");
    const icon = document.createElement("span");
    icon.className = "codicon codicon-file-binary";
    icon.setAttribute("aria-hidden", "true");
    const label = document.createElement("span");
    label.className = "file-label";
    label.textContent = name;
    label.title = name;

    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "icon-button";
    remove.title = `Remove ${name}`;
    remove.setAttribute("aria-label", remove.title);
    const removeIcon = document.createElement("span");
    removeIcon.className = "codicon codicon-close";
    removeIcon.setAttribute("aria-hidden", "true");
    remove.append(removeIcon);
    remove.addEventListener("click", () => {
      const neighbor = row.nextElementSibling ?? row.previousElementSibling;
      files.delete(name);
      row.remove();
      (neighbor?.querySelector("button") ?? upload).focus();
    });

    row.append(icon, label, remove);
    list.append(row);
  }

  function showExample({ id, nativeWasm = [] }) {
    let draft = drafts.get(id);
    if (!draft) {
      draft = new Map(
        nativeWasm.map(({ name, bytes }) => [
          name,
          new File([bytes], name, { type: "application/wasm" }),
        ]),
      );
      drafts.set(id, draft);
    }
    files = draft;
    list.replaceChildren();
    for (const name of files.keys()) addRow(name);
    input.value = "";
    error.textContent = "";
    error.hidden = true;
  }

  showExample(initialExample);

  help.addEventListener("click", () => helpDialog.showModal());
  help.disabled = false;
  upload.addEventListener("click", () => input.click());
  input.addEventListener("change", () => {
    let invalid = false;
    for (const file of input.files) {
      if (!/\.wasm$/i.test(file.name)) {
        invalid = true;
        continue;
      }
      if (!files.has(file.name)) addRow(file.name);
      files.set(file.name, file);
    }
    input.value = "";
    error.textContent = invalid ? "Choose files ending in .wasm." : "";
    error.hidden = !invalid;
  });
  upload.disabled = false;

  return { showExample, snapshot: () => [...files.values()] };
}
