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
  {
    id: "loops",
    title: { ru: "Циклы", en: "Loops" },
    explanation: {
      ru: "Цикл «го» повторяется, пока условие истинно. После каждого шага и++ увеличивает счётчик на один.",
      en: "го repeats a block while the condition is true. и++ increments the counter after each step.",
    },
    task: {
      ru: "Измени границу цикла, чтобы посчитать сумму чисел от 1 до 5.",
      en: "Change the loop bound to calculate the sum of the numbers from 1 to 5.",
    },
    source: `гыы сумма = 0;
го (гыы и = 1; и <= 3; и++) {
    сумма += и;
}
сказать(сумма);
`,
    expected: "15",
  },
  {
    id: "functions",
    title: { ru: "Функции", en: "Functions" },
    explanation: {
      ru: "«йопта» объявляет функцию, а «отвечаю» возвращает результат.",
      en: "йопта declares a function with parameters. отвечаю returns a result to the caller.",
    },
    task: {
      ru: "Измени тело функции, чтобы она возвращала удвоенное число.",
      en: "Change the function body so it returns twice the given number.",
    },
    source: `йопта удвоить(число) {
    отвечаю число;
}
сказать(удвоить(6));
сказать(удвоить(9));
`,
    expected: "12\n18",
  },
  {
    id: "arrays",
    title: { ru: "Массивы", en: "Arrays" },
    explanation: {
      ru: "Массив хранит список значений. Индексы начинаются с нуля, а метод .push(значение) добавляет элемент в конец.",
      en: "An array stores a list of values. Indices start at zero, and .push(value) appends an element.",
    },
    task: {
      ru: "Добавь в массив число 40 с помощью push. Выведи последний элемент и длину массива.",
      en: "Append 40 to the array using push. Print the last element and the array length.",
    },
    source: `гыы числа = [10, 20, 30];
сказать(числа[2]);
сказать(числа.length);
`,
    expected: "40\n4",
  },
  {
    id: "objects",
    title: { ru: "Объекты", en: "Objects" },
    explanation: {
      ru: "Объект хранит именованные свойства. Через точку можно читать и менять их значения.",
      en: "An object stores named properties. Dot notation lets you read and change their values.",
    },
    task: {
      ru: "Перед выводом увеличь возраст на один год с помощью += 1.",
      en: "Use += 1 to increase the age by one year before printing it.",
    },
    source: `гыы человек = { имя: "Саша", возраст: 20 };
сказать(человек.возраст);
`,
    expected: "21",
  },
  {
    id: "async",
    title: { ru: "Асинхронность", en: "Async/await" },
    explanation: {
      ru: "Функция «ассо йопта» возвращает промис. Поставь «сидетьНахуй» перед вызовом, чтобы дождаться результата.",
      en: "ассо йопта declares an async function that returns a promise. сидетьНахуй awaits its result.",
    },
    task: {
      ru: "Вместо нуля выведи результат вызова получить().",
      en: "Call получить(), await its result and print the value instead of zero.",
    },
    source: `ассо йопта получить() {
    отвечаю 42;
}
сказать(0);
`,
    expected: "42",
  },
];

export function gradeLesson(lesson, result) {
  if (!result.ok) return "error";
  return result.text === lesson.expected + "\n" ? "correct" : "retry";
}
