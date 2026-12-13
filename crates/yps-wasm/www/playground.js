import init, { run_yopta } from "./pkg/yps_wasm.js";
import { EXAMPLES } from "./examples.js";

const STRINGS = {
  ru: {
    docTitle: "Песочница YoptaScript",
    title: "Песочница YoptaScript",
    subtitle: "Код выполняется в браузере через WebAssembly. Файловая система, сеть и процесс недоступны.",
    examplesLabel: "Пример:",
    run: "Запустить",
    loading: "Загрузка модуля…",
    ready: "Модуль загружен",
    loadFailed: "Не удалось загрузить wasm-модуль",
    empty: "(пусто)",
    outputTitle: "Вывод",
  },
  en: {
    docTitle: "YoptaScript Playground",
    title: "YoptaScript Playground",
    subtitle: "Code runs in your browser via WebAssembly. File system, network and process are unavailable.",
    examplesLabel: "Example:",
    run: "Run",
    loading: "Loading module…",
    ready: "Module loaded",
    loadFailed: "Failed to load the wasm module",
    empty: "(empty)",
    outputTitle: "Output",
  },
};

const sourceEl = document.getElementById("source");
const outputEl = document.getElementById("output");
const runEl = document.getElementById("run");
const statusEl = document.getElementById("status");
const examplesEl = document.getElementById("examples");
const titleEl = document.getElementById("title");
const subtitleEl = document.getElementById("subtitle");
const examplesLabelEl = document.getElementById("examples-label");
const outputTitleEl = document.getElementById("output-title");
const langButtons = {
  ru: document.getElementById("lang-ru"),
  en: document.getElementById("lang-en"),
};

let lang = detectLang();
let statusKey = "loading";

function detectLang() {
  const saved = localStorage.getItem("yps-lang");
  if (saved === "ru" || saved === "en") {
    return saved;
  }
  return (navigator.language || "").toLowerCase().startsWith("ru") ? "ru" : "en";
}

function setStatus(key) {
  statusKey = key;
  statusEl.textContent = STRINGS[lang][key];
}

function applyLang(next) {
  lang = next;
  localStorage.setItem("yps-lang", lang);
  const t = STRINGS[lang];
  document.documentElement.lang = lang;
  document.title = t.docTitle;
  titleEl.textContent = t.title;
  subtitleEl.textContent = t.subtitle;
  examplesLabelEl.textContent = t.examplesLabel;
  runEl.textContent = t.run;
  outputTitleEl.textContent = t.outputTitle;
  setStatus(statusKey);
  for (const option of examplesEl.options) {
    const example = EXAMPLES.find((e) => e.name === option.value);
    if (example) {
      option.textContent = example.title[lang];
    }
  }
  for (const [code, button] of Object.entries(langButtons)) {
    button.classList.toggle("active", code === lang);
  }
}

for (const example of EXAMPLES) {
  const option = document.createElement("option");
  option.value = example.name;
  examplesEl.appendChild(option);
}

function loadExample(name) {
  const example = EXAMPLES.find((e) => e.name === name);
  if (example) {
    sourceEl.value = example.source;
  }
}

function show(text, isError) {
  outputEl.textContent = text;
  outputEl.classList.toggle("error", Boolean(isError));
}

function run() {
  let result;
  try {
    result = run_yopta(sourceEl.value);
  } catch (e) {
    show(String(e?.message ?? e), true);
    return;
  }
  show(result === "" ? STRINGS[lang].empty : result, false);
}

examplesEl.addEventListener("change", () => loadExample(examplesEl.value));
runEl.addEventListener("click", run);
langButtons.ru.addEventListener("click", () => applyLang("ru"));
langButtons.en.addEventListener("click", () => applyLang("en"));

loadExample(EXAMPLES[0].name);
applyLang(lang);

init()
  .then(() => {
    runEl.disabled = false;
    setStatus("ready");
  })
  .catch((e) => {
    setStatus("loadFailed");
    show(String(e), true);
  });
