const KEYWORDS = new Set(`
  ЯсенХуй аеслинайду апохуй ассо аченетак аченитак ачёнетак базарпо батя вилкойвглаз го гоп
  гыйбать гыы двигай ебанное ебнуть естьчо захуярить из иливжопураз йопта кидай клево клёво
  крутани крч куку лещ логопед мой наотыбись нуичо отвечаю откуда пабратски пабрацки пахану
  пиздюли пнх побратски подкрыша поебалу поебалуна попонятия потрещим предъява сашаГрей
  сидетьНахуй спиздить тема тырыпыры тюряжка участковый хапнуть харэ чезажижан чоунастут
  шкура юзай яга ясенХуй ёбнуть блябуду блясука внатуре иличо ичо конкретно однахуйня
  пизже плюсуюНа поц поцик ровно слилсяНа сука типа хуевей хуёвей четкоровно чобля
  чоткоровно чёткоровно эквалио бля жЫ нах нахуй
`.trim().split(/\s+/));
const VALUES = new Set("лож неибу нетрулио нечетко нечотко нечётко ноль нуллио пиздишь порожняк правда трулио четко чотко чётко нихуя".split(" "));
const BUILTINS = new Set(`
  БигЦелое Дата Жсон Итератор Карта Кент КонтроллёрОтмены Косяк Матан Набор ОбзорБайтов
  ОбластьБайтов Отражение Помойка Посредник Процесс РеестрФинализации Сеть СигналОтмены
  Симбол СлабаяКарта СлабаяСсылка СлабыйНабор СловоПацана Строка ФС Хуйня Ц8Массив
  Ц8ОграниченныйМассив Ч8Массив Ц16Массив Ч16Массив Ц32Массив Ч32Массив Др32Массив
  Др64Массив RegExp длина тип число строка сказать втолкнуть этоКосяк чутка отменаЧутки
  интервал отменаИнтервала сразу наСледующемТике подождать сОчередить прочестьСтроку прочестьВсё
`.trim().split(/\s+/));
const WORD_START = /^[#_\p{L}]/u;
const WORD_PREFIX = /(?<![\p{L}\p{N}_])[#_\p{L}][\p{L}\p{N}_]*$/u;
const WORD_SUFFIX = /^[\p{L}\p{N}_]*/u;
const FOLLOWED_BY_PAREN = /[ \t]*\(/y;
const STATIC_WORDS = [...KEYWORDS, ...VALUES, ...BUILTINS].sort((a, b) => a.localeCompare(b, "ru"));
// shortcut: lexical colors only, including whole template strings; use lexer spans for embedded expressions or regex literals.
const TOKENS = /\/\/[^\n]*|\/\*[\s\S]*?(?:\*\/|$)|"(?:\\[\s\S]|[^"\\])*"?|'(?:\\[\s\S]|[^'\\])*'?|`(?:\\[\s\S]|[^`\\])*`?|(?:0[xX][\da-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|\d[\d_]*(?:\.[\d_]*)?(?:[eE][+-]?[\d_]+)?)n?|[#_\p{L}][\p{L}\p{N}_]*/gu;

function element(tag, className) {
  const node = document.createElement(tag);
  node.className = className;
  return node;
}

export function createEditor(root) {
  const source = root.querySelector("#source");
  const gutter = element("div", "yps-gutter");
  const numbers = element("div", "yps-numbers");
  const viewport = element("div", "yps-viewport");
  const mirror = element("div", "yps-mirror");
  const content = element("div", "yps-code");
  const list = element("ul", "yps-options");

  root.classList.add("yps-editor");
  source.classList.add("yps-source");
  source.setAttribute("wrap", "off");
  source.setAttribute("dir", "ltr");
  source.setAttribute("aria-autocomplete", "list");
  source.setAttribute("aria-controls", "yps-options");
  gutter.setAttribute("aria-hidden", "true");
  mirror.setAttribute("aria-hidden", "true");
  list.id = "yps-options";
  list.setAttribute("role", "listbox");
  list.hidden = true;
  gutter.append(numbers);
  mirror.append(content);
  viewport.append(mirror, source, list);
  root.append(gutter, viewport);

  let lines = [];
  let starts = [];
  let locals = new Set();
  let nonCode = [];
  let activeLine = 0;
  let errorLine = null;
  let suggestions = [];
  let selected = 0;
  let replacement;
  let suggestionCaret;
  let tabExit = false;

  function render() {
    const code = source.value;
    const rows = code.split("\n");
    const fragment = document.createDocumentFragment();
    const counts = document.createDocumentFragment();
    starts = [];
    let start = 0;
    for (const [i, row] of rows.entries()) {
      starts.push(start);
      start += row.length + 1;
      const number = element("div", "yps-number");
      number.textContent = i + 1;
      counts.append(number);
      fragment.append(element("div", "yps-line"));
    }
    locals = new Set();
    nonCode = [];
    lines = [...fragment.children];
    let row = 0;
    function append(text, kind) {
      const parts = text.split("\n");
      for (const [i, part] of parts.entries()) {
        if (i) row++;
        if (!part) continue;
        if (kind) {
          const token = element("span", `yps-token-${kind}`);
          token.textContent = part;
          lines[row].append(token);
        } else {
          lines[row].append(part);
        }
      }
    }

    let end = 0;
    for (const { 0: token, index } of code.matchAll(TOKENS)) {
      append(code.slice(end, index));
      end = index + token.length;
      FOLLOWED_BY_PAREN.lastIndex = end;
      const word = WORD_START.test(token);
      const kind = token.startsWith("/") ? "comment"
        : "\"'`".includes(token[0]) ? "string"
        : !word || VALUES.has(token) ? "literal"
        : KEYWORDS.has(token) ? "keyword"
        : BUILTINS.has(token) || FOLLOWED_BY_PAREN.test(code) ? "function" : "";
      if (kind === "string" || kind === "comment") nonCode.push([index, end]);
      if (word && !KEYWORDS.has(token) && !VALUES.has(token) && !BUILTINS.has(token)) locals.add(token);
      append(token, kind);
    }
    append(code.slice(end));
    for (const line of lines) line.append("\u200b");
    content.replaceChildren(fragment);
    numbers.replaceChildren(counts);
    activeLine = null;
    updateActiveLine();
    setError(errorLine);
    syncScroll();
  }

  function lineAt(index) {
    let a = 0;
    let b = starts.length;
    while (a + 1 < b) {
      const middle = (a + b) >>> 1;
      if (starts[middle] <= index) a = middle;
      else b = middle;
    }
    return a;
  }

  function markLine(index, className, enabled) {
    lines[index]?.classList.toggle(className, enabled);
    numbers.children[index]?.classList.toggle(className, enabled);
  }

  function updateActiveLine() {
    const next = lineAt(source.selectionDirection === "backward" ? source.selectionStart : source.selectionEnd);
    if (activeLine !== next) {
      markLine(activeLine, "yps-active-line", false);
      activeLine = next;
      markLine(activeLine, "yps-active-line", true);
    }
  }

  function setError(line) {
    markLine(errorLine - 1, "yps-error-line", false);
    errorLine = lines[line - 1] ? line : null;
    markLine(errorLine - 1, "yps-error-line", true);
    source.setAttribute("aria-invalid", String(errorLine !== null));
  }

  function syncScroll() {
    mirror.style.width = `${source.clientWidth}px`;
    mirror.style.height = `${source.clientHeight}px`;
    numbers.style.transform = `translateY(${-source.scrollTop}px)`;
    content.style.transform = `translate(${-source.scrollLeft}px, ${-source.scrollTop}px)`;
    positionOptions();
  }

  function caretRect(row, column) {
    const walker = document.createTreeWalker(lines[row], NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
      const node = walker.currentNode;
      if (column <= node.length) {
        const range = document.createRange();
        range.setStart(node, column);
        return range.getBoundingClientRect();
      }
      column -= node.length;
    }
    return lines[row].getBoundingClientRect();
  }

  function goTo(line, column) {
    const row = Math.min(Math.max(0, line - 1), lines.length - 1);
    const start = starts[row];
    const end = starts[row + 1] === undefined ? source.value.length : starts[row + 1] - 1;
    const offset = [...source.value.slice(start, end)].slice(0, Math.max(0, column - 1)).join("").length;
    hideOptions();
    source.focus();
    source.setSelectionRange(start + offset, start + offset);
    updateActiveLine();
    syncScroll();
    const rect = caretRect(row, offset);
    const bounds = source.getBoundingClientRect();
    source.scrollTop += rect.top - bounds.top - source.clientHeight / 2;
    if (rect.left < bounds.left + 12 || rect.left > bounds.left + source.clientWidth - 12) {
      source.scrollLeft += rect.left - bounds.left - source.clientWidth / 2;
    }
    syncScroll();
  }

  function hideOptions() {
    list.hidden = true;
    source.removeAttribute("aria-activedescendant");
  }

  function positionOptions() {
    if (list.hidden) return;
    const cursor = source.selectionStart;
    const row = lineAt(cursor);
    const rect = caretRect(row, cursor - starts[row]);
    const bounds = viewport.getBoundingClientRect();
    if (rect.bottom < bounds.top || rect.top > bounds.top + source.clientHeight) {
      hideOptions();
      return;
    }
    const below = rect.bottom - bounds.top;
    list.style.top = `${below + list.offsetHeight <= bounds.height
      ? below : Math.max(0, rect.top - bounds.top - list.offsetHeight)}px`;
    list.style.left = `${Math.max(0, Math.min(rect.left - bounds.left, bounds.width - list.offsetWidth))}px`;
  }

  function select(index) {
    selected = (index + suggestions.length) % suggestions.length;
    for (const [i, item] of [...list.children].entries()) item.setAttribute("aria-selected", String(i === selected));
    source.setAttribute("aria-activedescendant", list.children[selected].id);
    const { offsetTop, offsetHeight } = list.children[selected];
    if (offsetTop < list.scrollTop) list.scrollTop = offsetTop;
    else if (offsetTop + offsetHeight > list.scrollTop + list.clientHeight) {
      list.scrollTop = offsetTop + offsetHeight - list.clientHeight;
    }
  }

  function suggest(force = false) {
    const cursor = source.selectionStart;
    if (cursor !== source.selectionEnd) return hideOptions();
    const prefix = source.value.slice(starts[lineAt(cursor)], cursor).match(WORD_PREFIX)?.[0] ?? "";
    const suffix = source.value.slice(cursor).match(WORD_SUFFIX)[0];
    if (!force && (!prefix || suffix || nonCode.some(([start, end]) => start < cursor && cursor <= end))) {
      return hideOptions();
    }
    replacement = [cursor - prefix.length, cursor + suffix.length];
    suggestionCaret = cursor;
    const word = prefix + suffix;
    suggestions = [...locals, ...STATIC_WORDS]
      .filter((name) => name !== word && name.startsWith(prefix))
      .slice(0, 7);
    if (!suggestions.length) return hideOptions();
    list.replaceChildren(...suggestions.map((name, i) => {
      const item = element("li", "yps-option");
      item.id = `yps-option-${i}`;
      item.dataset.index = i;
      item.textContent = name;
      item.setAttribute("role", "option");
      return item;
    }));
    list.setAttribute("aria-label", document.documentElement.lang === "en" ? "Suggestions" : "Подсказки");
    list.hidden = false;
    select(0);
    positionOptions();
  }

  function insert(text, start = source.selectionStart, end = source.selectionEnd) {
    hideOptions();
    source.setSelectionRange(start, end);
    // Keep edits in the browser's undo history; setRangeText is the fallback.
    if (!document.execCommand("insertText", false, text)) {
      source.setRangeText(text, start, end, "end");
      source.dispatchEvent(new Event("input", { bubbles: true }));
    }
    hideOptions();
  }

  list.addEventListener("mousedown", (event) => event.preventDefault());
  list.addEventListener("click", (event) => {
    const item = event.target.closest("[data-index]");
    if (item) insert(suggestions[Number(item.dataset.index)], ...replacement);
  });
  source.addEventListener("input", (event) => {
    errorLine = null;
    tabExit = false;
    render();
    if (!event.isComposing && ["insertText", "deleteContentBackward"].includes(event.inputType)) suggest();
    else hideOptions();
  });
  source.addEventListener("compositionstart", hideOptions);
  source.addEventListener("compositionend", () => suggest());
  source.addEventListener("scroll", syncScroll);
  source.addEventListener("click", () => {
    updateActiveLine();
    hideOptions();
  });
  source.addEventListener("blur", hideOptions);
  document.addEventListener("selectionchange", () => {
    if (document.activeElement !== source) return;
    updateActiveLine();
    if (source.selectionStart !== suggestionCaret || source.selectionEnd !== suggestionCaret) hideOptions();
  });
  new ResizeObserver(syncScroll).observe(viewport);
  source.addEventListener("keydown", (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Escape") {
      hideOptions();
      tabExit = true;
      return;
    }
    if (event.code === "Space" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      suggest(true);
      return;
    }
    if (!event.ctrlKey && !event.metaKey && !event.altKey) {
      if (!list.hidden && ["ArrowUp", "ArrowDown", "Enter", "Tab"].includes(event.key) && !event.shiftKey) {
        event.preventDefault();
        if (event.key === "ArrowUp" || event.key === "ArrowDown") {
          select(selected + (event.key === "ArrowUp" ? -1 : 1));
        } else insert(suggestions[selected], ...replacement);
        return;
      }
      if (event.key === "Tab" && !event.shiftKey && !tabExit) {
        event.preventDefault();
        insert("    ");
        return;
      }
    }
    if (["ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown", "Tab"].includes(event.key)) hideOptions();
    tabExit = false;
  });
  render();
  return {
    setValue(text) {
      source.value = text;
      source.setSelectionRange(0, 0);
      source.scrollTop = source.scrollLeft = 0;
      errorLine = null;
      hideOptions();
      render();
    },
    replaceValue(text) {
      const cursor = Math.min(source.selectionStart, text.length);
      source.focus();
      insert(text, 0, source.value.length);
      source.setSelectionRange(cursor, cursor);
    },
    setError,
    clearError: () => setError(null),
    goTo,
  };
}
