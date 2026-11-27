'use strict';
const map = new Map([['а', 1], ['б', 2]]);
const keys = map.keys();
for (const key of keys) {
  console.log(key);
  break;
}
console.log(keys.next().value);

const values = map.values();
for (const value of values) {
  console.log(value);
  break;
}
for (const value of values) {
  console.log(value);
}

const entries = map.entries();
for (const entry of entries) {
  console.log(entry[0]);
  break;
}
const remaining = entries.next();
console.log(remaining.done);
if (!remaining.done) {
  console.log(remaining.value[0], remaining.value[1]);
}
console.log(entries.next().done);

const mapped = map.values().map(x => x + 1);
for (const value of mapped) {
  console.log(value);
  break;
}
console.log(mapped.next().done);
