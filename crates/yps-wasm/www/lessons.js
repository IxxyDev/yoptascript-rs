export const LESSONS = [
  {
    id: "variables",
    title: { ru: "Переменные", en: "Variables" },
    explanation: {
      ru: "«гыы» объявляет переменную. «сказать» выводит её значение в консоль.",
      en: "гыы declares a variable. сказать prints its value to the console.",
    },
    task: {
      ru: "Измени число так, чтобы программа вывела 42.",
      en: "Change the number so the program prints 42.",
    },
    source: "гыы число = 10;\nсказать(число);\n",
    expected: "42",
  },
  {
    id: "conditions",
    title: { ru: "Условия", en: "Conditions" },
    explanation: {
      ru: "Если условие истинно, выполняется блок «вилкойвглаз», иначе — «иливжопураз».",
      en: "вилкойвглаз runs a block if the condition is true. иливжопураз runs the alternative block.",
    },
    task: {
      ru: "Измени число, чтобы условие было истинным и программа вывела «да».",
      en: 'Change the number so the condition is true and the program prints "да".',
    },
    source: `гыы число = 3;
вилкойвглаз (число > 5) {
    сказать("да");
} иливжопураз {
    сказать("нет");
}
`,
    expected: "да",
  },
];
