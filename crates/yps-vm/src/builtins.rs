use std::cell::RefCell;
use std::rc::Rc;

use yps_lexer::Span;

use crate::bridge::{map_err, vm_to_interp};
use crate::error::VmError;
use crate::value::{BigIntOperand, Value, bigint_from_operand, number_to_string};

pub fn is_builtin(name: &str) -> bool {
    if let Some(method) = name.strip_prefix("сказать.") {
        return matches!(method, "ошибка" | "предупреждение" | "инфо" | "отладка" | "таблица" | "время" | "времяСтоп");
    }
    matches!(
        name,
        "сказать"
            | "длина"
            | "тип"
            | "число"
            | "строка"
            | "втолкнуть"
            | "БигЦелое"
            | "СловоПацана"
            | "чутка"
            | "интервал"
            | "сразу"
            | "наСледующемТике"
            | "подождать"
            | "сОчередить"
            | "отменаЧутки"
            | "отменаИнтервала"
            | "RegExp"
            | "этоКосяк"
            | "прочестьСтроку"
            | "прочестьВсё"
    )
}

fn is_error_object(value: &Value) -> bool {
    let Value::Object(map) = value else {
        return false;
    };
    matches!(
        map.borrow().get(yps_interpreter::symbols::ERROR_NAME_FIELD),
        Some(Value::Str(name)) if **name == *yps_interpreter::symbols::ERROR_NAME
    )
}

fn stdio_result(
    result: Result<yps_interpreter::value::Value, yps_interpreter::RuntimeError>,
    span: Span,
) -> Result<Value, VmError> {
    let value = result.map_err(crate::bridge::map_err)?;
    crate::bridge::interp_to_vm(&value).map_err(|m| VmError::new(m, span))
}

fn construct_regexp(args: &[Value], span: Span) -> Result<Value, VmError> {
    let Some(first) = args.first() else {
        return Err(VmError::new("RegExp требует pattern", span));
    };
    let flags_override = match args.get(1) {
        Some(Value::Str(s)) => Some(s.to_string()),
        None | Some(Value::Undefined) | Some(Value::Null) => None,
        Some(other) => {
            return Err(VmError::new(format!("RegExp ожидает строку flags, получено '{}'", other.type_name()), span));
        }
    };
    let (pattern, flags) = match first {
        Value::Str(s) => (Rc::clone(s), flags_override.unwrap_or_default()),
        Value::RegExp { pattern, flags, .. } => {
            (Rc::clone(pattern), flags_override.unwrap_or_else(|| flags.to_string()))
        }
        other => {
            return Err(VmError::new(
                format!("RegExp ожидает строку или regex как pattern, получено '{}'", other.type_name()),
                span,
            ));
        }
    };
    let compiled = crate::regexp::compile(&pattern, &flags, span)?;
    Ok(Value::RegExp { pattern, flags: Rc::from(flags.as_str()), compiled, last_index: Rc::new(RefCell::new(0)) })
}

pub fn call_builtin(out: &mut dyn std::io::Write, name: &str, args: Vec<Value>, span: Span) -> Result<Value, VmError> {
    if matches!(name, "сказать" | "строка") || name.starts_with("сказать.") {
        crate::bridge::refresh_display(&args, span)?;
    }
    if let Some(method) = name.strip_prefix("сказать.") {
        return console_method(out, method, &args, span);
    }
    match name {
        "RegExp" => construct_regexp(&args, span),
        "сказать" => {
            let parts: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            let _ = writeln!(out, "{}", parts.join(" "));
            Ok(Value::Undefined)
        }
        "длина" => builtin_dlina(&args, span),
        "тип" => {
            check_arity("тип", &args, 1, span)?;
            Ok(Value::string(args[0].type_name()))
        }
        "число" => {
            check_arity("число", &args, 1, span)?;
            let n = match &args[0] {
                Value::BigInt(b) => *b as f64,
                other => other.to_number(),
            };
            Ok(Value::Number(n))
        }
        "строка" => {
            check_arity("строка", &args, 1, span)?;
            let text = match &args[0] {
                Value::Number(n) => number_to_string(*n),
                other => other.to_string(),
            };
            Ok(Value::string(text))
        }
        "БигЦелое" => builtin_bigint(&args, span),
        "втолкнуть" => builtin_vtolknut(args, span),
        "этоКосяк" => {
            if args.is_empty() {
                return Err(VmError::new("'этоКосяк' ожидает 1 аргумент", span));
            }
            Ok(Value::Bool(is_error_object(&args[0])))
        }
        "прочестьСтроку" => stdio_result(yps_interpreter::stdlib::stdio::read_line(span), span),
        "прочестьВсё" => stdio_result(yps_interpreter::stdlib::stdio::read_all(span), span),
        other => Err(VmError::new(format!("встроенная функция '{other}' не поддерживается VM"), span)),
    }
}

fn console_method(out: &mut dyn std::io::Write, method: &str, args: &[Value], span: Span) -> Result<Value, VmError> {
    let line: String = args.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(" ");
    match method {
        "инфо" | "отладка" => {
            let _ = writeln!(out, "{line}");
            Ok(Value::Undefined)
        }
        "ошибка" | "предупреждение" => {
            eprintln!("{line}");
            Ok(Value::Undefined)
        }
        other => {
            let args: Vec<_> = args.iter().map(|a| vm_to_interp(a, span)).collect::<Result<_, _>>()?;
            yps_interpreter::stdlib::console::dispatch(&mut WriteSink(out), other, args, span).map_err(map_err)?;
            Ok(Value::Undefined)
        }
    }
}

struct WriteSink<'a>(&'a mut dyn std::io::Write);

impl yps_interpreter::OutputSink for WriteSink<'_> {
    fn write_line(&mut self, line: &str) {
        let _ = writeln!(self.0, "{line}");
    }

    fn write_error_line(&mut self, line: &str) {
        eprintln!("{line}");
    }
}

fn builtin_dlina(args: &[Value], span: Span) -> Result<Value, VmError> {
    check_arity("длина", args, 1, span)?;
    match &args[0] {
        Value::Str(s) => Ok(Value::Number(s.chars().count() as f64)),
        Value::Array(a) => Ok(Value::Number(a.borrow().len() as f64)),
        Value::Object(map) => {
            let m = map.borrow();
            match m.get("длина").or_else(|| m.get("length")) {
                Some(Value::Number(n)) => Ok(Value::Number(*n)),
                _ => Err(VmError::new("'длина' не работает с типом 'объект'", span)),
            }
        }
        other => Err(VmError::new(format!("'длина' не работает с типом '{}'", other.type_name()), span)),
    }
}

fn builtin_bigint(args: &[Value], span: Span) -> Result<Value, VmError> {
    if args.len() != 1 {
        return Err(VmError::new("'БигЦелое' принимает 1 аргумент", span));
    }
    let operand = match &args[0] {
        Value::BigInt(n) => BigIntOperand::Int(*n),
        Value::Number(n) => BigIntOperand::Float(*n),
        Value::Str(s) => BigIntOperand::Text(s),
        Value::Bool(b) => BigIntOperand::Flag(*b),
        other => BigIntOperand::Other(other.type_name()),
    };
    bigint_from_operand(operand).map(Value::BigInt).map_err(|m| VmError::new(m, span))
}

fn builtin_vtolknut(args: Vec<Value>, span: Span) -> Result<Value, VmError> {
    check_arity("втолкнуть", &args, 2, span)?;
    let mut it = args.into_iter();
    let arr = it.next().unwrap();
    let val = it.next().unwrap();
    match arr {
        Value::Array(a) => {
            a.borrow_mut().push(val);
            Ok(Value::Array(a))
        }
        _ => Err(VmError::new("первый аргумент 'втолкнуть' должен быть массивом", span)),
    }
}

fn check_arity(name: &str, args: &[Value], expected: usize, span: Span) -> Result<(), VmError> {
    if args.len() != expected {
        return Err(VmError::new(format!("'{name}' принимает {expected} аргумент(ов), получено {}", args.len()), span));
    }
    Ok(())
}
