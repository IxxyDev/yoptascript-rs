'use strict';
function source(name, fails = false) {
  return {
    [Symbol.iterator]() {
      return {
        next() { return { value: 1, done: false }; },
        return() {
          console.log('закрыт', name);
          if (fails) throw 'ошибка';
          return { done: true };
        }
      };
    }
  };
}

function* simple() {
  for (const x of source('один')) yield x;
}

function* nested() {
  try {
    for (const x of source('внешний')) {
      try {
        for (const y of source('внутренний')) yield x + y;
      } finally {
        console.log('тюряжка внутри');
      }
    }
  } finally {
    console.log('тюряжка снаружи');
  }
}

function* catches() {
  try {
    for (const x of source('сбой', true)) yield x;
  } catch (err) {
    console.log('поймал', err);
    return 3;
  }
}

for (const generator of [simple(), nested(), catches()]) {
  console.log(generator.next().value);
  const result = generator.return(7);
  console.log(result.done, result.value);
}

function* throwsInFinally() {
  for (const x of source('после тюряжки', true)) {
    try {
      yield x;
    } finally {
      throw 'ошибка из тюряжки';
    }
  }
}
const fails = throwsInFinally();
fails.next();
try {
  fails.return();
} catch (err) {
  console.log(err);
}
