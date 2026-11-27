function source(failNext) {
    return {
        [Symbol.iterator]() {
            return {
                next() {
                    if (failNext) throw "шаг";
                    return { value: 1, done: false };
                },
                return() {
                    console.log("закрыт");
                    throw "закрытие";
                }
            };
        }
    };
}
function* read(mode) {
    try {
        for (let x of source(mode === 1)) {
            yield x;
            if (mode === 2) break;
            throw "тело";
        }
    } catch (e) {
        yield e;
    }
}
for (let mode of [1, 2, 3]) {
    const it = read(mode);
    console.log(it.next().value);
    console.log(it.next().value);
}

function* failedLookup() {
    const it = {
        [Symbol.iterator]() { return this; },
        get next() { throw "поиск шага"; },
        return() { console.log("лишнее закрытие"); return {}; }
    };
    for (const x of it) yield x;
}
try { failedLookup().next(); }
catch (e) { console.log(e); }

function plainLoop(iterable) {
    for (const x of iterable) console.log(x);
}
function* reenter(plain) {
    try {
        if (plain) plainLoop(wrapper);
        else for (const x of wrapper) yield x;
    } catch (e) {
        console.log("повторный вход", e instanceof TypeError);
    }
    yield 7;
}
let running;
const wrapper = { [Symbol.iterator]() { return running; } };
for (const plain of [false, true]) {
    running = reenter(plain);
    console.log(running.next().value);
}
