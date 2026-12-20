import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { initSync } from "../www/pkg/yps_wasm.js";
import { EXAMPLES } from "../www/examples.js";
import { LESSONS, gradeLesson } from "../www/lessons.js";

// Node cannot fetch file: URLs. Load the same wasm-pack artifact before importing the worker.
initSync({ module: readFileSync(new URL("../www/pkg/yps_wasm_bg.wasm", import.meta.url)) });
globalThis.self = {};
await import("../www/worker.js");

async function request(action, code) {
  let response;
  self.postMessage = data => { response = data; };
  await self.onmessage({ data: { action, code } });
  return response;
}

test("both WASM engines run the bundled examples", async () => {
  for (const { name, source } of EXAMPLES) {
    const expected = await request("interpreter", source);
    const actual = await request("vm", source);
    assert.ok(expected.ok, name + ": " + expected.text);
    assert.ok(actual.ok, name + ": " + actual.text);
    assert.equal(actual.text, expected.text, name);
  }
});

test("inspecting a program does not run it; failures include source coordinates", async () => {
  const code = "гыы а=1; сказать(а); кидай 42;";
  for (const [action, pattern] of Object.entries({
    check: /^$/, format: /гыы а = 1;/, js: /console\.log/, ast: /Program/, bytecode: /DefineGlobal/,
  })) {
    const result = await request(action, code);
    assert.ok(result.ok, result.text);
    assert.match(result.text, pattern);
    const error = await request(action, "// пример\nгыы = ;");
    assert.equal(error.ok, false);
    assert.match(error.text, /^песочница:2:5:/);
  }
});

test("printed text cannot impersonate a runtime diagnostic", async () => {
  for (const action of ["interpreter", "vm"]) {
    const result = await request(action, 'сказать("песочница:3:1:");\nкидай 42;');
    assert.equal(result.ok, false);
    assert.match(result.text, /^песочница:3:1:\nпесочница:2:/);
    assert.match(result.diagnostic, /^песочница:2:/);
  }
});

test("each translated lesson has a runnable starter and a working solution on both engines", async () => {
  const solve = {
    variables: code => code.replace("10", "42"),
    conditions: code => code.replace("= 3", "= 6"),
    loops: code => code.replace("<= 3", "<= 5"),
    functions: code => code.replace("отвечаю число", "отвечаю число * 2"),
    arrays: code => code.replace("сказать(числа[2])", "числа.push(40);\nсказать(числа[3])"),
    objects: code => code.replace("сказать(", "человек.возраст += 1;\nсказать("),
    async: code => code.replace("сказать(0)", "сказать(сидетьНахуй получить())"),
  };
  assert.deepEqual(LESSONS.map(lesson => lesson.id), Object.keys(solve));
  for (const lesson of LESSONS) {
    const { id, title, explanation, task, source, expected } = lesson;
    for (const value of [title, explanation, task]) {
      assert.ok(value.ru && value.en, id);
    }
    const starter = await request("interpreter", source);
    assert.ok(starter.ok, id + ": " + starter.text);
    assert.equal(gradeLesson(lesson, starter), "retry", id);
    const vmStarter = await request("vm", source);
    assert.ok(vmStarter.ok, id + ": " + vmStarter.text);
    assert.equal(vmStarter.text, starter.text, id);
    for (const action of ["interpreter", "vm"]) {
      const result = await request(action, solve[id](source));
      assert.ok(result.ok, id + ": " + result.text);
      assert.equal(result.text, expected + "\n", id);
      assert.equal(gradeLesson(lesson, result), "correct", id);
    }
  }
});

test("grading requires a successful run and exactly the requested lines", () => {
  const lesson = { expected: "12\n18" };
  assert.equal(gradeLesson(lesson, { ok: false, text: "12\n18\n" }), "error");
  for (const text of ["", "12 18\n", "12\n18\n\n", "12\n18 \n"]) {
    assert.equal(gradeLesson(lesson, { ok: true, text }), "retry");
  }
});
