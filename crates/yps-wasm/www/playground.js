import { createEditor } from "./editor.js";
import { EXAMPLES } from "./examples.js";
import { LESSONS, gradeLesson } from "./lessons.js";

const labels = {
  dictionary: ["Словарь", "Dictionary"], examples: ["Примеры", "Examples"],
  lessons: ["Уроки", "Lessons"], exit: ["Выйти", "Exit tour"],
  check: ["Проверить", "Check"], correct: ["Верно!", "Correct!"],
  retry: ["Вывод не совпадает", "Output doesn't match"],
  passed: ["Пройдено:", "Completed:"], finished: ["Все уроки пройдены!", "All lessons complete!"],
  sessionOnly: ["Прогресс доступен только в этой вкладке", "Progress is only available in this tab"],
  expected: ["Ожидаемый вывод:", "Expected output:"], next: ["Далее →", "Next →"],
  reset: ["Сначала", "Reset"], restart: ["Вернуть исходный код урока?", "Restore the starter code?"],
  theme: ["Сменить тему", "Toggle theme"], share: ["Поделиться", "Share"],
  engine: ["Движок", "Engine"], interpreter: ["Интерпретатор", "Interpreter"],
  run: ["Запустить", "Run"], stop: ["Стоп", "Stop"], format: ["Форматировать", "Format"],
  copySource: ["Копировать код", "Copy code"], copyOutput: ["Копировать результат", "Copy result"],
  clear: ["Очистить вывод", "Clear output"], copied: ["Скопировано", "Copied"],
  link: ["Ссылка скопирована", "Link copied"], manual: ["Скопируйте текст", "Copy this text"],
  long: ["Код слишком длинный для ссылки", "Code too long to share via URL"],
  views: ["Результаты", "Results"], output: ["Вывод", "Output"], bytecode: ["Байткод", "Bytecode"],
  ready: ["Готово к запуску", "Ready to run"], running: ["Выполнение…", "Running…"],
  stopped: ["Остановлено", "Stopped"], timeout: ["Превышено время (10 с)", "Timed out (10 s)"],
  error: ["Ошибка", "Error"], done: ["Выполнено", "Completed"], empty: ["Нет вывода", "No output"],
  loading: ["Загрузка…", "Loading…"], failed: ["Не удалось загрузить WASM", "Failed to load WASM"],
  draft: ["Черновик", "Draft"], shared: ["Код по ссылке", "Shared code"],
  unsaved: ["Без автосохранения", "Autosave off"], saved: ["Черновик сохранён", "Draft saved"],
  replace: ["Заменить текущий код примером?", "Replace the current code with an example?"],
  local: ["Код выполняется в браузере без доступа к файлам и сети", "Code runs locally without file or network access"],
  line: ["Стр", "Ln"], column: ["Стлб", "Col"], ms: ["мс", "ms"],
};

const $ = id => document.getElementById(id);
const source = $("source");
const editor = createEditor($("editor"));
const examples = $("examples");
const lessons = $("lessons");
const unsavedLessons = new Map();
const completed = new Set();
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

const maxLinkLength = 16384;
const oversized = location.hash.length > maxLinkLength;
const shared = oversized ? "" : new URLSearchParams(location.hash.slice(1)).get("code");
const draft = read("draft");
let lang = read("lang") || (navigator.language.startsWith("ru") ? "ru" : "en");
let engine = "interpreter";
let view = "console";
let saveState = shared !== null ? "unsaved" : draft !== null ? "saved" : "";
let result = { status: "ready" };
let lesson;
let playground;
let inspection;
let job;
let debounce;
let noticeTimer;

function t(key) {
  return labels[key][lang === "ru" ? 0 : 1];
}

function notice(key) {
  $("notice").textContent = t(key);
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => $("notice").textContent = "", 2200);
}

function position() {
  const before = source.value.slice(0, source.selectionStart).split("\n");
  $("position").textContent = t("line") + " " + before.length + ", " + t("column") + " " + ([...before.at(-1)].length + 1);
}

function render() {
  const current = view === "console" ? result : inspection;
  const { status, text, ms } = current;
  const running = result.status === "running";
  run.classList.toggle("running", running);
  run.querySelector("span").textContent = t(running ? "stop" : lesson ? "check" : "run");
  $("feedback").textContent = result.verdict ? t(result.verdict) : "";
  $("feedback").className = result.verdict ?? "";
  $("format").disabled = running;
  for (const button of document.querySelectorAll("#engine button, #views button")) button.disabled = running;
  $("clear").hidden = view !== "console";
  $("clear").disabled = running;
  $("copy-output").disabled = !text;
  const display = text || (status === "done" ? t("empty") : t(status));
  if (output.textContent !== display) output.textContent = display;
  output.className = text ? (status === "error" ? "error" : view) : "empty";
  $("status").className = status;
  $("status").textContent = t(status);
  $("elapsed").textContent = ms == null ? "" : ms.toFixed(1) + " " + t("ms");
  $("save").textContent = saveState ? t(saveState) : "YoptaScript";
  $("save").className = saveState === "unsaved" ? "error" : "";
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
  examples.options[0].textContent = t(shared === null ? "draft" : "shared");
  EXAMPLES.forEach((item, i) => { examples.options[i + 1].textContent = item.title[lang]; });
  renderLesson();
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
  const checking = view === "console";
  request(checking ? "check" : view, data => {
    markError(data.ok ? "" : data.text);
    if (!checking) {
      inspection = { ...data, status: data.ok ? "done" : "error" };
      render();
    }
  });
}

function selectView(next) {
  view = next;
  for (const tab of $("views").children) tab.setAttribute("aria-pressed", tab.id === view);
  inspection = { status: "loading" };
  output.scrollTop = output.scrollLeft = 0;
  render();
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
  selectView("console");
  markError("");
  request(engine, (data, code) => {
    result = { ...data, status: data.ok ? "done" : "error" };
    if (source.value === code) {
      markError(data.ok ? "" : (data.diagnostic ?? data.text));
      if (lesson) checkExercise(data);
    } else inspect();
    render();
  });
}

function changed() {
  if (lesson) {
    result.verdict = null;
    saveLessonDraft(source.value);
  } else {
    examples.selectedIndex = 0;
    saveState = shared === null && save("draft", source.value) ? "saved" : "unsaved";
  }
  markError("");
  inspection = { status: "loading" };
  if (result.status !== "running") {
    cancel();
    debounce = setTimeout(inspect, 300);
  }
  render();
  position();
}

async function copy(text, message = "copied") {
  try {
    await navigator.clipboard.writeText(text);
    notice(message);
  } catch {
    window.prompt(t("manual"), text);
  }
}

$("share").onclick = () => {
  const url = new URL(location.pathname, location.origin);
  url.hash = new URLSearchParams({ code: source.value });
  if (url.href.length > maxLinkLength) return notice("long");
  copy(url.href, "link");
};
$("copy-source").onclick = () => copy(source.value);
$("copy-output").onclick = () => copy(output.textContent);
$("clear").onclick = () => {
  result = { status: "ready" };
  render();
};
$("format").onclick = () => {
  request("format", data => {
    if (!data.ok) {
      markError(data.text);
      if (view !== "console" && inspection.status === "loading") {
        inspection = { ...data, status: "error" };
        render();
      }
      return;
    }
    if (data.text !== source.value) editor.replaceValue(data.text);
    else inspect();
  });
};
for (const tab of $("views").children) {
  tab.onclick = () => {
    if (view === tab.id) return;
    selectView(tab.id);
    inspect();
  };
}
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
const root = document.documentElement;
if (read("theme") === "light") root.dataset.theme = "light";
$("theme").onclick = () => {
  root.dataset.theme = root.dataset.theme === "light" ? "dark" : "light";
  save("theme", root.dataset.theme);
};

examples.add(new Option("", ""));
examples.options[0].hidden = examples.options[0].disabled = true;
for (const item of EXAMPLES) examples.add(new Option("", item.name));
examples.onchange = () => {
  if (examples.selectedIndex === 0) return;
  if (!EXAMPLES.some(item => item.source === source.value) && !confirm(t("replace"))) {
    examples.selectedIndex = 0;
    return;
  }
  openSource(EXAMPLES[examples.selectedIndex - 1].source, shared === null ? "" : "unsaved");
};

function openSource(code, state) {
  cancel();
  editor.setValue(code);
  saveState = state;
  result = { status: "ready" };
  markError("");
  selectView("console");
  position();
  inspect();
}

function renderLesson() {
  $("tour").setAttribute("aria-expanded", !!lesson);
  $("tour").querySelector("span").textContent = t(lesson ? "exit" : "lessons");
  examples.hidden = !!lesson;
  lessons.hidden = $("lesson").hidden = !lesson;
  if (!lesson) return;
  LESSONS.forEach((item, i) => {
    const mark = completed.has(item.id) ? "✓ " : "";
    lessons.options[i].textContent = mark + (i + 1) + ". " + item.title[lang];
  });
  $("progress").textContent = completed.size === LESSONS.length
    ? t("finished") : t("passed") + " " + completed.size + "/" + LESSONS.length;
  $("explanation").textContent = lesson.explanation[lang];
  $("task").textContent = lesson.task[lang];
  $("expected").textContent = lesson.expected;
  $("next").hidden = lessons.selectedIndex === LESSONS.length - 1;
}

function checkExercise(data) {
  result.verdict = gradeLesson(lesson, data);
  if (result.verdict !== "correct") return;
  completed.add(lesson.id);
  if (!save("passed-" + lesson.id, "1")) notice("sessionOnly");
  renderLesson();
}

function saveLessonDraft(code) {
  if (save("lesson-" + lesson.id, code)) {
    unsavedLessons.delete(lesson.id);
    saveState = "saved";
  } else {
    unsavedLessons.set(lesson.id, code);
    saveState = "unsaved";
  }
}

function openLesson() {
  lesson = LESSONS[lessons.selectedIndex];
  const unsaved = unsavedLessons.get(lesson.id);
  const stored = read("lesson-" + lesson.id);
  let state = stored === null ? "" : "saved";
  if (!save("lesson", lesson.id) || unsaved !== undefined) state = "unsaved";
  renderLesson();
  openSource(unsaved ?? stored ?? lesson.source, state);
}

const lastLesson = read("lesson");
for (const item of LESSONS) {
  if (read("passed-" + item.id) === "1") completed.add(item.id);
  lessons.add(new Option("", item.id, false, item.id === lastLesson));
}
lessons.onchange = openLesson;
$("tour").onclick = () => {
  if (lesson) {
    lesson = null;
    renderLesson();
    openSource(playground.code, playground.saveState);
  } else {
    playground = { code: source.value, saveState };
    openLesson();
  }
};
$("next").onclick = () => {
  lessons.selectedIndex++;
  openLesson();
  if ($("next").hidden) lessons.focus();
};
$("reset").onclick = () => {
  if (source.value !== lesson.source && confirm(t("restart"))) {
    saveLessonDraft(lesson.source);
    openLesson();
  }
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

const fresh = shared === null && draft === null;
editor.setValue(shared ?? draft ?? EXAMPLES[0].source);
examples.selectedIndex = fresh ? 1 : 0;
language(lang);
if (oversized) markError(t("long"));
else if (fresh) execute();
else inspect();

// A fragment-only navigation does not normally reload the playground.
window.addEventListener("hashchange", () => location.reload());
