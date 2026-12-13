import { createEditor } from "./editor.js";
import { EXAMPLES } from "./examples.js";

const labels = {
  dictionary: ["Словарь", "Dictionary"], examples: ["Примеры", "Examples"],
  engine: ["Движок", "Engine"], interpreter: ["Интерпретатор", "Interpreter"],
  run: ["Запустить", "Run"], stop: ["Стоп", "Stop"],
  clear: ["Очистить вывод", "Clear output"],
  output: ["Вывод", "Output"],
  ready: ["Готово к запуску", "Ready to run"], running: ["Выполнение…", "Running…"],
  stopped: ["Остановлено", "Stopped"], timeout: ["Превышено время (10 с)", "Timed out (10 s)"],
  error: ["Ошибка", "Error"], done: ["Выполнено", "Completed"], empty: ["Нет вывода", "No output"],
  loading: ["Загрузка…", "Loading…"], failed: ["Не удалось загрузить WASM", "Failed to load WASM"],
  draft: ["Черновик", "Draft"],
  replace: ["Заменить текущий код примером?", "Replace the current code with an example?"],
  local: ["Код выполняется в браузере без доступа к файлам и сети", "Code runs locally without file or network access"],
  line: ["Стр", "Ln"], column: ["Стлб", "Col"], ms: ["мс", "ms"],
};

const $ = id => document.getElementById(id);
const source = $("source");
const editor = createEditor($("editor"));
const examples = $("examples");
const output = $("output");
const run = $("run");
const diagnostic = $("diagnostic");

function read(key) {
  try { return localStorage.getItem("yps-" + key); } catch { return null; }
}

function save(key, value) {
  try {
    localStorage.setItem("yps-" + key, value);
    return true;
  } catch { return false; }
}

let lang = read("lang") || (navigator.language.startsWith("ru") ? "ru" : "en");
let engine = "interpreter";
let result = { status: "ready" };
let job;
let debounce;

function t(key) {
  return labels[key][lang === "ru" ? 0 : 1];
}

function position() {
  const before = source.value.slice(0, source.selectionStart).split("\n");
  $("position").textContent = t("line") + " " + before.length + ", " + t("column") + " " + ([...before.at(-1)].length + 1);
}

function render() {
  const { status, text, ms } = result;
  const running = result.status === "running";
  run.classList.toggle("running", running);
  run.querySelector("span").textContent = t(running ? "stop" : "run");
  for (const button of document.querySelectorAll("#engine button")) button.disabled = running;
  $("clear").disabled = running;
  const display = text || (status === "done" ? t("empty") : t(status));
  if (output.textContent !== display) output.textContent = display;
  output.className = text ? (status === "error" ? "error" : "console") : "empty";
  $("status").className = status;
  $("status").textContent = t(status);
  $("elapsed").textContent = ms == null ? "" : ms.toFixed(1) + " " + t("ms");
}

function language(code) {
  lang = code === "ru" ? "ru" : "en";
  document.documentElement.lang = lang;
  for (const el of document.querySelectorAll("[data-text]")) el.textContent = t(el.dataset.text);
  for (const el of document.querySelectorAll("[data-label]")) {
    el.title = t(el.dataset.label);
    el.setAttribute("aria-label", el.title);
  }
  for (const id of ["ru", "en"]) $("lang-" + id).setAttribute("aria-pressed", id === lang);
  examples.options[0].textContent = t("draft");
  EXAMPLES.forEach((item, i) => { examples.options[i + 1].textContent = item.title[lang]; });
  position();
  render();
}

function markError(text) {
  const match = text.match(/^песочница:(\d+):(\d+):.*/m);
  diagnostic.hidden = !text;
  diagnostic.textContent = diagnostic.title = (match?.[0] ?? text).slice(0, 512);
  if (match) editor.setError(+match[1], +match[2]);
  else editor.clearError();
  diagnostic.onclick = match ? () => editor.goTo(+match[1], +match[2]) : null;
}

// A fresh worker isolates each run, including WASM traps. Only the current job can update the UI.
function cancel() {
  clearTimeout(debounce);
  if (!job) return;
  clearTimeout(job.timer);
  job.worker.terminate();
  job = null;
}

function request(action, complete) {
  cancel();
  const code = source.value;
  let worker;
  try {
    worker = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
  } catch {
    complete({ ok: false, text: t("failed") }, code);
    return;
  }
  function finish(data) {
    if (job?.worker !== worker) return;
    cancel();
    complete(data, code);
  }
  const timer = setTimeout(() => finish({ ok: false, text: t("timeout") }), 10000);
  job = { worker, timer };
  worker.onmessage = event => finish(event.data);
  worker.onerror = () => finish({ ok: false, text: t("failed") });
  worker.postMessage({ action, code });
}

function inspect() {
  request("check", data => {
    markError(data.ok ? "" : data.text);
  });
}

function execute() {
  if (result.status === "running") {
    cancel();
    result = { status: "stopped" };
    render();
    inspect();
    return;
  }
  result = { status: "running" };
  render();
  markError("");
  request(engine, (data, code) => {
    result = { ...data, status: data.ok ? "done" : "error" };
    render();
    if (source.value === code) markError(data.ok ? "" : (data.diagnostic ?? data.text));
    else inspect();
  });
}

function changed() {
  examples.selectedIndex = 0;
  markError("");
  if (result.status !== "running") {
    cancel();
    debounce = setTimeout(inspect, 300);
  }
  render();
  position();
}

$("clear").onclick = () => {
  result = { status: "ready" };
  render();
};
for (const button of $("engine").children) {
  button.onclick = () => {
    engine = button.id;
    for (const item of $("engine").children) item.setAttribute("aria-pressed", item === button);
  };
}
for (const id of ["ru", "en"]) {
  $("lang-" + id).onclick = () => {
    language(id);
    save("lang", lang);
  };
}

examples.add(new Option("", ""));
examples.options[0].hidden = examples.options[0].disabled = true;
for (const item of EXAMPLES) examples.add(new Option("", item.name));
examples.onchange = () => {
  if (examples.selectedIndex === 0) return;
  if (!EXAMPLES.some(item => item.source === source.value) && !confirm(t("replace"))) {
    examples.selectedIndex = 0;
    return;
  }
  cancel();
  editor.setValue(EXAMPLES[examples.selectedIndex - 1].source);
  result = { status: "ready" };
  markError("");
  render();
  position();
};
source.oninput = changed;
document.addEventListener("selectionchange", position);
run.onclick = execute;
run.querySelector("kbd").textContent = /Mac/.test(navigator.platform) ? "⌘ ↵" : "Ctrl ↵";
document.addEventListener("keydown", event => {
  if ((event.ctrlKey || event.metaKey) && event.key === "Enter" && !event.isComposing) {
    event.preventDefault();
    if (!event.repeat) execute();
  }
});

editor.setValue(EXAMPLES[0].source);
examples.selectedIndex = 1;
language(lang);
execute();
