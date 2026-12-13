use std::cell::RefCell;
use std::cmp::Ordering;
use std::io::{self, Write};
use std::rc::Rc;

use yps_interpreter::error::{Frame, MAX_STACK_DEPTH};
use yps_interpreter::{OutputSink, StdoutSink};
use yps_lexer::Span;

use crate::builtins;
use crate::chunk::{ClassBlueprint, Constant, FnProto, MemberKind, Op};
use crate::error::VmError;
use crate::promise::{MacrotaskQueue, Microtask};
use crate::value::{
    CapKind, ClassDef, ClassMembers, Closure, ForIter, GenState, Globals, MethodDef, ObjMap, PromiseState, Upvalue,
    UpvalueState, Value, abstract_eq, strict_eq, to_int32, to_uint32,
};

const MAX_CALL_DEPTH: usize = 1000;
const STACK_RED_ZONE: usize = 256 * 1024;
const STACK_GROW_SIZE: usize = 8 * 1024 * 1024;
const GC_INSTR_INTERVAL: usize = 8192;
pub(crate) const GC_TASK_INTERVAL: usize = 64;
const GC_THRESHOLD: usize = 10000;
pub(crate) const MAX_PROTO_CHAIN: usize = 1_000_000;
const ERROR_NAME: &str = "Косяк";
const DISPOSE_METHOD: &str = "расход";
const ASYNC_DISPOSE_METHOD: &str = "асинхРасход";

type ModuleExports = std::collections::HashMap<String, Value>;
type ModuleCache = Rc<RefCell<std::collections::HashMap<std::path::PathBuf, Rc<ModuleExports>>>>;
type ModuleLoading = Rc<RefCell<std::collections::HashSet<std::path::PathBuf>>>;
type ModuleGlobalsList = Rc<RefCell<Vec<Rc<Globals>>>>;

enum Step {
    Continue,
    Done,
    Yield(Value),
    Await(Value),
    YieldDelegate(Value),
}

pub(crate) enum GenInput {
    Send(Value),
    Return(Value),
    Throw(Value),
}

enum GenOutcome {
    Yielded(Value),
    Done(Value),
}

enum GenRun {
    Yielded(Value),
    Awaited(Value),
    Done(Value),
    Threw(VmError),
    Delegate(Value),
}

enum CoOutcome {
    Yielded(Value),
    Awaited(Value),
    Done(Value),
}

enum PendingInject {
    None,
    Return(Value),
    Throw(Value),
}

#[derive(Clone, Copy)]
enum DelegateKind {
    Send,
    Return,
    Throw,
}

const GEN_RETURN_TAG: &str = "\0gen_return";

pub struct CallFrame {
    pub(crate) closure: Rc<Closure>,
    ip: usize,
    base: usize,
    pub(crate) owner: Option<Rc<ClassDef>>,
    call_site: Option<Span>,
    pending_throws: Vec<PendingThrow>,
}

impl CallFrame {
    fn new(closure: Rc<Closure>, base: usize, owner: Option<Rc<ClassDef>>, call_site: Option<Span>) -> Self {
        Self { closure, ip: 0, base, owner, call_site, pending_throws: Vec::new() }
    }

    fn diagnostic_frame(&self) -> Option<Frame> {
        let span = self.call_site?;
        let name = self
            .owner
            .as_ref()
            .filter(|class| class.constructor.as_ref().is_some_and(|ctor| Rc::ptr_eq(ctor, &self.closure)))
            .map_or(self.closure.proto.name.as_str(), |class| class.name.as_str());
        Some(Frame { name: Rc::from(name), span })
    }
}

struct PendingThrow {
    slot: usize,
    body: std::ops::Range<usize>,
    error: VmError,
    explicitly_thrown: bool,
}

pub struct Handler {
    target: usize,
    frame_len: usize,
    stack_len: usize,
    is_finally: bool,
}

pub struct Vm {
    stack: Vec<Value>,
    frames: Vec<CallFrame>,
    globals: std::collections::HashMap<String, (Value, bool)>,
    module_globals: Option<Rc<Globals>>,
    all_module_globals: ModuleGlobalsList,
    open_upvalues: Vec<Upvalue>,
    handlers: Vec<Handler>,
    region_floor: usize,
    coroutine_depth: usize,
    gen_yield: Option<Value>,
    disposables: Vec<(Value, bool)>,
    base_path: Option<std::path::PathBuf>,
    module_cache: ModuleCache,
    module_loading: ModuleLoading,
    sources: Option<Rc<RefCell<yps_lexer::Sources>>>,
    exports: ModuleExports,
    pub(crate) microtasks: std::collections::VecDeque<Microtask>,
    pub(crate) macrotasks: MacrotaskQueue,
    pub(crate) running_task_roots: Vec<Vec<Value>>,
    pub(crate) spare_interpreters: Vec<yps_interpreter::Interpreter>,
    pub(crate) class_prototypes_used: bool,
    pub(crate) signal_listeners: Vec<Value>,
    pub(crate) signal_promises: std::collections::HashMap<usize, (crate::abort::SignalState, Value)>,
    gc: Rc<crate::gc::GcRegistry>,
    gc_counter: usize,
    gc_threshold: usize,
    out: Box<dyn OutputSink>,
    step_budget: Option<u64>,
}

struct WriteSink(Box<dyn Write>);

impl OutputSink for WriteSink {
    fn write_line(&mut self, line: &str) {
        let _ = writeln!(self.0, "{line}");
    }

    fn write_error_line(&mut self, line: &str) {
        StdoutSink.write_error_line(line);
    }
}

impl Default for Vm {
    fn default() -> Self {
        Self::new()
    }
}

impl Vm {
    pub fn new() -> Self {
        Self::with_writer(Box::new(io::stdout()))
    }

    pub fn with_writer(out: Box<dyn Write>) -> Self {
        Self::with_output_sink(Box::new(WriteSink(out)))
    }

    pub fn with_output_sink(out: Box<dyn OutputSink>) -> Self {
        Vm {
            stack: Vec::new(),
            frames: Vec::new(),
            globals: std::collections::HashMap::new(),
            module_globals: None,
            all_module_globals: Rc::new(RefCell::new(Vec::new())),
            open_upvalues: Vec::new(),
            handlers: Vec::new(),
            region_floor: 0,
            coroutine_depth: 0,
            gen_yield: None,
            disposables: Vec::new(),
            base_path: None,
            module_cache: Rc::new(RefCell::new(std::collections::HashMap::new())),
            module_loading: Rc::new(RefCell::new(std::collections::HashSet::new())),
            sources: None,
            exports: std::collections::HashMap::new(),
            microtasks: std::collections::VecDeque::new(),
            macrotasks: MacrotaskQueue::new(),
            running_task_roots: Vec::new(),
            spare_interpreters: Vec::new(),
            class_prototypes_used: false,
            signal_listeners: Vec::new(),
            signal_promises: std::collections::HashMap::new(),
            gc: Rc::new(crate::gc::GcRegistry::default()),
            gc_counter: 0,
            gc_threshold: GC_THRESHOLD,
            out,
            step_budget: None,
        }
    }

    pub fn set_base_path(&mut self, path: std::path::PathBuf) {
        self.base_path = Some(path);
    }

    pub fn set_sources(&mut self, sources: Rc<RefCell<yps_lexer::Sources>>) {
        self.sources = Some(sources);
    }

    pub fn set_step_limit(&mut self, limit: u64) {
        self.step_budget = Some(limit);
    }

    pub fn run(&mut self, proto: Rc<FnProto>) -> Result<(), VmError> {
        let closure = Rc::new(Closure {
            proto,
            upvalues: Vec::new(),
            module_globals: self.module_globals.as_ref().map(Rc::downgrade),
        });
        self.stack.push(Value::Function(Rc::clone(&closure)));
        self.frames.push(CallFrame::new(closure, 0, None, None));
        self.run_loop().and_then(|_| self.drive_event_loop(Span { start: 0, end: 0 })).map_err(VmError::into_reported)
    }

    fn global_get(&self, name: &str) -> Option<Value> {
        match &self.module_globals {
            Some(table) => table.borrow().get(name).map(|(v, _)| v.clone()),
            None => self.globals.get(name).map(|(v, _)| v.clone()),
        }
    }

    fn run_loop(&mut self) -> Result<(), VmError> {
        self.run_to_depth(0)
    }

    fn run_to_depth(&mut self, min_depth: usize) -> Result<(), VmError> {
        let saved_floor = self.region_floor;
        self.region_floor = min_depth;
        let result = self.run_region(min_depth);
        self.region_floor = saved_floor;
        result
    }

    fn run_region(&mut self, min_depth: usize) -> Result<(), VmError> {
        loop {
            if self.frames.len() <= min_depth {
                return Ok(());
            }
            if min_depth == 0 {
                self.gc_counter += 1;
                if self.gc_counter >= GC_INSTR_INTERVAL {
                    self.gc_counter = 0;
                    self.maybe_collect_garbage();
                }
            }
            let frame_idx = self.frames.len() - 1;
            let closure = Rc::clone(&self.frames[frame_idx].closure);
            let chunk = &closure.proto.chunk;
            let ip = self.frames[frame_idx].ip;
            let op = chunk.code[ip];
            let span = chunk.spans[ip];
            self.frames[frame_idx].ip = ip + 1;
            let base = self.frames[frame_idx].base;

            if let Some(budget) = self.step_budget.as_mut() {
                if *budget == 0 {
                    let mut err = VmError::new("превышен лимит шагов исполнения", span);
                    self.attach_stack(&mut err);
                    return Err(err);
                }
                *budget -= 1;
            }

            match self.exec_op(op, span, frame_idx, base, &closure, chunk, ip) {
                Ok(Step::Continue) => {}
                Ok(Step::Done) => return Ok(()),
                Err(err) => self.unwind_to_handler_above(err, min_depth)?,
                Ok(Step::Yield(_) | Step::YieldDelegate(_)) => {
                    return Err(VmError::new("'поебалу' вне генератора", span));
                }
                Ok(Step::Await(_)) => {
                    return Err(VmError::new("'сидетьНахуй' вне асинхронной функции", span));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_op(
        &mut self,
        op: Op,
        span: Span,
        frame_idx: usize,
        base: usize,
        closure: &Rc<Closure>,
        chunk: &crate::chunk::Chunk,
        ip: usize,
    ) -> Result<Step, VmError> {
        {
            match op {
                Op::Constant(idx) => match &chunk.constants[idx as usize] {
                    Constant::Number(n) => self.stack.push(Value::Number(*n)),
                    Constant::BigInt(n) => self.stack.push(Value::BigInt(*n)),
                    Constant::Str(s) => self.stack.push(Value::Str(Rc::clone(s))),
                    Constant::Proto(_)
                    | Constant::Class(_)
                    | Constant::Template(_)
                    | Constant::RegExp { .. }
                    | Constant::Import(_) => {
                        return Err(VmError::new("нечисловая константа загружена как значение", span));
                    }
                },
                Op::MakeRegex(idx) => {
                    let (pattern, flags) = match &chunk.constants[idx as usize] {
                        Constant::RegExp { pattern, flags } => (Rc::clone(pattern), Rc::clone(flags)),
                        _ => return Err(VmError::new("MakeRegex ожидает константу regex", span)),
                    };
                    let compiled = crate::regexp::compile(&pattern, &flags, span)?;
                    self.stack.push(Value::RegExp { pattern, flags, compiled, last_index: Rc::new(RefCell::new(0)) });
                }
                Op::Null => self.stack.push(Value::Null),
                Op::Undefined => self.stack.push(Value::Undefined),
                Op::True => self.stack.push(Value::Bool(true)),
                Op::False => self.stack.push(Value::Bool(false)),
                Op::Pop => {
                    self.pop();
                }
                Op::Dup => {
                    let v = self.peek(0).clone();
                    self.stack.push(v);
                }
                Op::Pick(depth) => {
                    let v = self.peek(depth as usize).clone();
                    self.stack.push(v);
                }
                Op::Dup2 => {
                    let a = self.peek(1).clone();
                    let b = self.peek(0).clone();
                    self.stack.push(a);
                    self.stack.push(b);
                }
                Op::Neg => {
                    let a = self.pop();
                    if let Value::BigInt(n) = a {
                        let neg = n.checked_neg().ok_or_else(|| VmError::new("Переполнение бигцелого", span))?;
                        self.stack.push(Value::BigInt(neg));
                    } else {
                        self.stack.push(Value::Number(-a.to_number()));
                    }
                }
                Op::Pos => {
                    let a = self.pop();
                    if matches!(a, Value::BigInt(_)) {
                        return Err(VmError::new("Нельзя применить унарный '+' к бигцелому", span));
                    }
                    self.stack.push(Value::Number(a.to_number()));
                }
                Op::Not => {
                    let a = self.pop();
                    self.stack.push(Value::Bool(!a.is_truthy()));
                }
                Op::BitNot => {
                    let a = self.pop();
                    if let Value::BigInt(n) = a {
                        self.stack.push(Value::BigInt(!n));
                    } else {
                        self.stack.push(Value::Number(f64::from(!to_int32(a.to_number()))));
                    }
                }
                Op::Typeof => {
                    let a = self.pop();
                    self.stack.push(Value::string(a.typeof_str()));
                }
                Op::Add => {
                    if !self.try_bigint_binop(BigOp::Add, span)? {
                        let b = self.pop();
                        let a = self.pop();
                        let result = self.add_values(&a, &b, span)?;
                        self.stack.push(result);
                    }
                }
                Op::ConcatTemplate => {
                    let b = self.pop();
                    let a = self.pop();
                    self.stack.push(Value::string(format!("{a}{b}")));
                }
                Op::Sub => {
                    if !self.try_bigint_binop(BigOp::Sub, span)? {
                        self.numeric_bin(span, |a, b| a - b)?;
                    }
                }
                Op::Mul => {
                    if !self.try_bigint_binop(BigOp::Mul, span)? {
                        self.numeric_bin(span, |a, b| a * b)?;
                    }
                }
                Op::Div => {
                    if !self.try_bigint_binop(BigOp::Div, span)? {
                        self.numeric_bin(span, |a, b| a / b)?;
                    }
                }
                Op::Mod => {
                    if !self.try_bigint_binop(BigOp::Mod, span)? {
                        self.numeric_bin(span, |a, b| a % b)?;
                    }
                }
                Op::Pow => {
                    if !self.try_bigint_binop(BigOp::Pow, span)? {
                        self.numeric_bin(span, |a, b| a.powf(b))?;
                    }
                }
                Op::BitAnd => self.int_bin(|a, b| a & b),
                Op::BitOr => self.int_bin(|a, b| a | b),
                Op::BitXor => self.int_bin(|a, b| a ^ b),
                Op::Shl => self.shift_bin(|a, s| a.wrapping_shl(s)),
                Op::Shr => self.shift_bin(|a, s| a.wrapping_shr(s)),
                Op::UShr => {
                    let b = self.pop();
                    let a = self.pop();
                    let av = to_uint32(a.to_number());
                    let s = to_uint32(b.to_number()) & 0x1f;
                    self.stack.push(Value::Number(f64::from(av.wrapping_shr(s))));
                }
                Op::Eq => {
                    let b = self.pop();
                    let a = self.pop();
                    let equal = self.loose_eq(&a, &b, span)?;
                    self.stack.push(Value::Bool(equal));
                }
                Op::Ne => {
                    let b = self.pop();
                    let a = self.pop();
                    let equal = self.loose_eq(&a, &b, span)?;
                    self.stack.push(Value::Bool(!equal));
                }
                Op::StrictEq => {
                    let b = self.pop();
                    let a = self.pop();
                    self.stack.push(Value::Bool(strict_eq(&a, &b)));
                }
                Op::StrictNe => {
                    let b = self.pop();
                    let a = self.pop();
                    self.stack.push(Value::Bool(!strict_eq(&a, &b)));
                }
                Op::Lt => {
                    if !self.try_bigint_binop(BigOp::Lt, span)? {
                        self.compare(span, |o| o == Ordering::Less)?;
                    }
                }
                Op::Gt => {
                    if !self.try_bigint_binop(BigOp::Gt, span)? {
                        self.compare(span, |o| o == Ordering::Greater)?;
                    }
                }
                Op::Le => {
                    if !self.try_bigint_binop(BigOp::Le, span)? {
                        self.compare(span, |o| o != Ordering::Greater)?;
                    }
                }
                Op::Ge => {
                    if !self.try_bigint_binop(BigOp::Ge, span)? {
                        self.compare(span, |o| o != Ordering::Less)?;
                    }
                }
                Op::In => {
                    let container = self.pop();
                    let key = self.pop();
                    let result = match container {
                        Value::Host(iv) => crate::bridge::host_in(self, &key, &iv, span)?,
                        Value::Object(map) => Self::object_has_property(&map, &crate::value::prop_key(&key)),
                        Value::Array(arr) => {
                            let len = arr.borrow().len();
                            match &key {
                                Value::Number(n) => n.fract() == 0.0 && *n >= 0.0 && (*n as usize) < len,
                                other => match other.to_ecma_string().parse::<usize>() {
                                    Ok(idx) => idx < len,
                                    Err(_) => false,
                                },
                            }
                        }
                        other => {
                            return Err(VmError::new(
                                format!(
                                    "Правая сторона 'из' должна быть объектом или массивом, получено '{}'",
                                    other.type_name()
                                ),
                                span,
                            ));
                        }
                    };
                    self.stack.push(Value::Bool(result));
                }

                Op::DefineGlobal(idx, is_const) => {
                    let name = self.const_str(chunk, idx);
                    let value = self.pop();
                    match &closure.module_globals {
                        None => {
                            self.globals.insert(name.to_string(), (value, is_const));
                        }
                        Some(table) => module_global_define(table, &name, value, is_const),
                    }
                }
                Op::GetGlobal(idx) => {
                    let name = self.const_str(chunk, idx);
                    let found = match &closure.module_globals {
                        None => self.globals.get(&*name).map(|(v, _)| v.clone()),
                        Some(table) => module_global_get(table, &name),
                    };
                    if let Some(v) = found {
                        self.stack.push(v);
                    } else if builtins::is_builtin(&name) {
                        self.stack.push(Value::Builtin(Rc::clone(&name)));
                    } else if let Some(ns) = crate::bridge::namespace_value(&name) {
                        self.stack.push(ns);
                    } else {
                        return Err(VmError::new(format!("Переменная '{name}' не определена"), span));
                    }
                }
                Op::SetGlobal(idx) => {
                    let name = self.const_str(chunk, idx);
                    let value = self.peek(0).clone();
                    if let Some(table) = &closure.module_globals {
                        module_global_set(table, &name, value, span)?;
                    } else {
                        match self.globals.get_mut(&*name) {
                            Some((slot, is_const)) => {
                                if *is_const {
                                    return Err(VmError::new(format!("Нельзя изменить константу '{name}'"), span));
                                }
                                *slot = value;
                            }
                            None => {
                                return Err(VmError::new(format!("Переменная '{name}' не определена"), span));
                            }
                        }
                    }
                }
                Op::GetLocal(slot) => {
                    let v = self.stack[base + slot as usize].clone();
                    self.stack.push(v);
                }
                Op::SetLocal(slot) => {
                    let v = self.peek(0).clone();
                    self.stack[base + slot as usize] = v;
                }
                Op::GetUpvalue(slot) => {
                    let uv = Rc::clone(&closure.upvalues[slot as usize]);
                    let v = match &*uv.borrow() {
                        UpvalueState::Open(i) => self.stack.get(*i).cloned().unwrap_or(Value::Undefined),
                        UpvalueState::Closed(v) | UpvalueState::Parked { value: v, .. } => v.clone(),
                    };
                    self.stack.push(v);
                }
                Op::SetUpvalue(slot) => {
                    let v = self.peek(0).clone();
                    let uv = Rc::clone(&closure.upvalues[slot as usize]);
                    match &mut *uv.borrow_mut() {
                        UpvalueState::Open(i) => {
                            if let Some(local) = self.stack.get_mut(*i) {
                                *local = v;
                            }
                        }
                        UpvalueState::Closed(value) | UpvalueState::Parked { value, .. } => *value = v,
                    }
                }
                Op::CloseUpvalue => {
                    let top = self.stack.len() - 1;
                    self.close_upvalues(top);
                    self.pop();
                }
                Op::CloseUpvalueTo(slot) => {
                    self.close_upvalues(base + slot as usize);
                }

                Op::Jump(t) => self.frames[frame_idx].ip = t,
                Op::JumpIfFalse(t) => {
                    let c = self.pop();
                    if !c.is_truthy() {
                        self.frames[frame_idx].ip = t;
                    }
                }
                Op::JumpIfTrue(t) => {
                    let c = self.pop();
                    if c.is_truthy() {
                        self.frames[frame_idx].ip = t;
                    }
                }
                Op::JumpIfFalsePeek(t) => {
                    if !self.peek(0).is_truthy() {
                        self.frames[frame_idx].ip = t;
                    }
                }
                Op::JumpIfTruePeek(t) => {
                    if self.peek(0).is_truthy() {
                        self.frames[frame_idx].ip = t;
                    }
                }
                Op::JumpIfNullishPeek(t) => {
                    if matches!(self.peek(0), Value::Null | Value::Undefined) {
                        self.frames[frame_idx].ip = t;
                    }
                }
                Op::JumpIfNotNullishPeek(t) => {
                    if !matches!(self.peek(0), Value::Null | Value::Undefined) {
                        self.frames[frame_idx].ip = t;
                    }
                }

                Op::Throw => {
                    let value = self.pop();
                    return Err(VmError::thrown(value, span));
                }
                Op::Rethrow => {
                    let slot = self.stack.len().saturating_sub(1);
                    let pending = &mut self.frames[frame_idx].pending_throws;
                    while pending.last().is_some_and(|throw| throw.slot > slot) {
                        pending.pop();
                    }
                    let saved = pending.pop_if(|throw| throw.slot == slot);
                    let value = self.pop();
                    return Err(match saved {
                        Some(saved) if saved.explicitly_thrown => saved.error.with_thrown(value),
                        Some(saved) => saved.error,
                        None => VmError::thrown(value, span),
                    });
                }
                Op::FinallyEnd(_) => {}
                Op::PushHandler(target, is_finally) => {
                    self.handlers.push(Handler {
                        target,
                        frame_len: self.frames.len(),
                        stack_len: self.stack.len(),
                        is_finally,
                    });
                }
                Op::PopHandler => {
                    self.handlers.pop();
                }
                Op::ForInKeys => {
                    let src = self.pop();
                    let keys = if let Value::Host(iv) = &src {
                        let iv = iv.clone();
                        crate::bridge::host_for_in_keys(self, &iv, span)?
                    } else {
                        for_in_keys(&src, span)?
                    };
                    let arr = self.gc_array(keys);
                    self.stack.push(arr);
                }
                Op::ForIterInit => {
                    let src = self.pop();
                    let rc = match src {
                        Value::Generator(_)
                        | Value::ForIter(_)
                        | Value::Host(yps_interpreter::value::Value::Iterator(_)) => Self::sync_iterator(src, span)?,
                        other => match self.user_iterator(&other, span)? {
                            Some(iterator) => Self::sync_iterator(iterator, span)?,
                            None => Rc::new(RefCell::new(ForIter::Values {
                                values: self.iterate_values(&other, span)?,
                                index: 0,
                            })),
                        },
                    };
                    self.stack.push(Value::ForIter(rc));
                }
                Op::AsyncForIterInit => {
                    let src = self.pop();
                    let handle = match src {
                        Value::Generator(genrc) => crate::value::ForIter::Generator(genrc),
                        other => match self.async_user_iterator(&other, span)? {
                            Some(iterator) => crate::value::ForIter::User { iterator, is_async: true, done: false },
                            None => match self.user_iterator(&other, span)? {
                                Some(iterator) => crate::value::ForIter::User { iterator, is_async: true, done: false },
                                None => crate::value::ForIter::Values {
                                    values: self.iterate_values(&other, span)?,
                                    index: 0,
                                },
                            },
                        },
                    };
                    self.stack.push(Value::ForIter(Rc::new(RefCell::new(handle))));
                }
                Op::ForIterNext(target) => {
                    let handle = self.pop();
                    let Value::ForIter(rc) = handle else {
                        return Err(VmError::new("ForIterNext ожидает итератор", span));
                    };
                    let advanced = self.for_iter_next(&rc, span)?;
                    match advanced {
                        Some(value) => self.stack.push(value),
                        None => self.frames[frame_idx].ip = target,
                    }
                }
                Op::ForIterClose => {
                    let handle = self.pop();
                    if let Value::ForIter(rc) = handle {
                        self.close_for_iter(&rc, span)?;
                    }
                }
                Op::Nip => {
                    let top = self.pop();
                    self.pop();
                    self.stack.push(top);
                }
                Op::ArrayLen => {
                    let len = match self.peek(0) {
                        Value::Array(a) => a.borrow().len(),
                        _ => return Err(VmError::new("ArrayLen ожидает массив", span)),
                    };
                    self.pop();
                    self.stack.push(Value::Number(len as f64));
                }

                Op::Call(argc) => self.do_call(argc as usize, span)?,
                Op::CallSpread => {
                    let args_arr = self.pop();
                    let argv: Vec<Value> = match args_arr {
                        Value::Array(a) => a.borrow().clone(),
                        _ => return Err(VmError::new("CallSpread ожидает массив аргументов", span)),
                    };
                    let argc = argv.len();
                    self.stack.extend(argv);
                    self.do_call(argc, span)?;
                }
                Op::Closure(idx) => self.do_closure(chunk, idx, base),
                Op::Return => {
                    let result = self.pop();
                    let frame = self.frames.pop().unwrap();
                    self.close_upvalues(frame.base);
                    self.stack.truncate(frame.base);
                    self.stack.push(result);
                    if self.frames.len() <= self.region_floor {
                        return Ok(Step::Done);
                    }
                }
                Op::Yield => {
                    let value = self.pop();
                    return Ok(Step::Yield(value));
                }
                Op::YieldDelegate => {
                    let iterable = self.pop();
                    return Ok(Step::YieldDelegate(iterable));
                }
                Op::Await => {
                    let value = self.pop();
                    if self.coroutine_depth > 0 {
                        return Ok(Step::Await(value));
                    }
                    let result = self.do_await(value, span)?;
                    self.stack.push(result);
                }
                Op::DynamicImport => {
                    let source = self.pop();
                    let promise = self.dynamic_import(source, span)?;
                    self.stack.push(promise);
                }

                Op::NewArray(n) => {
                    let n = n as usize;
                    let at = self.stack.len() - n;
                    let elems: Vec<Value> = self.stack.split_off(at);
                    let arr = self.gc_array(elems);
                    self.stack.push(arr);
                }
                Op::ArrPush => {
                    let v = self.pop();
                    match self.peek(0) {
                        Value::Array(a) => a.borrow_mut().push(v),
                        _ => return Err(VmError::new("ArrPush ожидает массив", span)),
                    }
                }
                Op::AppendSpread => {
                    let src = self.pop();
                    let items = if let Value::Generator(genrc) = &src {
                        self.drain_generator(&Rc::clone(genrc), span)?
                    } else if let Value::ForIter(rc) = &src {
                        self.drain_for_iter(&Rc::clone(rc), span)?
                    } else if let Value::Host(iv) = &src {
                        let iv = iv.clone();
                        crate::bridge::host_iterate(self, &iv, span)?
                    } else if let Some(values) = self.user_iterator_values(&src, span)? {
                        values
                    } else {
                        spread_into_values(&src, span)?
                    };
                    match self.peek(0) {
                        Value::Array(a) => a.borrow_mut().extend(items),
                        _ => return Err(VmError::new("AppendSpread ожидает массив", span)),
                    }
                }
                Op::NormalizeIterable => {
                    let src = self.pop();
                    match self.user_iterator_values(&src, span)? {
                        Some(values) => {
                            let arr = self.gc_array(values);
                            self.stack.push(arr);
                        }
                        None => self.stack.push(src),
                    }
                }
                Op::ArrayRest(start) => {
                    let src = self.pop();
                    let start = start as usize;
                    let rest: Vec<Value> = match src {
                        Value::Array(a) => {
                            let arr = a.borrow();
                            if start < arr.len() { arr[start..].to_vec() } else { Vec::new() }
                        }
                        _ => {
                            return Err(VmError::new(
                                format!("Невозможно деструктурировать {} как массив", src.type_name()),
                                span,
                            ));
                        }
                    };
                    let arr = self.gc_array(rest);
                    self.stack.push(arr);
                }
                Op::ObjectRest(key_count) => {
                    let key_count = key_count as usize;
                    let keys: Vec<String> = self.pop_args(key_count).iter().map(|k| k.to_ecma_string()).collect();
                    let src = self.pop();
                    let mut map = ObjMap::new();
                    match src {
                        Value::Object(m) => {
                            for (k, v) in m.borrow().iter() {
                                if !keys.contains(k) && crate::value::is_copied_key(k) {
                                    map.insert(k.clone(), v.clone());
                                }
                            }
                        }
                        _ => {
                            return Err(VmError::new(
                                format!("Невозможно деструктурировать {} как объект", src.type_name()),
                                span,
                            ));
                        }
                    }
                    let obj = self.gc_object(map);
                    self.stack.push(obj);
                }
                Op::NewObject(n) => {
                    let n = n as usize;
                    let at = self.stack.len() - n * 2;
                    let flat: Vec<Value> = self.stack.split_off(at);
                    let mut map = ObjMap::new();
                    let mut it = flat.into_iter();
                    while let (Some(k), Some(v)) = (it.next(), it.next()) {
                        map.insert(crate::value::prop_key(&k), v);
                    }
                    let obj = self.gc_object(map);
                    self.stack.push(obj);
                }
                Op::ObjSet => {
                    let v = self.pop();
                    let k = self.pop();
                    match self.peek(0) {
                        Value::Object(m) => {
                            m.borrow_mut().insert(crate::value::prop_key(&k), v);
                        }
                        _ => return Err(VmError::new("ObjSet ожидает объект", span)),
                    }
                }
                Op::SpreadObject => {
                    let src = self.pop();
                    match (&src, self.peek(0)) {
                        (Value::Object(s), Value::Object(dst)) => {
                            let pairs: Vec<(String, Value)> = s
                                .borrow()
                                .iter()
                                .filter(|(k, _)| crate::value::is_copied_key(k))
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect();
                            let mut d = dst.borrow_mut();
                            for (k, v) in pairs {
                                d.insert(k, v);
                            }
                        }
                        _ => {
                            return Err(VmError::new(
                                format!("Нельзя развернуть тип '{}' в объект", src.type_name()),
                                span,
                            ));
                        }
                    }
                }
                Op::DefineGetter => {
                    let closure = self.pop();
                    let key = self.pop();
                    match self.peek(0) {
                        Value::Object(m) => {
                            m.borrow_mut().insert(crate::value::getter_key(&crate::value::prop_key(&key)), closure);
                        }
                        _ => return Err(VmError::new("DefineGetter ожидает объект", span)),
                    }
                }
                Op::DefineSetter => {
                    let closure = self.pop();
                    let key = self.pop();
                    match self.peek(0) {
                        Value::Object(m) => {
                            m.borrow_mut().insert(crate::value::setter_key(&crate::value::prop_key(&key)), closure);
                        }
                        _ => return Err(VmError::new("DefineSetter ожидает объект", span)),
                    }
                }
                Op::GetIndex => {
                    let index = self.pop();
                    let obj = self.pop();
                    let result = if let Value::Host(iv) = &obj {
                        let iv = iv.clone();
                        crate::bridge::host_index_get(self, &iv, &index, span)?
                    } else if let Value::Object(map) = &obj {
                        let key = crate::value::prop_key(&index);
                        let own = map.borrow().get(&key).cloned();
                        match own {
                            Some(value) => value,
                            None => self.get_property(&obj, &key, span)?,
                        }
                    } else {
                        get_index(&obj, &index, span)?
                    };
                    self.stack.push(result);
                }
                Op::SetIndex => {
                    let value = self.pop();
                    let index = self.pop();
                    let obj = self.pop();
                    if let Value::Host(iv) = &obj {
                        let iv = iv.clone();
                        crate::bridge::host_index_set(self, &iv, &index, &value, span)?;
                    } else if matches!(obj, Value::Object(_)) {
                        let key = crate::value::prop_key(&index);
                        self.set_property(&obj, &key, value, span)?;
                        return Ok(Step::Continue);
                    } else {
                        set_index(&obj, &index, value.clone(), span)?;
                    }
                    self.stack.push(value);
                }
                Op::GetProp(idx) => {
                    let obj = self.pop();
                    let val = if let Value::Object(map) = &obj {
                        let slot = &chunk.caches[ip];
                        if let Some(cached) = ic_get(map, slot) {
                            cached
                        } else {
                            let name = self.const_str(chunk, idx);
                            let val = self.get_property(&obj, &name, span)?;
                            Self::ic_fill_get(map, &name, slot);
                            val
                        }
                    } else {
                        let name = self.const_str(chunk, idx);
                        self.get_property(&obj, &name, span)?
                    };
                    self.stack.push(val);
                }
                Op::SetProp(idx) => {
                    let value = self.pop();
                    let obj = self.pop();
                    if let Value::Object(map) = &obj {
                        let slot = &chunk.caches[ip];
                        if ic_set(map, &value, slot) {
                            self.stack.push(value);
                        } else {
                            let name = self.const_str(chunk, idx);
                            self.set_property(&obj, &name, value, span)?;
                            Self::ic_fill_set(map, &name, slot);
                        }
                    } else {
                        let name = self.const_str(chunk, idx);
                        self.set_property(&obj, &name, value, span)?;
                    }
                }
                Op::DeleteProp(idx) => {
                    let name = self.const_str(chunk, idx);
                    let obj = self.pop();
                    let mut removed = true;
                    if let Value::Host(iv) = &obj {
                        let iv = iv.clone();
                        removed = crate::bridge::host_delete(self, &iv, &Value::Str(Rc::clone(&name)), span)?;
                    } else if let Value::Object(map) = &obj
                        && map.borrow().can_delete()
                    {
                        map.borrow_mut().remove(&name);
                    }
                    self.stack.push(Value::Bool(removed));
                }
                Op::DeleteIndex => {
                    let index = self.pop();
                    let obj = self.pop();
                    let mut removed = true;
                    match &obj {
                        Value::Host(iv) => {
                            let iv = iv.clone();
                            removed = crate::bridge::host_delete(self, &iv, &index, span)?;
                        }
                        Value::Object(map) => {
                            if map.borrow().can_delete() {
                                map.borrow_mut().remove(&crate::value::prop_key(&index));
                            }
                        }
                        Value::Array(a) => {
                            let n = index.to_number();
                            if n.is_finite() && n >= 0.0 && n.fract() == 0.0 {
                                let i = n as usize;
                                let mut arr = a.borrow_mut();
                                if i < arr.len() {
                                    arr[i] = Value::Undefined;
                                }
                            }
                        }
                        Value::Str(_) => {
                            return Err(VmError::new("Нельзя 'ёбнуть' символ строки — строки неизменяемы", span));
                        }
                        _ => {}
                    }
                    self.stack.push(Value::Bool(removed));
                }

                Op::RegisterDisposable => {
                    let value = self.peek(0).clone();
                    if !matches!(value, Value::Null | Value::Undefined) && !self.has_dispose_method(&value) {
                        return Err(VmError::new("Ресурс 'юзай' должен иметь метод 'расход'", span));
                    }
                    self.disposables.push((value, false));
                }
                Op::RegisterAsyncDisposable => {
                    let value = self.peek(0).clone();
                    if !matches!(value, Value::Null | Value::Undefined)
                        && !self.has_async_dispose_method(&value)
                        && !self.has_dispose_method(&value)
                    {
                        return Err(VmError::new(
                            "Ресурс 'юзай сидетьНахуй' должен иметь метод 'асинхРасход' или 'расход'",
                            span,
                        ));
                    }
                    self.disposables.push((value, true));
                }
                Op::DisposeScope(count) => {
                    self.dispose_scope(count as usize, span)?;
                }
                Op::Import(idx) => {
                    let request = match &chunk.constants[idx as usize] {
                        Constant::Import(req) => Rc::clone(req),
                        _ => return Err(VmError::new("Import ожидает дескриптор импорта", span)),
                    };
                    self.do_import(&request, span)?;
                }
                Op::RecordExport(idx) => {
                    let name = self.const_str(chunk, idx);
                    if let Some(value) = self.global_get(&name) {
                        self.exports.insert(name.to_string(), value);
                    }
                }

                Op::BuildClass(idx) => self.build_class(chunk, idx, span)?,
                Op::New(argc) => {
                    let argc = argc as usize;
                    let args: Vec<Value> = self.pop_args(argc);
                    let callee = self.pop();
                    let instance = self.instantiate(callee, args, span)?;
                    self.stack.push(instance);
                }
                Op::NewSpread => {
                    let args_arr = self.pop();
                    let args: Vec<Value> = match args_arr {
                        Value::Array(a) => a.borrow().clone(),
                        _ => return Err(VmError::new("NewSpread ожидает массив аргументов", span)),
                    };
                    let callee = self.pop();
                    let instance = self.instantiate(callee, args, span)?;
                    self.stack.push(instance);
                }
                Op::Invoke(idx, argc) => {
                    let argc = argc as usize;
                    let slot = &chunk.caches[ip];
                    if !self.invoke_cached(argc, slot, span)? {
                        let name = self.const_str(chunk, idx);
                        self.do_invoke(&name, argc, Some(slot), span)?;
                    }
                }
                Op::Instanceof => {
                    let target = self.pop();
                    let value = self.pop();
                    let result = match target {
                        Value::Class(cls) => self.instance_of(&value, &cls),
                        _ => {
                            return Err(VmError::new(
                                format!(
                                    "Правая сторона 'шкура' должна быть классом, получено '{}'",
                                    target.type_name()
                                ),
                                span,
                            ));
                        }
                    };
                    self.stack.push(Value::Bool(result));
                }
                Op::SuperCall(argc) => {
                    let argc = argc as usize;
                    let args: Vec<Value> = self.pop_args(argc);
                    let this = self.stack[base].clone();
                    let owner = self.frames[frame_idx].owner.clone();
                    self.super_call(owner, this, args, span)?;
                    self.stack.push(Value::Undefined);
                }
                Op::SuperCallSpread => {
                    let args = self.pop_spread_args(span)?;
                    let this = self.stack[base].clone();
                    let owner = self.frames[frame_idx].owner.clone();
                    self.super_call(owner, this, args, span)?;
                    self.stack.push(Value::Undefined);
                }
                Op::SuperClass => {
                    let parent = self.frames[frame_idx]
                        .owner
                        .as_ref()
                        .and_then(|owner| owner.parent.clone())
                        .ok_or_else(|| VmError::new("'яга' (super) используется вне класса-наследника", span))?;
                    self.stack.push(Value::Class(parent));
                }
                Op::SuperGet(idx) => {
                    let name = self.const_str(chunk, idx);
                    let this = self.stack[base].clone();
                    let owner = self.frames[frame_idx].owner.clone();
                    let val = self.super_get(owner, this, &name, span)?;
                    self.stack.push(val);
                }
                Op::SuperInvoke(idx, argc) => {
                    let name = self.const_str(chunk, idx);
                    let argc = argc as usize;
                    let args: Vec<Value> = self.pop_args(argc);
                    let this = self.stack[base].clone();
                    let owner = self.frames[frame_idx].owner.clone();
                    let result = self.super_invoke(owner, this, &name, args, span)?;
                    self.stack.push(result);
                }
                Op::SuperInvokeSpread(idx) => {
                    let name = self.const_str(chunk, idx);
                    let args = self.pop_spread_args(span)?;
                    let this = self.stack[base].clone();
                    let owner = self.frames[frame_idx].owner.clone();
                    let result = self.super_invoke(owner, this, &name, args, span)?;
                    self.stack.push(result);
                }
                Op::TaggedTemplate(idx) => {
                    let strings = match &chunk.constants[idx as usize] {
                        Constant::Template(t) => Rc::clone(t),
                        _ => return Err(VmError::new("TaggedTemplate ожидает шаблон", span)),
                    };
                    let obj = build_template_strings(&strings);
                    self.stack.push(obj);
                }
            }
        }
        Ok(Step::Continue)
    }

    fn attach_stack(&self, error: &mut VmError) {
        if error.stack.is_empty() {
            error.stack =
                self.frames.iter().rev().filter_map(CallFrame::diagnostic_frame).take(MAX_STACK_DEPTH).collect();
        }
    }

    fn for_iters_in(&self, from: usize, to: usize) -> Vec<Rc<RefCell<crate::value::ForIter>>> {
        let range = self.stack.get(from..to).unwrap_or(&[]);
        range
            .iter()
            .rev()
            .filter_map(|value| match value {
                Value::ForIter(rc) => Some(Rc::clone(rc)),
                _ => None,
            })
            .collect()
    }

    fn enter_handler(&mut self, handler: &Handler, mut error: VmError) {
        let thrown_at = error.span;
        if handler.is_finally {
            self.attach_stack(&mut error);
        }
        let value = error.thrown.take();
        let explicitly_thrown = value.is_some();
        let value = value.map_or_else(|| self.error_object(error.message.clone()), |thrown| *thrown);
        let abandoned = self.for_iters_in(handler.stack_len, self.stack.len());
        self.frames.truncate(handler.frame_len);
        if handler.stack_len <= self.stack.len() {
            self.close_upvalues(handler.stack_len);
            self.stack.truncate(handler.stack_len);
        }
        if handler.is_finally {
            let slot = self.stack.len();
            let frame = self.frames.last_mut().unwrap();
            let Op::FinallyEnd(end) = frame.closure.proto.chunk.code[handler.target] else {
                unreachable!("finally handler without end address")
            };
            let pending = &mut frame.pending_throws;
            while pending.last().is_some_and(|throw| throw.slot >= slot) {
                pending.pop();
            }
            pending.push(PendingThrow { slot, body: handler.target..end, error, explicitly_thrown });
        }
        self.stack.push(value);
        let top = self.frames.len() - 1;
        self.frames[top].ip = handler.target + usize::from(handler.is_finally);
        for rc in abandoned {
            let _ = self.close_for_iter(&rc, thrown_at);
        }
    }

    fn unwind_to_handler_above(&mut self, mut error: VmError, min_depth: usize) -> Result<(), VmError> {
        while let Some(handler) = self.handlers.last() {
            if handler.frame_len <= min_depth {
                break;
            }
            let handler = self.handlers.pop().unwrap();
            if handler.frame_len > self.frames.len() {
                continue;
            }
            self.attach_cause(&mut error, min_depth, Some(&handler));
            self.enter_handler(&handler, error);
            return Ok(());
        }
        self.attach_cause(&mut error, min_depth, None);
        self.attach_stack(&mut error);
        Err(error)
    }

    fn attach_cause(&self, error: &mut VmError, min_depth: usize, handler: Option<&Handler>) {
        if error.thrown.is_some() {
            return;
        }
        let floor = handler.map_or(min_depth, |h| h.frame_len - 1);
        let cause = self.frames.iter().enumerate().skip(floor).find_map(|(idx, frame)| {
            let pc = frame.ip.saturating_sub(1);
            frame.pending_throws.iter().find(|pending| {
                !pending.explicitly_thrown
                    && pending.body.contains(&pc)
                    && !handler.is_some_and(|h| idx + 1 == h.frame_len && pending.body.contains(&h.target))
            })
        });
        if let Some(cause) = cause {
            error.causes = std::iter::once(&cause.error.message).chain(&cause.error.causes).cloned().collect();
        }
    }

    fn const_str(&self, chunk: &crate::chunk::Chunk, idx: u32) -> Rc<str> {
        match &chunk.constants[idx as usize] {
            Constant::Str(s) => Rc::clone(s),
            other => {
                debug_assert!(false, "const_str: ожидался Constant::Str, получен {other:?}");
                Rc::from("")
            }
        }
    }

    fn do_closure(&mut self, chunk: &crate::chunk::Chunk, idx: u32, base: usize) {
        let Constant::Proto(proto) = &chunk.constants[idx as usize] else {
            debug_assert!(false, "do_closure: ожидался Constant::Proto");
            return;
        };
        let proto = Rc::clone(proto);
        let mut upvalues = Vec::with_capacity(proto.upvalues.len());
        let parent = Rc::clone(&self.frames.last().unwrap().closure);
        for desc in &proto.upvalues {
            if desc.from_parent_local {
                upvalues.push(self.capture_upvalue(base + desc.index));
            } else {
                upvalues.push(Rc::clone(&parent.upvalues[desc.index]));
            }
        }
        self.stack.push(Value::Function(Rc::new(Closure {
            proto,
            upvalues,
            module_globals: parent.module_globals.clone(),
        })));
    }

    fn pop_args(&mut self, argc: usize) -> Vec<Value> {
        self.stack.split_off(self.stack.len() - argc)
    }

    fn callee_slot(&self, argc: usize) -> usize {
        self.stack.len() - 1 - argc
    }

    fn bind_args(&mut self, proto: &FnProto, args: &[Value]) {
        let fixed = if proto.has_rest { proto.arity.saturating_sub(1) } else { proto.arity };
        for i in 0..fixed {
            self.stack.push(args.get(i).cloned().unwrap_or(Value::Undefined));
        }
        if proto.has_rest {
            let rest: Vec<Value> = if args.len() > fixed { args[fixed..].to_vec() } else { Vec::new() };
            let arr = self.gc_array(rest);
            self.stack.push(arr);
        }
    }

    fn do_call(&mut self, argc: usize, span: Span) -> Result<(), VmError> {
        let callee_idx = self.callee_slot(argc);
        let callee = self.stack[callee_idx].clone();
        match callee {
            Value::Builtin(name) => {
                let args: Vec<Value> = self.pop_args(argc);
                self.pop();
                let result = self.call_builtin_value(&name, args, span)?;
                self.stack.push(result);
                Ok(())
            }
            Value::Function(closure) => {
                if closure.proto.is_generator {
                    let args: Vec<Value> = self.pop_args(argc);
                    self.pop();
                    let genrc = self.make_generator(closure, Value::Undefined, None, args);
                    self.stack.push(genrc);
                    return Ok(());
                }
                if closure.proto.is_async {
                    let args: Vec<Value> = self.pop_args(argc);
                    self.pop();
                    let promise = self.spawn_async(closure, None, None, args);
                    self.stack.push(promise);
                    return Ok(());
                }
                if self.frames.len() >= MAX_CALL_DEPTH {
                    return Err(VmError::new("переполнение стека вызовов", span));
                }
                let args = self.pop_args(argc);
                let base = self.stack.len() - 1;
                self.stack[base] = Value::Undefined;
                self.bind_args(&closure.proto, &args);
                self.frames.push(CallFrame::new(closure, base, None, Some(span)));
                Ok(())
            }
            Value::Class(_) => {
                let args: Vec<Value> = self.pop_args(argc);
                self.pop();
                let instance = self.instantiate(callee, args, span)?;
                self.stack.push(instance);
                Ok(())
            }
            Value::PromiseCapability { .. }
            | Value::PromiseThenHandler { .. }
            | Value::PromiseFinallyHandler { .. }
            | Value::PromiseAggregateHandler { .. } => {
                let args: Vec<Value> = self.pop_args(argc);
                self.pop();
                let result = self.call_value(callee, None, &args, span)?;
                self.stack.push(result);
                Ok(())
            }
            Value::Host(iv) => {
                let args: Vec<Value> = self.pop_args(argc);
                self.pop();
                let result = crate::bridge::host_call(self, &iv, &args, span)?;
                self.stack.push(result);
                Ok(())
            }
            Value::BoundMethod { receiver, method } => {
                let args: Vec<Value> = self.pop_args(argc);
                self.pop();
                let result = self.call_bound_method(*receiver, &method, args, span)?;
                self.stack.push(result);
                Ok(())
            }
            other => Err(VmError::new(format!("'{}' не является функцией", other.type_name()), span)),
        }
    }

    fn call_bound_method(
        &mut self,
        receiver: Value,
        method: &str,
        args: Vec<Value>,
        span: Span,
    ) -> Result<Value, VmError> {
        match receiver {
            Value::Str(s) => crate::methods::call_string(self, s, method, args, span),
            Value::Array(rc) => crate::methods::call_array(self, rc, method, args, span),
            Value::Generator(generator) => {
                let sent = args.into_iter().next().unwrap_or(Value::Undefined);
                match method {
                    "следующий" => self.gen_next(&generator, sent, span),
                    "вернуть" => self.gen_return(&generator, sent, span),
                    _ => Err(VmError::new(format!("у генератора нет метода '{method}'"), span)),
                }
            }
            other => Err(VmError::new(format!("'{}' не является функцией", other.type_name()), span)),
        }
    }

    fn push_call_frame(
        &mut self,
        closure: Rc<Closure>,
        this: Option<Value>,
        owner: Option<Rc<ClassDef>>,
        args: &[Value],
        span: Span,
    ) -> Result<(), VmError> {
        if self.frames.len() >= MAX_CALL_DEPTH {
            return Err(VmError::new("переполнение стека вызовов", span));
        }
        let base = self.stack.len();
        self.stack.push(this.unwrap_or(Value::Undefined));
        self.bind_args(&closure.proto, args);
        self.frames.push(CallFrame::new(closure, base, owner, Some(span)));
        Ok(())
    }

    fn call_closure_sync(
        &mut self,
        closure: Rc<Closure>,
        this: Option<Value>,
        owner: Option<Rc<ClassDef>>,
        args: &[Value],
        span: Span,
    ) -> Result<Value, VmError> {
        stacker::maybe_grow(STACK_RED_ZONE, STACK_GROW_SIZE, || {
            let target_depth = self.frames.len();
            let stack_len = self.stack.len();
            let handlers_len = self.handlers.len();
            let result =
                self.push_call_frame(closure, this, owner, args, span).and_then(|_| self.run_to_depth(target_depth));
            if let Err(e) = result {
                self.close_upvalues(stack_len);
                self.frames.truncate(target_depth);
                self.stack.truncate(stack_len);
                self.handlers.truncate(handlers_len);
                return Err(e);
            }
            Ok(self.pop())
        })
    }

    pub(crate) fn spawn_async(
        &mut self,
        closure: Rc<Closure>,
        this: Option<Value>,
        owner: Option<Rc<ClassDef>>,
        args: Vec<Value>,
    ) -> Value {
        let (promise, _resolve, _reject) = crate::promise::make_pending_promise();
        let outer_state = match &promise {
            Value::Promise { state } => Rc::clone(state),
            _ => unreachable!(),
        };
        let coroutine = Rc::new(RefCell::new(GenState {
            closure,
            owner,
            started: false,
            running: false,
            completed: false,
            stack: Vec::new(),
            frames: Vec::new(),
            handlers: Vec::new(),
            open_upvalues: Vec::new(),
            this: this.unwrap_or(Value::Undefined),
            args,
            delegate: None,
        }));
        let span = Span { start: 0, end: 0 };
        if let Err(e) = self.drive_async(&coroutine, &outer_state, GenInput::Send(Value::Undefined), span) {
            let value = match e.thrown {
                Some(val) => *val,
                None => self.error_object(e.message),
            };
            let _ = Vm::settle_promise(&outer_state, CapKind::Reject, value, self, span);
        }
        promise
    }

    fn drive_async(
        &mut self,
        coroutine: &Rc<RefCell<GenState>>,
        outer: &Rc<RefCell<PromiseState>>,
        input: GenInput,
        span: Span,
    ) -> Result<(), VmError> {
        match self.step_coroutine(coroutine, input, span) {
            Ok(CoOutcome::Awaited(value)) => {
                self.schedule_async_resume(coroutine, outer, &value);
                Ok(())
            }
            Ok(CoOutcome::Yielded(value) | CoOutcome::Done(value)) => {
                Vm::settle_promise(outer, CapKind::Resolve, value, self, span)
            }
            Err(e) => match e.thrown {
                Some(value) => Vm::settle_promise(outer, CapKind::Reject, *value, self, span),
                None => Err(e),
            },
        }
    }

    fn schedule_async_resume(
        &mut self,
        coroutine: &Rc<RefCell<GenState>>,
        outer: &Rc<RefCell<PromiseState>>,
        awaited: &Value,
    ) {
        let make = |is_throw| Value::AsyncResume { coroutine: Rc::clone(coroutine), outer: Rc::clone(outer), is_throw };
        let Value::Promise { state } = awaited else {
            self.enqueue_resume(make(false), awaited.clone());
            return;
        };
        let snapshot = state.borrow().clone();
        match snapshot {
            PromiseState::Fulfilled(value) => self.enqueue_resume(make(false), value),
            PromiseState::Rejected(value) => self.enqueue_resume(make(true), value),
            PromiseState::Pending { .. } => {
                if let PromiseState::Pending { on_resolve, on_reject } = &mut *state.borrow_mut() {
                    on_resolve.push(make(false));
                    on_reject.push(make(true));
                }
            }
        }
    }

    fn enqueue_resume(&mut self, resume: Value, value: Value) {
        self.enqueue_microtask(
            vec![resume.clone(), value.clone()],
            Box::new(move |vm, sp| vm.call_value(resume, None, &[value], sp).map(|_| ())),
        );
    }

    pub(crate) fn error_object(&self, message: String) -> Value {
        let mut map = ObjMap::new();
        map.insert("name".to_string(), Value::string(ERROR_NAME));
        map.insert("message".to_string(), Value::string(message));
        self.gc_object(map)
    }

    pub(crate) fn call_builtin_value(&mut self, name: &str, args: Vec<Value>, span: Span) -> Result<Value, VmError> {
        if name == "СловоПацана" {
            return self.promise_construct(args, span);
        }
        if let Some(method) = name.strip_prefix("СловоПацана.") {
            return crate::promise::call_promise_static(self, method, args, span);
        }
        if let Some(res) = self.try_call_timer_builtin(name, &args, span) {
            return res;
        }
        if crate::bridge::is_host_callback(name) {
            return crate::bridge::call_host_callback(self, name, args, span);
        }
        if crate::bridge::is_bridged_call(name) {
            return crate::bridge::call_bridged(self, name, args, span);
        }
        builtins::call_builtin(&mut *self.out, name, args, span)
    }

    fn promise_construct(&mut self, args: Vec<Value>, span: Span) -> Result<Value, VmError> {
        let executor = args.into_iter().next().unwrap_or(Value::Undefined);
        if !matches!(executor, Value::Function(_) | Value::Builtin(_)) {
            return Err(VmError::new("'СловоПацана' ожидает функцию-исполнитель", span));
        }
        let (promise, resolve, reject) = crate::promise::make_pending_promise();
        if let Err(e) = self.call_value(executor, None, &[resolve, reject.clone()], span) {
            match e.thrown {
                Some(val) => {
                    self.call_value(reject, None, &[*val], span)?;
                }
                None => return Err(e),
            }
        }
        Ok(promise)
    }

    fn try_call_timer_builtin(&mut self, name: &str, args: &[Value], span: Span) -> Option<Result<Value, VmError>> {
        match name {
            "чутка" => Some(self.builtin_schedule_timeout(args, span)),
            "отменаЧутки" | "отменаИнтервала" => Some(self.builtin_cancel_timer(args, span)),
            "интервал" => Some(self.builtin_schedule_interval(args, span)),
            "сразу" => Some(self.builtin_queue_microtask(args, span, false)),
            "наСледующемТике" => Some(self.builtin_queue_microtask(args, span, true)),
            "подождать" => Some(self.builtin_wait_promise(args, span)),
            "сОчередить" => Some(self.builtin_queue_microtask_promise(args, span)),
            _ => None,
        }
    }

    fn builtin_schedule_timeout(&mut self, args: &[Value], span: Span) -> Result<Value, VmError> {
        let cb = timer_callback(args.first().cloned(), "чутка", span)?;
        let ms = parse_delay_ms(args.get(1).cloned(), "чутка", span)?;
        let signal = crate::abort::signal_from_options(args.get(2), "чутка", "третий", span)?;
        if crate::abort::is_aborted(signal.as_ref()) {
            return Ok(Value::Number(0.0));
        }
        let id = self.macrotasks.schedule(
            std::time::Duration::from_millis(ms),
            vec![cb.clone()],
            Box::new(move |vm, sp| {
                if let Err(e) = vm.call_value(cb, None, &[], sp) {
                    report_async_error("чутка", &e);
                }
                Ok(())
            }),
        );
        if let Some(state) = &signal {
            crate::abort::cancel_timer_on_abort(state, id);
        }
        Ok(Value::Number(id as f64))
    }

    fn builtin_cancel_timer(&mut self, args: &[Value], span: Span) -> Result<Value, VmError> {
        match args.first() {
            Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 => self.macrotasks.cancel(*n as u64),
            Some(Value::Undefined) | None => return Ok(Value::Undefined),
            Some(other) => {
                return Err(VmError::new(
                    format!("Идентификатор таймера должен быть числом, получено '{}'", other.type_name()),
                    span,
                ));
            }
        }
        Ok(Value::Undefined)
    }

    fn builtin_schedule_interval(&mut self, args: &[Value], span: Span) -> Result<Value, VmError> {
        let cb = timer_callback(args.first().cloned(), "интервал", span)?;
        let ms = parse_delay_ms(args.get(1).cloned(), "интервал", span)?;
        let signal = crate::abort::signal_from_options(args.get(2), "интервал", "третий", span)?;
        if crate::abort::is_aborted(signal.as_ref()) {
            return Ok(Value::Number(0.0));
        }
        let id = self.macrotasks.allocate_id();
        self.schedule_interval_tick(id, ms, cb);
        if let Some(state) = &signal {
            crate::abort::cancel_timer_on_abort(state, id);
        }
        Ok(Value::Number(id as f64))
    }

    fn schedule_interval_tick(&mut self, id: u64, ms: u64, cb: Value) {
        let cb_clone = cb.clone();
        self.macrotasks.schedule_with_id(
            id,
            std::time::Duration::from_millis(ms),
            vec![cb.clone()],
            Box::new(move |vm, sp| {
                if let Err(e) = vm.call_value(cb_clone, None, &[], sp) {
                    report_async_error("интервал", &e);
                }
                if !vm.macrotasks.cancelled.contains(&id) {
                    vm.schedule_interval_tick(id, ms, cb);
                }
                Ok(())
            }),
        );
    }

    fn builtin_queue_microtask(&mut self, args: &[Value], span: Span, front: bool) -> Result<Value, VmError> {
        let name = if front { "наСледующемТике" } else { "сразу" };
        let cb = timer_callback(args.first().cloned(), name, span)?;
        let task = Microtask {
            roots: vec![cb.clone()],
            run: Box::new(move |vm, sp| vm.call_value(cb, None, &[], sp).map(|_| ())),
        };
        if front {
            self.microtasks.push_front(task);
        } else {
            self.microtasks.push_back(task);
        }
        Ok(Value::Undefined)
    }

    fn builtin_queue_microtask_promise(&mut self, args: &[Value], span: Span) -> Result<Value, VmError> {
        let cb = timer_callback(args.first().cloned(), "сОчередить", span)?;
        self.enqueue_microtask(
            vec![cb.clone()],
            Box::new(move |vm, sp| {
                if let Err(e) = vm.call_value(cb, None, &[], sp) {
                    report_async_error("сОчередить", &e);
                }
                Ok(())
            }),
        );
        Ok(Value::Undefined)
    }

    fn builtin_wait_promise(&mut self, args: &[Value], span: Span) -> Result<Value, VmError> {
        let ms = parse_delay_ms(args.first().cloned(), "подождать", span)?;
        let signal = crate::abort::signal_from_options(args.get(1), "подождать", "второй", span)?;
        let (promise, resolve_cap, reject_cap) = crate::promise::make_pending_promise();
        if let Some(state) = signal.as_ref().filter(|state| state.borrow().aborted) {
            crate::abort::reject_wait_now(self, state, reject_cap);
            return Ok(promise);
        }
        let id = self.macrotasks.schedule(
            std::time::Duration::from_millis(ms),
            vec![promise.clone(), resolve_cap.clone()],
            Box::new(move |vm, sp| {
                if let Value::PromiseCapability { state, kind } = resolve_cap {
                    let _ = Vm::settle_promise(&state, kind, Value::Undefined, vm, sp);
                }
                Ok(())
            }),
        );
        if let Some(state) = &signal {
            crate::abort::reject_wait_on_abort(state, reject_cap, id);
        }
        Ok(promise)
    }

    pub(crate) fn load_module_exports(&mut self, source: &str, span: Span) -> Result<Rc<ModuleExports>, VmError> {
        self.load_module(source, span)
    }

    fn make_generator(
        &self,
        closure: Rc<Closure>,
        this: Value,
        owner: Option<Rc<ClassDef>>,
        args: Vec<Value>,
    ) -> Value {
        let genrc = GenState {
            closure,
            owner,
            started: false,
            running: false,
            completed: false,
            stack: Vec::new(),
            frames: Vec::new(),
            handlers: Vec::new(),
            open_upvalues: Vec::new(),
            this,
            args,
            delegate: None,
        };
        Value::Generator(Rc::new(RefCell::new(genrc)))
    }

    fn close_for_iter(&mut self, rc: &Rc<RefCell<crate::value::ForIter>>, span: Span) -> Result<(), VmError> {
        if matches!(*rc.borrow(), ForIter::Values { .. }) {
            return Ok(());
        }
        let handle =
            std::mem::replace(&mut *rc.borrow_mut(), crate::value::ForIter::Values { values: Vec::new(), index: 0 });
        match handle {
            crate::value::ForIter::Values { .. } => {}
            crate::value::ForIter::Generator(genrc) => {
                if !genrc.borrow().completed {
                    self.gen_return(&genrc, Value::Undefined, span)?;
                }
            }
            crate::value::ForIter::User { iterator, is_async, done } => {
                if !done {
                    let method = self.get_property(&iterator, "вернуть", span)?;
                    if !matches!(method, Value::Undefined | Value::Null) {
                        let result = self.call_value(method, Some(iterator), &[], span)?;
                        if is_async {
                            self.do_await(result, span)?;
                        }
                    }
                }
            }
            crate::value::ForIter::Host { iterator, done } => {
                if !done {
                    crate::bridge::close_host_iterator(self, &iterator, span)?;
                }
            }
        }
        Ok(())
    }

    fn step_result(&mut self, result: &Value, span: Span) -> Result<Option<Value>, VmError> {
        if !matches!(result, Value::Object(_)) {
            return Err(VmError::new(
                format!("Результат 'следующий' должен быть объектом, получено '{}'", result.type_name()),
                span,
            ));
        }
        if self.get_property(result, "готово", span)?.is_truthy() {
            return Ok(None);
        }
        self.get_property(result, "значение", span).map(Some)
    }

    fn for_iter_next(&mut self, rc: &Rc<RefCell<crate::value::ForIter>>, span: Span) -> Result<Option<Value>, VmError> {
        let user = match &*rc.borrow() {
            crate::value::ForIter::User { iterator, is_async, done } => Some((iterator.clone(), *is_async, *done)),
            _ => None,
        };
        if let Some((iterator, is_async, done)) = user {
            if done {
                return Ok(None);
            }
            let result = self
                .get_property(&iterator, "следующий", span)
                .and_then(|next_fn| self.call_value(next_fn, Some(iterator), &[], span));
            let result = match (result, is_async) {
                (Ok(result), true) => self.do_await(result, span),
                (result, _) => result,
            };
            let step = result.and_then(|result| self.step_result(&result, span));
            if !matches!(step, Ok(Some(_)))
                && let crate::value::ForIter::User { done, .. } = &mut *rc.borrow_mut()
            {
                *done = true;
            }
            return step;
        }
        let host = match &*rc.borrow() {
            crate::value::ForIter::Host { iterator, done } => Some((iterator.clone(), *done)),
            _ => None,
        };
        if let Some((iterator, done)) = host {
            if done {
                return Ok(None);
            }
            let step = crate::bridge::call_host_method(self, &iterator, "следующий", Vec::new(), span)
                .and_then(|result| self.step_result(&result, span));
            if !matches!(step, Ok(Some(_)))
                && let crate::value::ForIter::Host { done, .. } = &mut *rc.borrow_mut()
            {
                *done = true;
            }
            return step;
        }
        let genrc = match &mut *rc.borrow_mut() {
            crate::value::ForIter::Values { values, index } => {
                if *index < values.len() {
                    let v = values[*index].clone();
                    *index += 1;
                    return Ok(Some(v));
                }
                return Ok(None);
            }
            crate::value::ForIter::Generator(genrc) => Rc::clone(genrc),
            _ => return Ok(None),
        };
        if genrc.borrow().completed {
            return Ok(None);
        }
        let result = self.gen_next(&genrc, Value::Undefined, span)?;
        match result {
            Value::Object(map) => {
                let done = matches!(map.borrow().get("готово"), Some(Value::Bool(true)));
                if done {
                    Ok(None)
                } else {
                    Ok(Some(map.borrow().get("значение").cloned().unwrap_or(Value::Undefined)))
                }
            }
            _ => Ok(None),
        }
    }

    fn for_iter_invoke(
        &mut self,
        rc: &Rc<RefCell<crate::value::ForIter>>,
        name: &str,
        span: Span,
    ) -> Result<Value, VmError> {
        match name {
            "следующий" | "next" => match self.for_iter_next(rc, span)? {
                Some(v) => Ok(iter_result_pair(v, false)),
                None => Ok(iter_result_pair(Value::Undefined, true)),
            },
            other if other == well_known_iterator_key() => Ok(Value::ForIter(Rc::clone(rc))),
            other => Err(VmError::new(format!("у итератора нет метода '{other}'"), span)),
        }
    }

    fn drain_for_iter(&mut self, rc: &Rc<RefCell<crate::value::ForIter>>, span: Span) -> Result<Vec<Value>, VmError> {
        let mut out = Vec::new();
        while let Some(v) = self.for_iter_next(rc, span)? {
            out.push(v);
        }
        Ok(out)
    }

    fn drain_generator(&mut self, genrc: &Rc<RefCell<GenState>>, span: Span) -> Result<Vec<Value>, VmError> {
        if genrc.borrow().closure.proto.is_async {
            return Err(VmError::new("Асинхронный генератор нельзя итерировать синхронно (используй 'го жди')", span));
        }
        let mut out = Vec::new();
        loop {
            if genrc.borrow().completed {
                break;
            }
            match self.step_generator(genrc, GenInput::Send(Value::Undefined), span)? {
                GenOutcome::Yielded(v) => out.push(v),
                GenOutcome::Done(_) => break,
            }
        }
        Ok(out)
    }

    fn gen_iter_result(&self, value: Value, done: bool) -> Value {
        let mut map = ObjMap::new();
        map.insert("значение".to_string(), value);
        map.insert("готово".to_string(), Value::Bool(done));
        self.gc_object(map)
    }

    fn async_gen_promise(&mut self, outcome: Result<Value, VmError>) -> Result<Value, VmError> {
        match outcome {
            Ok(v) => Ok(crate::promise::make_fulfilled_promise(v)),
            Err(e) => match e.thrown {
                Some(val) => Ok(crate::promise::make_rejected_promise(*val)),
                None => Err(e),
            },
        }
    }

    pub(crate) fn gen_next(
        &mut self,
        genrc: &Rc<RefCell<GenState>>,
        sent: Value,
        span: Span,
    ) -> Result<Value, VmError> {
        if genrc.borrow().completed {
            return Ok(self.gen_iter_result(Value::Undefined, true));
        }
        match self.step_generator(genrc, GenInput::Send(sent), span)? {
            GenOutcome::Yielded(v) => Ok(self.gen_iter_result(v, false)),
            GenOutcome::Done(v) => Ok(self.gen_iter_result(v, true)),
        }
    }

    pub(crate) fn gen_return(
        &mut self,
        genrc: &Rc<RefCell<GenState>>,
        value: Value,
        span: Span,
    ) -> Result<Value, VmError> {
        if genrc.borrow().completed {
            return Ok(self.gen_iter_result(value, true));
        }
        match self.step_generator(genrc, GenInput::Return(value), span)? {
            GenOutcome::Yielded(v) => Ok(self.gen_iter_result(v, false)),
            GenOutcome::Done(v) => Ok(self.gen_iter_result(v, true)),
        }
    }

    fn gen_throw(&mut self, genrc: &Rc<RefCell<GenState>>, value: Value, span: Span) -> Result<Value, VmError> {
        if genrc.borrow().completed {
            return Err(VmError::thrown(value, span));
        }
        match self.step_generator(genrc, GenInput::Throw(value), span)? {
            GenOutcome::Yielded(v) => Ok(self.gen_iter_result(v, false)),
            GenOutcome::Done(v) => Ok(self.gen_iter_result(v, true)),
        }
    }

    fn step_generator(
        &mut self,
        genrc: &Rc<RefCell<GenState>>,
        input: GenInput,
        span: Span,
    ) -> Result<GenOutcome, VmError> {
        if genrc.borrow().running {
            return Err(VmError::new("Итератор уже выполняется", span));
        }
        let mut input = input;
        loop {
            match self.step_coroutine(genrc, input, span)? {
                CoOutcome::Awaited(value) => match self.do_await(value, span) {
                    Ok(v) => input = GenInput::Send(v),
                    Err(e) => match e.thrown {
                        Some(thrown) => input = GenInput::Throw(*thrown),
                        None => return Err(e),
                    },
                },
                CoOutcome::Yielded(v) => return Ok(GenOutcome::Yielded(v)),
                CoOutcome::Done(v) => return Ok(GenOutcome::Done(v)),
            }
        }
    }

    fn step_coroutine(
        &mut self,
        genrc: &Rc<RefCell<GenState>>,
        input: GenInput,
        span: Span,
    ) -> Result<CoOutcome, VmError> {
        if genrc.borrow().delegate.is_some() {
            return self.step_delegate(genrc, input, span).map(|o| match o {
                GenOutcome::Yielded(v) => CoOutcome::Yielded(v),
                GenOutcome::Done(v) => CoOutcome::Done(v),
            });
        }

        self.park_open_upvalues();
        let saved_stack = std::mem::take(&mut self.stack);
        let saved_frames = std::mem::take(&mut self.frames);
        let saved_handlers = std::mem::take(&mut self.handlers);
        let saved_upvalues = std::mem::take(&mut self.open_upvalues);
        let saved_floor = self.region_floor;
        let saved_yield = self.gen_yield.take();

        let started = genrc.borrow().started;
        {
            let mut g = genrc.borrow_mut();
            self.stack = std::mem::take(&mut g.stack);
            self.frames = std::mem::take(&mut g.frames);
            self.handlers = std::mem::take(&mut g.handlers);
            self.open_upvalues = std::mem::take(&mut g.open_upvalues);
        }
        self.unpark_open_upvalues();
        if let Some(frame) = self.frames.first_mut() {
            frame.call_site = Some(span);
        }

        let mut pending = PendingInject::None;
        if !started {
            let (closure, this, owner, args) = {
                let g = genrc.borrow();
                (Rc::clone(&g.closure), g.this.clone(), g.owner.clone(), g.args.clone())
            };
            genrc.borrow_mut().started = true;
            let r = self.push_call_frame(closure, Some(this), owner, &args, span);
            if let Err(e) = r {
                self.restore_main(saved_stack, saved_frames, saved_handlers, saved_upvalues, saved_floor, saved_yield);
                return Err(e);
            }
            match input {
                GenInput::Send(_) => {}
                GenInput::Return(v) => pending = PendingInject::Return(v),
                GenInput::Throw(v) => pending = PendingInject::Throw(v),
            }
        } else {
            match input {
                GenInput::Send(v) => self.stack.push(v),
                GenInput::Return(v) => pending = PendingInject::Return(v),
                GenInput::Throw(v) => pending = PendingInject::Throw(v),
            }
        }

        self.region_floor = 0;
        self.coroutine_depth += 1;
        genrc.borrow_mut().running = true;
        let outcome = self.run_generator(&mut pending, span);
        genrc.borrow_mut().running = false;
        self.coroutine_depth -= 1;

        self.park_open_upvalues();
        {
            let mut g = genrc.borrow_mut();
            g.stack = std::mem::take(&mut self.stack);
            g.frames = std::mem::take(&mut self.frames);
            g.handlers = std::mem::take(&mut self.handlers);
            g.open_upvalues = std::mem::take(&mut self.open_upvalues);
        }
        self.restore_main(saved_stack, saved_frames, saved_handlers, saved_upvalues, saved_floor, saved_yield);

        match outcome {
            GenRun::Yielded(v) => Ok(CoOutcome::Yielded(v)),
            GenRun::Awaited(v) => Ok(CoOutcome::Awaited(v)),
            GenRun::Done(v) => {
                genrc.borrow_mut().completed = true;
                Ok(CoOutcome::Done(v))
            }
            GenRun::Threw(e) => {
                genrc.borrow_mut().completed = true;
                Err(e)
            }
            GenRun::Delegate(iterable) => {
                genrc.borrow_mut().completed = false;
                self.begin_delegate(genrc, iterable, span)?;
                self.step_delegate(genrc, GenInput::Send(Value::Undefined), span).map(|o| match o {
                    GenOutcome::Yielded(v) => CoOutcome::Yielded(v),
                    GenOutcome::Done(v) => CoOutcome::Done(v),
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn restore_main(
        &mut self,
        stack: Vec<Value>,
        frames: Vec<CallFrame>,
        handlers: Vec<Handler>,
        upvalues: Vec<Upvalue>,
        floor: usize,
        yield_slot: Option<Value>,
    ) {
        self.stack = stack;
        self.frames = frames;
        self.handlers = handlers;
        self.open_upvalues = upvalues;
        self.region_floor = floor;
        self.gen_yield = yield_slot;
        self.unpark_open_upvalues();
    }

    fn park_open_upvalues(&self) {
        for uv in &self.open_upvalues {
            let slot = match &*uv.borrow() {
                UpvalueState::Open(slot) => *slot,
                _ => continue,
            };
            let value = self.stack.get(slot).cloned().unwrap_or(Value::Undefined);
            *uv.borrow_mut() = UpvalueState::Parked { slot, value };
        }
    }

    fn unpark_open_upvalues(&mut self) {
        for uv in &self.open_upvalues {
            let mut state = uv.borrow_mut();
            if let UpvalueState::Parked { slot, value } = &*state {
                let slot = *slot;
                if let Some(local) = self.stack.get_mut(slot) {
                    *local = value.clone();
                }
                *state = UpvalueState::Open(slot);
            }
        }
    }

    fn run_generator(&mut self, pending: &mut PendingInject, span: Span) -> GenRun {
        match std::mem::replace(pending, PendingInject::None) {
            PendingInject::None => {}
            PendingInject::Throw(v) => {
                if let Some(step) = self.gen_unwind_throw(VmError::thrown(v, span)) {
                    return step;
                }
            }
            PendingInject::Return(v) => {
                if let Some(step) = self.gen_unwind_return(v, span) {
                    return step;
                }
            }
        }
        loop {
            if self.frames.is_empty() {
                let result = self.stack.pop().unwrap_or(Value::Undefined);
                return GenRun::Done(result);
            }
            let frame_idx = self.frames.len() - 1;
            let closure = Rc::clone(&self.frames[frame_idx].closure);
            let chunk = &closure.proto.chunk;
            let ip = self.frames[frame_idx].ip;
            let op = chunk.code[ip];
            let op_span = chunk.spans[ip];

            if matches!(op, Op::Return) && frame_idx == 0 {
                let result = self.stack.pop().unwrap_or(Value::Undefined);
                let frame = self.frames.pop().unwrap();
                self.close_upvalues(frame.base);
                self.stack.truncate(frame.base);
                return GenRun::Done(result);
            }

            self.frames[frame_idx].ip = ip + 1;
            let base = self.frames[frame_idx].base;

            match self.exec_op(op, op_span, frame_idx, base, &closure, chunk, ip) {
                Ok(Step::Continue) => {}
                Ok(Step::Done) => {
                    let result = self.stack.pop().unwrap_or(Value::Undefined);
                    return GenRun::Done(result);
                }
                Ok(Step::Yield(v)) => return GenRun::Yielded(v),
                Ok(Step::Await(v)) => return GenRun::Awaited(v),
                Ok(Step::YieldDelegate(it)) => return GenRun::Delegate(it),
                Err(error) => {
                    if let Some(ret) = error.thrown.as_deref().and_then(as_return_token) {
                        if let Some(step) = self.gen_unwind_return(ret, error.span) {
                            return step;
                        }
                    } else if let Some(step) = self.gen_unwind_throw(error) {
                        return step;
                    }
                }
            }
        }
    }

    fn gen_unwind_throw(&mut self, error: VmError) -> Option<GenRun> {
        let Err(mut error) = self.unwind_to_handler_above(error, 0) else { return None };
        let explicitly_thrown = error.thrown.is_some();
        if let Some(value) = error.thrown.take() {
            self.stack.push(*value);
        }
        for iterator in self.for_iters_in(0, self.stack.len()) {
            let _ = self.close_for_iter(&iterator, error.span);
        }
        if explicitly_thrown {
            error = error.with_thrown(self.pop());
        }
        Some(GenRun::Threw(error))
    }

    fn gen_unwind_return(&mut self, value: Value, span: Span) -> Option<GenRun> {
        // Keep the return value live while iterator hooks execute user code.
        self.stack.push(value);
        loop {
            let handler = self.handlers.pop();
            if handler.as_ref().is_some_and(|h| h.frame_len > self.frames.len()) {
                continue;
            }
            let cutoff = handler.as_ref().map_or(0, |h| h.stack_len);
            let mut failure = None;
            for iterator in self.for_iters_in(cutoff, self.stack.len()) {
                if let Err(mut error) = self.close_for_iter(&iterator, span)
                    && failure.is_none()
                {
                    self.attach_stack(&mut error);
                    let explicitly_thrown = error.thrown.is_some();
                    if let Some(thrown) = error.thrown.take() {
                        self.stack.push(*thrown);
                    }
                    failure = Some((error, explicitly_thrown));
                }
            }
            let error = failure.map(|(error, thrown)| if thrown { error.with_thrown(self.pop()) } else { error });
            if let Some(handler) = handler {
                if let Some(error) = error {
                    self.pop();
                    self.enter_handler(&handler, error);
                    return None;
                }
                if handler.is_finally {
                    let result = self.pop();
                    let token = self.make_return_token(result);
                    self.enter_handler(&handler, VmError::new("", span).with_thrown(token));
                    return None;
                }
                // A return skips catch unless an iterator hook threw.
                continue;
            }
            let value = self.pop();
            self.close_upvalues(0);
            self.frames.clear();
            self.stack.clear();
            return Some(error.map_or(GenRun::Done(value), GenRun::Threw));
        }
    }

    fn make_return_token(&self, value: Value) -> Value {
        let mut map = ObjMap::new();
        map.insert(GEN_RETURN_TAG.to_string(), value);
        self.gc_object(map)
    }

    fn iterate_values(&mut self, src: &Value, span: Span) -> Result<Vec<Value>, VmError> {
        if let Value::Host(iv) = src {
            let iv = iv.clone();
            return crate::bridge::host_iterate(self, &iv, span);
        }
        if let Value::ForIter(rc) = src {
            let rc = Rc::clone(rc);
            return self.drain_for_iter(&rc, span);
        }
        if let Some(values) = self.user_iterator_values(src, span)? {
            return Ok(values);
        }
        for_of_values(src, span)
    }

    fn user_iterator(&mut self, src: &Value, span: Span) -> Result<Option<Value>, VmError> {
        if !matches!(src, Value::Object(_)) {
            return Ok(None);
        }
        let method = self.get_property(src, &well_known_iterator_key(), span)?;
        if matches!(method, Value::Undefined | Value::Null) {
            return Ok(None);
        }
        self.call_value(method, Some(src.clone()), &[], span).map(Some)
    }

    fn async_user_iterator(&mut self, src: &Value, span: Span) -> Result<Option<Value>, VmError> {
        if !matches!(src, Value::Object(_)) {
            return Ok(None);
        }
        let method = self.get_property(src, &well_known_async_iterator_key(), span)?;
        if matches!(method, Value::Undefined | Value::Null) {
            return Ok(None);
        }
        self.call_value(method, Some(src.clone()), &[], span).map(Some)
    }

    fn user_iterator_values(&mut self, src: &Value, span: Span) -> Result<Option<Vec<Value>>, VmError> {
        let Some(iterator) = self.user_iterator(src, span)? else {
            return Ok(None);
        };
        let rc = Self::sync_iterator(iterator, span)?;
        self.drain_for_iter(&rc, span).map(Some)
    }

    fn sync_iterator(iterator: Value, span: Span) -> Result<Rc<RefCell<ForIter>>, VmError> {
        let handle = match iterator {
            Value::Generator(genrc) => {
                if genrc.borrow().closure.proto.is_async {
                    return Err(VmError::new(
                        "Асинхронный генератор нельзя итерировать синхронно (используй 'го жди')",
                        span,
                    ));
                }
                ForIter::Generator(genrc)
            }
            Value::ForIter(rc) => return Ok(rc),
            Value::Host(iterator @ yps_interpreter::value::Value::Iterator(_)) => {
                ForIter::Host { iterator, done: false }
            }
            iterator => ForIter::User { iterator, is_async: false, done: false },
        };
        Ok(Rc::new(RefCell::new(handle)))
    }

    fn begin_delegate(&mut self, genrc: &Rc<RefCell<GenState>>, iterable: Value, span: Span) -> Result<(), VmError> {
        let delegate = match iterable {
            Value::Generator(inner) => crate::value::Delegate::Generator(inner),
            other => {
                let values = self.iterate_values(&other, span)?;
                crate::value::Delegate::Values { values, index: 0 }
            }
        };
        genrc.borrow_mut().delegate = Some(delegate);
        Ok(())
    }

    fn step_delegate(
        &mut self,
        genrc: &Rc<RefCell<GenState>>,
        input: GenInput,
        span: Span,
    ) -> Result<GenOutcome, VmError> {
        let inner = match genrc.borrow_mut().delegate.take() {
            Some(d) => d,
            None => return Err(VmError::new("делегирование без итератора", span)),
        };
        match inner {
            crate::value::Delegate::Generator(inner_gen) => {
                let (kind, arg) = match input {
                    GenInput::Send(v) => (DelegateKind::Send, v),
                    GenInput::Return(v) => (DelegateKind::Return, v),
                    GenInput::Throw(v) => (DelegateKind::Throw, v),
                };
                let result = match kind {
                    DelegateKind::Send => self.step_generator(&inner_gen, GenInput::Send(arg.clone()), span),
                    DelegateKind::Return => self.step_generator(&inner_gen, GenInput::Return(arg.clone()), span),
                    DelegateKind::Throw => self.step_generator(&inner_gen, GenInput::Throw(arg.clone()), span),
                };
                match result {
                    Ok(GenOutcome::Yielded(v)) => {
                        genrc.borrow_mut().delegate = Some(crate::value::Delegate::Generator(inner_gen));
                        Ok(GenOutcome::Yielded(v))
                    }
                    Ok(GenOutcome::Done(ret)) => {
                        genrc.borrow_mut().delegate = None;
                        match kind {
                            DelegateKind::Send => self.step_generator(genrc, GenInput::Send(ret), span),
                            DelegateKind::Return => self.step_generator(genrc, GenInput::Return(arg), span),
                            DelegateKind::Throw => self.step_generator(genrc, GenInput::Throw(arg), span),
                        }
                    }
                    Err(e) => {
                        genrc.borrow_mut().delegate = None;
                        Err(e)
                    }
                }
            }
            crate::value::Delegate::Values { values, mut index } => match input {
                GenInput::Send(_) => {
                    if index < values.len() {
                        let v = values[index].clone();
                        index += 1;
                        genrc.borrow_mut().delegate = Some(crate::value::Delegate::Values { values, index });
                        Ok(GenOutcome::Yielded(v))
                    } else {
                        genrc.borrow_mut().delegate = None;
                        self.step_generator(genrc, GenInput::Send(Value::Undefined), span)
                    }
                }
                GenInput::Return(v) => {
                    genrc.borrow_mut().delegate = None;
                    self.step_generator(genrc, GenInput::Return(v), span)
                }
                GenInput::Throw(v) => {
                    genrc.borrow_mut().delegate = None;
                    self.step_generator(genrc, GenInput::Throw(v), span)
                }
            },
        }
    }

    fn build_class(&mut self, chunk: &crate::chunk::Chunk, idx: u32, span: Span) -> Result<(), VmError> {
        let blueprint: Rc<ClassBlueprint> = match &chunk.constants[idx as usize] {
            Constant::Class(b) => Rc::clone(b),
            _ => return Err(VmError::new("BuildClass ожидает чертёж класса", span)),
        };

        let class_decorators = self.pop_decorators(blueprint.class_decorator_count as usize);
        let mut member_decorators: Vec<Vec<Value>> = Vec::with_capacity(blueprint.members.len());
        for desc in blueprint.members.iter().rev() {
            member_decorators.push(self.pop_decorators(desc.decorator_count as usize));
        }
        member_decorators.reverse();

        let value_count =
            blueprint.members.iter().filter(|m| m.has_value).count() + usize::from(blueprint.has_constructor);
        let mut values: Vec<Value> = self.pop_args(value_count);
        let mut it = values.drain(..);

        let parent = if blueprint.has_parent {
            match self.pop() {
                Value::Class(c) => Some(c),
                other => {
                    return Err(VmError::new(
                        format!("Родительский класс должен быть классом, получено '{}'", other.type_name()),
                        span,
                    ));
                }
            }
        } else {
            None
        };

        let constructor = if blueprint.has_constructor {
            match it.next() {
                Some(Value::Function(c)) => Some(c),
                _ => None,
            }
        } else {
            None
        };

        let raw_values: Vec<Option<Value>> =
            blueprint.members.iter().map(|d| if d.has_value { it.next() } else { None }).collect();
        drop(it);
        drop(values);

        let mut members = ClassMembers::default();
        let mut static_inits: Vec<StaticInit> = Vec::new();
        for (i, desc) in blueprint.members.iter().enumerate() {
            let decs = &member_decorators[i];
            let raw = raw_values[i].clone();
            let kind_label = decorator_kind_label(desc.kind);
            match desc.kind {
                MemberKind::Method
                | MemberKind::Getter
                | MemberKind::Setter
                | MemberKind::StaticMethod
                | MemberKind::StaticGetter
                | MemberKind::StaticSetter => {
                    let mut current = raw.unwrap();
                    if !decs.is_empty() {
                        current = self.apply_member_decorators(current, decs, kind_label, desc, span)?;
                    }
                    let closure = match current {
                        Value::Function(c) => c,
                        other => {
                            return Err(VmError::new(
                                format!(
                                    "Декоратор '{}' должен вернуть функцию, получено '{}'",
                                    desc.name,
                                    other.type_name()
                                ),
                                span,
                            ));
                        }
                    };
                    match desc.kind {
                        MemberKind::Method => members.methods.push((desc.name.clone(), closure)),
                        MemberKind::Getter => members.getters.push((desc.name.clone(), closure)),
                        MemberKind::Setter => members.setters.push((desc.name.clone(), closure)),
                        MemberKind::StaticMethod => members.static_methods.push((desc.name.clone(), closure)),
                        MemberKind::StaticGetter => members.static_getters.push((desc.name.clone(), closure)),
                        MemberKind::StaticSetter => members.static_setters.push((desc.name.clone(), closure)),
                        _ => unreachable!(),
                    }
                }
                MemberKind::Field | MemberKind::StaticField => {
                    let init_closure = match raw {
                        Some(Value::Function(c)) => Some(c),
                        _ => None,
                    };
                    let transform = if decs.is_empty() {
                        None
                    } else {
                        let result = self.apply_member_decorators(Value::Undefined, decs, kind_label, desc, span)?;
                        if matches!(result, Value::Undefined) { None } else { Some(result) }
                    };
                    if matches!(desc.kind, MemberKind::StaticField) {
                        static_inits.push(StaticInit::Field {
                            name: desc.name.clone(),
                            init: init_closure.map(Value::Function),
                            transform,
                        });
                    } else {
                        members.field_inits.push((desc.name.clone(), init_closure, transform));
                    }
                }
                MemberKind::StaticBlock => {
                    static_inits.push(StaticInit::Block { thunk: raw.unwrap() });
                }
            }
        }

        let class_def = Rc::new(ClassDef {
            name: blueprint.name.clone(),
            parent,
            constructor,
            members,
            static_fields: RefCell::new(ObjMap::new()),
            prototype: std::cell::OnceCell::new(),
        });

        let class_this = Value::Class(Rc::clone(&class_def));
        for init in static_inits {
            match init {
                StaticInit::Field { name, init, transform } => {
                    let base = match init {
                        Some(Value::Function(closure)) => self.call_closure_sync(
                            closure,
                            Some(class_this.clone()),
                            Some(Rc::clone(&class_def)),
                            &[],
                            span,
                        )?,
                        _ => Value::Undefined,
                    };
                    let val = match transform {
                        Some(tf) => self.call_value(tf, None, &[base], span)?,
                        None => base,
                    };
                    class_def.static_fields.borrow_mut().insert(name, val);
                }
                StaticInit::Block { thunk } => {
                    if let Value::Function(closure) = thunk {
                        self.call_closure_sync(
                            closure,
                            Some(class_this.clone()),
                            Some(Rc::clone(&class_def)),
                            &[],
                            span,
                        )?;
                    }
                }
            }
        }

        let mut class_value = Value::Class(class_def);
        if !class_decorators.is_empty() {
            class_value = self.apply_class_decorators(class_value, &class_decorators, &blueprint.name, span)?;
        }
        self.stack.push(class_value);
        Ok(())
    }

    fn pop_decorators(&mut self, count: usize) -> Vec<Value> {
        if count == 0 {
            return Vec::new();
        }
        let at = self.stack.len() - count;
        self.stack.split_off(at)
    }

    fn build_decorator_context(&self, kind: &str, name: &str, is_static: bool, is_private: bool) -> Value {
        let mut ctx = ObjMap::new();
        ctx.insert("вид".to_string(), Value::string(kind));
        ctx.insert("имя".to_string(), Value::string(name));
        ctx.insert("статичное".to_string(), Value::Bool(is_static));
        ctx.insert("приватное".to_string(), Value::Bool(is_private));
        self.gc_object(ctx)
    }

    fn apply_member_decorators(
        &mut self,
        value: Value,
        decorators: &[Value],
        kind: &str,
        desc: &crate::chunk::ClassMemberDesc,
        span: Span,
    ) -> Result<Value, VmError> {
        let mut current = value;
        for decorator in decorators.iter().rev() {
            let context = self.build_decorator_context(kind, &desc.name, desc.is_static, desc.is_private);
            let result = self.call_value(decorator.clone(), None, &[current.clone(), context], span)?;
            if !matches!(result, Value::Undefined) {
                current = result;
            }
        }
        Ok(current)
    }

    fn apply_class_decorators(
        &mut self,
        value: Value,
        decorators: &[Value],
        name: &str,
        span: Span,
    ) -> Result<Value, VmError> {
        let mut current = value;
        for decorator in decorators.iter().rev() {
            let context = self.build_decorator_context("класс", name, false, false);
            let result = self.call_value(decorator.clone(), None, &[current.clone(), context], span)?;
            if !matches!(result, Value::Undefined) {
                current = result;
            }
        }
        Ok(current)
    }

    pub(crate) fn call_value(
        &mut self,
        callee: Value,
        this: Option<Value>,
        args: &[Value],
        span: Span,
    ) -> Result<Value, VmError> {
        match callee {
            Value::Function(closure) => {
                if closure.proto.is_generator {
                    Ok(self.make_generator(closure, this.unwrap_or(Value::Undefined), None, args.to_vec()))
                } else if closure.proto.is_async {
                    Ok(self.spawn_async(closure, this, None, args.to_vec()))
                } else {
                    self.call_closure_sync(closure, this, None, args, span)
                }
            }
            Value::Builtin(name) => self.call_builtin_value(&name, args.to_vec(), span),
            Value::Class(_) => self.instantiate(callee, args.to_vec(), span),
            Value::PromiseCapability { state, kind } => {
                let val = args.first().cloned().unwrap_or(Value::Undefined);
                Vm::settle_promise(&state, kind, val, self, span)?;
                Ok(Value::Undefined)
            }
            Value::AsyncResume { coroutine, outer, is_throw } => {
                let val = args.first().cloned().unwrap_or(Value::Undefined);
                let input = if is_throw { GenInput::Throw(val) } else { GenInput::Send(val) };
                self.drive_async(&coroutine, &outer, input, span)?;
                Ok(Value::Undefined)
            }
            Value::PromiseThenHandler { handler, resolve, reject, is_fulfill } => {
                let val = args.first().cloned().unwrap_or(Value::Undefined);
                crate::promise::invoke_handler(self, *handler, val, *resolve, *reject, is_fulfill, span)?;
                Ok(Value::Undefined)
            }
            Value::PromiseFinallyHandler { cb, cap } => {
                let val = args.first().cloned().unwrap_or(Value::Undefined);
                crate::promise::run_finally(self, *cb, *cap, val, span)?;
                Ok(Value::Undefined)
            }
            Value::PromiseAggregateHandler { state, index, role } => {
                let val = args.first().cloned().unwrap_or(Value::Undefined);
                crate::promise::apply_aggregate(self, state, index, role, val, span)?;
                Ok(Value::Undefined)
            }
            Value::Host(iv) => crate::bridge::host_call(self, &iv, args, span),
            Value::BoundMethod { receiver, method } => self.call_bound_method(*receiver, &method, args.to_vec(), span),
            other => Err(VmError::new(format!("'{}' не является функцией", other.type_name()), span)),
        }
    }

    fn instantiate(&mut self, callee: Value, args: Vec<Value>, span: Span) -> Result<Value, VmError> {
        let class_def = match callee {
            Value::Class(cls) => cls,
            Value::Builtin(name) => return self.call_builtin_value(&name, args, span),
            other => {
                return Err(VmError::new(format!("'{}' не является классом", other.type_name()), span));
            }
        };
        let mut seed = ObjMap::new();
        seed.insert(crate::value::CLASS_TAG.to_string(), Value::Class(Rc::clone(&class_def)));
        let instance = self.gc_object(seed);

        self.init_instance_fields(&class_def, &instance, span)?;
        self.run_constructor(&class_def, &instance, args, span)?;
        Ok(instance)
    }

    fn init_instance_fields(&mut self, class_def: &Rc<ClassDef>, instance: &Value, span: Span) -> Result<(), VmError> {
        if let Some(parent) = &class_def.parent {
            self.init_instance_fields(parent, instance, span)?;
        }
        let map = match instance {
            Value::Object(m) => Rc::clone(m),
            _ => return Ok(()),
        };
        let field_inits: Vec<(String, Option<MethodDef>, Option<Value>)> =
            class_def.members.field_inits.iter().map(|(n, c, t)| (n.clone(), c.clone(), t.clone())).collect();
        for (name, init, transform) in &field_inits {
            let base = match init {
                Some(closure) => self.call_closure_sync(
                    Rc::clone(closure),
                    Some(instance.clone()),
                    Some(Rc::clone(class_def)),
                    &[],
                    span,
                )?,
                None => Value::Undefined,
            };
            let val = match transform {
                Some(tf) => self.call_value(tf.clone(), Some(instance.clone()), &[base], span)?,
                None => base,
            };
            map.borrow_mut().insert(name.clone(), val);
        }
        Ok(())
    }

    fn run_constructor(
        &mut self,
        class_def: &Rc<ClassDef>,
        instance: &Value,
        args: Vec<Value>,
        span: Span,
    ) -> Result<(), VmError> {
        if let Some(ctor) = &class_def.constructor {
            self.call_closure_sync(Rc::clone(ctor), Some(instance.clone()), Some(Rc::clone(class_def)), &args, span)?;
        } else if let Some(parent) = &class_def.parent {
            self.run_constructor(parent, instance, args, span)?;
        }
        Ok(())
    }

    fn super_call(
        &mut self,
        owner: Option<Rc<ClassDef>>,
        this: Value,
        args: Vec<Value>,
        span: Span,
    ) -> Result<(), VmError> {
        let owner = owner.ok_or_else(|| VmError::new("'яга' (super) используется вне класса-наследника", span))?;
        let parent =
            owner.parent.clone().ok_or_else(|| VmError::new("Родительский класс не имеет конструктора", span))?;
        self.run_constructor(&parent, &this, args, span)
    }

    fn super_get(
        &mut self,
        owner: Option<Rc<ClassDef>>,
        this: Value,
        name: &str,
        span: Span,
    ) -> Result<Value, VmError> {
        let owner = owner.ok_or_else(|| VmError::new("'яга' (super) используется вне класса-наследника", span))?;
        let parent = match &owner.parent {
            Some(p) => p,
            None => return Ok(Value::Undefined),
        };
        if let Some((getter, gp)) = parent.find_getter(name) {
            return self.call_closure_sync(getter, Some(this), gp, &[], span);
        }
        if let Some(method) = parent.find_method(name) {
            return Ok(Value::Function(method));
        }
        Ok(Value::Undefined)
    }

    fn super_invoke(
        &mut self,
        owner: Option<Rc<ClassDef>>,
        this: Value,
        name: &str,
        args: Vec<Value>,
        span: Span,
    ) -> Result<Value, VmError> {
        let owner = owner.ok_or_else(|| VmError::new("'яга' (super) используется вне класса-наследника", span))?;
        let parent = owner
            .parent
            .clone()
            .ok_or_else(|| VmError::new("'яга' (super) используется вне класса-наследника", span))?;
        match parent.find_method_with_owner(name) {
            Some((method, mowner)) => self.call_closure_sync(method, Some(this), Some(mowner), &args, span),
            None => Err(VmError::new(format!("'{name}' не является методом родительского класса"), span)),
        }
    }

    fn resolve_module_path(&self, source: &str, span: Span) -> Result<std::path::PathBuf, VmError> {
        let base = self.base_path.clone().unwrap_or_else(|| std::path::PathBuf::from("."));
        let mut candidate = base.join(source);
        if candidate.extension().is_none() {
            candidate.set_extension("yopta");
        }
        candidate
            .canonicalize()
            .map_err(|e| VmError::new(format!("Не удалось разрешить путь модуля '{source}': {e}"), span))
    }

    fn load_module(&mut self, source: &str, span: Span) -> Result<Rc<ModuleExports>, VmError> {
        let resolved = self.resolve_module_path(source, span)?;
        if let Some(cached) = self.module_cache.borrow().get(&resolved) {
            return Ok(Rc::clone(cached));
        }
        if self.module_loading.borrow().contains(&resolved) {
            return Ok(Rc::new(std::collections::HashMap::new()));
        }
        self.module_loading.borrow_mut().insert(resolved.clone());

        let result = self.load_module_inner(&resolved, span);
        self.module_loading.borrow_mut().remove(&resolved);
        let exports = result?;
        self.module_cache.borrow_mut().insert(resolved, Rc::clone(&exports));
        Ok(exports)
    }

    fn load_module_inner(&mut self, resolved: &std::path::Path, span: Span) -> Result<Rc<ModuleExports>, VmError> {
        let code = std::fs::read_to_string(resolved)
            .map_err(|e| VmError::new(format!("Не удалось прочитать модуль '{}': {e}", resolved.display()), span))?;
        let name = resolved.display().to_string();
        let source_file = match &self.sources {
            Some(sources) => sources.borrow_mut().add(name, code),
            None => Rc::new(yps_lexer::SourceFile::new(name, code)),
        };
        let lexer = yps_lexer::Lexer::new(&source_file);
        let (tokens, lex_diags) = lexer.tokenize();
        if !lex_diags.is_empty() {
            return Err(VmError::new(
                format!("Ошибки лексера в модуле '{}':{}", resolved.display(), described(&source_file, &lex_diags)),
                span,
            ));
        }
        let parser = yps_parser::Parser::new(&tokens, &source_file);
        let (program, parse_diags) = parser.parse_program();
        if !parse_diags.is_empty() {
            return Err(VmError::new(
                format!("Ошибки парсера в модуле '{}':{}", resolved.display(), described(&source_file, &parse_diags)),
                span,
            ));
        }
        let proto = crate::compiler::compile_program(&program).map_err(|e| VmError::new(e.message, span))?;

        let mut sub = Vm::with_writer(Box::new(io::stdout()));
        sub.module_cache = Rc::clone(&self.module_cache);
        sub.module_loading = Rc::clone(&self.module_loading);
        let table = Rc::new(Globals::default());
        self.all_module_globals.borrow_mut().push(Rc::clone(&table));
        sub.module_globals = Some(table);
        sub.all_module_globals = Rc::clone(&self.all_module_globals);
        sub.base_path = resolved.parent().map(std::path::Path::to_path_buf);
        sub.sources = self.sources.clone();
        sub.run_uninstrumented(proto)?;
        Ok(Rc::new(std::mem::take(&mut sub.exports)))
    }

    fn load_json_module(&mut self, source: &str, span: Span) -> Result<Rc<ModuleExports>, VmError> {
        let base = self.base_path.clone().unwrap_or_else(|| std::path::PathBuf::from("."));
        let resolved = base
            .join(source)
            .canonicalize()
            .map_err(|e| VmError::new(format!("Не удалось разрешить путь модуля '{source}': {e}"), span))?;

        if let Some(cached) = self.module_cache.borrow().get(&resolved) {
            return Ok(Rc::clone(cached));
        }

        let code = std::fs::read_to_string(&resolved).map_err(|e| {
            VmError::new(format!("Не удалось прочитать JSON модуль '{}': {e}", resolved.display()), span)
        })?;
        let parsed = yps_interpreter::stdlib::json::parse_str(&code, span).map_err(|e| {
            VmError::new(format!("Ошибка разбора JSON модуля '{}': {}", resolved.display(), e.message), span)
        })?;
        let value = crate::bridge::interp_to_vm(&parsed)
            .map_err(|m| VmError::new(format!("Ошибка конвертации JSON модуля '{}': {m}", resolved.display()), span))?;
        let mut exports = std::collections::HashMap::new();
        exports.insert("default".to_string(), value);
        let exports = Rc::new(exports);
        self.module_cache.borrow_mut().insert(resolved, Rc::clone(&exports));
        Ok(exports)
    }

    fn run_uninstrumented(&mut self, proto: Rc<FnProto>) -> Result<(), VmError> {
        let closure = Rc::new(Closure {
            proto,
            upvalues: Vec::new(),
            module_globals: self.module_globals.as_ref().map(Rc::downgrade),
        });
        self.stack.push(Value::Function(Rc::clone(&closure)));
        self.frames.push(CallFrame::new(closure, 0, None, None));
        self.run_loop()
    }

    fn do_import(&mut self, request: &crate::chunk::ImportRequest, span: Span) -> Result<(), VmError> {
        let exports = if request.is_json {
            self.load_json_module(&request.source, span)?
        } else {
            self.load_module(&request.source, span)?
        };
        for binding in &request.specifiers {
            match binding {
                crate::chunk::ImportBinding::Default { local } => {
                    let val = exports.get("default").cloned().unwrap_or(Value::Undefined);
                    self.define_module_global(local.clone(), val);
                }
                crate::chunk::ImportBinding::Named { imported, local } => {
                    let val = exports.get(imported).cloned().ok_or_else(|| {
                        VmError::new(format!("Модуль '{}' не экспортирует '{imported}'", request.source), span)
                    })?;
                    self.define_module_global(local.clone(), val);
                }
                crate::chunk::ImportBinding::Namespace { local } => {
                    let mut map = ObjMap::new();
                    for (k, v) in exports.iter() {
                        map.insert(k.clone(), v.clone());
                    }
                    let ns = self.gc_object(map);
                    self.define_module_global(local.clone(), ns);
                }
            }
        }
        Ok(())
    }

    fn define_module_global(&mut self, name: String, value: Value) {
        match &self.module_globals {
            Some(table) => {
                table.borrow_mut().insert(name, (value, true));
            }
            None => {
                self.globals.insert(name, (value, true));
            }
        }
    }

    fn has_dispose_kind(&self, value: &Value, sym_key: &str, method_name: &str) -> bool {
        if let Value::Object(map) = value {
            {
                let borrowed = map.borrow();
                if matches!(borrowed.get(sym_key), Some(Value::Function(_)))
                    || matches!(borrowed.get(method_name), Some(Value::Function(_)))
                {
                    return true;
                }
            }
            if let Some(cls) = Self::resolve_class(map)
                && cls.find_method(method_name).is_some()
            {
                return true;
            }
        }
        false
    }

    fn has_dispose_method(&self, value: &Value) -> bool {
        self.has_dispose_kind(value, &well_known_symbol_key(DISPOSE_METHOD), DISPOSE_METHOD)
    }

    fn has_async_dispose_method(&self, value: &Value) -> bool {
        self.has_dispose_kind(value, &well_known_symbol_key(ASYNC_DISPOSE_METHOD), ASYNC_DISPOSE_METHOD)
    }

    fn dispose_scope(&mut self, count: usize, span: Span) -> Result<(), VmError> {
        let mut first_err: Option<VmError> = None;
        for _ in 0..count {
            let Some((resource, is_await)) = self.disposables.pop() else {
                break;
            };
            if matches!(resource, Value::Null | Value::Undefined) {
                continue;
            }
            let result =
                if is_await { self.invoke_async_dispose(resource, span) } else { self.invoke_dispose(resource, span) };
            if let Err(e) = result
                && first_err.is_none()
            {
                first_err = Some(e);
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn try_invoke_dispose_kind(
        &mut self,
        resource: &Value,
        sym_key: &str,
        method_name: &str,
        await_result: bool,
        span: Span,
    ) -> Result<bool, VmError> {
        let Value::Object(map) = resource else {
            return Ok(false);
        };
        let direct = {
            let borrowed = map.borrow();
            borrowed.get(sym_key).or_else(|| borrowed.get(method_name)).cloned()
        };
        let result = if let Some(Value::Function(closure)) = direct {
            self.call_closure_sync(closure, Some(resource.clone()), None, &[], span)?
        } else if let Some(cls) = Self::resolve_class(map) {
            let Some((method, owner)) = cls.find_method_with_owner(method_name) else {
                return Ok(false);
            };
            self.call_closure_sync(method, Some(resource.clone()), Some(owner), &[], span)?
        } else {
            return Ok(false);
        };
        if await_result {
            self.do_await(result, span)?;
        }
        Ok(true)
    }

    fn invoke_dispose(&mut self, resource: Value, span: Span) -> Result<(), VmError> {
        if self.try_invoke_dispose_kind(
            &resource,
            &well_known_symbol_key(DISPOSE_METHOD),
            DISPOSE_METHOD,
            false,
            span,
        )? {
            return Ok(());
        }
        Err(VmError::new("Ресурс 'юзай' должен иметь метод 'расход'", span))
    }

    fn invoke_async_dispose(&mut self, resource: Value, span: Span) -> Result<(), VmError> {
        if self.try_invoke_dispose_kind(
            &resource,
            &well_known_symbol_key(ASYNC_DISPOSE_METHOD),
            ASYNC_DISPOSE_METHOD,
            true,
            span,
        )? {
            return Ok(());
        }
        self.invoke_dispose(resource, span)
    }

    fn invoke_cached(
        &mut self,
        argc: usize,
        slot: &RefCell<crate::chunk::InlineCache>,
        span: Span,
    ) -> Result<bool, VmError> {
        if self.class_prototypes_used {
            return Ok(false);
        }
        let recv_idx = self.callee_slot(argc);
        let Value::Object(map) = &self.stack[recv_idx] else {
            return Ok(false);
        };
        let Some((method, owner)) = ic_invoke(map, slot) else {
            return Ok(false);
        };
        self.push_method_frame(method, owner, argc, recv_idx, span)?;
        Ok(true)
    }

    fn push_method_frame(
        &mut self,
        closure: MethodDef,
        owner: Rc<ClassDef>,
        argc: usize,
        recv_idx: usize,
        span: Span,
    ) -> Result<(), VmError> {
        let args = self.pop_args(argc);
        debug_assert_eq!(self.stack.len(), recv_idx + 1);
        if self.frames.len() >= MAX_CALL_DEPTH {
            self.pop();
            return Err(VmError::new("переполнение стека вызовов", span));
        }
        self.bind_args(&closure.proto, &args);
        self.frames.push(CallFrame::new(closure, recv_idx, Some(owner), Some(span)));
        Ok(())
    }

    fn do_invoke(
        &mut self,
        name: &str,
        argc: usize,
        slot: Option<&RefCell<crate::chunk::InlineCache>>,
        span: Span,
    ) -> Result<(), VmError> {
        let recv_idx = self.callee_slot(argc);

        let instance_method = if let Value::Object(map) = &self.stack[recv_idx] {
            self.method_class_along_chain(map, name)
                .and_then(|cls| cls.find_method_with_owner(name).map(|(method, owner)| (cls, method, owner)))
        } else {
            None
        };
        if let Some((cls, method, owner)) = instance_method {
            if method.proto.is_generator || method.proto.is_async {
                let receiver = self.stack[recv_idx].clone();
                let args: Vec<Value> = self.pop_args(argc);
                self.pop();
                let result = self.call_closure_sync(method, Some(receiver), Some(owner), &args, span)?;
                self.stack.push(result);
                return Ok(());
            }
            if let Some(slot) = slot {
                *slot.borrow_mut() = crate::chunk::InlineCache::Method {
                    class: Rc::downgrade(&cls),
                    name: Rc::from(name),
                    method: Rc::clone(&method),
                    owner: Rc::clone(&owner),
                };
            }
            return self.push_method_frame(method, owner, argc, recv_idx, span);
        }

        let receiver = self.stack[recv_idx].clone();

        if let Value::RegExp { .. } = &receiver {
            let args: Vec<Value> = self.pop_args(argc);
            self.pop();
            let result = crate::regexp::call(&receiver, name, &args, span)?;
            self.stack.push(result);
            return Ok(());
        }

        if let Value::Generator(genrc) = &receiver {
            let genrc = Rc::clone(genrc);
            let is_async = genrc.borrow().closure.proto.is_async;
            let args: Vec<Value> = self.pop_args(argc);
            self.pop();
            let arg = args.into_iter().next().unwrap_or(Value::Undefined);
            let outcome = match name {
                "следующий" | "next" => self.gen_next(&genrc, arg, span),
                "вернуть" | "return" => self.gen_return(&genrc, arg, span),
                "кинуть" | "throw" => self.gen_throw(&genrc, arg, span),
                other => {
                    return Err(VmError::new(format!("у генератора нет метода '{other}'"), span));
                }
            };
            let result = if is_async { self.async_gen_promise(outcome)? } else { outcome? };
            self.stack.push(result);
            return Ok(());
        }

        if let Value::Promise { state } = &receiver {
            let state = Rc::clone(state);
            let args: Vec<Value> = self.pop_args(argc);
            self.pop();
            let result = crate::promise::call_promise_method(self, &state, name, args, span)?;
            self.stack.push(result);
            return Ok(());
        }

        if let Value::Host(iv) = &receiver {
            let iv = iv.clone();
            let args: Vec<Value> = self.pop_args(argc);
            self.pop();
            let result = if matches!(iv, yps_interpreter::value::Value::Proxy { .. }) {
                let method = crate::bridge::host_member_get(self, &iv, name, span)?;
                self.call_value(method, Some(receiver), &args, span)?
            } else {
                crate::bridge::call_host_method(self, &iv, name, args, span)?
            };
            self.stack.push(result);
            return Ok(());
        }

        if let Value::Class(cls) = &receiver
            && let Some((method, owner)) = cls.find_static_method(name)
        {
            let args: Vec<Value> = self.pop_args(argc);
            self.pop();
            let result = self.call_closure_sync(method, Some(receiver.clone()), owner, &args, span)?;
            self.stack.push(result);
            return Ok(());
        }

        if let Value::Array(arr) = &receiver {
            let arr = Rc::clone(arr);
            let args: Vec<Value> = self.pop_args(argc);
            self.pop();
            let result = crate::methods::call_array(self, arr, name, args, span)?;
            self.stack.push(result);
            return Ok(());
        }

        if let Value::Str(s) = &receiver {
            let s = Rc::clone(s);
            let args: Vec<Value> = self.pop_args(argc);
            self.pop();
            let result = crate::methods::call_string(self, s, name, args, span)?;
            self.stack.push(result);
            return Ok(());
        }

        if let Value::ForIter(rc) = &receiver {
            let rc = Rc::clone(rc);
            self.pop_args(argc);
            self.pop();
            let result = self.for_iter_invoke(&rc, name, span)?;
            self.stack.push(result);
            return Ok(());
        }

        let prop = self.get_property(&receiver, name, span)?;
        self.stack[recv_idx] = prop;
        if let Value::Object(_) = &receiver {
            self.do_call_with_this(argc, receiver, span)
        } else {
            self.do_call(argc, span)
        }
    }

    fn do_call_with_this(&mut self, argc: usize, this: Value, span: Span) -> Result<(), VmError> {
        let callee_idx = self.callee_slot(argc);
        let callee = self.stack[callee_idx].clone();
        if let Value::Function(closure) = callee {
            let args: Vec<Value> = self.pop_args(argc);
            self.pop();
            if closure.proto.is_generator {
                let genrc = self.make_generator(closure, this, None, args);
                self.stack.push(genrc);
                return Ok(());
            }
            if closure.proto.is_async {
                let promise = self.spawn_async(closure, Some(this), None, args);
                self.stack.push(promise);
                return Ok(());
            }
            self.push_call_frame(closure, Some(this), None, &args, span)?;
            Ok(())
        } else {
            self.do_call(argc, span)
        }
    }

    fn get_property(&mut self, obj: &Value, name: &str, span: Span) -> Result<Value, VmError> {
        match obj {
            Value::Object(map) => {
                let getter = map.borrow().get(&crate::value::getter_key(name)).cloned();
                if let Some(Value::Function(getter)) = getter {
                    return self.call_closure_sync(getter, Some(obj.clone()), None, &[], span);
                }
                if let Some(val) = map.borrow().get(name).cloned() {
                    return Ok(val);
                }
                if let Some(cls) = Self::resolve_class(map) {
                    if let Some((getter, gp)) = cls.find_getter(name) {
                        return self.call_closure_sync(getter, Some(obj.clone()), gp, &[], span);
                    }
                    if name == "конструктор" || name == "constructor" {
                        return Ok(Value::Class(cls));
                    }
                    if let Some(member) = cls.visible_member(name) {
                        return Ok(member);
                    }
                }
                let proto = map.borrow().get(crate::value::PROTO_KEY).cloned();
                match proto {
                    Some(proto @ Value::Object(_)) => self.get_inherited(proto, obj, name, span),
                    _ => Ok(Value::Undefined),
                }
            }
            Value::Class(cls) => {
                if name == "прототип" || name == "prototype" {
                    self.class_prototypes_used = true;
                    return Ok(cls.prototype_object());
                }
                if let Some(getter) = cls.find_static_getter(name) {
                    return self.call_closure_sync(getter, Some(obj.clone()), cls.parent.clone(), &[], span);
                }
                if let Some(val) = cls.find_static_field(name) {
                    return Ok(val);
                }
                if let Some((method, _)) = cls.find_static_method(name) {
                    return Ok(Value::Function(method));
                }
                Ok(Value::Undefined)
            }
            Value::Host(iv) => {
                let iv = iv.clone();
                crate::bridge::host_member_get(self, &iv, name, span)
            }
            _ => get_prop(obj, name, span),
        }
    }

    fn get_inherited(&mut self, proto: Value, receiver: &Value, name: &str, span: Span) -> Result<Value, VmError> {
        let mut current = proto;
        for _ in 0..MAX_PROTO_CHAIN {
            let Value::Object(map) = &current else {
                break;
            };
            let getter = map.borrow().get(&crate::value::getter_key(name)).cloned();
            if let Some(Value::Function(getter)) = getter {
                return self.call_closure_sync(getter, Some(receiver.clone()), None, &[], span);
            }
            if let Some(val) = map.borrow().get(name).cloned() {
                return Ok(val);
            }
            if let Some(cls) = Self::resolve_class(map) {
                if let Some((getter, owner)) = cls.find_getter(name) {
                    return self.call_closure_sync(getter, Some(receiver.clone()), owner, &[], span);
                }
                if let Some(member) = cls.visible_member(name) {
                    return Ok(member);
                }
            }
            let next = map.borrow().get(crate::value::PROTO_KEY).cloned();
            current = next.unwrap_or(Value::Undefined);
        }
        Ok(Value::Undefined)
    }

    fn inherited_write(&self, proto: Value, name: &str) -> InheritedWrite {
        let setter_key = crate::value::setter_key(name);
        let mut current = proto;
        for _ in 0..MAX_PROTO_CHAIN {
            let Value::Object(map) = &current else {
                break;
            };
            let next = {
                let guard = map.borrow();
                if let Some(Value::Function(setter)) = guard.get(&setter_key) {
                    return InheritedWrite::Setter(Rc::clone(setter), None);
                }
                if guard.contains_key(name) {
                    return if guard.frozen { InheritedWrite::Blocked } else { InheritedWrite::Allowed };
                }
                guard.get(crate::value::PROTO_KEY).cloned()
            };
            if let Some(cls) = Self::resolve_class(map)
                && let Some((setter, owner)) = cls.find_setter(name)
            {
                return InheritedWrite::Setter(setter, owner);
            }
            current = next.unwrap_or(Value::Undefined);
        }
        InheritedWrite::Allowed
    }

    fn object_has_property(map: &Rc<RefCell<ObjMap>>, name: &str) -> bool {
        let getter_key = crate::value::getter_key(name);
        let setter_key = crate::value::setter_key(name);
        let mut current = Rc::clone(map);
        for _ in 0..MAX_PROTO_CHAIN {
            {
                let guard = current.borrow();
                if guard.contains_key(name) || guard.contains_key(&getter_key) || guard.contains_key(&setter_key) {
                    return true;
                }
            }
            if let Some(cls) = Self::resolve_class(&current)
                && (cls.find_method(name).is_some()
                    || cls.find_getter(name).is_some()
                    || cls.find_setter(name).is_some())
            {
                return true;
            }
            let next = current.borrow().get(crate::value::PROTO_KEY).cloned();
            let Some(Value::Object(next)) = next else {
                return false;
            };
            current = next;
        }
        false
    }

    pub(crate) fn class_along_chain(map: &Rc<RefCell<ObjMap>>) -> Option<Rc<ClassDef>> {
        let mut current = Rc::clone(map);
        for _ in 0..MAX_PROTO_CHAIN {
            if let Some(class) = Self::resolve_class(&current) {
                return Some(class);
            }
            let next = current.borrow().get(crate::value::PROTO_KEY).cloned();
            let Some(Value::Object(next)) = next else {
                return None;
            };
            current = next;
        }
        None
    }

    pub(crate) fn call_closure_with_owner(
        &mut self,
        closure: Rc<Closure>,
        this: Option<Value>,
        owner: Option<Rc<ClassDef>>,
        args: &[Value],
        span: Span,
    ) -> Result<Value, VmError> {
        self.call_closure_sync(closure, this, owner, args, span)
    }

    fn method_class_along_chain(&self, map: &Rc<RefCell<ObjMap>>, name: &str) -> Option<Rc<ClassDef>> {
        let mut current = Rc::clone(map);
        for _ in 0..MAX_PROTO_CHAIN {
            let class = Self::resolve_class(&current);
            let own = current.borrow().get(name).cloned();
            match (class, own) {
                (Some(cls), Some(Value::Function(own))) => {
                    let declared = cls.find_method(name);
                    return declared.filter(|method| Rc::ptr_eq(method, &own)).map(|_| cls);
                }
                (_, Some(_)) => return None,
                (Some(cls), None) => {
                    let unchanged = !self.class_prototypes_used
                        || matches!(
                            (cls.visible_member(name), cls.find_method(name)),
                            (Some(Value::Function(visible)), Some(method)) if Rc::ptr_eq(&visible, &method)
                        );
                    return unchanged.then_some(cls);
                }
                (None, None) => {}
            }
            let next = current.borrow().get(crate::value::PROTO_KEY).cloned();
            let Some(Value::Object(next)) = next else {
                return None;
            };
            current = next;
        }
        None
    }

    fn set_property(&mut self, obj: &Value, name: &str, value: Value, span: Span) -> Result<(), VmError> {
        match obj {
            Value::Object(map) => {
                let setter = map.borrow().get(&crate::value::setter_key(name)).cloned();
                if let Some(Value::Function(setter)) = setter {
                    self.call_closure_sync(setter, Some(obj.clone()), None, std::slice::from_ref(&value), span)?;
                    self.stack.push(value);
                    return Ok(());
                }
                if let Some(cls) = Self::resolve_class(map)
                    && let Some((setter, sp)) = cls.find_setter(name)
                {
                    self.call_closure_sync(setter, Some(obj.clone()), sp, std::slice::from_ref(&value), span)?;
                    self.stack.push(value);
                    return Ok(());
                }
                let inherited = map.borrow().get(crate::value::PROTO_KEY).cloned();
                let own_data = map.borrow().contains_key(name);
                if !own_data && let Some(proto) = inherited {
                    match self.inherited_write(proto, name) {
                        InheritedWrite::Setter(setter, owner) => {
                            self.call_closure_sync(
                                setter,
                                Some(obj.clone()),
                                owner,
                                std::slice::from_ref(&value),
                                span,
                            )?;
                            self.stack.push(value);
                            return Ok(());
                        }
                        InheritedWrite::Blocked => {
                            self.stack.push(value);
                            return Ok(());
                        }
                        InheritedWrite::Allowed => {}
                    }
                }
                if !map.borrow().can_write_key(name) {
                    self.stack.push(value);
                    return Ok(());
                }
                map.borrow_mut().insert(name.to_string(), value.clone());
                self.stack.push(value);
                Ok(())
            }
            Value::Class(cls) => {
                if let Some((setter, sp)) = cls.find_static_setter(name).map(|s| (s, cls.parent.clone())) {
                    self.call_closure_sync(setter, Some(obj.clone()), sp, std::slice::from_ref(&value), span)?;
                    self.stack.push(value);
                    return Ok(());
                }
                let owner = cls.find_static_field_owner(name);
                match owner {
                    Some(owner) => owner.static_fields.borrow_mut().insert(name.to_string(), value.clone()),
                    None => cls.static_fields.borrow_mut().insert(name.to_string(), value.clone()),
                }
                self.stack.push(value);
                Ok(())
            }
            Value::Host(iv) => {
                let iv = iv.clone();
                crate::bridge::host_member_set(self, &iv, name, &value, span)?;
                self.stack.push(value);
                Ok(())
            }
            Value::RegExp { last_index, .. } if matches!(name, "последнийИндекс" | "lastIndex") => {
                let n = match &value {
                    Value::Number(n) => *n,
                    other => {
                        return Err(VmError::new(
                            format!("lastIndex требует число, получено '{}'", other.type_name()),
                            span,
                        ));
                    }
                };
                *last_index.borrow_mut() = if n.is_finite() && n >= 0.0 { n as usize } else { 0 };
                self.stack.push(value);
                Ok(())
            }
            other => {
                Err(VmError::new(format!("Нельзя установить свойство '{name}' у типа '{}'", other.type_name()), span))
            }
        }
    }

    fn ic_fill_get(map: &Rc<RefCell<ObjMap>>, name: &str, slot: &RefCell<crate::chunk::InlineCache>) {
        let b = map.borrow();
        if b.get(&crate::value::getter_key(name)).is_some() {
            return;
        }
        if let Some(index) = b.index_of(name) {
            *slot.borrow_mut() = crate::chunk::InlineCache::ObjProp {
                obj_ptr: Rc::as_ptr(map) as usize,
                obj: Rc::downgrade(map),
                generation: b.generation(),
                index: index as u32,
            };
        }
    }

    fn ic_fill_set(map: &Rc<RefCell<ObjMap>>, name: &str, slot: &RefCell<crate::chunk::InlineCache>) {
        {
            let b = map.borrow();
            if b.frozen || b.get(&crate::value::setter_key(name)).is_some() {
                return;
            }
        }
        if let Some(cls) = Self::resolve_class(map)
            && cls.find_setter(name).is_some()
        {
            return;
        }
        let b = map.borrow();
        if let Some(index) = b.index_of(name) {
            *slot.borrow_mut() = crate::chunk::InlineCache::ObjProp {
                obj_ptr: Rc::as_ptr(map) as usize,
                obj: Rc::downgrade(map),
                generation: b.generation(),
                index: index as u32,
            };
        }
    }

    fn instance_of(&self, value: &Value, target: &Rc<ClassDef>) -> bool {
        let mut current = value.clone();
        for _ in 0..MAX_PROTO_CHAIN {
            let Value::Object(map) = &current else {
                return false;
            };
            if let Some(cls) = Self::resolve_class(map)
                && cls.is_subclass_of(target)
            {
                return true;
            }
            let next = map.borrow().get(crate::value::PROTO_KEY).cloned();
            current = next.unwrap_or(Value::Undefined);
        }
        false
    }

    fn resolve_class(map: &Rc<RefCell<ObjMap>>) -> Option<Rc<ClassDef>> {
        match map.borrow().get(crate::value::CLASS_TAG) {
            Some(Value::Class(cls)) => Some(Rc::clone(cls)),
            _ => None,
        }
    }

    fn capture_upvalue(&mut self, idx: usize) -> Upvalue {
        for uv in &self.open_upvalues {
            if let UpvalueState::Open(i) = &*uv.borrow()
                && *i == idx
            {
                return Rc::clone(uv);
            }
        }
        let uv = self.gc_upvalue(UpvalueState::Open(idx));
        self.open_upvalues.push(Rc::clone(&uv));
        uv
    }

    pub(crate) fn gc_object(&self, map: ObjMap) -> Value {
        let rc = Rc::new(RefCell::new(map));
        self.gc.track_object(&rc);
        Value::Object(rc)
    }

    pub(crate) fn gc_array(&self, items: Vec<Value>) -> Value {
        let rc = Rc::new(RefCell::new(crate::value::ArrayStore(items, false)));
        self.gc.track_array(&rc);
        Value::Array(rc)
    }

    pub(crate) fn gc_upvalue(&self, state: UpvalueState) -> Upvalue {
        let rc = Rc::new(RefCell::new(state));
        self.gc.track_upvalue(&rc);
        rc
    }

    pub fn live_objects(&self) -> usize {
        self.gc.live_count()
    }

    pub(crate) fn maybe_collect_garbage(&mut self) {
        if self.gc.tracked_count() > self.gc_threshold {
            self.collect_cycles();
            self.gc_threshold = GC_THRESHOLD.max(2 * self.gc.tracked_count());
        }
    }

    pub fn collect_cycles(&mut self) -> usize {
        let mut marker = crate::gc::Marker::default();
        for value in &self.stack {
            marker.push_value(value);
        }
        for frame in &self.frames {
            marker.push_value(&Value::Function(Rc::clone(&frame.closure)));
            if let Some(owner) = &frame.owner {
                marker.push_value(&Value::Class(Rc::clone(owner)));
            }
        }
        for (value, _) in self.globals.values() {
            marker.push_value(value);
        }
        for table in self.all_module_globals.borrow().iter() {
            for (value, _) in table.borrow().values() {
                marker.push_value(value);
            }
        }
        for up in &self.open_upvalues {
            marker.push_upvalue(up);
        }
        if let Some(value) = &self.gen_yield {
            marker.push_value(value);
        }
        for (value, _) in &self.disposables {
            marker.push_value(value);
        }
        for value in self.exports.values() {
            marker.push_value(value);
        }
        for module in self.module_cache.borrow().values() {
            for value in module.values() {
                marker.push_value(value);
            }
        }
        for task in &self.microtasks {
            for root in &task.roots {
                marker.push_value(root);
            }
        }
        for root in self.macrotasks.roots() {
            marker.push_value(root);
        }
        for root in self.running_task_roots.iter().flatten() {
            marker.push_value(root);
        }
        crate::bridge::mark_bridge_roots(&mut marker, &self.gc);
        for listener in &self.signal_listeners {
            marker.push_value(listener);
        }
        for (_, promise) in self.signal_promises.values() {
            marker.push_value(promise);
        }
        marker.run();
        marker.sweep(&self.gc)
    }

    fn close_upvalues(&mut self, from: usize) {
        let mut i = 0;
        while i < self.open_upvalues.len() {
            let idx = match &*self.open_upvalues[i].borrow() {
                UpvalueState::Open(idx) if *idx >= from => Some(*idx),
                _ => None,
            };
            match idx {
                Some(idx) => {
                    let val = self.stack[idx].clone();
                    *self.open_upvalues[i].borrow_mut() = UpvalueState::Closed(val);
                    self.open_upvalues.remove(i);
                }
                None => i += 1,
            }
        }
    }

    fn add_values(&mut self, a: &Value, b: &Value, span: Span) -> Result<Value, VmError> {
        let lp = self.coerce_primitive(a, span)?;
        let rp = self.coerce_primitive(b, span)?;
        if matches!(lp, Value::Str(_)) || matches!(rp, Value::Str(_)) {
            let mut s = lp.to_ecma_string();
            s.push_str(&rp.to_ecma_string());
            Ok(Value::string(s))
        } else {
            Ok(Value::Number(lp.to_number() + rp.to_number()))
        }
    }

    fn loose_eq(&mut self, a: &Value, b: &Value, span: Span) -> Result<bool, VmError> {
        let is_object = |v: &Value| matches!(v, Value::Object(_) | Value::Array(_));
        let (object, other, object_first) = match (is_object(a), is_object(b)) {
            (true, false) => (a, b, true),
            (false, true) => (b, a, false),
            _ => return Ok(abstract_eq(a, b)),
        };
        if matches!(other, Value::Null | Value::Undefined) || !is_primitive(other) {
            return Ok(abstract_eq(a, b));
        }
        let primitive = self.coerce_primitive(object, span)?;
        Ok(if object_first { abstract_eq(&primitive, other) } else { abstract_eq(other, &primitive) })
    }

    fn coerce_primitive(&mut self, value: &Value, span: Span) -> Result<Value, VmError> {
        if !matches!(value, Value::Object(_)) {
            return Ok(to_primitive_builtin(value));
        }
        self.object_to_primitive(value, span)
    }

    fn object_to_primitive(&mut self, value: &Value, span: Span) -> Result<Value, VmError> {
        let hint = [Value::string("умолчание")];
        let sym_hook = well_known_symbol_key("вПримитив");
        for hook in [sym_hook.as_str(), "вПримитив"] {
            if let Some(res) = self.try_call_object_method(value, hook, &hint, span)? {
                if is_primitive(&res) {
                    return Ok(res);
                }
                return Err(VmError::new("'вПримитив' вернул не примитив", span));
            }
        }
        let mut had_method = false;
        for method in ["вЧисло", "вСтроку"] {
            if let Some(res) = self.try_call_object_method(value, method, &[], span)? {
                had_method = true;
                if is_primitive(&res) {
                    return Ok(res);
                }
            }
        }
        if had_method {
            return Err(VmError::new("Не удалось привести объект к примитиву", span));
        }
        if let Some(tag) = self.string_tag(value) {
            return Ok(Value::string(format!("[object {tag}]")));
        }
        Ok(to_primitive_builtin(value))
    }

    fn string_tag(&self, value: &Value) -> Option<String> {
        let Value::Object(map) = value else {
            return None;
        };
        let key = well_known_symbol_key("строковыйТег");
        match map.borrow().get(&key) {
            Some(Value::Str(tag)) => Some(tag.to_string()),
            _ => None,
        }
    }

    fn try_call_object_method(
        &mut self,
        receiver: &Value,
        method: &str,
        args: &[Value],
        span: Span,
    ) -> Result<Option<Value>, VmError> {
        let Value::Object(map) = receiver else {
            return Ok(None);
        };
        let func = map.borrow().get(method).cloned();
        let Some(Value::Function(closure)) = func else {
            return Ok(None);
        };
        let res = self.call_closure_sync(closure, Some(receiver.clone()), None, args, span)?;
        Ok(Some(res))
    }

    fn numeric_bin(&mut self, _span: Span, f: impl Fn(f64, f64) -> f64) -> Result<(), VmError> {
        let b = self.pop();
        let a = self.pop();
        self.stack.push(Value::Number(f(a.to_number(), b.to_number())));
        Ok(())
    }

    fn try_bigint_binop(&mut self, op: BigOp, span: Span) -> Result<bool, VmError> {
        let left_big = matches!(self.peek(1), Value::BigInt(_));
        let right_big = matches!(self.peek(0), Value::BigInt(_));
        if !left_big && !right_big {
            return Ok(false);
        }
        if left_big ^ right_big {
            let b = self.pop();
            let a = self.pop();
            return Err(VmError::new(
                format!("Нельзя смешивать '{}' и '{}' в одной операции", a.type_name(), b.type_name()),
                span,
            ));
        }
        let b = self.pop();
        let a = self.pop();
        let (Value::BigInt(a), Value::BigInt(b)) = (&a, &b) else {
            unreachable!("оба операнда бигцелые");
        };
        let result = bigint_op(op, *a, *b, span)?;
        self.stack.push(result);
        Ok(true)
    }

    fn int_bin(&mut self, f: impl Fn(i32, i32) -> i32) {
        let b = self.pop();
        let a = self.pop();
        self.stack.push(Value::Number(f64::from(f(to_int32(a.to_number()), to_int32(b.to_number())))));
    }

    fn shift_bin(&mut self, f: impl Fn(i32, u32) -> i32) {
        let b = self.pop();
        let a = self.pop();
        let s = to_uint32(b.to_number()) & 0x1f;
        self.stack.push(Value::Number(f64::from(f(to_int32(a.to_number()), s))));
    }

    fn compare(&mut self, _span: Span, pred: impl Fn(Ordering) -> bool) -> Result<(), VmError> {
        let b = self.pop();
        let a = self.pop();
        let result = if let (Value::Str(x), Value::Str(y)) = (&a, &b) {
            pred(x.as_bytes().cmp(y.as_bytes()))
        } else {
            let x = a.to_number();
            let y = b.to_number();
            x.partial_cmp(&y).is_some_and(&pred)
        };
        self.stack.push(Value::Bool(result));
        Ok(())
    }

    fn pop_spread_args(&mut self, span: Span) -> Result<Vec<Value>, VmError> {
        match self.pop() {
            Value::Array(a) => Ok(a.borrow().clone()),
            _ => Err(VmError::new("ожидался массив аргументов spread", span)),
        }
    }

    fn pop(&mut self) -> Value {
        self.stack.pop().expect("stack underflow")
    }

    fn peek(&self, depth: usize) -> &Value {
        &self.stack[self.stack.len() - 1 - depth]
    }
}

fn described(source: &yps_lexer::SourceFile, diagnostics: &[yps_lexer::Diagnostic]) -> String {
    diagnostics.iter().map(|diagnostic| format!("\n  {}", source.describe(diagnostic))).collect()
}

#[cold]
fn module_global_get(table: &std::rc::Weak<Globals>, name: &str) -> Option<Value> {
    table.upgrade()?.borrow().get(name).map(|(v, _)| v.clone())
}

#[cold]
fn module_global_define(table: &std::rc::Weak<Globals>, name: &str, value: Value, is_const: bool) {
    if let Some(table) = table.upgrade() {
        table.borrow_mut().insert(name.to_string(), (value, is_const));
    }
}

#[cold]
fn module_global_set(table: &std::rc::Weak<Globals>, name: &str, value: Value, span: Span) -> Result<(), VmError> {
    let table = table.upgrade().ok_or_else(|| VmError::new(format!("Переменная '{name}' не определена"), span))?;
    match table.borrow_mut().get_mut(name) {
        Some((_, true)) => Err(VmError::new(format!("Нельзя изменить константу '{name}'"), span)),
        Some((slot, false)) => {
            *slot = value;
            Ok(())
        }
        None => Err(VmError::new(format!("Переменная '{name}' не определена"), span)),
    }
}

fn iter_result_pair(value: Value, done: bool) -> Value {
    let mut map = ObjMap::new();
    map.insert("значение".to_string(), value);
    map.insert("готово".to_string(), Value::Bool(done));
    Value::Object(Rc::new(RefCell::new(map)))
}

enum InheritedWrite {
    Setter(Rc<Closure>, Option<Rc<ClassDef>>),
    Blocked,
    Allowed,
}

pub(crate) fn report_async_error(source: &str, err: &VmError) {
    eprintln!("необработанное исключение в '{source}': {err}");
}

fn timer_callback(value: Option<Value>, fn_name: &str, span: Span) -> Result<Value, VmError> {
    match value {
        Some(v) if matches!(v, Value::Function(_) | Value::Builtin(_)) => Ok(v),
        Some(other) => {
            Err(VmError::new(format!("'{fn_name}' ожидает функцию, получено '{}'", other.type_name()), span))
        }
        None => Err(VmError::new(format!("'{fn_name}' ожидает функцию"), span)),
    }
}

fn parse_delay_ms(value: Option<Value>, fn_name: &str, span: Span) -> Result<u64, VmError> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && n >= 0.0 => Ok(n as u64),
        Some(Value::Undefined) | None => Ok(0),
        Some(other) => Err(VmError::new(
            format!("'{fn_name}' ожидает миллисекунды числом, получено '{}'", other.type_name()),
            span,
        )),
    }
}

fn as_return_token(value: &Value) -> Option<Value> {
    if let Value::Object(map) = value {
        let m = map.borrow();
        if m.contains_key(GEN_RETURN_TAG) {
            return m.get(GEN_RETURN_TAG).cloned();
        }
    }
    None
}

enum StaticInit {
    Field { name: String, init: Option<Value>, transform: Option<Value> },
    Block { thunk: Value },
}

fn decorator_kind_label(kind: MemberKind) -> &'static str {
    match kind {
        MemberKind::Method | MemberKind::StaticMethod => "метод",
        MemberKind::Getter | MemberKind::StaticGetter => "геттер",
        MemberKind::Setter | MemberKind::StaticSetter => "сеттер",
        MemberKind::Field | MemberKind::StaticField => "поле",
        MemberKind::StaticBlock => "статический блок",
    }
}

fn build_template_strings(strings: &crate::chunk::TemplateStrings) -> Value {
    let mut map = ObjMap::new();
    for (i, cooked) in strings.cooked.iter().enumerate() {
        map.insert(i.to_string(), Value::string(cooked.as_str()));
    }
    let len = Value::Number(strings.cooked.len() as f64);
    map.insert("длина".to_string(), len.clone());
    map.insert("length".to_string(), len);
    let raw: Vec<Value> = strings.raw.iter().map(|r| Value::string(r.as_str())).collect();
    let raw_arr = Value::array(raw);
    map.insert("сырьё".to_string(), raw_arr.clone());
    map.insert("raw".to_string(), raw_arr);
    Value::Object(Rc::new(RefCell::new(map)))
}

fn for_in_keys(src: &Value, span: Span) -> Result<Vec<Value>, VmError> {
    match src {
        Value::Array(a) => Ok(a.borrow().clone()),
        Value::Object(map) => Ok(map
            .borrow()
            .iter()
            .filter(|(k, _)| !crate::value::is_internal_key(k))
            .map(|(k, _)| Value::string(k.as_str()))
            .collect()),
        other => Err(VmError::new(format!("Нельзя итерировать по типу '{}'", other.type_name()), span)),
    }
}

fn for_of_values(src: &Value, span: Span) -> Result<Vec<Value>, VmError> {
    match src {
        Value::Array(a) => Ok(a.borrow().clone()),
        Value::Str(s) => Ok(s.chars().map(|c| Value::string(c.to_string())).collect()),
        other => Err(VmError::new(format!("Нельзя итерировать по типу '{}'", other.type_name()), span)),
    }
}

fn well_known_symbol_key(name: &str) -> String {
    match yps_interpreter::stdlib::symbol::well_known(name) {
        Some(yps_interpreter::value::Value::Symbol { id, .. }) => yps_interpreter::symbols::symbol_key(id),
        _ => unreachable!("неизвестный встроенный символ '{name}'"),
    }
}

fn well_known_iterator_key() -> String {
    well_known_symbol_key("итератор")
}

fn well_known_async_iterator_key() -> String {
    well_known_symbol_key("асинхИтератор")
}

fn is_primitive(value: &Value) -> bool {
    matches!(
        value,
        Value::Number(_)
            | Value::BigInt(_)
            | Value::Str(_)
            | Value::Bool(_)
            | Value::Null
            | Value::Undefined
            | Value::Host(yps_interpreter::value::Value::Symbol { .. })
    )
}

fn to_primitive_builtin(value: &Value) -> Value {
    if is_primitive(value) { value.clone() } else { Value::string(value.to_ecma_string()) }
}

fn spread_into_values(src: &Value, span: Span) -> Result<Vec<Value>, VmError> {
    match src {
        Value::Array(a) => Ok(a.borrow().clone()),
        Value::Str(s) => Ok(s.chars().map(|c| Value::string(c.to_string())).collect()),
        other => Err(VmError::new(format!("Нельзя развернуть тип '{}' в массив", other.type_name()), span)),
    }
}

#[derive(Debug, Clone, Copy)]
enum BigOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Lt,
    Gt,
    Le,
    Ge,
}

fn bigint_op(op: BigOp, a: i128, b: i128, span: Span) -> Result<Value, VmError> {
    let checked = match op {
        BigOp::Add => a.checked_add(b),
        BigOp::Sub => a.checked_sub(b),
        BigOp::Mul => a.checked_mul(b),
        BigOp::Div => {
            if b == 0 {
                return Err(VmError::new("Деление на ноль", span));
            }
            a.checked_div(b)
        }
        BigOp::Mod => {
            if b == 0 {
                return Err(VmError::new("Деление на ноль", span));
            }
            a.checked_rem(b)
        }
        BigOp::Pow => {
            if b < 0 {
                return Err(VmError::new("Отрицательный показатель степени у бигцелого", span));
            }
            if b > u32::MAX as i128 { None } else { a.checked_pow(b as u32) }
        }
        BigOp::Lt => return Ok(Value::Bool(a < b)),
        BigOp::Gt => return Ok(Value::Bool(a > b)),
        BigOp::Le => return Ok(Value::Bool(a <= b)),
        BigOp::Ge => return Ok(Value::Bool(a >= b)),
    };
    checked.map(Value::BigInt).ok_or_else(|| VmError::new("Переполнение бигцелого", span))
}

fn array_index(index: &Value, len: usize) -> Option<usize> {
    let n = index.to_number();
    if !n.is_finite() || n.fract() != 0.0 || n < 0.0 {
        return None;
    }
    let i = n as usize;
    if i < len { Some(i) } else { None }
}

fn get_index(obj: &Value, index: &Value, span: Span) -> Result<Value, VmError> {
    match obj {
        Value::Array(a) => {
            let arr = a.borrow();
            Ok(array_index(index, arr.len()).map(|i| arr[i].clone()).unwrap_or(Value::Undefined))
        }
        Value::Object(map) => Ok(map.borrow().get(&crate::value::prop_key(index)).cloned().unwrap_or(Value::Undefined)),
        Value::Str(s) => {
            let n = index.to_number();
            if n.is_finite() && n.fract() == 0.0 && n >= 0.0 {
                let i = n as usize;
                Ok(s.chars().nth(i).map(|c| Value::string(c.to_string())).unwrap_or(Value::Undefined))
            } else {
                Ok(Value::Undefined)
            }
        }
        other => Err(VmError::new(format!("нельзя индексировать тип '{}'", other.type_name()), span)),
    }
}

fn set_index(obj: &Value, index: &Value, value: Value, span: Span) -> Result<(), VmError> {
    match obj {
        Value::Array(a) => {
            let n = index.to_number();
            if !n.is_finite() || n.fract() != 0.0 || n < 0.0 {
                return Err(VmError::new("индекс массива должен быть неотрицательным целым", span));
            }
            let i = n as usize;
            let mut arr = a.borrow_mut();
            let len = arr.len();
            match arr.get_mut(i) {
                Some(slot) => {
                    *slot = value;
                    Ok(())
                }
                None => Err(VmError::new(format!("Индекс {i} вне диапазона (длина {len})"), span)),
            }
        }
        Value::Object(map) => {
            let key = crate::value::prop_key(index);
            if map.borrow().can_write_key(&key) {
                map.borrow_mut().insert(key, value);
            }
            Ok(())
        }
        other => Err(VmError::new(format!("нельзя индексировать тип '{}'", other.type_name()), span)),
    }
}

fn ic_invoke(
    map: &Rc<RefCell<ObjMap>>,
    slot: &RefCell<crate::chunk::InlineCache>,
) -> Option<(MethodDef, Rc<ClassDef>)> {
    let cache = slot.borrow();
    let crate::chunk::InlineCache::Method { class, name, method, owner } = &*cache else {
        return None;
    };
    let borrowed = map.borrow();
    let Some(Value::Class(cls)) = borrowed.get(crate::value::CLASS_TAG) else {
        return None;
    };
    if !std::ptr::eq(class.as_ptr(), Rc::as_ptr(cls)) || borrowed.get(name).is_some() {
        return None;
    }
    Some((Rc::clone(method), Rc::clone(owner)))
}

fn ic_get(map: &Rc<RefCell<ObjMap>>, slot: &RefCell<crate::chunk::InlineCache>) -> Option<Value> {
    let cache = slot.borrow();
    if let crate::chunk::InlineCache::ObjProp { obj_ptr, obj, generation, index } = &*cache
        && *obj_ptr == Rc::as_ptr(map) as usize
        && obj.upgrade().is_some_and(|s| Rc::ptr_eq(&s, map))
    {
        let b = map.borrow();
        if b.generation() == *generation {
            return b.value_at(*index as usize).cloned();
        }
    }
    None
}

fn ic_set(map: &Rc<RefCell<ObjMap>>, value: &Value, slot: &RefCell<crate::chunk::InlineCache>) -> bool {
    let cache = slot.borrow();
    if let crate::chunk::InlineCache::ObjProp { obj_ptr, obj, generation, index } = &*cache
        && *obj_ptr == Rc::as_ptr(map) as usize
        && obj.upgrade().is_some_and(|s| Rc::ptr_eq(&s, map))
    {
        let mut b = map.borrow_mut();
        let index = *index as usize;
        if b.generation() == *generation && !b.frozen && index < b.len() {
            b.overwrite_at(index, value.clone());
            return true;
        }
    }
    false
}

fn get_prop(obj: &Value, name: &str, span: Span) -> Result<Value, VmError> {
    match obj {
        Value::Builtin(base) => match yps_interpreter::stdlib::symbol::well_known(name) {
            Some(symbol) if &**base == "Симбол" => Ok(Value::Host(symbol)),
            _ => Ok(Value::Builtin(Rc::from(format!("{base}.{name}").as_str()))),
        },
        Value::Object(map) => Ok(map.borrow().get(name).cloned().unwrap_or(Value::Undefined)),
        Value::RegExp { .. } => Ok(crate::regexp::member(obj, name).unwrap_or(Value::Undefined)),
        Value::Str(s) => {
            if name == "длина" || name == "length" {
                return Ok(Value::Number(crate::methods::string_length(s)));
            }
            if crate::methods::string_method_exists(name) {
                return Ok(Value::BoundMethod { receiver: Box::new(obj.clone()), method: Rc::from(name) });
            }
            Ok(Value::Undefined)
        }
        Value::Array(a) => {
            if name == "длина" || name == "length" {
                return Ok(Value::Number(a.borrow().len() as f64));
            }
            if crate::methods::array_method_exists(name) {
                return Ok(Value::BoundMethod { receiver: Box::new(obj.clone()), method: Rc::from(name) });
            }
            Ok(Value::Undefined)
        }
        other => Err(VmError::new(format!("Нельзя получить свойство у типа '{}'", other.type_name()), span)),
    }
}
