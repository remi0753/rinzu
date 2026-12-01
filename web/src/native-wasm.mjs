export function setupNativeWasmFiles(initialFiles) {
  const upload = document.querySelector("#upload-wasm");
  const input = document.querySelector("#wasm-input");
  const list = document.querySelector("#wasm-files");
  const error = document.querySelector("#wasm-error");
  const help = document.querySelector("#show-wasm-help");
  const helpDialog = document.querySelector("#wasm-help");
  const files = new Map();

  function addFile(file) {
    const { name } = file;
    const replacing = files.has(name);
    files.set(name, file);
    if (replacing) return;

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

  for (const file of initialFiles) addFile(file);

  help.addEventListener("click", () => helpDialog.showModal());
  help.disabled = false;
  upload.addEventListener("click", () => input.click());
  input.addEventListener("change", () => {
    let invalid = false;
    for (const file of input.files) {
      if (/\.wasm$/i.test(file.name)) addFile(file);
      else invalid = true;
    }
    input.value = "";
    error.textContent = invalid ? "Choose files ending in .wasm." : "";
    error.hidden = !invalid;
  });
  upload.disabled = false;

  return () => [...files.values()];
}
