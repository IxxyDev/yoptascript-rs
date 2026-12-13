import init, {
  run_playground, check_yopta, format_yopta, transpile_yopta, ast_yopta, bytecode_yopta,
} from "./pkg/yps_wasm.js";

const tools = {
  check: check_yopta, format: format_yopta,
  js: transpile_yopta, ast: ast_yopta, bytecode: bytecode_yopta,
};

function preview(text) {
  const limit = 256 * 1024;
  return text.length > limit ? text.slice(0, limit) + "\n…" : text;
}

self.onmessage = async ({ data: { action, code } }) => {
  try {
    await init();
    const start = performance.now();
    const [text, error] = action === "interpreter" || action === "vm"
      ? run_playground(code, action === "vm") : [tools[action](code)];
    if (error) {
      self.postMessage({ ok: false, text: text + preview(error), diagnostic: preview(error) });
    } else {
      self.postMessage({ ok: true, text: action === "format" ? text : preview(text), ms: performance.now() - start });
    }
  } catch (error) {
    self.postMessage({ ok: false, text: preview(String(error?.message ?? error)) });
  }
};
