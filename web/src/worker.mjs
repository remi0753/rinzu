import { loadCompiler } from "./compiler.mjs";
import { runProgram } from "./runtime.mjs";

// Keep this upload limit in sync with the compiler's Core Wasm validation.
const maxNativeWasmBytes = 4 * 1024 * 1024;

try {
  const { compile, checkSyntax } = await loadCompiler();
  addEventListener("message", async ({ data }) => {
    const { type, id, project } = data;
    if (type === "checkSyntax") {
      try {
        postMessage({ type: "syntax", id, diagnostics: checkSyntax(project) });
      } catch (error) {
        postMessage({ type: "syntax", id, message: error.message });
      }
      return;
    }
    if (type !== "run") return;
    try {
      const nativeWasm = await Promise.all(
        data.nativeWasm.map(async (file) => {
          if (file.size > maxNativeWasmBytes)
            throw new Error(
              `Wasm ${file.name}: module exceeds ${maxNativeWasmBytes} bytes`,
            );
          return {
            name: file.name,
            bytes: new Uint8Array(await file.arrayBuffer()),
          };
        }),
      );
      const { diagnostics, program } = compile({ ...project, nativeWasm });
      if (diagnostics) {
        postMessage({ type: "diagnostics", diagnostics });
        return;
      }
      postMessage({ type: "running" });
      let exitStatus = 0;
      await runProgram(
        program,
        (text, newline) => {
          postMessage({ type: "stdout", text, newline });
        },
        (status) => {
          exitStatus = status;
        },
      );
      postMessage({ type: "done", exitStatus });
    } catch (error) {
      postMessage({ type: "failure", message: error.message });
    }
  });
  postMessage({ type: "ready" });
} catch (error) {
  postMessage({ type: "unavailable", message: error.message });
}
