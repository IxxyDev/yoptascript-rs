use std::collections::HashSet;
use std::rc::Rc;

use indexmap::IndexMap;

use yps_lexer::Span;

use crate::error::RuntimeError;
use crate::interpreter::Interpreter;
use crate::stdlib::{as_string, builtin, object_of, require_args};
use crate::symbols;
use crate::value::{TypedArrayData, Value};

pub fn build_object() -> Value {
    object_of(&[("разобрать", builtin("Жсон.разобрать")), ("вСтроку", builtin("Жсон.вСтроку"))])
}

pub fn parse_str(source: &str, span: Span) -> Result<Value, RuntimeError> {
    let mut parser = JsonParser { input: source.as_bytes(), pos: 0, depth: 0 };
    parser.skip_ws();
    let v = parser.parse_value(span)?;
    parser.skip_ws();
    if parser.pos != parser.input.len() {
        return Err(RuntimeError::new("Лишние символы после JSON", span));
    }
    Ok(v)
}

pub fn call_static(
    interp: &mut Interpreter,
    method: &str,
    args: Vec<Value>,
    span: Span,
) -> Result<Value, RuntimeError> {
    match method {
        "разобрать" => {
            require_args(&args, 1, span, "Жсон.разобрать")?;
            let s = as_string(&args[0], span, "Жсон.разобрать")?;
            parse_str(s, span)
        }
        "вСтроку" => {
            require_args(&args, 1, span, "Жсон.вСтроку")?;
            stringify_with_options(interp, &args, span)
        }
        _ => Err(RuntimeError::new(format!("У 'Жсон' нет метода '{method}'"), span)),
    }
}

#[cfg_attr(test, derive(Default))]
struct JsonHooks<'a> {
    interp: Option<&'a mut Interpreter>,
    replacer: Option<Value>,
    allowed_keys: Option<Vec<String>>,
    indent: String,
}

impl JsonHooks<'_> {
    fn prepare(&mut self, holder: &Value, key: &str, value: Value, span: Span) -> Result<Value, RuntimeError> {
        let Some(interp) = self.interp.as_deref_mut() else {
            return Ok(value);
        };
        let mut value = value;
        if matches!(value, Value::Object(_)) {
            for name in ["вЖсон", "toJSON"] {
                let method = interp.host_member_get(value.clone(), name, span)?;
                if method.is_callable() {
                    let key = Value::String(key.to_string().into());
                    value = interp.call_with_this(method, Some(value.clone()), vec![key], span)?;
                    break;
                }
            }
        }
        if let Some(replacer) = self.replacer.clone() {
            let key = Value::String(key.to_string().into());
            value = interp.call_with_this(replacer, Some(holder.clone()), vec![key, value], span)?;
        }
        Ok(value)
    }

    fn newline(&self, out: &mut String, depth: usize) {
        if !self.indent.is_empty() {
            out.push('\n');
            for _ in 0..depth {
                out.push_str(&self.indent);
            }
        }
    }
}

fn indent_from(space: Option<&Value>) -> String {
    match space {
        Some(Value::Number(n)) if *n >= 1.0 => " ".repeat(n.min(10.0) as usize),
        Some(Value::String(s)) => s.chars().take(10).collect(),
        _ => String::new(),
    }
}

fn stringify_with_options(interp: &mut Interpreter, args: &[Value], span: Span) -> Result<Value, RuntimeError> {
    let (replacer, allowed_keys) = match args.get(1) {
        Some(Value::Array(keys)) => {
            let mut unique: Vec<String> = Vec::new();
            for key in keys.borrow().0.iter().map(ToString::to_string) {
                if !unique.contains(&key) {
                    unique.push(key);
                }
            }
            (None, Some(unique))
        }
        Some(callable) if callable.is_callable() => (Some(callable.clone()), None),
        _ => (None, None),
    };
    let indent = indent_from(args.get(2));
    let mut hooks = JsonHooks { interp: Some(interp), replacer, allowed_keys, indent };
    let mut holder = indexmap::IndexMap::new();
    holder.insert(String::new(), args[0].clone());
    let value = hooks.prepare(&Value::object(holder), "", args[0].clone(), span)?;
    if matches!(value, Value::Undefined) {
        return Ok(Value::Undefined);
    }
    let mut out = String::new();
    stringify_into(&value, &mut out, span, &mut HashSet::new(), 0, &mut hooks)?;
    Ok(Value::String(out.into()))
}

#[cfg(test)]
fn stringify(v: &Value, span: Span) -> Result<Value, RuntimeError> {
    let mut out = String::new();
    let mut seen: HashSet<*const ()> = HashSet::new();
    stringify_into(v, &mut out, span, &mut seen, 0, &mut JsonHooks::default())?;
    Ok(Value::String(out.into()))
}

fn stringify_into(
    v: &Value,
    out: &mut String,
    span: Span,
    seen: &mut HashSet<*const ()>,
    depth: usize,
    hooks: &mut JsonHooks<'_>,
) -> Result<(), RuntimeError> {
    if depth >= MAX_JSON_DEPTH {
        return Err(RuntimeError::new("Превышена максимальная глубина вложенности JSON", span));
    }
    match v {
        Value::Null | Value::Undefined => out.push_str("null"),
        Value::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.is_finite() {
                out.push_str(&crate::interpreter::coercion::number_to_string(*n));
            } else {
                out.push_str("null");
            }
        }
        Value::String(s) => {
            write_json_string(out, s);
        }
        Value::Array(arr) => {
            let ptr = Rc::as_ptr(arr) as *const ();
            if !seen.insert(ptr) {
                return Err(RuntimeError::new("Циклическая структура не может быть сериализована в JSON", span));
            }
            let snapshot = arr.borrow().clone();
            out.push('[');
            for (i, el) in snapshot.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                hooks.newline(out, depth + 1);
                let el = hooks.prepare(v, &i.to_string(), el.clone(), span)?;
                stringify_into(&el, out, span, seen, depth + 1, hooks)?;
            }
            if !snapshot.is_empty() {
                hooks.newline(out, depth);
            }
            out.push(']');
            seen.remove(&ptr);
        }
        Value::Object(map) => {
            let ptr = Rc::as_ptr(map) as *const ();
            if !seen.insert(ptr) {
                return Err(RuntimeError::new("Циклическая структура не может быть сериализована в JSON", span));
            }
            let mut snapshot: Vec<(String, Value)> =
                map.borrow().iter().map(|(k, val)| (k.clone(), val.clone())).collect();
            if let Some(keys) = &hooks.allowed_keys {
                snapshot =
                    keys.iter().filter_map(|key| map.borrow().get(key).map(|val| (key.clone(), val.clone()))).collect();
            }
            out.push('{');
            let mut first = true;
            for (k, val) in snapshot.iter() {
                if symbols::is_internal_key(k) {
                    continue;
                }
                let val = hooks.prepare(v, k, val.clone(), span)?;
                if matches!(
                    val,
                    Value::Function(_) | Value::BuiltinFunction(_) | Value::HostCallback(_) | Value::Undefined
                ) {
                    continue;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                hooks.newline(out, depth + 1);
                write_json_string(out, k);
                out.push(':');
                if !hooks.indent.is_empty() {
                    out.push(' ');
                }
                stringify_into(&val, out, span, seen, depth + 1, hooks)?;
            }
            if !first {
                hooks.newline(out, depth);
            }
            out.push('}');
            seen.remove(&ptr);
        }
        Value::Map(_) | Value::Set(_) => {
            return Err(RuntimeError::new(
                "Карту/Набор нельзя сериализовать в JSON напрямую — используйте записи()/значения()",
                span,
            ));
        }
        Value::Function(_)
        | Value::BuiltinFunction(_)
        | Value::HostCallback(_)
        | Value::BoundMethod { .. }
        | Value::Class(_)
        | Value::WeakClass(_) => {
            return Err(RuntimeError::new("Функции/классы нельзя сериализовать в JSON", span));
        }
        Value::Symbol { .. } => {
            return Err(RuntimeError::new("Символы нельзя сериализовать в JSON", span));
        }
        Value::BigInt(_) => {
            return Err(RuntimeError::new("Бигцелое нельзя сериализовать в JSON", span));
        }
        Value::Promise { .. }
        | Value::PromiseCapability { .. }
        | Value::PromiseThenHandler { .. }
        | Value::AsyncResume(_)
        | Value::PromiseFinallyHandler { .. }
        | Value::PromiseAggregateHandler { .. } => {
            return Err(RuntimeError::new("Обещания нельзя сериализовать в JSON", span));
        }
        Value::Iterator(_) => {
            return Err(RuntimeError::new(
                "Итератор нельзя сериализовать в JSON напрямую — используйте вМассив()",
                span,
            ));
        }
        Value::RegExp(_)
        | Value::WeakMap(_)
        | Value::WeakSet(_)
        | Value::WeakRef(_)
        | Value::FinalizationRegistry(_) => out.push_str("{}"),
        Value::Date(cell) => {
            let ms = cell.get();
            if ms.is_finite() {
                write_json_string(out, &crate::stdlib::date::format_iso(ms));
            } else {
                out.push_str("null");
            }
        }
        Value::TypedArray(ta) => {
            let TypedArrayData { buffer, offset, length, kind } = &**ta;
            out.push('[');
            let bytes = buffer.borrow();
            let size = kind.element_size();
            for i in 0..*length {
                if i > 0 {
                    out.push(',');
                }
                let num = kind.read_le(&bytes, offset + i * size);
                stringify_into(&Value::Number(num), out, span, seen, depth + 1, hooks)?;
            }
            out.push(']');
        }
        Value::ArrayBuffer(_) | Value::DataView { .. } => {
            return Err(RuntimeError::new(
                "ОбластьБайтов/ОбзорБайтов нельзя сериализовать в JSON напрямую — используйте типизированный массив",
                span,
            ));
        }
        Value::AbortController { .. }
        | Value::AbortSignal { .. }
        | Value::AbortListener { .. }
        | Value::AbortUnsubscribe { .. }
        | Value::AbortCancelTimer { .. }
        | Value::AbortRejectPromise { .. } => {
            return Err(RuntimeError::new("КонтроллёрОтмены/СигналОтмены нельзя сериализовать в JSON", span));
        }
        Value::Proxy { target, .. } => stringify_into(target, out, span, seen, depth + 1, hooks)?,
    }
    Ok(())
}

fn write_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

const MAX_JSON_DEPTH: usize = 128;

struct JsonParser<'a> {
    input: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.input.len() {
            let b = self.input[self.pos];
            if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn enter_depth(&mut self, span: Span) -> Result<(), RuntimeError> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err(RuntimeError::new("Слишком глубокая вложенность JSON", span));
        }
        self.depth += 1;
        Ok(())
    }

    fn parse_value(&mut self, span: Span) -> Result<Value, RuntimeError> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => {
                self.enter_depth(span)?;
                let result = self.parse_object(span);
                self.depth -= 1;
                result
            }
            Some(b'[') => {
                self.enter_depth(span)?;
                let result = self.parse_array(span);
                self.depth -= 1;
                result
            }
            Some(b'"') => self.parse_string(span).map(Value::string),
            Some(b't') | Some(b'f') => self.parse_bool(span),
            Some(b'n') => self.parse_null(span),
            Some(b) if b == b'-' || b.is_ascii_digit() => self.parse_number(span),
            _ => Err(RuntimeError::new("Ожидалось значение JSON", span)),
        }
    }

    fn parse_object(&mut self, span: Span) -> Result<Value, RuntimeError> {
        self.pos += 1;
        let mut map = IndexMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string(span)?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(RuntimeError::new("Ожидалось ':' в объекте JSON", span));
            }
            self.pos += 1;
            let v = self.parse_value(span)?;
            map.insert(key, v);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::object(map));
                }
                _ => return Err(RuntimeError::new("Ожидалось ',' или '}' в объекте JSON", span)),
            }
        }
    }

    fn parse_array(&mut self, span: Span) -> Result<Value, RuntimeError> {
        self.pos += 1;
        let mut arr = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::array(arr));
        }
        loop {
            let v = self.parse_value(span)?;
            arr.push(v);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::array(arr));
                }
                _ => return Err(RuntimeError::new("Ожидалось ',' или ']' в массиве JSON", span)),
            }
        }
    }

    fn parse_string(&mut self, span: Span) -> Result<String, RuntimeError> {
        if self.peek() != Some(b'"') {
            return Err(RuntimeError::new("Ожидалась строка JSON", span));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.input.len() {
            let b = self.input[self.pos];
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self.input.get(self.pos).copied().ok_or_else(|| {
                        RuntimeError::new("Недописанная escape-последовательность в строке JSON", span)
                    })?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0C}'),
                        b'u' => {
                            if self.pos + 4 > self.input.len() {
                                return Err(RuntimeError::new("Неполный \\u escape в JSON", span));
                            }
                            let hex = std::str::from_utf8(&self.input[self.pos..self.pos + 4])
                                .map_err(|_| RuntimeError::new("Невалидный \\u escape", span))?;
                            let code =
                                u32::from_str_radix(hex, 16).map_err(|_| RuntimeError::new("Невалидный \\u", span))?;
                            self.pos += 4;
                            if let Some(c) = char::from_u32(code) {
                                out.push(c);
                            }
                        }
                        _ => return Err(RuntimeError::new("Неизвестная escape-последовательность в JSON", span)),
                    }
                }
                _ => {
                    let ch_start = self.pos;
                    let utf8_len = utf8_char_len(b);
                    if self.pos + utf8_len > self.input.len() {
                        return Err(RuntimeError::new("Невалидная UTF-8 последовательность", span));
                    }
                    let slice = &self.input[ch_start..ch_start + utf8_len];
                    let s = std::str::from_utf8(slice)
                        .map_err(|_| RuntimeError::new("Невалидная UTF-8 последовательность", span))?;
                    out.push_str(s);
                    self.pos += utf8_len;
                }
            }
        }
        Err(RuntimeError::new("Недописанная строка JSON", span))
    }

    fn parse_bool(&mut self, span: Span) -> Result<Value, RuntimeError> {
        if self.input[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(Value::Boolean(true))
        } else if self.input[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(Value::Boolean(false))
        } else {
            Err(RuntimeError::new("Ожидалось true/false в JSON", span))
        }
    }

    fn parse_null(&mut self, span: Span) -> Result<Value, RuntimeError> {
        if self.input[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(Value::Null)
        } else {
            Err(RuntimeError::new("Ожидалось null в JSON", span))
        }
    }

    fn parse_number(&mut self, span: Span) -> Result<Value, RuntimeError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || b == b'.' || b == b'e' || b == b'E' || b == b'+' || b == b'-' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.input[start..self.pos])
            .map_err(|_| RuntimeError::new("Невалидное число в JSON", span))?;
        s.parse::<f64>().map(Value::Number).map_err(|_| RuntimeError::new("Невалидное число в JSON", span))
    }
}

fn utf8_char_len(b: u8) -> usize {
    if b < 0xC0 {
        1
    } else if b < 0xE0 {
        2
    } else if b < 0xF0 {
        3
    } else {
        4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deep_array(depth: usize) -> Value {
        let mut v = Value::Number(1.0);
        for _ in 0..depth {
            v = Value::array(vec![v]);
        }
        v
    }

    #[test]
    fn stringify_rejects_excessive_depth() {
        let err = stringify(&deep_array(200), Span { start: 0, end: 0 }).unwrap_err();
        assert!(err.message.contains("глубин"));
    }

    #[test]
    fn stringify_allows_moderate_depth() {
        assert!(stringify(&deep_array(50), Span { start: 0, end: 0 }).is_ok());
    }

    #[test]
    fn stringify_large_integer_does_not_saturate_to_i64() {
        let out = stringify(&Value::Number(1e300), Span { start: 0, end: 0 }).unwrap();
        assert_eq!(out, Value::String("1e+300".into()));
    }

    #[test]
    fn stringify_small_integer_has_no_fraction() {
        let out = stringify(&Value::Number(5.0), Span { start: 0, end: 0 }).unwrap();
        assert_eq!(out, Value::String("5".into()));
    }
}
