const source = {
    [Symbol.iterator]() {
        console.log("открыт");
        return {
            number: 0,
            next() {
                this.number += 1;
                console.log("шаг", this.number);
                return { value: this.number, done: this.number > 2 };
            },
            return() {
                console.log("закрыт");
                return { done: true };
            }
        };
    }
};
function* read(stop, iterable = source) {
    for (let x of iterable) {
        yield x;
        if (stop) break;
    }
}
const early = read(true);
console.log(early.next().value);
console.log(early.next().done);
const full = read(false);
console.log(full.next().value);
console.log(full.next().value);
console.log(full.next().done);

function* steps() {
    try {
        yield 3;
    } finally {
        console.log("генератор закрыт");
    }
}
const nested = read(true, { [Symbol.iterator]() { return steps(); } });
console.log(nested.next().value);
console.log(nested.next().done);

const values = [10, 20].values();
const array = read(true, { [Symbol.iterator]() { return values; } });
console.log(array.next().value);
console.log(array.next().done);
console.log(values.next().value);
