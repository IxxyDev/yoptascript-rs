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
const FOLLOWED_BY_PAREN = /[ \t]*\(/y;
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

  root.classList.add("yps-editor");
  source.classList.add("yps-source");
  source.setAttribute("wrap", "off");
  source.setAttribute("dir", "ltr");
  gutter.setAttribute("aria-hidden", "true");
  mirror.setAttribute("aria-hidden", "true");
  gutter.append(numbers);
  mirror.append(content);
  viewport.append(mirror, source);
  root.append(gutter, viewport);

  let lines = [];
  let starts = [];
  let activeLine = 0;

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
      append(token, kind);
    }
    append(code.slice(end));
    for (const line of lines) line.append("\u200b");
    content.replaceChildren(fragment);
    numbers.replaceChildren(counts);
    activeLine = null;
    updateActiveLine();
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

  function syncScroll() {
    mirror.style.width = `${source.clientWidth}px`;
    mirror.style.height = `${source.clientHeight}px`;
    numbers.style.transform = `translateY(${-source.scrollTop}px)`;
    content.style.transform = `translate(${-source.scrollLeft}px, ${-source.scrollTop}px)`;
  }

  source.addEventListener("input", render);
  source.addEventListener("scroll", syncScroll);
  source.addEventListener("click", () => {
    updateActiveLine();
  });
  document.addEventListener("selectionchange", () => {
    if (document.activeElement !== source) return;
    updateActiveLine();
  });
  new ResizeObserver(syncScroll).observe(viewport);
  render();
  return {
    setValue(text) {
      source.value = text;
      source.setSelectionRange(0, 0);
      source.scrollTop = source.scrollLeft = 0;
      render();
    },
  };
}
