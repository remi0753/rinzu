import { loadCompiler } from "./compiler.mjs";
import { runProgram } from "./runtime.mjs";

try {
  const compile = await loadCompiler();
  addEventListener("message", async ({ data: project }) => {
    try {
      const { diagnostics, program } = compile(project);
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
