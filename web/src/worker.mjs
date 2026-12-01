import { loadCompiler } from "./compiler.mjs";
import { runProgram } from "./runtime.mjs";

// Keep this upload limit in sync with the compiler's Core Wasm validation.
const maxNativeWasmBytes = 4 * 1024 * 1024;

try {
  const compile = await loadCompiler();
  addEventListener("message", async ({ data: project }) => {
    try {
      const nativeWasm = await Promise.all(
        (project.nativeWasm ?? []).map(async (file) => {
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
