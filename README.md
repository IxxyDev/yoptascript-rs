# yoptascript-rs

[![VS Code Marketplace](https://img.shields.io/visual-studio-marketplace/v/ixxydev.yoptascript?label=VS%20Code%20Marketplace&color=007ACC)](https://marketplace.visualstudio.com/items?itemName=IxxyDev.yoptascript)

A Rust implementation of [YoptaScript](https://github.com/samgozman/YoptaScript) — a Russian joke programming language whose keywords are slang words instead of standard JS tokens (`if` → `вилкойвглаз`, `function` → `йопта`, `return` → `отвечаю`, etc.).

While the original [samgozman/YoptaScript](https://github.com/samgozman/YoptaScript) (2.2k★) is a JS-based transpiler, **yoptascript-rs** is a from-scratch reimplementation in Rust with its own lexer, parser, AST, tree-walking interpreter and bytecode VM — built as a hands-on exercise in language implementation and Rust workspace design.

The language surface tracks ES6–ES2026: closures, classes, generators, async/await, modules, destructuring, BigInt, RegExp, typed arrays, Map/Set/WeakMap, Proxy/Reflect, decorators and a русско-названная standard library (`Матан`, `Кент`, `Жсон`, …). Two backends run the same AST — a tree-walking interpreter and a stack bytecode VM (`yps --vm`) — and a conformance suite asserts they produce byte-for-byte identical output.

> ⚠️ The language uses Russian slang/profanity for keywords. This is an engineering exercise, not the language itself; semantics mirror JavaScript.

**[Try the playground](https://ixxydev.github.io/yoptascript-rs/)** — run and stop programs locally with the interpreter or bytecode VM. Format code, jump to diagnostics, and inspect JavaScript, the AST or VM instructions. Share a link without overwriting the recipient’s draft. [Build and shortcuts](crates/yps-wasm/README.md).

New to YoptaScript? Choose **Lessons** for seven exercises in English or Russian, from variables to async/await. Edit each example and press **Check** to compare its output with the target. Your browser saves lesson progress separately from your playground draft.

## Why this exists

I was contributing to [Biome](https://github.com/biomejs/biome) (a Rust-based linter/formatter for JS/TS) and wanted deeper hands-on experience with the full compiler frontend pipeline — lexer, parser, AST design, error recovery — without the complexity of full ECMAScript. YoptaScript turned out to be a perfect playground:

- Real, non-trivial grammar (control flow, classes, async, generators)
- Existing reference implementation to validate against
- Multi-character keyword tokens that force interesting lexer design decisions

## Architecture

A Cargo workspace with twelve crates:

```
crates/
├── yps-lexer        # Tokenizer: source → token stream
├── yps-parser       # Recursive descent parser: tokens → AST
├── yps-interpreter  # Tree-walking interpreter: evaluates AST
├── yps-vm           # Bytecode compiler + stack VM (parity backend)
├── yps-jsgen        # AST → JavaScript transpiler
├── yps-fmt          # AST-based formatter with round-trip self-check
├── yps-lsp          # Language server (diagnostics, hover, completion, symbols, formatting, navigation, code actions)
├── yps-lint         # Linter: unused variables, unreachable code, shadowed declarations
├── yps-dap          # Debug Adapter Protocol server over stdio
├── yps-wasm         # WASM bindings for the browser playground
├── yps-bench        # Criterion benchmarks
└── yps-cli          # Command-line entry point (run a file, --vm, repl, fmt, lint, ast, disasm, transpile)
```

Pipeline: `source code → lexer → tokens → parser → AST → interpreter` (or `→ bytecode → VM`) `→ result`

The formatter (`yps fmt`) pretty-prints a `.yopta` file to canonical style. It restores parentheses from the same precedence table the parser uses and refuses to emit output unless `parse(fmt(x)) ≡ parse(x)` holds, so it can never silently change semantics or lose comments.

The language server (`yps-lsp`) speaks LSP over stdio and is ready to back an editor extension. It provides live diagnostics (parser errors plus `yps-lint` warnings), hover docs for keywords, completion (keywords, builtins and declarations from the current file), a document outline (`textDocument/documentSymbol`), whole-document formatting via `yps-fmt`, go-to-definition, find references, scope-aware rename, semantic highlighting (`textDocument/semanticTokens`), signature help and quick fixes for lint findings (`textDocument/codeAction`). All UTF-8 ↔ UTF-16 position mapping accounts for Cyrillic identifiers.

The linter (`yps-lint`, also `yps lint`) walks the AST with a scope stack and reports unused variables, parameters and imports (ESLint-style after-used semantics), unreachable statements after `отвечаю`/`кидай`/`харэ`/`двигай`, declarations that shadow an outer binding, duplicate object-literal keys, self-assignment (`x = x`), and duplicate parameter names.

The JS transpiler (`yps-jsgen`, also `yps transpile`) prints the AST as modern JavaScript, rewriting the Russian-named builtins and standard-library namespaces to their JS/Node equivalents.

The debug adapter (`yps-dap`, `yps-dap` binary) speaks the Debug Adapter Protocol over stdio, driving the tree-walking interpreter from any DAP-compatible editor (breakpoints, stepping, call stack, locals).

A VS Code extension lives in [`editors/vscode`](editors/vscode): a TextMate grammar for `.yopta` syntax highlighting plus a thin `vscode-languageclient` that launches `yps-lsp`. It is published on the [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=IxxyDev.yoptascript) — install it from the Extensions view by searching for "YoptaScript" or with `code --install-extension ixxydev.yoptascript`. See its [README](editors/vscode/README.md) to build it from source.

Built on Rust 2024 edition with `resolver = "3"`. Tooling: clippy, rustfmt, cargo-deny, pre-commit hooks, GitHub Actions CI, Justfile for task automation.

## Example

```
йопта приветствие(имя) {
    отвечаю "Привет, " + имя;
}

ясенХуй сообщение = приветствие("мир");
сказать(сообщение);
```

Equivalent JavaScript:

```js
function приветствие(имя) {
    return "Привет, " + имя;
}

const сообщение = приветствие("мир");
console.log(сообщение);
```

See [`DICTIONARY.md`](DICTIONARY.md) for the full keyword mapping and [`examples/`](examples/) for runnable programs.

## Quick start

Toolchain is pinned to stable Rust via [`rust-toolchain.toml`](rust-toolchain.toml).

```bash
# Build
cargo build --release

# Run a YoptaScript file
cargo run -p yps-cli -- path/to/program.yopta

# Run it on the bytecode VM backend instead of the tree-walker
cargo run -p yps-cli -- --vm path/to/program.yopta

# Everything after the file goes to the program as Процесс.аргументы
# (yps flags such as --vm must come before the file)
cargo run -p yps-cli -- path/to/program.yopta first second

# Start the REPL (line editing and up/down history via rustyline;
# the runtime's other deliberate dependencies are the regex engines —
# regex for plain patterns, fancy-regex for lookaround and backreferences)
cargo run -p yps-cli

# Format a .yopta file (--write to apply, --check for CI,
# --write --source-map to also write path/to/program.yopta.map)
cargo run -p yps-cli -- fmt path/to/program.yopta

# Lint a .yopta file for unused/unreachable/shadowed code
cargo run -p yps-cli -- lint path/to/program.yopta

# Transpile a .yopta file to JavaScript
cargo run -p yps-cli -- transpile path/to/program.yopta

# Exit codes: 0 success, 1 program/file error or lint findings,
# 2 bad command-line usage, 70 internal error

# Or use the Justfile shortcuts (just lint = cargo fmt --check + clippy over the Rust workspace,
# not the yps-cli `lint` subcommand above, which lints .yopta source)
just run path/to/program.yopta
just test
just lint

# Fuzz the lexer/parser/formatter/VM-parity targets (requires nightly + cargo-fuzz)
just fuzz lexer
just fuzz-all
```

## Status

- [x] Lexer: full keyword set from `DICTIONARY.md`, multi-token aliases
- [x] Parser: expressions, control flow, functions, blocks
- [x] Interpreter: tree-walking evaluator
- [x] Bytecode VM: stack backend (`--vm`) with interpreter parity tests and [known limitations](CHANGELOG.md#known-limitations)
- [x] Classes, inheritance, modifiers
- [x] Async / Promises (`СловоПацана`)
- [x] Module system (`спиздить` / `предъява`)
- [x] Standard library: `Матан`, `Помойка`, `Строка`, `Кент`, `Хуйня`, `Жсон`, `Карта`, `Набор`, `Симбол`, `Косяк`
- [x] Weak collections: `СлабаяКарта`, `СлабыйНабор`, `СлабаяСсылка`, `РеестрФинализации`
- [x] Formatter (`yps fmt`) with round-trip self-check and comment preservation
- [x] Linter (`yps lint`): unused variables/parameters, unreachable code, shadowed declarations
- [x] Language server (`yps-lsp`): diagnostics, hover, completion, outline, rename, semantic tokens, code actions
- [x] JS transpiler (`yps transpile`): AST → modern JavaScript
- [x] Debug adapter (`yps-dap`): DAP server for breakpoints/stepping/call stack
- [x] Fuzzing: libFuzzer targets for lexer, parser, formatter round-trip and interpreter/VM parity (`fuzz/`, weekly CI job)
- [x] Conformance suite: golden cases checked against Node.js semantics, plus a VM/interpreter parity suite (`crates/yps-cli/tests/`)

This is an active learning project — see open issues for what's next.

## Conformance suite

The [backend parity suite](crates/yps-cli/tests/vm_conformance.rs) compares stdout, stderr and exit codes for examples, conformance cases and dedicated regression programs. It excludes two examples whose output depends on timing or garbage collection.

A Test262-inspired golden battery lives in `crates/yps-cli/tests/conformance/` and runs as part of `cargo test -p yps-cli`. Every top-level `cases/*.yopta` file is discovered automatically and its CLI output is compared against `golden/<name>.txt`.

```bash
# Run the battery
cargo test -p yps-cli --test conformance

# Run a subset (comma-separated case-name prefixes)
YPS_CONFORMANCE_FILTER=gen_,async_ cargo test -p yps-cli --test conformance

# Regenerate golden files after an intentional behavior change
YPS_CONFORMANCE_BLESS=1 cargo test -p yps-cli --test conformance

# Check golden files against live Node.js (developer-only oracle, not in CI)
node tools/gen-golden.js
```

Each case has a hand-written Node.js mirror in `mirror/<name>.js`; `tools/gen-golden.js` runs each mirror and diffs its output against the golden file, so the suite tracks real ECMAScript semantics rather than freezing the interpreter's own behavior. Intentional differences are flagged with a `// DIVERGENCE:` header in the relevant mirror file.

## Project layout

```
.
├── crates/             # Workspace members (lexer, parser, interpreter, vm, jsgen, fmt, lsp, lint, dap, wasm, bench, cli)
├── examples/           # Sample .yopta programs
├── docs/               # Language documentation
├── DICTIONARY.md       # Keyword mapping (JS ↔ YoptaScript)
├── Justfile            # Task runner
├── rust-toolchain.toml # Pinned toolchain
├── clippy.toml
├── rustfmt.toml
└── deny.toml           # cargo-deny config
```

## Acknowledgments

Original language design and dictionary by [@samgozman](https://github.com/samgozman) — see the [original YoptaScript repo](https://github.com/samgozman/YoptaScript). All credit for the language concept and vocabulary belongs there; this repository is an independent Rust reimplementation of the runtime.

## License

Dual-licensed under MIT or Apache-2.0, at your option.
