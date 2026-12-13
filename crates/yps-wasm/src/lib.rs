//! Выполнение и инструменты YoptaScript в браузере.
//!
//! Выполнение синхронное внутри WASM; страница запускает его в Web Worker.
//! Файловая система, сеть и системные часы браузерной сборкой не поддерживаются.

use std::cell::RefCell;
use std::fmt::{Display, Write};
use std::rc::Rc;

use wasm_bindgen::prelude::*;

use yps_interpreter::error::Frame;
use yps_interpreter::{Interpreter, OutputSink};
use yps_lexer::{Diagnostic, Lexer, SourceFile};
use yps_parser::{Parser, Program};

const SOURCE_NAME: &str = "песочница";
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const TRUNCATED: &str = "\n[вывод усечён]\n";

#[derive(Clone, Default)]
struct PlaygroundOutput(Rc<RefCell<String>>);

impl OutputSink for PlaygroundOutput {
    fn write_line(&mut self, line: &str) {
        let mut output = self.0.borrow_mut();
        let limit = MAX_OUTPUT_BYTES - TRUNCATED.len();
        if output.len() > limit {
            return;
        }
        let remaining = limit - output.len();
        if line.len() < remaining {
            output.push_str(line);
            output.push('\n');
        } else {
            output.push_str(&line[..line.floor_char_boundary(remaining)]);
            output.push_str(TRUNCATED);
        }
    }
}

fn source_file(code: &str) -> SourceFile {
    SourceFile::new(SOURCE_NAME.to_string(), code.to_string())
}

fn parse(source: &SourceFile) -> Result<Program, String> {
    let (tokens, diagnostics) = Lexer::new(source).tokenize();
    if !diagnostics.is_empty() {
        return Err(render_diagnostics(source, &diagnostics));
    }

    let (program, diagnostics) = Parser::new(&tokens, source).parse_program();
    if diagnostics.is_empty() { Ok(program) } else { Err(render_diagnostics(source, &diagnostics)) }
}

fn render_diagnostics(source: &SourceFile, diagnostics: &[Diagnostic]) -> String {
    diagnostics.iter().map(|diagnostic| source.describe(diagnostic)).collect::<Vec<_>>().join("\n")
}

fn render_error(source: &SourceFile, start: usize, message: impl Display, stack: &[Frame]) -> String {
    let (line, col) = source.position(start);
    let mut text = format!("{SOURCE_NAME}:{line}:{col}: {message}");
    for frame in stack {
        let (line, col) = source.position(frame.span.start);
        let _ = write!(text, "\n  в {}:{SOURCE_NAME}:{line}:{col}", frame.name);
    }
    text
}

fn execute(code: &str, use_vm: bool, output: PlaygroundOutput) -> Result<(), String> {
    let source = source_file(code);
    let program = parse(&source)?;
    if use_vm {
        let proto = compile(&source, &program)?;
        let mut vm = yps_vm::Vm::with_output_sink(Box::new(output));
        vm.run(proto).map_err(|e| render_error(&source, e.span.start, format_args!("Ошибка: {e}"), &e.stack))
    } else {
        let mut interp = Interpreter::new();
        interp.set_output_sink(Box::new(output));
        interp.run(&program).map_err(|e| render_error(&source, e.span.start, &e, &e.stack))
    }
}

/// Отделяем вывод программы от диагностики: напечатанная строка может выглядеть как ошибка.
#[wasm_bindgen]
pub fn run_playground(code: &str, use_vm: bool) -> Vec<String> {
    let output = PlaygroundOutput::default();
    let result = execute(code, use_vm, output.clone());
    let mut parts = vec![std::mem::take(&mut *output.0.borrow_mut())];
    if let Err(error) = result {
        parts.push(error);
    }
    parts
}

/// Ошибки возвращаются текстом в формате yps-cli: `имя:строка:колонка: сообщение`.
pub fn run_source(code: &str) -> Result<String, String> {
    let mut parts = run_playground(code, false);
    if parts.len() == 1 { Ok(parts.remove(0)) } else { Err(parts.concat()) }
}

fn compile(source: &SourceFile, program: &Program) -> Result<Rc<yps_vm::FnProto>, String> {
    yps_vm::compile_program(program).map_err(|e| render_error(source, e.span.start, format_args!("Ошибка: {e}"), &[]))
}

fn format_source(code: &str) -> Result<String, String> {
    yps_fmt::format_source(code).map(|result| result.text).map_err(|e| match e {
        yps_fmt::FormatError::ParseError(diagnostics) => render_diagnostics(&source_file(code), &diagnostics),
        _ => format!("{SOURCE_NAME}:1:1: Ошибка: {e}"),
    })
}

fn transpile_source(code: &str) -> Result<String, String> {
    let source = source_file(code);
    yps_jsgen::transpile(&parse(&source)?)
        .map_err(|e| render_error(&source, e.span.start, format_args!("Ошибка: {e}"), &[]))
}

fn ast_source(code: &str) -> Result<String, String> {
    let program = parse(&source_file(code))?;
    Ok(format!("{program:#?}\n"))
}

fn bytecode_source(code: &str) -> Result<String, String> {
    let source = source_file(code);
    let proto = compile(&source, &parse(&source)?)?;
    Ok(yps_vm::disassemble(&proto))
}

fn js_error(error: String) -> JsValue {
    JsValue::from_str(&error)
}

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
}

#[wasm_bindgen]
pub fn run_yopta(code: &str) -> Result<String, JsValue> {
    run_source(code).map_err(js_error)
}

#[wasm_bindgen]
pub fn check_yopta(code: &str) -> Result<String, JsValue> {
    parse(&source_file(code)).map(|_| String::new()).map_err(js_error)
}

#[wasm_bindgen]
pub fn format_yopta(code: &str) -> Result<String, JsValue> {
    format_source(code).map_err(js_error)
}

#[wasm_bindgen]
pub fn transpile_yopta(code: &str) -> Result<String, JsValue> {
    transpile_source(code).map_err(js_error)
}

#[wasm_bindgen]
pub fn ast_yopta(code: &str) -> Result<String, JsValue> {
    ast_source(code).map_err(js_error)
}

#[wasm_bindgen]
pub fn bytecode_yopta(code: &str) -> Result<String, JsValue> {
    bytecode_source(code).map_err(js_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_captured_output() {
        assert_eq!(run_source("сказать(\"привет\");").unwrap(), "привет\n");
    }

    #[test]
    fn console_family_captured() {
        let out = run_source("сказать.инфо(1); сказать.ошибка(2);").unwrap();
        assert_eq!(out, "1\n2\n");
    }

    #[test]
    fn diagnostics_label_their_severity_like_the_cli() {
        let err = run_source("гыы = ;").unwrap_err();
        assert!(err.starts_with("песочница:1:5: Ошибка: "), "получено {err:?}");
    }

    #[test]
    fn parse_error_is_reported() {
        let err = run_source("гыы = ;").unwrap_err();
        assert!(err.starts_with("песочница:1:"), "получено {err:?}");
    }

    #[test]
    fn lex_error_is_reported() {
        let err = run_source("гыы а = \"незакрытая;").unwrap_err();
        assert!(err.contains("песочница:1:"), "получено {err:?}");
    }

    #[test]
    fn runtime_error_keeps_partial_output() {
        let err = run_source("сказать(\"до\"); неизвестнаяФункция();").unwrap_err();
        assert!(err.starts_with("до\n"), "получено {err:?}");
        assert!(err.contains("песочница:1:"), "получено {err:?}");
    }

    #[test]
    fn vm_captures_console_errors_and_keeps_partial_output_on_failure() {
        assert_eq!(run_playground("сказать.инфо(1); сказать.ошибка(2);", true), ["1\n2\n"]);
        let parts = run_playground("йопта сбой() { кидай 1; }\nсказать(\"до\"); сбой();", true);
        assert_eq!(parts[0], "до\n");
        assert!(parts[1].starts_with("песочница:1:16: Ошибка: "), "{parts:?}");
        assert!(parts[1].contains("\n  в сбой:песочница:2:"), "{parts:?}");
    }

    #[test]
    fn language_tools_reuse_the_cli_engines_without_running_code() {
        let code = "гыы число=1; гыы ответ=число+2; сказать(ответ);";
        assert_eq!(format_source("// пример\nгыы ответ=1+2;").unwrap(), "// пример\nгыы ответ = 1 + 2;\n");
        assert!(transpile_source(code).unwrap().contains("console.log(ответ);"));
        assert!(ast_source(code).unwrap().starts_with("Program {"));
        assert!(bytecode_source(code).unwrap().contains("Add"));
        assert!(check_yopta("кидай 42;").unwrap().is_empty());
    }

    #[test]
    fn tools_report_source_positions() {
        for operation in [format_source, transpile_source, ast_source, bytecode_source] {
            assert!(operation("// начало\nгыы = ;").unwrap_err().starts_with("песочница:2:5: Ошибка: "));
        }
        assert!(transpile_source("сказать(Карта);").unwrap_err().starts_with("песочница:1:9: Ошибка: "));
        assert!(bytecode_source("харэ;").unwrap_err().starts_with("песочница:1:1: Ошибка: "));
    }

    #[test]
    fn both_engines_cap_console_output_at_a_character_boundary() {
        for use_vm in [false, true] {
            let output = run_playground("сказать(\"界\".repeat(90000)); сказать(\"не попадёт\");", use_vm).remove(0);
            let prefix = output.strip_suffix(TRUNCATED).unwrap();
            assert!(output.len() <= MAX_OUTPUT_BYTES);
            assert!(MAX_OUTPUT_BYTES - output.len() < '界'.len_utf8());
            assert!(prefix.chars().all(|ch| ch == '界'));
        }
    }

    #[test]
    fn infinite_recursion_is_a_runtime_error_not_a_crash() {
        let err = run_source("йопта ф() { отвечаю ф(); } ф();").unwrap_err();
        assert!(err.contains("глубина рекурсии"), "получено {err:?}");
    }

    #[test]
    fn filesystem_access_is_a_catchable_runtime_error() {
        let out =
            run_source("хапнуть { ФС.прочитать(\"/нет/такого\"); } гоп (е) { сказать(\"поймали:\", е.message); }")
                .unwrap();
        assert!(out.starts_with("поймали: 'ФС.прочитать'"), "получено {out:?}");
    }
}
