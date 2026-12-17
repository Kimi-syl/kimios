//! JavaScript interpreter: tree-walking evaluator for the syntax tree.
//!
//! The evaluator owns its own environments and value heap (see `value.rs`),
//! reports errors as `Result<_, JErr>` and enforces the run budget: a step
//! counter plus a wall-clock deadline checked against `k::uptime_ms()`.

use super::parse::{self, Expr, Stmt};
use super::value::{self, jstr_concat, num_to_jstr, JStr, Value, NIL as NIL16};
use crate::web::js::{Io, BUDGET_STEPS};
use libkimi as k;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub const ERR_NONE: u8 = 0;
pub const ERR_SYNTAX: u8 = 1;
pub const ERR_REFERENCE: u8 = 2;
pub const ERR_TYPE: u8 = 3;
pub const ERR_RANGE: u8 = 4;
pub const ERR_THROW: u8 = 5;
pub const ERR_UNSUPPORTED: u8 = 6;
pub const ERR_BUDGET: u8 = 7;
pub const ERR_OVERFLOW: u8 = 8;

#[derive(Clone, Copy)]
pub struct JErr {
    pub code: u8,
    pub msg: JStr,
}

impl JErr {
    pub fn new(code: u8) -> JErr {
        JErr {
            code,
            msg: JStr::EMPTY,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self.code {
            ERR_SYNTAX => "SyntaxError",
            ERR_REFERENCE => "ReferenceError",
            ERR_TYPE => "TypeError",
            ERR_RANGE => "RangeError",
            ERR_THROW => "throw",
            ERR_UNSUPPORTED => "UnsupportedError",
            ERR_BUDGET => "budget",
            ERR_OVERFLOW => "InternalError",
            _ => "Error",
        }
    }
}

pub fn is_throw(e: JErr) -> bool {
    e.code == ERR_THROW
}

// ---------------------------------------------------------------------------
// Environments
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Env {
    parent: u16,
    first: u16,
    last: u16,
}

const ENV_EMPTY: Env = Env {
    parent: NIL16,
    first: NIL16,
    last: NIL16,
};

#[derive(Clone, Copy)]
struct Binding {
    name: JStr,
    val: Value,
    next: u16,
}

const BINDING_EMPTY: Binding = Binding {
    name: JStr::EMPTY,
    val: Value::Undefined,
    next: NIL16,
};

const MAX_ENVS: usize = 512;
const MAX_BINDINGS: usize = 2048;

static mut ENVS: [Env; MAX_ENVS] = [ENV_EMPTY; MAX_ENVS];
static mut ENV_N: usize = 0;

/// The page's global environment. Classic scripts share one global object, so a
/// bundle's top-level `var` and `window.name` are visible to later scripts.
/// Cleared by `reset_page_globals` whenever the arenas are reset.
static mut PAGE_GLOBAL: u16 = NIL16;

/// Forget the page global (called when the interpreter arenas are reset).
pub fn reset_page_globals() {
    // SAFETY: single-threaded interpreter state.
    unsafe {
        PAGE_GLOBAL = NIL16;
    }
}
static mut BINDS: [Binding; MAX_BINDINGS] = [BINDING_EMPTY; MAX_BINDINGS];
static mut BIND_N: usize = 0;

fn env_reset() {
    unsafe {
        ENV_N = 0;
        BIND_N = 0;
    }
}

/// Static bytes held by the scope and binding stores (memory budget probe).
pub fn static_bytes() -> u64 {
    (core::mem::size_of::<Env>() * MAX_ENVS
        + core::mem::size_of::<Binding>() * MAX_BINDINGS) as u64
}

fn env_new(parent: u16) -> u16 {
    let n = unsafe { ENV_N };
    if n >= MAX_ENVS {
        return NIL16;
    }
    // SAFETY: bounds checked.
    unsafe {
        ENVS[n] = Env {
            parent,
            first: NIL16,
            last: NIL16,
        };
        ENV_N = n + 1;
    }
    n as u16
}

fn env_at(e: u16) -> Option<&'static mut Env> {
    if e == NIL16 || e as usize >= unsafe { ENV_N } {
        return None;
    }
    // SAFETY: index checked; single-threaded.
    unsafe { Some(&mut *ENVS.as_mut_ptr().add(e as usize)) }
}

fn env_declare(e: u16, name: JStr, val: Value) {
    if e == NIL16 {
        return;
    }
    let n = unsafe { BIND_N };
    if n >= MAX_BINDINGS {
        return;
    }
    // SAFETY: bounds checked.
    unsafe {
        BINDS[n] = Binding {
            name,
            val,
            next: NIL16,
        };
        BIND_N = n + 1;
        if let Some(env) = env_at(e) {
            if env.first == NIL16 {
                env.first = n as u16;
            } else if env.last != NIL16 {
                BINDS[env.last as usize].next = n as u16;
            }
            env.last = n as u16;
        }
    }
}

fn env_find(e: u16, name: JStr) -> Option<Value> {
    let mut cur = e;
    let mut guard = 0;
    while cur != NIL16 && guard < MAX_ENVS {
        guard += 1;
        let env = match env_at(cur) {
            Some(x) => x,
            None => return None,
        };
        let mut k = env.first;
        let mut g2 = 0;
        while k != NIL16 && (k as usize) < unsafe { BIND_N } && g2 < MAX_BINDINGS {
            g2 += 1;
            // SAFETY: index checked.
            let b = unsafe { &*BINDS.as_ptr().add(k as usize) };
            if value::jstr_eq(b.name, name) {
                return Some(b.val);
            }
            k = b.next;
        }
        cur = env.parent;
    }
    None
}

fn env_assign(e: u16, name: JStr, v: Value) -> bool {
    let mut cur = e;
    let mut guard = 0;
    while cur != NIL16 && guard < MAX_ENVS {
        guard += 1;
        let env = match env_at(cur) {
            Some(x) => x,
            None => return false,
        };
        let mut k = env.first;
        let mut g2 = 0;
        while k != NIL16 && (k as usize) < unsafe { BIND_N } && g2 < MAX_BINDINGS {
            g2 += 1;
            // SAFETY: index checked.
            let b = unsafe { &mut *BINDS.as_mut_ptr().add(k as usize) };
            if value::jstr_eq(b.name, name) {
                b.val = v;
                return true;
            }
            k = b.next;
        }
        cur = env.parent;
    }
    false
}

// ---------------------------------------------------------------------------
// Control flow
// ---------------------------------------------------------------------------

pub enum Flow {
    Normal,
    Break,
    Continue,
    Return(Value),
}

// ---------------------------------------------------------------------------
// Native function ids (values encoded as Value::Func(0x8000 | id))
// ---------------------------------------------------------------------------

pub const NATIVE_BASE: u16 = 0x8000;

pub const N_CONSOLE_LOG: u8 = 0;
pub const N_CONSOLE_WARN: u8 = 1;
pub const N_CONSOLE_ERROR: u8 = 2;
pub const N_MATH_ABS: u8 = 10;
pub const N_MATH_FLOOR: u8 = 11;
pub const N_MATH_CEIL: u8 = 12;
pub const N_MATH_ROUND: u8 = 13;
pub const N_MATH_RANDOM: u8 = 14;
pub const N_MATH_MIN: u8 = 15;
pub const N_MATH_MAX: u8 = 16;
pub const N_MATH_POW: u8 = 17;
pub const N_MATH_SQRT: u8 = 18;
pub const N_PARSE_INT: u8 = 20;
pub const N_PARSE_FLOAT: u8 = 21;
pub const N_ISNAN: u8 = 22;
pub const N_STRING: u8 = 23;
pub const N_NUMBER: u8 = 24;
pub const N_BOOLEAN: u8 = 25;
pub const N_JSON_STRINGIFY: u8 = 26;
pub const N_JSON_PARSE: u8 = 27;
pub const N_DOC_WRITE: u8 = 28;
pub const N_STRING_FROM_CHAR: u8 = 29;
pub const N_NUMBER_ISNAN: u8 = 30;
pub const N_ARRAY_ISARRAY: u8 = 31;
// Round 2: DOM access.
pub const N_DOC_GET_ID: u8 = 32;
pub const N_DOC_QUERY: u8 = 33;
pub const N_DOC_QUERY_ALL: u8 = 34;
pub const N_DOC_CREATE_EL: u8 = 35;
pub const N_DOC_CREATE_TEXT: u8 = 36;
pub const N_EVENT_PREVENT: u8 = 37;
pub const N_DOC_LISTEN: u8 = 38;
// Round 9: JS platform APIs.
pub const N_STORE_GET: u8 = 39;
pub const N_STORE_SET: u8 = 40;
pub const N_STORE_REMOVE: u8 = 41;
pub const N_STORE_CLEAR: u8 = 42;
pub const N_STORE_KEY: u8 = 43;
pub const N_LOC_ASSIGN: u8 = 44;
pub const N_LOC_REPLACE: u8 = 45;
pub const N_LOC_RELOAD: u8 = 46;
pub const N_HIST_PUSH: u8 = 47;
pub const N_HIST_REPLACE: u8 = 48;
pub const N_HIST_BACK: u8 = 49;
pub const N_HIST_FORWARD: u8 = 50;
pub const N_HIST_GO: u8 = 51;
pub const N_MATCH_MEDIA: u8 = 52;
pub const N_TIMER_SET: u8 = 53;
pub const N_TIMER_CLEAR: u8 = 54;
pub const N_RAF: u8 = 55;
pub const N_PERF_NOW: u8 = 56;
pub const N_MEDIA_NOP: u8 = 57;
// Round 11: fetch / XMLHttpRequest / promises.
pub const N_FETCH: u8 = 58;
pub const N_RESP_TEXT: u8 = 59;
pub const N_RESP_JSON: u8 = 60;
pub const N_HDR_GET: u8 = 61;
pub const N_XHR_OPEN: u8 = 62;
pub const N_XHR_SEND: u8 = 63;
pub const N_XHR_ABORT: u8 = 64;
pub const N_PROMISE_THEN: u8 = 65;
pub const N_PROMISE_CATCH: u8 = 66;
/// `new XMLHttpRequest()`: builds the request object the other methods use.
pub const N_XHR_NEW: u8 = 67;
/// `xhr.setRequestHeader(name, value)`.
pub const N_XHR_SET_HDR: u8 = 71;
/// `xhr.getAllResponseHeaders()`.
pub const N_XHR_GET_ALL: u8 = 72;
/// `xhr.getResponseHeader(name)`.
pub const N_XHR_GET_HDR: u8 = 73;
// Round 15: DOM collections and element navigation.
pub const N_DOC_BY_CLASS: u8 = 68;
pub const N_DOC_BY_TAG: u8 = 69;

pub fn native_value(id: u8) -> Value {
    Value::Func(NATIVE_BASE | id as u16)
}

// ---------------------------------------------------------------------------
// Promises
// ---------------------------------------------------------------------------
//
// Enough of a promise for `fetch(...).then(...).then(...)`: a slot holds the
// state and value, and callbacks are linked to the slot that their return value
// settles. Rejection is tracked so `.catch(...)` and the second `then`
// argument work, and a callback that returns another promise is adopted.

const MAX_PROMISE_SLOTS: usize = 24;
const MAX_PROMISE_CBS: usize = 48;

/// Slot states.
const SLOT_PENDING: u8 = 0;
const SLOT_OK: u8 = 1;
const SLOT_ERR: u8 = 2;

static mut SLOT_STATE: [u8; MAX_PROMISE_SLOTS] = [SLOT_PENDING; MAX_PROMISE_SLOTS];
static mut SLOT_VAL: [Value; MAX_PROMISE_SLOTS] = [Value::Undefined; MAX_PROMISE_SLOTS];
static mut SLOT_HEAD: [u16; MAX_PROMISE_SLOTS] = [NIL16; MAX_PROMISE_SLOTS];
static mut SLOT_TAIL: [u16; MAX_PROMISE_SLOTS] = [NIL16; MAX_PROMISE_SLOTS];
static mut SLOT_N: usize = 0;

/// Callback entries: `CB_FUNC` is the fulfilment handler (`NIL16` for the
/// identity adapter that just forwards the value to `CB_LINK`), `CB_REJ` the
/// rejection handler, and `CB_LINK` the slot the result settles.
static mut CB_FUNC: [u16; MAX_PROMISE_CBS] = [NIL16; MAX_PROMISE_CBS];
static mut CB_REJ: [u16; MAX_PROMISE_CBS] = [NIL16; MAX_PROMISE_CBS];
static mut CB_LINK: [u16; MAX_PROMISE_CBS] = [NIL16; MAX_PROMISE_CBS];
static mut CB_NEXT: [u16; MAX_PROMISE_CBS] = [NIL16; MAX_PROMISE_CBS];
static mut CB_N: usize = 0;

/// Forget every promise. Called when a new document starts.
pub fn reset_promises() {
    // SAFETY: single-threaded interpreter state.
    unsafe {
        let mut i = 0usize;
        while i < MAX_PROMISE_SLOTS {
            SLOT_STATE[i] = SLOT_PENDING;
            SLOT_VAL[i] = Value::Undefined;
            SLOT_HEAD[i] = NIL16;
            SLOT_TAIL[i] = NIL16;
            i += 1;
        }
        SLOT_N = 0;
        CB_N = 0;
    }
}

fn slot_new() -> Option<u16> {
    // SAFETY: single-threaded interpreter state.
    unsafe {
        if SLOT_N >= MAX_PROMISE_SLOTS {
            return None;
        }
        let s = SLOT_N as u16;
        SLOT_STATE[SLOT_N] = SLOT_PENDING;
        SLOT_VAL[SLOT_N] = Value::Undefined;
        SLOT_HEAD[SLOT_N] = NIL16;
        SLOT_TAIL[SLOT_N] = NIL16;
        SLOT_N += 1;
        Some(s)
    }
}

/// The slot behind a promise value.
fn slot_of(v: Value) -> Option<u16> {
    match v {
        Value::Obj(o) if value::obj_kind(o) == value::OBJ_PROMISE => Some(value::obj_aux(o)),
        _ => None,
    }
}

fn slot_promise(s: u16) -> Value {
    Value::Obj(value::obj_new_aux(value::OBJ_PROMISE, s))
}

fn slot_state(s: u16) -> u8 {
    if s as usize >= MAX_PROMISE_SLOTS {
        return SLOT_PENDING;
    }
    // SAFETY: single-threaded interpreter state.
    unsafe { SLOT_STATE[s as usize] }
}

fn slot_value(s: u16) -> Value {
    if s as usize >= MAX_PROMISE_SLOTS {
        return Value::Undefined;
    }
    // SAFETY: single-threaded interpreter state.
    unsafe { SLOT_VAL[s as usize] }
}

// ---------------------------------------------------------------------------
// Interpreter
// ---------------------------------------------------------------------------

pub struct Interp<'a> {
    pub io: &'a mut dyn Io,
    pub steps: u32,
    pub deadline: u64,
    pub aborted: bool,
    env: u16,
    global: u16,
    this: Value,
    depth: u8,
    math_obj: u16,
    console_obj: u16,
    json_obj: u16,
    doc_obj: u16,
    /// `window` / `globalThis` / `self`: written properties become globals, and
    /// reads see both the globals and the builtin namespaces.
    win_obj: u16,
    rand_state: u32,
}

impl<'a> Interp<'a> {
    pub fn new(io: &'a mut dyn Io, deadline: u64) -> Interp<'a> {
        // One global environment per page: every classic script shares it, so
        // globals a bundle defines are visible to the inline scripts after it.
        // A fresh document clears it through `reset_page_globals`.
        // SAFETY: single-threaded interpreter state.
        let mut global = unsafe { PAGE_GLOBAL };
        if global == NIL16 {
            env_reset();
            global = env_new(NIL16);
            // SAFETY: single-threaded interpreter state.
            unsafe {
                PAGE_GLOBAL = global;
            }
        }
        let mut it = Interp {
            io,
            steps: 0,
            deadline,
            aborted: false,
            env: global,
            global,
            this: Value::Undefined,
            depth: 0,
            math_obj: NIL16,
            console_obj: NIL16,
            json_obj: NIL16,
            doc_obj: NIL16,
            win_obj: NIL16,
            rand_state: 0x1234_5678,
        };
        it.math_obj = value::obj_new(value::OBJ_MATH);
        it.console_obj = value::obj_new(value::OBJ_CONSOLE);
        it.json_obj = value::obj_new(value::OBJ_JSON);
        it.doc_obj = value::obj_new(value::OBJ_DOCUMENT);
        it.win_obj = value::obj_new(value::OBJ_PLAIN);
        it
    }

    // -- budget -------------------------------------------------------------

    fn tick(&mut self) -> Result<(), JErr> {
        self.steps = self.steps.saturating_add(1);
        if self.steps > BUDGET_STEPS {
            return Err(JErr::new(ERR_BUDGET));
        }
        if (self.steps & 0x3FF) == 0 && self.deadline != 0 {
            let now = k::uptime_ms();
            if now >= self.deadline {
                return Err(JErr::new(ERR_BUDGET));
            }
        }
        Ok(())
    }

    // -- program ------------------------------------------------------------

    pub fn run_program(&mut self, stmts: &[u32]) -> (u8, u32) {
        for &s in stmts {
            match self.exec(s) {
                Ok(_) => {}
                Err(e) => {
                    if e.code == ERR_BUDGET {
                        self.aborted = true;
                    }
                    return (e.code, self.steps);
                }
            }
        }
        // Timers scheduled by the script run before the batch ends (there is
        // no event loop in this browser yet).
        self.run_timers();
        (ERR_NONE, self.steps)
    }

    /// Like `run_program`, but returns the value of the last top-level
    /// expression statement (used for the harness and `javascript:` URLs).
    pub fn run_program_value(&mut self, stmts: &[u32]) -> (u8, Option<Value>) {
        let mut last: Option<Value> = None;
        for &s in stmts {
            let st = match parse::stmt_at(s) {
                Some(x) => x,
                None => continue,
            };
            let r = if st.kind == parse::S_EXPR {
                match self.eval(st.a) {
                    Ok(v) => {
                        last = Some(v);
                        Ok(Flow::Normal)
                    }
                    Err(e) => Err(e),
                }
            } else {
                self.exec(s)
            };
            if let Err(e) = r {
                if e.code == ERR_BUDGET {
                    self.aborted = true;
                }
                return (e.code, last);
            }
        }
        self.run_timers();
        (ERR_NONE, last)
    }

    pub fn steps(&self) -> u32 {
        self.steps
    }

    /// Call a stored user function (an `addEventListener` / `onclick`
    /// handler) from outside a program run. Used by `js::dispatch`.
    pub fn invoke(&mut self, f: u16, args: &[Value; 8]) -> Result<Value, JErr> {
        self.call_value(Value::Func(f), *args)
    }

    // -- statements ---------------------------------------------------------

    fn exec(&mut self, s: u32) -> Result<Flow, JErr> {
        self.tick()?;
        let st = match parse::stmt_at(s) {
            Some(x) => *x,
            None => return Ok(Flow::Normal),
        };
        match st.kind {
            parse::S_EMPTY => Ok(Flow::Normal),
            parse::S_EXPR => {
                self.eval(st.a)?;
                Ok(Flow::Normal)
            }
            parse::S_VAR => {
                let mut i = 0u32;
                while i < st.b {
                    let name = parse::var_name(st.a + i);
                    let init = parse::var_init(st.a + i);
                    let v = if init == parse::NILX {
                        Value::Undefined
                    } else {
                        self.eval(init)?
                    };
                    if env_find(self.env, name).is_none() {
                        env_declare(self.env, name, v);
                    } else {
                        env_assign(self.env, name, v);
                    }
                    i += 1;
                }
                Ok(Flow::Normal)
            }
            parse::S_FUNC => {
                let f = st.a.min(0xFFFF) as u16;
                if f != NIL16 {
                    if let Some(fun) = value::func_get(f) {
                        let name = fun.name;
                        self.set_func_env(f, self.env);
                        if !name.is_empty() {
                            env_declare(self.env, name, Value::Func(f));
                        }
                    }
                }
                Ok(Flow::Normal)
            }
            parse::S_IF => {
                let c = self.eval(st.a)?;
                if c.truthy() {
                    self.exec(st.b)
                } else if st.c != parse::NILX {
                    self.exec(st.c)
                } else {
                    Ok(Flow::Normal)
                }
            }
            parse::S_BLOCK => {
                let mut node = st.a;
                while node != parse::NILX {
                    let child = parse::aux_at(node);
                    let f = self.exec(child)?;
                    match f {
                        Flow::Normal => {}
                        other => return Ok(other),
                    }
                    node = parse::aux_next(node);
                }
                Ok(Flow::Normal)
            }
            parse::S_WHILE => {
                loop {
                    self.tick()?;
                    let c = self.eval(st.a)?;
                    if !c.truthy() {
                        break;
                    }
                    match self.exec(st.b)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
                Ok(Flow::Normal)
            }
            parse::S_DO => {
                loop {
                    self.tick()?;
                    match self.exec(st.b)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                    let c = self.eval(st.a)?;
                    if !c.truthy() {
                        break;
                    }
                }
                Ok(Flow::Normal)
            }
            parse::S_FOR => {
                let mut scope = self.env;
                if st.a != parse::NILX {
                    // var/let init runs in the current environment.
                    self.exec(st.a)?;
                }
                loop {
                    self.tick()?;
                    if st.b != parse::NILX {
                        let c = self.eval(st.b)?;
                        if !c.truthy() {
                            break;
                        }
                    }
                    match self.exec(st.d)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                    if st.c != parse::NILX {
                        self.eval(st.c)?;
                    }
                }
                self.env = scope;
                Ok(Flow::Normal)
            }
            parse::S_FOROF => {
                let iter = self.eval(st.a)?;
                let arr = match iter {
                    Value::Obj(o) if value::obj_kind(o) == value::OBJ_ARRAY => o,
                    _ => return Ok(Flow::Normal),
                };
                let n = value::arr_len(arr);
                let mut i = 0usize;
                while i < n {
                    self.tick()?;
                    let v = value::arr_get(arr, i);
                    if env_find(self.env, st.s).is_none() {
                        env_declare(self.env, st.s, v);
                    } else {
                        env_assign(self.env, st.s, v);
                    }
                    match self.exec(st.b)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                    i += 1;
                }
                Ok(Flow::Normal)
            }
            parse::S_RETURN => {
                let v = if st.a == parse::NILX {
                    Value::Undefined
                } else {
                    self.eval(st.a)?
                };
                Ok(Flow::Return(v))
            }
            parse::S_BREAK => Ok(Flow::Break),
            parse::S_CONTINUE => Ok(Flow::Continue),
            parse::S_TRY => {
                match self.exec(st.a) {
                    Ok(Flow::Normal) => Ok(Flow::Normal),
                    Ok(other) => Ok(other),
                    Err(e) => {
                        if e.code == ERR_BUDGET {
                            return Err(e);
                        }
                        if st.b == parse::NILX {
                            return Err(e);
                        }
                        if !st.s.is_empty() {
                            let msg = if e.msg.is_empty() {
                                value::arena_str(e.kind_name())
                            } else {
                                e.msg
                            };
                            env_declare(self.env, st.s, Value::Str(msg));
                        }
                        self.exec(st.b)
                    }
                }
            }
            parse::S_THROW => {
                let v = self.eval(st.a)?;
                let msg = self.to_str(v);
                Err(JErr {
                    code: ERR_THROW,
                    msg,
                })
            }
            _ => Ok(Flow::Normal),
        }
    }

    fn set_func_env(&mut self, f: u16, env: u16) {
        value::func_set_env(f, env);
    }

    // -- expressions --------------------------------------------------------

    pub fn eval(&mut self, e: u32) -> Result<Value, JErr> {
        self.tick()?;
        let ex = match parse::expr_at(e) {
            Some(x) => *x,
            None => return Err(JErr::new(ERR_SYNTAX)),
        };
        match ex.kind {
            parse::E_NUM => Ok(Value::Num(ex.num)),
            parse::E_STR => Ok(Value::Str(ex.s)),
            parse::E_BOOL => Ok(Value::Bool(ex.a != 0)),
            parse::E_NULL => Ok(Value::Null),
            parse::E_UNDEF => Ok(Value::Undefined),
            parse::E_THIS => Ok(self.this),
            parse::E_IDENT => self.lookup(ex.s),
            parse::E_ARRAY => {
                let o = value::arr_new();
                if o == NIL16 {
                    return Err(JErr::new(ERR_OVERFLOW));
                }
                let mut node = ex.a;
                while node != parse::NILX {
                    let child = parse::aux_at(node);
                    let v = self.eval(child)?;
                    value::arr_push(o, v);
                    node = parse::aux_next(node);
                }
                Ok(Value::Obj(o))
            }
            parse::E_OBJECT => {
                let o = value::obj_new(value::OBJ_PLAIN);
                if o == NIL16 {
                    return Err(JErr::new(ERR_OVERFLOW));
                }
                let mut node = ex.a;
                while node != parse::NILX {
                    let pair = parse::aux_at(node);
                    let k = parse::obj_key(pair);
                    let v = self.eval(parse::obj_val(pair))?;
                    value::prop_set(o, k, v);
                    node = parse::aux_next(node);
                }
                Ok(Value::Obj(o))
            }
            parse::E_FUNC => {
                let f = ex.a as u16;
                value::func_set_env(f, self.env);
                Ok(Value::Func(f))
            }
            parse::E_MEMBER => {
                let obj = self.eval(ex.a)?;
                Ok(self.get_member(obj, ex.s))
            }
            parse::E_INDEX => {
                let obj = self.eval(ex.a)?;
                let key = self.eval(ex.b)?;
                Ok(self.get_index(obj, key))
            }
            parse::E_CALL => self.eval_call(ex),
            parse::E_NEW => self.eval_new(ex),
            parse::E_UNARY => {
                let v = self.eval_unary_operand(ex)?;
                self.unary(ex.a as u8, v)
            }
            parse::E_BINARY => {
                let l = self.eval(ex.b)?;
                let r = self.eval(ex.c)?;
                self.binary(ex.a as u8, l, r)
            }
            parse::E_LOGIC => {
                let l = self.eval(ex.b)?;
                match ex.a as u8 {
                    parse::L_AND => {
                        if l.truthy() {
                            self.eval(ex.c)
                        } else {
                            Ok(l)
                        }
                    }
                    parse::L_OR => {
                        if l.truthy() {
                            Ok(l)
                        } else {
                            self.eval(ex.c)
                        }
                    }
                    _ => {
                        // Nullish coalescing.
                        if l.is_nullish() {
                            self.eval(ex.c)
                        } else {
                            Ok(l)
                        }
                    }
                }
            }
            parse::E_COND => {
                let c = self.eval(ex.a)?;
                if c.truthy() {
                    self.eval(ex.b)
                } else {
                    self.eval(ex.c)
                }
            }
            parse::E_ASSIGN => self.eval_assign(ex),
            parse::E_UPDATE => self.eval_update(ex),
            parse::E_SEQ => {
                let mut v = Value::Undefined;
                let mut node = ex.a;
                while node != parse::NILX {
                    v = self.eval(parse::aux_at(node))?;
                    node = parse::aux_next(node);
                }
                Ok(v)
            }
            _ => Err(JErr::new(ERR_UNSUPPORTED)),
        }
    }

    fn eval_unary_operand(&mut self, ex: Expr) -> Result<Value, JErr> {
        if ex.a as u8 == parse::U_TYPEOF {
            // `typeof undeclaredName` is "undefined", not a ReferenceError.
            if let Some(op) = parse::expr_at(ex.b) {
                if op.kind == parse::E_IDENT {
                    return Ok(match env_find(self.env, op.s) {
                        Some(v) => v,
                        None => match self.builtin(op.s) {
                            Some(v) => v,
                            None => Value::Undefined,
                        },
                    });
                }
            }
        }
        self.eval(ex.b)
    }

    fn unary(&mut self, op: u8, v: Value) -> Result<Value, JErr> {
        match op {
            parse::U_NOT => Ok(Value::Bool(!v.truthy())),
            parse::U_NEG => Ok(Value::Num(-v.to_num())),
            parse::U_POS => Ok(Value::Num(v.to_num())),
            parse::U_BITNOT => Ok(Value::Num((!(v.to_num() as i64) as i32) as f64)),
            parse::U_VOID => Ok(Value::Undefined),
            parse::U_TYPEOF => {
                let s = match v {
                    Value::Undefined => "undefined",
                    Value::Null | Value::Obj(_) => "object",
                    Value::Bool(_) => "boolean",
                    Value::Num(_) => "number",
                    Value::Str(_) => "string",
                    Value::Func(_) => "function",
                };
                Ok(Value::Str(value::arena_str(s)))
            }
            _ => Ok(Value::Undefined),
        }
    }

    fn binary(&mut self, op: u8, l: Value, r: Value) -> Result<Value, JErr> {
        match op {
            parse::OP_ADD => {
                if matches!(l, Value::Str(_)) || matches!(r, Value::Str(_)) {
                    let a = self.to_str(l);
                    let b = self.to_str(r);
                    Ok(Value::Str(jstr_concat(a, b)))
                } else {
                    Ok(Value::Num(l.to_num() + r.to_num()))
                }
            }
            parse::OP_SUB => Ok(Value::Num(l.to_num() - r.to_num())),
            parse::OP_MUL => Ok(Value::Num(l.to_num() * r.to_num())),
            parse::OP_DIV => Ok(Value::Num(l.to_num() / r.to_num())),
            parse::OP_MOD => Ok(Value::Num(l.to_num() % r.to_num())),
            parse::OP_EQ => Ok(Value::Bool(self.loose_eq(l, r))),
            parse::OP_NEQ => Ok(Value::Bool(!self.loose_eq(l, r))),
            parse::OP_SEQ => Ok(Value::Bool(self.strict_eq(l, r))),
            parse::OP_SNEQ => Ok(Value::Bool(!self.strict_eq(l, r))),
            parse::OP_LT => Ok(Value::Bool(self.less(l, r))),
            parse::OP_GT => Ok(Value::Bool(self.less(r, l))),
            parse::OP_LE => Ok(Value::Bool(!self.less(r, l))),
            parse::OP_GE => Ok(Value::Bool(!self.less(l, r))),
            parse::OP_BAND => Ok(Value::Num(((l.to_num() as i64) & (r.to_num() as i64)) as f64)),
            parse::OP_BOR => Ok(Value::Num(((l.to_num() as i64) | (r.to_num() as i64)) as f64)),
            parse::OP_BXOR => Ok(Value::Num(((l.to_num() as i64) ^ (r.to_num() as i64)) as f64)),
            parse::OP_SHL => Ok(Value::Num(
                (((l.to_num() as i64) << ((r.to_num() as u32) & 31)) as f64),
            )),
            parse::OP_SHR => Ok(Value::Num(
                (((l.to_num() as i64) >> ((r.to_num() as u32) & 31)) as f64),
            )),
            parse::OP_USHR => Ok(Value::Num(
                (((l.to_num() as u32) >> ((r.to_num() as u32) & 31)) as f64),
            )),
            _ => Ok(Value::Undefined),
        }
    }

    /// Relational ordering: `less(l, r)` is true when `l < r`.
    fn less(&mut self, l: Value, r: Value) -> bool {
        if let (Value::Str(a), Value::Str(b)) = (l, r) {
            return a.bytes() < b.bytes();
        }
        l.to_num() < r.to_num()
    }

    fn loose_eq(&self, l: Value, r: Value) -> bool {
        match (l, r) {
            (Value::Undefined, Value::Null) | (Value::Null, Value::Undefined) => true,
            (Value::Num(a), Value::Num(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => value::jstr_eq(a, b),
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Null, Value::Null) | (Value::Undefined, Value::Undefined) => true,
            (Value::Obj(a), Value::Obj(b)) => a == b,
            (Value::Func(a), Value::Func(b)) => a == b,
            _ => {
                if l.is_nullish() || r.is_nullish() {
                    return false;
                }
                l.to_num() == r.to_num()
            }
        }
    }

    fn strict_eq(&self, l: Value, r: Value) -> bool {
        match (l, r) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Num(a), Value::Num(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => value::jstr_eq(a, b),
            (Value::Obj(a), Value::Obj(b)) => a == b,
            (Value::Func(a), Value::Func(b)) => a == b,
            _ => false,
        }
    }

    fn eval_call(&mut self, ex: Expr) -> Result<Value, JErr> {
        // Method call: evaluate the receiver once and dispatch by name.
        if let Some(callee) = parse::expr_at(ex.a) {
            if callee.kind == parse::E_MEMBER {
                let recv = self.eval(callee.a)?;
                let args = self.eval_args(ex.b, ex.c)?;
                return self.call_method(recv, callee.s, &args);
            }
        }
        let f = self.eval(ex.a)?;
        let args = self.eval_args(ex.b, ex.c)?;
        self.call_value(f, args)
    }

    fn eval_args(&mut self, start: u32, _n: u32) -> Result<[Value; 8], JErr> {
        let mut args = [Value::Undefined; 8];
        let mut node = start;
        let mut i = 0usize;
        while node != parse::NILX && i < args.len() {
            args[i] = self.eval(parse::aux_at(node))?;
            node = parse::aux_next(node);
            i += 1;
        }
        Ok(args)
    }

    fn arg(args: &[Value], i: usize) -> Value {
        if i < args.len() {
            args[i]
        } else {
            Value::Undefined
        }
    }

    fn eval_new(&mut self, ex: Expr) -> Result<Value, JErr> {
        let args = self.eval_args(ex.b, ex.c)?;
        let f = self.eval(ex.a)?;
        // Builtin constructors return primitives; user constructors build an
        // object and run their body (without `this` support, they return their
        // explicit return value when there is one).
        if let Value::Func(idx) = f {
            if idx >= NATIVE_BASE {
                return self.call_native((idx & 0x7FFF) as u8, &args);
            }
        }
        self.call_value(f, args)
    }

    fn eval_assign(&mut self, ex: Expr) -> Result<Value, JErr> {
        let target = match parse::expr_at(ex.b) {
            Some(t) => *t,
            None => return Err(JErr::new(ERR_SYNTAX)),
        };
        let rhs = self.eval(ex.c)?;
        let v = if ex.a as u8 == parse::A_SET {
            rhs
        } else {
            let cur = self.read_target(target)?;
            self.binary(assign_to_binary(ex.a as u8), cur, rhs)?
        };
        match target.kind {
            parse::E_IDENT => {
                if !env_assign(self.env, target.s, v) {
                    env_declare(self.global, target.s, v);
                }
            }
            parse::E_MEMBER => {
                let obj = self.eval(target.a)?;
                self.set_member(obj, target.s, v);
            }
            parse::E_INDEX => {
                let obj = self.eval(target.a)?;
                let key = self.eval(target.b)?;
                self.set_index(obj, key, v);
            }
            _ => return Err(JErr::new(ERR_SYNTAX)),
        }
        Ok(v)
    }

    fn read_target(&mut self, t: Expr) -> Result<Value, JErr> {
        match t.kind {
            parse::E_IDENT => self.lookup(t.s),
            parse::E_MEMBER => {
                let o = self.eval(t.a)?;
                Ok(self.get_member(o, t.s))
            }
            parse::E_INDEX => {
                let o = self.eval(t.a)?;
                let k = self.eval(t.b)?;
                Ok(self.get_index(o, k))
            }
            _ => Err(JErr::new(ERR_SYNTAX)),
        }
    }

    fn eval_update(&mut self, ex: Expr) -> Result<Value, JErr> {
        let target = match parse::expr_at(ex.b) {
            Some(t) => *t,
            None => return Err(JErr::new(ERR_SYNTAX)),
        };
        let old = self.read_target(target)?;
        let delta = if ex.a == 1 { 1.0 } else { -1.0 };
        let newv = Value::Num(old.to_num() + delta);
        match target.kind {
            parse::E_IDENT => {
                if !env_assign(self.env, target.s, newv) {
                    env_declare(self.global, target.s, newv);
                }
            }
            parse::E_MEMBER => {
                let o = self.eval(target.a)?;
                self.set_member(o, target.s, newv);
            }
            parse::E_INDEX => {
                let o = self.eval(target.a)?;
                let k = self.eval(target.b)?;
                self.set_index(o, k, newv);
            }
            _ => {}
        }
        Ok(if ex.c != 0 { newv } else { old })
    }

    // -- property access ----------------------------------------------------

    pub fn lookup(&mut self, name: JStr) -> Result<Value, JErr> {
        if let Some(v) = env_find(self.env, name) {
            return Ok(v);
        }
        if let Some(v) = self.builtin(name) {
            return Ok(v);
        }
        let mut msg = [0u8; 96];
        let nb = name.bytes();
        let mut n = 0usize;
        let pre = b"ReferenceError: ";
        msg[..pre.len()].copy_from_slice(pre);
        n += pre.len();
        let k = nb.len().min(msg.len() - n - 16);
        msg[n..n + k].copy_from_slice(&nb[..k]);
        n += k;
        let tail = b" is not defined";
        let k2 = tail.len().min(msg.len() - n);
        msg[n..n + k2].copy_from_slice(&tail[..k2]);
        n += k2;
        Err(JErr {
            code: ERR_REFERENCE,
            msg: value::arena_alloc(&msg[..n]),
        })
    }

    // -- promises and network ------------------------------------------------

    /// Settle a promise slot and run the callbacks linked to it.
    fn settle(&mut self, s: u16, val: Value, rejected: bool) {
        if slot_state(s) != SLOT_PENDING {
            return;
        }
        // SAFETY: single-threaded interpreter state.
        unsafe {
            SLOT_STATE[s as usize] = if rejected { SLOT_ERR } else { SLOT_OK };
            SLOT_VAL[s as usize] = val;
        }
        self.flush_slot(s);
    }

    /// Link `s`'s value to `link`: used when a callback returned another
    /// promise, so the outer chain settles when the inner one does.
    fn add_adapter(&mut self, s: u16, link: u16) {
        if s as usize >= MAX_PROMISE_SLOTS {
            return;
        }
        // SAFETY: single-threaded interpreter state.
        let i = unsafe { CB_N };
        if i >= MAX_PROMISE_CBS {
            return;
        }
        unsafe {
            CB_FUNC[i] = NIL16;
            CB_REJ[i] = NIL16;
            CB_LINK[i] = link;
            CB_NEXT[i] = NIL16;
            CB_N = i + 1;
            let t = s as usize;
            if SLOT_HEAD[t] == NIL16 {
                SLOT_HEAD[t] = i as u16;
            } else {
                CB_NEXT[SLOT_TAIL[t] as usize] = i as u16;
            }
            SLOT_TAIL[t] = i as u16;
        }
    }

    /// Run every callback a settled slot holds (including ones added while
    /// flushing, which keeps `then` chains working).
    fn flush_slot(&mut self, s: u16) {
        if s as usize >= MAX_PROMISE_SLOTS {
            return;
        }
        let mut guard = 0u32;
        loop {
            guard += 1;
            if guard > 64 {
                return;
            }
            // SAFETY: single-threaded interpreter state.
            let c = unsafe { SLOT_HEAD[s as usize] };
            if c == NIL16 {
                return;
            }
            // SAFETY: `c` was linked by `add_*` and is below `CB_N`.
            let (next, f, rf, link) = unsafe {
                let ci = c as usize;
                (CB_NEXT[ci], CB_FUNC[ci], CB_REJ[ci], CB_LINK[ci])
            };
            // SAFETY: single-threaded interpreter state.
            unsafe {
                SLOT_HEAD[s as usize] = next;
                if next == NIL16 {
                    SLOT_TAIL[s as usize] = NIL16;
                }
            }
            if link == NIL16 || link as usize >= MAX_PROMISE_SLOTS {
                continue;
            }
            let rejected = slot_state(s) == SLOT_ERR;
            let val = slot_value(s);
            let handler = if rejected { rf } else { f };
            if handler == NIL16 {
                // Identity adapter: forward state and value to the linked slot.
                self.settle(link, val, rejected);
                continue;
            }
            let mut args = [Value::Undefined; 8];
            args[0] = val;
            match self.call_value(Value::Func(handler), args) {
                Ok(rv) => {
                    if let Some(p) = slot_of(rv) {
                        match slot_state(p) {
                            SLOT_OK => {
                                let v = slot_value(p);
                                self.settle(link, v, false);
                            }
                            SLOT_ERR => {
                                let v = slot_value(p);
                                self.settle(link, v, true);
                            }
                            _ => self.add_adapter(p, link),
                        }
                    } else {
                        self.settle(link, rv, false);
                    }
                }
                Err(_) => self.settle(link, Value::Null, true),
            }
        }
    }

    /// `promise.then(onFulfilled, onRejected)`.
    fn promise_then(&mut self, obj: u16, args: &[Value; 8]) -> Result<Value, JErr> {
        let s = value::obj_aux(obj);
        let Some(next) = slot_new() else {
            return Err(JErr::new(ERR_OVERFLOW));
        };
        let ok = match Self::arg(args, 0) {
            Value::Func(f) => f,
            _ => NIL16,
        };
        let bad = match Self::arg(args, 1) {
            Value::Func(f) => f,
            _ => NIL16,
        };
        // SAFETY: single-threaded interpreter state.
        let i = unsafe { CB_N };
        if i < MAX_PROMISE_CBS && (s as usize) < MAX_PROMISE_SLOTS {
            unsafe {
                CB_FUNC[i] = ok;
                CB_REJ[i] = bad;
                CB_LINK[i] = next;
                CB_NEXT[i] = NIL16;
                CB_N = i + 1;
                let t = s as usize;
                if SLOT_HEAD[t] == NIL16 {
                    SLOT_HEAD[t] = i as u16;
                } else {
                    CB_NEXT[SLOT_TAIL[t] as usize] = i as u16;
                }
                SLOT_TAIL[t] = i as u16;
            }
        }
        if slot_state(s) != SLOT_PENDING {
            self.flush_slot(s);
        }
        Ok(slot_promise(next))
    }

    fn resolved(&mut self, v: Value) -> Value {
        let Some(s) = slot_new() else {
            return Value::Undefined;
        };
        self.settle(s, v, false);
        slot_promise(s)
    }

    fn rejected(&mut self, v: Value) -> Value {
        let Some(s) = slot_new() else {
            return Value::Undefined;
        };
        self.settle(s, v, true);
        slot_promise(s)
    }

    fn response_index(&self) -> Result<u8, JErr> {
        match self.this {
            Value::Obj(o)
                if value::obj_kind(o) == value::OBJ_RESPONSE
                    || value::obj_kind(o) == value::OBJ_HEADERS =>
            {
                Ok(value::obj_aux(o) as u8)
            }
            _ => Err(JErr::new(ERR_TYPE)),
        }
    }

    fn response_value(i: u8) -> Value {
        Value::Obj(value::obj_new_aux(value::OBJ_RESPONSE, i as u16))
    }

    fn response_body(i: u8) -> JStr {
        if i < 8 {
            return JStr::EMPTY;
        }
        value::arena_alloc(super::fetch::decoded((i - 8) as usize))
    }

    /// Fire the `XMLHttpRequest` handlers recorded as object properties.
    fn xhr_fire(&mut self, xhr: u16, name: &[u8]) {
        let n = value::arena_str(core::str::from_utf8(name).unwrap_or(""));
        if let Value::Func(f) = value::prop_get(xhr, n) {
            let mut args = [Value::Undefined; 8];
            args[0] = Value::Obj(xhr);
            let _ = self.call_value(Value::Func(f), args);
        }
    }

    /// The transfer behind an XHR finished: publish the response fields and
    /// fire `readystatechange`/`load`/`error`. `FETCH_SLOT` is one-shot, so the
    /// 2 -> 3 -> 4 transitions all happen in this frame; the handlers still see
    /// them in order, which is what pages actually depend on.
    fn xhr_complete(&mut self, xhr: u16, i: usize, failed: bool) {
        let slot = super::fetch::promise(i);
        let _ = slot;
        let ready = value::arena_str("readyState");
        let status = value::arena_str("status");
        let text = value::arena_str("responseText");
        let response = value::arena_str("response");
        let rurl = value::arena_str("responseURL");
        let fi = value::arena_str("__fi");
        value::prop_set(xhr, fi, Value::Num(i as f64 + 1.0));
        value::prop_set(xhr, ready, Value::Num(2.0));
        self.xhr_fire(xhr, b"onreadystatechange");
        value::prop_set(xhr, ready, Value::Num(3.0));
        self.xhr_fire(xhr, b"onreadystatechange");
        value::prop_set(xhr, ready, Value::Num(4.0));
        value::prop_set(
            xhr,
            status,
            Value::Num(if failed { 0.0 } else { super::fetch::status(i) as f64 }),
        );
        value::prop_set(
            xhr,
            rurl,
            Value::Str(value::arena_alloc(if failed {
                super::fetch::url_of(i)
            } else {
                super::fetch::response_url(i)
            })),
        );
        if !failed {
            let body = value::arena_alloc(super::fetch::decoded(i));
            value::prop_set(xhr, text, Value::Str(body));
            value::prop_set(xhr, response, Value::Str(body));
        } else {
            value::prop_set(xhr, text, Value::Str(JStr::EMPTY));
        }
        self.xhr_fire(xhr, b"onreadystatechange");
        if failed {
            self.xhr_fire(xhr, b"onerror");
        } else {
            self.xhr_fire(xhr, b"onload");
        }
    }

    /// Resolve the requests whose body arrived (called from the engine pump).
    pub fn pump_network(&mut self) -> bool {
        let mut ran = false;
        // One JS fetch transfer at a time on the reserved slot; starting it is
        // progress even before it completes, so the engine keeps pumping.
        if super::fetch::pump() {
            ran = true;
        }
        let mut guard = 0u32;
        while guard < 8 {
            guard += 1;
            let Some(i) = super::fetch::next_ready() else {
                break;
            };
            let slot = super::fetch::promise(i);
            let failed = super::fetch::failed(i);
            let xhr = super::fetch::xhr_of(i);
            if xhr != NIL16 {
                self.xhr_complete(xhr, i, failed);
            } else if slot != NIL16 {
                let v = if failed {
                    Value::Null
                } else {
                    Self::response_value(8 + i as u8)
                };
                self.settle(slot, v, failed);
            }
            super::fetch::consume(i);
            ran = true;
        }
        if ran {
            self.run_timers();
        }
        ran
    }

    // -- builtin namespaces --------------------------------------------------

    fn builtin(&mut self, name: JStr) -> Option<Value> {
        let b = name.bytes();
        // `window` and its aliases are the global object. The object itself is
        // a plain object; `get_member`/`set_member` proxy it to the globals.
        if b == b"window" || b == b"globalThis" || b == b"self" {
            return Some(Value::Obj(self.win_obj));
        }
        if b == b"Math" {
            return Some(Value::Obj(self.math_obj));
        }
        if b == b"console" {
            return Some(Value::Obj(self.console_obj));
        }
        if b == b"JSON" {
            return Some(Value::Obj(self.json_obj));
        }
        if b == b"document" {
            return Some(Value::Obj(self.doc_obj));
        }
        if b == b"localStorage" {
            return Some(super::platform::storage_object(super::platform::STORE_LOCAL));
        }
        if b == b"sessionStorage" {
            return Some(super::platform::storage_object(super::platform::STORE_SESSION));
        }
        if b == b"navigator" || b == b"clientInformation" {
            return Some(super::platform::navigator_object());
        }
        if b == b"location" {
            // A navigation request wins over the initial document URL.
            let nav = super::platform::nav_href();
            let page = super::platform::page_url();
            let url = if !nav.bytes().is_empty() {
                nav.bytes()
            } else if !page.is_empty() {
                page
            } else {
                self.io.url()
            };
            return Some(super::platform::location_object(url));
        }
        if b == b"history" {
            return Some(super::platform::history_object());
        }
        if b == b"performance" {
            return Some(super::platform::performance_object());
        }
        let id = match b {
            b"matchMedia" => N_MATCH_MEDIA,
            b"fetch" => N_FETCH,
            b"XMLHttpRequest" => N_XHR_NEW,
            b"setTimeout" => N_TIMER_SET,
            b"clearTimeout" => N_TIMER_CLEAR,
            b"requestAnimationFrame" => N_RAF,
            b"parseInt" => N_PARSE_INT,
            b"parseFloat" => N_PARSE_FLOAT,
            b"isNaN" => N_ISNAN,
            b"String" => N_STRING,
            b"Number" => N_NUMBER,
            b"Boolean" => N_BOOLEAN,
            b"undefined" => return Some(Value::Undefined),
            b"NaN" => return Some(Value::Num(f64::NAN)),
            b"Infinity" => return Some(Value::Num(f64::INFINITY)),
            _ => return None,
        };
        Some(native_value(id))
    }

    fn get_member(&mut self, obj: Value, name: JStr) -> Value {
        match obj {
            Value::Obj(o) => {
                // `window.NAME` reads a global or a builtin namespace; a page
                // that uses `var answer` and `window.answer` must see one value.
                if o == self.win_obj {
                    if let Some(v) = self.builtin(name) {
                        return v;
                    }
                    if let Some(v) = env_find(self.global, name) {
                        return v;
                    }
                }
                self.obj_member(o, name)
            }
            Value::Str(s) => {
                if name.eq_ascii(b"length") {
                    Value::Num(s.bytes().len() as f64)
                } else {
                    Value::Undefined
                }
            }
            Value::Func(f) => {
                if name.eq_ascii(b"name") {
                    match value::func_get(f) {
                        Some(fun) => Value::Str(fun.name),
                        None => Value::Undefined,
                    }
                } else {
                    Value::Undefined
                }
            }
            _ => Value::Undefined,
        }
    }

    fn obj_member(&mut self, o: u16, name: JStr) -> Value {
        match value::obj_kind(o) {
            value::OBJ_ARRAY => {
                if name.eq_ascii(b"length") {
                    return Value::Num(value::arr_len(o) as f64);
                }
                if let Some(i) = parse_index(name.bytes()) {
                    return value::arr_get(o, i);
                }
                Value::Undefined
            }
            value::OBJ_MATH => {
                let id = match name.bytes() {
                    b"abs" => N_MATH_ABS,
                    b"floor" => N_MATH_FLOOR,
                    b"ceil" => N_MATH_CEIL,
                    b"round" => N_MATH_ROUND,
                    b"random" => N_MATH_RANDOM,
                    b"min" => N_MATH_MIN,
                    b"max" => N_MATH_MAX,
                    b"pow" => N_MATH_POW,
                    b"sqrt" => N_MATH_SQRT,
                    b"PI" => return Value::Num(core::f64::consts::PI),
                    _ => return Value::Undefined,
                };
                native_value(id)
            }
            value::OBJ_CONSOLE => {
                let id = match name.bytes() {
                    b"log" => N_CONSOLE_LOG,
                    b"warn" => N_CONSOLE_WARN,
                    b"error" => N_CONSOLE_ERROR,
                    _ => return Value::Undefined,
                };
                native_value(id)
            }
            value::OBJ_JSON => {
                let id = match name.bytes() {
                    b"stringify" => N_JSON_STRINGIFY,
                    b"parse" => N_JSON_PARSE,
                    _ => return Value::Undefined,
                };
                native_value(id)
            }
            value::OBJ_PROMISE => {
                if name.eq_ascii(b"then") {
                    return native_value(N_PROMISE_THEN);
                }
                if name.eq_ascii(b"catch") {
                    return native_value(N_PROMISE_CATCH);
                }
                Value::Undefined
            }
            value::OBJ_RESPONSE => {
                let i = value::obj_aux(o) as u8;
                // `fetch` responses are encoded with their index offset by 8 so
                // One object kind serves every `fetch` response.
                let fi = (i - 8) as usize;
                let failed = super::fetch::failed(fi);
                let status = if failed { 0 } else { super::fetch::status(fi) };
                match name.bytes() {
                    b"ok" => Value::Bool(!failed && status < 400),
                    b"status" => Value::Num(status as f64),
                    b"statusText" => {
                        Value::Str(value::arena_str(super::fetch::status_text(status)))
                    }
                    b"url" => Value::Str(value::arena_alloc(if failed {
                        super::fetch::url_of(fi)
                    } else {
                        super::fetch::response_url(fi)
                    })),
                    b"headers" => {
                        Value::Obj(value::obj_new_aux(value::OBJ_HEADERS, i as u16))
                    }
                    b"text" => native_value(N_RESP_TEXT),
                    b"json" => native_value(N_RESP_JSON),
                    _ => Value::Undefined,
                }
            }
            value::OBJ_HEADERS => {
                if name.eq_ascii(b"get") {
                    return native_value(N_HDR_GET);
                }
                Value::Undefined
            }
            value::OBJ_XHR => {
                if name.eq_ascii(b"open") {
                    return native_value(N_XHR_OPEN);
                }
                if name.eq_ascii(b"send") {
                    return native_value(N_XHR_SEND);
                }
                if name.eq_ascii(b"abort") {
                    return native_value(N_XHR_ABORT);
                }
                if name.eq_ascii(b"setRequestHeader") {
                    return native_value(N_XHR_SET_HDR);
                }
                if name.eq_ascii(b"getAllResponseHeaders") {
                    return native_value(N_XHR_GET_ALL);
                }
                if name.eq_ascii(b"getResponseHeader") {
                    return native_value(N_XHR_GET_HDR);
                }
                if name.eq_ascii(b"addEventListener") {
                    return native_value(N_MEDIA_NOP);
                }
                let v = value::prop_get(o, name);
                if !matches!(v, Value::Undefined) {
                    return v;
                }
                if name.eq_ascii(b"readyState") {
                    return Value::Num(0.0);
                }
                if name.eq_ascii(b"status") {
                    return Value::Num(0.0);
                }
                if name.eq_ascii(b"responseURL") {
                    return Value::Str(JStr::EMPTY);
                }
                if name.eq_ascii(b"responseText") || name.eq_ascii(b"response") {
                    return Value::Str(JStr::EMPTY);
                }
                Value::Undefined
            }
            value::OBJ_DOCUMENT => {
                if name.eq_ascii(b"cookie") {
                    return Value::Str(super::platform::cookie());
                }
                if name.eq_ascii(b"write") {
                    return native_value(N_DOC_WRITE);
                }
                if name.eq_ascii(b"getElementById") {
                    return native_value(N_DOC_GET_ID);
                }
                if name.eq_ascii(b"querySelector") {
                    return native_value(N_DOC_QUERY);
                }
                if name.eq_ascii(b"querySelectorAll") {
                    return native_value(N_DOC_QUERY_ALL);
                }
                if name.eq_ascii(b"getElementsByClassName") {
                    return native_value(N_DOC_BY_CLASS);
                }
                if name.eq_ascii(b"getElementsByTagName") {
                    return native_value(N_DOC_BY_TAG);
                }
                if name.eq_ascii(b"createElement") {
                    return native_value(N_DOC_CREATE_EL);
                }
                if name.eq_ascii(b"createTextNode") {
                    return native_value(N_DOC_CREATE_TEXT);
                }
                if name.eq_ascii(b"addEventListener") {
                    return native_value(N_DOC_LISTEN);
                }
                let dom = match self.io.dom() {
                    Some(d) => d,
                    None => return Value::Undefined,
                };
                let tag = if name.eq_ascii(b"body") {
                    Some(crate::web::Tag::Body)
                } else if name.eq_ascii(b"head") {
                    Some(crate::web::Tag::Head)
                } else if name.eq_ascii(b"documentElement") {
                    Some(crate::web::Tag::Html)
                } else {
                    None
                };
                match tag {
                    Some(t) => {
                        let n = dom.find(dom.root, t);
                        if n == crate::web::NIL {
                            Value::Null
                        } else {
                            super::dom::wrap(n)
                        }
                    }
                    None => Value::Undefined,
                }
            }
            value::OBJ_STORAGE => {
                if name.eq_ascii(b"length") {
                    return Value::Num(super::platform::storage_len(value::obj_aux(o) as u8) as f64);
                }
                let id = match name.bytes() {
                    b"getItem" => N_STORE_GET,
                    b"setItem" => N_STORE_SET,
                    b"removeItem" => N_STORE_REMOVE,
                    b"clear" => N_STORE_CLEAR,
                    b"key" => N_STORE_KEY,
                    // A stored key is readable as a property too:
                    // `localStorage.p = 'v'; localStorage.p` gives 'v'.
                    // A missing property reads as `undefined` (while getItem
                    // returns `null`), as the storage spec says.
                    _ => {
                        return match super::platform::storage_get(value::obj_aux(o) as u8, name) {
                            Value::Str(v) => Value::Str(v),
                            _ => Value::Undefined,
                        };
                    }
                };
                native_value(id)
            }
            value::OBJ_LOCATION => {
                let id = match name.bytes() {
                    b"assign" => N_LOC_ASSIGN,
                    b"replace" => N_LOC_REPLACE,
                    b"reload" => N_LOC_RELOAD,
                    _ => return value::prop_get(o, name),
                };
                native_value(id)
            }
            value::OBJ_MEDIA => match name.bytes() {
                b"addListener" | b"removeListener" | b"addEventListener"
                | b"removeEventListener" => native_value(N_MEDIA_NOP),
                _ => value::prop_get(o, name),
            },
            value::OBJ_ELEMENT | value::OBJ_STYLE | value::OBJ_CLASSLIST
            | super::dom::OBJ_DATASET => self.dom_member(o, name),
            _ => value::prop_get(o, name),
        }
    }

    /// Member read on a DOM wrapper object.
    fn dom_member(&mut self, o: u16, name: JStr) -> Value {
        let kind = value::obj_kind(o);
        let node = value::obj_aux(o);
        let dom = match self.io.dom() {
            Some(d) => d,
            None => return Value::Undefined,
        };
        if node == crate::web::NIL || (node as usize) >= dom.count {
            return Value::Null;
        }
        if kind == super::dom::OBJ_DATASET {
            let nb = name.bytes();
            return match super::dom::dataset_get(dom, node, nb) {
                Some(s) => Value::Str(value::arena_alloc(dom.bytes(s))),
                None => Value::Undefined,
            };
        }
        if kind == value::OBJ_STYLE {
            return super::dom::style_get(dom, node, name.bytes());
        }
        if kind == value::OBJ_CLASSLIST {
            if name.eq_ascii(b"length") {
                return Value::Num(super::dom::class_count(dom, node) as f64);
            }
            return Value::Undefined;
        }
        // Element wrapper.
        let nb = name.bytes();
        if let Some(idx) = parse_index(nb) {
            return super::dom::child_at(dom, node, idx);
        }
        let nd = dom.node(node);
        if name.eq_ascii(b"textContent") {
            return super::dom::text_value(dom, node);
        }
        if name.eq_ascii(b"innerHTML") {
            return super::dom::inner_html_value(dom, node);
        }
        if name.eq_ascii(b"id") {
            return Value::Str(value::arena_alloc(dom.bytes(nd.id)));
        }
        if name.eq_ascii(b"className") {
            return Value::Str(value::arena_alloc(dom.bytes(nd.class)));
        }
        if name.eq_ascii(b"style") {
            return super::dom::wrap_style(node);
        }
        if name.eq_ascii(b"classList") {
            return super::dom::wrap_class_list(node);
        }
        if name.eq_ascii(b"dataset") {
            return super::dom::wrap_dataset(node);
        }
        if name.eq_ascii(b"children") || name.eq_ascii(b"childNodes") {
            return super::dom::children_array(dom, node);
        }
        if name.eq_ascii(b"parentNode") {
            return super::dom::parent_of(dom, node);
        }
        if name.eq_ascii(b"firstElementChild") {
            return super::dom::first_element_child(dom, node);
        }
        if name.eq_ascii(b"lastElementChild") {
            return super::dom::last_element_child(dom, node);
        }
        if name.eq_ascii(b"nextElementSibling") {
            return super::dom::next_element_sibling(dom, node);
        }
        if name.eq_ascii(b"previousElementSibling") {
            return super::dom::previous_element_sibling(dom, node);
        }
        if name.eq_ascii(b"value") {
            return Value::Str(value::arena_alloc(dom.bytes(nd.value)));
        }
        if name.eq_ascii(b"href") {
            return Value::Str(value::arena_alloc(dom.bytes(nd.href)));
        }
        if name.eq_ascii(b"src") {
            return Value::Str(value::arena_alloc(dom.bytes(nd.src)));
        }
        if name.eq_ascii(b"checked") {
            return Value::Bool(nd.checked);
        }
        if name.eq_ascii(b"tagName") || name.eq_ascii(b"nodeName") {
            return match nd.tag.name() {
                Some(n) => Value::Str(value::arena_alloc(n.as_bytes())),
                None => Value::Str(JStr::EMPTY),
            };
        }
        if name.eq_ascii(b"nodeType") {
            return Value::Num(1.0);
        }
        if name.eq_ascii(b"length") {
            return Value::Num(super::dom::child_count(dom, node) as f64);
        }
        value::prop_get(o, name)
    }

    /// Member write on a DOM wrapper object.
    fn dom_set(&mut self, o: u16, name: JStr, v: Value) {
        let kind = value::obj_kind(o);
        let node = value::obj_aux(o);
        let nb = name.bytes();
        if kind == super::dom::OBJ_DATASET {
            let s = self.to_str(v);
            let val = s.bytes();
            if let Some(dom) = self.io.dom() {
                if node != crate::web::NIL && (node as usize) < dom.count {
                    super::dom::dataset_set(dom, node, nb, val);
                }
            }
            return;
        }
        if kind == value::OBJ_STYLE {
            let s = self.to_str(v);
            let val = s.bytes();
            if let Some(dom) = self.io.dom() {
                if node != crate::web::NIL && (node as usize) < dom.count {
                    super::dom::style_set(dom, node, nb, val);
                }
            }
            return;
        }
        if kind == value::OBJ_CLASSLIST {
            return;
        }
        if nb.eq_ignore_ascii_case(b"onclick") {
            if let Value::Func(f) = v {
                super::dom::add_listener(node, super::dom::KIND_CLICK, f);
            }
            return;
        }
        if nb.eq_ignore_ascii_case(b"textContent") {
            let s = self.to_str(v);
            let val = s.bytes();
            if let Some(dom) = self.io.dom() {
                super::dom::set_text(dom, node, val);
            }
            return;
        }
        if nb.eq_ignore_ascii_case(b"innerHTML") {
            let s = self.to_str(v);
            let val = s.bytes();
            if let Some(dom) = self.io.dom() {
                super::dom::set_inner_html(dom, node, val);
            }
            return;
        }
        if nb.eq_ignore_ascii_case(b"checked") {
            if let Some(dom) = self.io.dom() {
                if node != crate::web::NIL && (node as usize) < dom.count {
                    dom.node_mut(node).checked = v.truthy();
                }
            }
            return;
        }
        if nb.eq_ignore_ascii_case(b"id")
            || nb.eq_ignore_ascii_case(b"className")
            || nb.eq_ignore_ascii_case(b"style")
            || nb.eq_ignore_ascii_case(b"href")
            || nb.eq_ignore_ascii_case(b"src")
            || nb.eq_ignore_ascii_case(b"value")
            || nb.eq_ignore_ascii_case(b"type")
        {
            let s = self.to_str(v);
            let val = s.bytes();
            let attr: &[u8] = if nb.eq_ignore_ascii_case(b"className") {
                b"class"
            } else {
                nb
            };
            if let Some(dom) = self.io.dom() {
                if node != crate::web::NIL && (node as usize) < dom.count {
                    super::dom::attr_set(dom, node, attr, val);
                }
            }
            return;
        }
        if nb.eq_ignore_ascii_case(b"width") || nb.eq_ignore_ascii_case(b"height") {
            let n = v.to_num();
            let px = if n.is_finite() { n as i16 } else { 0 };
            if let Some(dom) = self.io.dom() {
                if node != crate::web::NIL && (node as usize) < dom.count {
                    if nb.eq_ignore_ascii_case(b"width") {
                        dom.node_mut(node).width = px;
                    } else {
                        dom.node_mut(node).height = px;
                    }
                }
            }
            return;
        }
        value::prop_set(o, name, v);
    }

    /// Method call on a DOM wrapper (`element.*`, `element.style.*`,
    /// `element.classList.*`).
    fn dom_method(
        &mut self,
        o: u16,
        name: JStr,
        args: &[Value; 8],
    ) -> Option<Result<Value, JErr>> {
        let kind = value::obj_kind(o);
        let node = value::obj_aux(o);
        let nb = name.bytes();
        let a0 = Self::arg(args, 0);
        let a1 = Self::arg(args, 1);
        if kind == value::OBJ_CLASSLIST {
            if nb.eq_ignore_ascii_case(b"contains") {
                let t = self.to_str(a0);
                let tok = t.bytes();
                let r = match self.io.dom() {
                    Some(dom) => super::dom::class_contains(dom, node, tok),
                    None => false,
                };
                return Some(Ok(Value::Bool(r)));
            }
            if nb.eq_ignore_ascii_case(b"add") {
                let t = self.to_str(a0);
                let tok = t.bytes();
                if let Some(dom) = self.io.dom() {
                    super::dom::class_add(dom, node, tok);
                }
                return Some(Ok(Value::Undefined));
            }
            if nb.eq_ignore_ascii_case(b"remove") {
                let t = self.to_str(a0);
                let tok = t.bytes();
                if let Some(dom) = self.io.dom() {
                    super::dom::class_remove(dom, node, tok);
                }
                return Some(Ok(Value::Undefined));
            }
            if nb.eq_ignore_ascii_case(b"toggle") {
                let t = self.to_str(a0);
                let tok = t.bytes();
                let now = match self.io.dom() {
                    Some(dom) => super::dom::class_toggle(dom, node, tok),
                    None => false,
                };
                return Some(Ok(Value::Bool(now)));
            }
            return Some(Err(JErr::new(ERR_TYPE)));
        }
        if kind == value::OBJ_STYLE {
            if nb.eq_ignore_ascii_case(b"setProperty") {
                let p = self.to_str(a0);
                let pn = p.bytes();
                let v = self.to_str(a1);
                let val = v.bytes();
                if let Some(dom) = self.io.dom() {
                    super::dom::style_set(dom, node, pn, val);
                }
                return Some(Ok(Value::Undefined));
            }
            if nb.eq_ignore_ascii_case(b"getPropertyValue") {
                let p = self.to_str(a0);
                let pn = p.bytes();
                let v = match self.io.dom() {
                    Some(dom) => super::dom::style_get(dom, node, pn),
                    None => Value::Str(JStr::EMPTY),
                };
                return Some(Ok(v));
            }
            if nb.eq_ignore_ascii_case(b"removeProperty") {
                let p = self.to_str(a0);
                let pn = p.bytes();
                if let Some(dom) = self.io.dom() {
                    super::dom::style_set(dom, node, pn, JStr::EMPTY.bytes());
                }
                return Some(Ok(Value::Undefined));
            }
            return Some(Err(JErr::new(ERR_TYPE)));
        }
        // Element methods.
        if nb.eq_ignore_ascii_case(b"appendChild")
            || nb.eq_ignore_ascii_case(b"append")
            || nb.eq_ignore_ascii_case(b"insertBefore")
        {
            let child = match super::dom::node_of(a0) {
                Some(c) => c,
                None => return Some(Ok(Value::Null)),
            };
            let ok = match self.io.dom() {
                Some(dom) => super::dom::append_child(dom, node, child),
                None => false,
            };
            return Some(Ok(if ok { super::dom::wrap(child) } else { Value::Null }));
        }
        if nb.eq_ignore_ascii_case(b"removeChild") {
            let child = match super::dom::node_of(a0) {
                Some(c) => c,
                None => return Some(Ok(Value::Null)),
            };
            let ok = match self.io.dom() {
                Some(dom) => super::dom::remove_child(dom, node, child),
                None => false,
            };
            return Some(Ok(if ok { super::dom::wrap(child) } else { Value::Null }));
        }
        if nb.eq_ignore_ascii_case(b"getAttribute") {
            let t = self.to_str(a0);
            let an = t.bytes();
            let v = match self.io.dom() {
                Some(dom) => super::dom::attr_get(dom, node, an),
                None => Value::Null,
            };
            return Some(Ok(v));
        }
        if nb.eq_ignore_ascii_case(b"setAttribute") {
            let t = self.to_str(a0);
            let an = t.bytes();
            let v = self.to_str(a1);
            let av = v.bytes();
            if let Some(dom) = self.io.dom() {
                super::dom::attr_set(dom, node, an, av);
            }
            return Some(Ok(Value::Undefined));
        }
        if nb.eq_ignore_ascii_case(b"removeAttribute") {
            let t = self.to_str(a0);
            let an = t.bytes();
            if let Some(dom) = self.io.dom() {
                super::dom::attr_remove(dom, node, an);
            }
            return Some(Ok(Value::Undefined));
        }
        if nb.eq_ignore_ascii_case(b"hasAttribute") {
            let t = self.to_str(a0);
            let an = t.bytes();
            let r = match self.io.dom() {
                Some(dom) => super::dom::has_attr(dom, node, an),
                None => false,
            };
            return Some(Ok(Value::Bool(r)));
        }
        if nb.eq_ignore_ascii_case(b"getAttributeNames") {
            let mut names = [crate::web::Str::EMPTY; 32];
            let mut n = 0usize;
            if let Some(dom) = self.io.dom() {
                n = super::dom::attr_names(dom, node, &mut names);
            }
            let a = value::arr_new();
            let mut i = 0usize;
            while i < n && i < names.len() {
                let bytes = match self.io.dom() {
                    Some(dom) => dom.bytes(names[i]),
                    None => continue,
                };
                value::arr_push(a, Value::Str(value::arena_alloc(bytes)));
                i += 1;
            }
            return Some(Ok(Value::Obj(a)));
        }
        if nb.eq_ignore_ascii_case(b"matches") {
            let t = self.to_str(a0);
            let sel = t.bytes();
            let r = match self.io.dom() {
                Some(dom) => super::dom::matches_sel(dom, node, sel),
                None => false,
            };
            return Some(Ok(Value::Bool(r)));
        }
        if nb.eq_ignore_ascii_case(b"closest") {
            let t = self.to_str(a0);
            let sel = t.bytes();
            let hit = match self.io.dom() {
                Some(dom) => super::dom::closest(dom, node, sel),
                None => crate::web::NIL,
            };
            return Some(Ok(if hit == crate::web::NIL {
                Value::Null
            } else {
                super::dom::wrap(hit)
            }));
        }
        if nb.eq_ignore_ascii_case(b"querySelector")
            || nb.eq_ignore_ascii_case(b"querySelectorAll")
        {
            let t = self.to_str(a0);
            let sel = t.bytes();
            let mut hits = [crate::web::NIL; 64];
            let n = match self.io.dom() {
                Some(dom) => super::dom::query(
                    dom,
                    node,
                    sel,
                    &mut hits,
                    nb.eq_ignore_ascii_case(b"querySelector"),
                ),
                None => 0,
            };
            if nb.eq_ignore_ascii_case(b"querySelector") {
                return Some(Ok(if n > 0 { super::dom::wrap(hits[0]) } else { Value::Null }));
            }
            let a = value::arr_new();
            let mut i = 0usize;
            while i < n {
                value::arr_push(a, super::dom::wrap(hits[i]));
                i += 1;
            }
            return Some(Ok(Value::Obj(a)));
        }
        if nb.eq_ignore_ascii_case(b"addEventListener") {
            let t = self.to_str(a0);
            let kind = match super::dom::kind_from_name(t.bytes()) {
                Some(k) => k,
                None => return Some(Ok(Value::Undefined)),
            };
            if let Value::Func(f) = a1 {
                super::dom::add_listener(node, kind, f);
            }
            return Some(Ok(Value::Undefined));
        }
        if nb.eq_ignore_ascii_case(b"removeEventListener") {
            return Some(Ok(Value::Undefined));
        }
        if nb.eq_ignore_ascii_case(b"getBoundingClientRect") {
            let obj = value::obj_new(value::OBJ_PLAIN);
            if obj != u16::MAX {
                value::prop_set(obj, value::arena_alloc(b"left"), Value::Num(0.0));
                value::prop_set(obj, value::arena_alloc(b"top"), Value::Num(0.0));
                value::prop_set(obj, value::arena_alloc(b"width"), Value::Num(0.0));
                value::prop_set(obj, value::arena_alloc(b"height"), Value::Num(0.0));
                return Some(Ok(Value::Obj(obj)));
            }
        }
        Some(Err(JErr::new(ERR_TYPE)))
    }

    fn get_index(&mut self, obj: Value, key: Value) -> Value {
        match obj {
            Value::Obj(o) => match key {
                Value::Num(n) => {
                    if value::obj_kind(o) == value::OBJ_ARRAY && n >= 0.0 {
                        value::arr_get(o, n as usize)
                    } else {
                        let k = num_to_jstr(n);
                        self.obj_member(o, k)
                    }
                }
                Value::Str(s) => self.obj_member(o, s),
                _ => Value::Undefined,
            },
            Value::Str(s) => {
                let i = key.to_num();
                if i >= 0.0 {
                    let b = s.bytes();
                    let idx = i as usize;
                    if idx < b.len() {
                        return Value::Str(value::arena_alloc(&b[idx..idx + 1]));
                    }
                }
                Value::Undefined
            }
            _ => Value::Undefined,
        }
    }

    fn set_member(&mut self, obj: Value, name: JStr, v: Value) {
        if let Value::Obj(o) = obj {
            // `window.NAME = x` defines (or updates) a global, exactly like an
            // assignment to an undeclared name in classic sloppy-mode script.
            if o == self.win_obj {
                if !env_assign(self.global, name, v) {
                    env_declare(self.global, name, v);
                }
                return;
            }
            match value::obj_kind(o) {
                value::OBJ_ELEMENT | value::OBJ_STYLE | value::OBJ_CLASSLIST
                | super::dom::OBJ_DATASET => {
                    self.dom_set(o, name, v);
                    return;
                }
                _ => {}
            }
            if value::obj_kind(o) == value::OBJ_ARRAY && name.eq_ascii(b"length") {
                let n = v.to_num();
                if n >= 0.0 {
                    value::arr_truncate(o, n as usize);
                }
                return;
            }
            // `localStorage.foo = 'x'` behaves like `setItem`.
            if value::obj_kind(o) == value::OBJ_STORAGE {
                let s = self.to_str(v);
                super::platform::storage_set(value::obj_aux(o) as u8, name, s);
                return;
            }
            // `location.href = '/next'` records a navigation request.
            if value::obj_kind(o) == value::OBJ_LOCATION
                && (name.eq_ascii(b"href") || name.eq_ascii(b"pathname") || name.eq_ascii(b"hash"))
            {
                let s = self.to_str(v);
                super::platform::record_navigation(b"assign", s.bytes());
                return;
            }
            // `document.cookie = 'a=1'` appends a page-scoped pair.
            if value::obj_kind(o) == value::OBJ_DOCUMENT && name.eq_ascii(b"cookie") {
                let s = self.to_str(v);
                super::platform::cookie_append(s);
                return;
            }
            value::prop_set(o, name, v);
        }
    }

    fn set_index(&mut self, obj: Value, key: Value, v: Value) {
        if let Value::Obj(o) = obj {
            match key {
                Value::Num(n) if n >= 0.0 && value::obj_kind(o) == value::OBJ_ARRAY => {
                    value::arr_set(o, n as usize, v);
                }
                Value::Num(n) => {
                    let k = value::num_to_jstr(n);
                    value::prop_set(o, k, v);
                }
                Value::Str(s) => {
                    if let Some(i) = parse_index(s.bytes()) {
                        if value::obj_kind(o) == value::OBJ_ARRAY {
                            value::arr_set(o, i, v);
                            return;
                        }
                    }
                    value::prop_set(o, s, v);
                }
                _ => {}
            }
        }
    }

    // -- calls --------------------------------------------------------------

    fn call_value(&mut self, f: Value, args: [Value; 8]) -> Result<Value, JErr> {
        match f {
            Value::Func(idx) => {
                if idx >= NATIVE_BASE {
                    return self.call_native((idx & 0x7FFF) as u8, &args);
                }
                self.call_user(idx, &args)
            }
            Value::Obj(_) => Err(JErr::new(ERR_TYPE)),
            _ => {
                let mut msg = [0u8; 64];
                let b = self.to_str(f);
                let nb = b.bytes();
                let pre = b"TypeError: ";
                msg[..pre.len()].copy_from_slice(pre);
                let k = nb.len().min(msg.len() - pre.len() - 20);
                msg[pre.len()..pre.len() + k].copy_from_slice(&nb[..k]);
                let tail = b" is not a function";
                let k2 = tail.len().min(msg.len() - pre.len() - k);
                msg[pre.len() + k..pre.len() + k + k2].copy_from_slice(&tail[..k2]);
                Err(JErr {
                    code: ERR_TYPE,
                    msg: value::arena_alloc(&msg[..pre.len() + k + k2]),
                })
            }
        }
    }

    fn call_user(&mut self, f: u16, args: &[Value]) -> Result<Value, JErr> {
        if self.depth >= 32 {
            return Err(JErr::new(ERR_RANGE));
        }
        let fun = match value::func_get(f) {
            Some(x) => *x,
            None => return Err(JErr::new(ERR_TYPE)),
        };
        let parent = fun.env;
        let env = env_new(parent);
        if env == NIL16 {
            return Err(JErr::new(ERR_OVERFLOW));
        }
        let mut i = 0usize;
        while i < fun.nparams as usize && i < 4 {
            let v = Self::arg(args, i);
            env_declare(env, fun.params[i], v);
            i += 1;
        }
        let save_env = self.env;
        self.env = env;
        self.depth += 1;
        let flow = self.exec(fun.body);
        self.depth = self.depth.saturating_sub(1);
        self.env = save_env;
        match flow? {
            Flow::Return(v) => Ok(v),
            _ => Ok(Value::Undefined),
        }
    }

    fn call_native(&mut self, id: u8, args: &[Value]) -> Result<Value, JErr> {
        let a0 = Self::arg(args, 0);
        let a1 = Self::arg(args, 1);
        let a2 = Self::arg(args, 2);
        match id {
            N_CONSOLE_LOG => {
                self.log(0, args);
                Ok(Value::Undefined)
            }
            N_CONSOLE_WARN => {
                self.log(1, args);
                Ok(Value::Undefined)
            }
            N_CONSOLE_ERROR => {
                self.log(2, args);
                Ok(Value::Undefined)
            }
            N_MATH_ABS => Ok(Value::Num(fabs(a0.to_num()))),
            N_MATH_FLOOR => Ok(Value::Num(floor(a0.to_num()))),
            N_MATH_CEIL => Ok(Value::Num(ceil(a0.to_num()))),
            N_MATH_ROUND => Ok(Value::Num(round(a0.to_num()))),
            N_MATH_RANDOM => {
                self.rand_state = self.rand_state.wrapping_mul(1664525).wrapping_add(1013904223);
                let v = (self.rand_state >> 8) as f64 / ((1u32 << 24) as f64);
                Ok(Value::Num(v))
            }
            N_MATH_MIN => {
                let mut v = f64::INFINITY;
                for &x in args.iter() {
                    if !matches!(x, Value::Undefined) {
                        v = v.min(x.to_num());
                    }
                }
                Ok(Value::Num(v))
            }
            N_MATH_MAX => {
                let mut v = f64::NEG_INFINITY;
                for &x in args.iter() {
                    if !matches!(x, Value::Undefined) {
                        v = v.max(x.to_num());
                    }
                }
                Ok(Value::Num(v))
            }
            N_MATH_POW => Ok(Value::Num(pow(a0.to_num(), a1.to_num()))),
            N_MATH_SQRT => Ok(Value::Num(sqrt(a0.to_num()))),
            N_PARSE_INT => {
                let s = self.to_str(a0);
                let radix = a1.to_num();
                let (v, _) = value::parse_int_prefix(s.bytes(), if radix.is_finite() { radix as i32 } else { 0 });
                Ok(Value::Num(v))
            }
            N_PARSE_FLOAT => {
                let s = self.to_str(a0);
                let (v, _) = value::parse_float_prefix(s.bytes());
                Ok(Value::Num(v))
            }
            N_ISNAN => Ok(Value::Bool(a0.to_num().is_nan())),
            N_STRING => Ok(Value::Str(self.to_str(a0))),
            N_STRING_FROM_CHAR => {
                let mut buf = [0u8; 8];
                let mut n = 0usize;
                let cp = a0.to_num() as u32;
                if cp < 0x80 {
                    buf[0] = cp as u8;
                    n = 1;
                }
                Ok(Value::Str(value::arena_alloc(&buf[..n])))
            }
            N_NUMBER => Ok(Value::Num(a0.to_num())),
            N_NUMBER_ISNAN => Ok(Value::Bool(match a0 {
                Value::Num(n) => n.is_nan(),
                _ => false,
            })),
            N_BOOLEAN => Ok(Value::Bool(a0.truthy())),
            N_JSON_STRINGIFY => {
                let s = value::json_stringify(a0);
                Ok(Value::Str(s))
            }
            N_JSON_PARSE => {
                let s = self.to_str(a0);
                match value::json_parse(s) {
                    Some(v) => Ok(v),
                    None => Err(JErr::new(ERR_SYNTAX)),
                }
            }
            N_DOC_WRITE => {
                let s = self.to_str(a0);
                self.io.write(s.bytes());
                Ok(Value::Undefined)
            }
            N_DOC_GET_ID => {
                let s = self.to_str(a0);
                let idb = s.bytes();
                let mut hits = [crate::web::NIL; 4];
                let n = match self.io.dom() {
                    Some(dom) => super::dom::by_id(dom, idb, &mut hits),
                    None => 0,
                };
                Ok(if n > 0 { super::dom::wrap(hits[0]) } else { Value::Null })
            }
            N_DOC_QUERY | N_DOC_QUERY_ALL => {
                let s = self.to_str(a0);
                let sel = s.bytes();
                let mut hits = [crate::web::NIL; 64];
                let n = match self.io.dom() {
                    Some(dom) => {
                        let body = dom.find(dom.root, crate::web::Tag::Body);
                        let root = if body == crate::web::NIL { dom.root } else { body };
                        super::dom::query(dom, root, sel, &mut hits, id == N_DOC_QUERY)
                    }
                    None => 0,
                };
                if id == N_DOC_QUERY {
                    Ok(if n > 0 { super::dom::wrap(hits[0]) } else { Value::Null })
                } else {
                    let a = value::arr_new();
                    let mut i = 0usize;
                    while i < n {
                        value::arr_push(a, super::dom::wrap(hits[i]));
                        i += 1;
                    }
                    Ok(Value::Obj(a))
                }
            }
            N_DOC_BY_CLASS | N_DOC_BY_TAG => {
                let s = self.to_str(a0);
                let arg = s.bytes();
                let mut hits = [crate::web::NIL; 128];
                let n = match self.io.dom() {
                    Some(dom) => {
                        let body = dom.find(dom.root, crate::web::Tag::Body);
                        let root = if body == crate::web::NIL { dom.root } else { body };
                        if id == N_DOC_BY_CLASS {
                            super::dom::by_class(dom, root, arg, &mut hits)
                        } else {
                            super::dom::by_tag(dom, root, arg, &mut hits)
                        }
                    }
                    None => 0,
                };
                let a = value::arr_new();
                let mut i = 0usize;
                while i < n {
                    value::arr_push(a, super::dom::wrap(hits[i]));
                    i += 1;
                }
                Ok(Value::Obj(a))
            }
            N_DOC_CREATE_EL => {
                let s = self.to_str(a0);
                let name = s.bytes();
                let made = match self.io.dom() {
                    Some(dom) => super::dom::create_element(dom, name),
                    None => None,
                };
                Ok(match made {
                    Some(n) => super::dom::wrap(n),
                    None => Value::Null,
                })
            }
            N_DOC_CREATE_TEXT => {
                let s = self.to_str(a0);
                let txt = s.bytes();
                let made = match self.io.dom() {
                    Some(dom) => super::dom::create_text(dom, txt),
                    None => None,
                };
                Ok(match made {
                    Some(n) => super::dom::wrap(n),
                    None => Value::Null,
                })
            }
            N_DOC_LISTEN => {
                let t = self.to_str(a0);
                let kind = match super::dom::kind_from_name(t.bytes()) {
                    Some(k) => k,
                    None => return Ok(Value::Undefined),
                };
                if let Value::Func(f) = a1 {
                    super::dom::add_listener(crate::web::NIL, kind, f);
                }
                Ok(Value::Undefined)
            }
            N_EVENT_PREVENT => Ok(Value::Undefined),
            N_STORE_GET => {
                let k = self.to_str(a0);
                Ok(super::platform::storage_get(self.storage_id(), k))
            }
            N_STORE_SET => {
                let k = self.to_str(a0);
                let v = self.to_str(a1);
                super::platform::storage_set(self.storage_id(), k, v);
                Ok(Value::Undefined)
            }
            N_STORE_REMOVE => {
                let k = self.to_str(a0);
                super::platform::storage_remove(self.storage_id(), k);
                Ok(Value::Undefined)
            }
            N_STORE_CLEAR => {
                super::platform::storage_clear(self.storage_id());
                Ok(Value::Undefined)
            }
            N_STORE_KEY => {
                let i = a0.to_num();
                let idx = if i.is_finite() { (i as i32).clamp(0, 4095) as u32 } else { 0 };
                Ok(super::platform::storage_key(self.storage_id(), idx))
            }
            N_LOC_ASSIGN | N_LOC_REPLACE => {
                let u = self.to_str(a0);
                let verb: &[u8] = if id == N_LOC_ASSIGN { b"assign" } else { b"replace" };
                super::platform::record_navigation(verb, u.bytes());
                self.log_location(verb, u.bytes());
                Ok(Value::Undefined)
            }
            N_LOC_RELOAD => {
                super::platform::record_navigation(b"reload", b"");
                crate::web::nav::request_reload();
                self.log_location(b"reload", b"");
                Ok(Value::Undefined)
            }
            N_HIST_PUSH | N_HIST_REPLACE => {
                // Signature is (state, title, url); the URL is the third arg.
                let u = self.to_str(a2);
                let verb: &[u8] = if id == N_HIST_PUSH { b"pushState" } else { b"replaceState" };
                super::platform::record_navigation(verb, u.bytes());
                self.log_location(verb, u.bytes());
                Ok(Value::Undefined)
            }
            N_HIST_BACK => {
                crate::web::nav::request_history(-1);
                self.log_location(b"back", b"");
                Ok(Value::Undefined)
            }
            N_HIST_FORWARD => {
                crate::web::nav::request_history(1);
                self.log_location(b"forward", b"");
                Ok(Value::Undefined)
            }
            N_HIST_GO => {
                let d = a0.to_num();
                let mut steps = 0i32;
                if d.is_finite() && d > 0.0 {
                    steps = d as i32;
                } else if d.is_finite() && d < 0.0 {
                    steps = d as i32;
                }
                steps = steps.min(32).max(-32);
                if steps == 0 {
                    crate::web::nav::request_reload();
                } else {
                    let dir = if steps < 0 { -1i8 } else { 1i8 };
                    let mut i = 0i32;
                    while i < steps.abs() {
                        crate::web::nav::request_history(dir);
                        i += 1;
                    }
                }
                let mut n = [0u8; 40];
                let nlen = value::fmt_num(d, &mut n);
                self.log_location(b"go", &n[..nlen]);
                Ok(Value::Undefined)
            }
            N_MATCH_MEDIA => {
                let q = self.to_str(a0);
                Ok(super::platform::media_object(q))
            }
            N_TIMER_SET | N_RAF => {
                let kind = if id == N_RAF {
                    super::platform::raf_kind()
                } else {
                    super::platform::timeout_kind()
                };
                let func = match a0 {
                    Value::Func(f) => f,
                    _ => return Ok(Value::Undefined),
                };
                let tid = super::platform::timer_set(func, kind);
                if tid == 0 {
                    self.io.log(1, b"js: timer budget");
                }
                Ok(Value::Num(tid as f64))
            }
            N_TIMER_CLEAR => {
                let t = a0.to_num();
                if t.is_finite() && t >= 0.0 {
                    super::platform::timer_clear(t as u32);
                }
                Ok(Value::Undefined)
            }
            N_PERF_NOW => {
                // A monotonic clock when the host has one; 0 otherwise (the
                // value only needs to be finite for feature detection).
                let t = k::uptime_ms();
                let ms = if t > (1u64 << 40) { 0.0 } else { t as f64 };
                Ok(Value::Num(ms))
            }
            N_MEDIA_NOP => Ok(Value::Undefined),
            N_PROMISE_THEN => {
                let obj = match self.this {
                    Value::Obj(o) if value::obj_kind(o) == value::OBJ_PROMISE => o,
                    _ => return Err(JErr::new(ERR_TYPE)),
                };
                let mut a = [Value::Undefined; 8];
                let n = args.len().min(8);
                a[..n].copy_from_slice(&args[..n]);
                self.promise_then(obj, &a)
            }
            N_PROMISE_CATCH => {
                let obj = match self.this {
                    Value::Obj(o) if value::obj_kind(o) == value::OBJ_PROMISE => o,
                    _ => return Err(JErr::new(ERR_TYPE)),
                };
                let mut a = [Value::Undefined; 8];
                a[1] = a0;
                self.promise_then(obj, &a)
            }
            N_FETCH => {
                let u = match a0 {
                    Value::Str(s) => s,
                    _ => return Err(JErr::new(ERR_TYPE)),
                };
                let Some(s) = slot_new() else {
                    return Err(JErr::new(ERR_OVERFLOW));
                };
                // `{ method, body, headers }`: a POST request forwards the body and its
                // Content-Type; `headers` is passed through the transport
                // whitelist (see `fetch::header_allowed`).
                let mut post = false;
                let mut body: &[u8] = b"";
                let mut ctype: &[u8] = b"";
                let mut pairs: [(&[u8], &[u8]); super::fetch::MAX_REQ_HDRS] =
                    [(b"", b""); super::fetch::MAX_REQ_HDRS];
                let mut np = 0usize;
                if let Value::Obj(o) = a1 {
                    if value::obj_kind(o) == value::OBJ_PLAIN {
                        if let Value::Str(m) = value::prop_get(o, value::arena_str("method")) {
                            post = m.eq_ascii(b"POST");
                        }
                        if let Value::Str(b) = value::prop_get(o, value::arena_str("body")) {
                            body = b.bytes();
                        }
                        if let Value::Obj(h) = value::prop_get(o, value::arena_str("headers")) {
                            if value::obj_kind(h) == value::OBJ_PLAIN {
                                let mut k = value::obj_first_prop(h);
                                while k != NIL16 && np < super::fetch::MAX_REQ_HDRS {
                                    let Some(p) = value::prop_at(k) else {
                                        break;
                                    };
                                    if let Value::Str(v) = p.val {
                                        if p.name.bytes().eq_ignore_ascii_case(b"content-type") {
                                            ctype = v.bytes();
                                        } else {
                                            pairs[np] = (p.name.bytes(), v.bytes());
                                            np += 1;
                                        }
                                    }
                                    k = p.next;
                                }
                            }
                        }
                    }
                }
                let promise = slot_promise(s);
                let idx = super::fetch::begin_h(u.bytes(), post, body, ctype, &pairs[..np], s);
                if idx >= super::fetch::MAX_FETCH {
                    self.io.log(2, b"fetch: too many requests");
                    return Ok(self.rejected(Value::Null));
                }
                Ok(promise)
            }
            N_RESP_TEXT => {
                let i = self.response_index()?;
                let s = Self::response_body(i);
                Ok(self.resolved(Value::Str(s)))
            }
            N_RESP_JSON => {
                let i = self.response_index()?;
                let body = super::fetch::decoded((i - 8) as usize);
                match value::json_parse(value::arena_alloc(body)) {
                    Some(v) => Ok(self.resolved(v)),
                    None => {
                        self.io.log(2, b"fetch: invalid json");
                        Ok(self.rejected(Value::Null))
                    }
                }
            }
            N_HDR_GET => {
                let i = self.response_index()?;
                let name = match a0 {
                    Value::Str(s) => s,
                    _ => return Ok(Value::Null),
                };
                let mut buf = [0u8; 256];
                let n = super::fetch::header((i - 8) as usize, name.bytes(), &mut buf);
                if n > 0 {
                    return Ok(Value::Str(value::arena_alloc(&buf[..n])));
                }
                Ok(Value::Null)
            }
            N_XHR_NEW => Ok(Value::Obj(value::obj_new_aux(value::OBJ_XHR, 0))),
            N_XHR_OPEN => {
                let xhr = match self.this {
                    Value::Obj(o) if value::obj_kind(o) == value::OBJ_XHR => o,
                    _ => return Err(JErr::new(ERR_TYPE)),
                };
                let method = match a0 {
                    Value::Str(s) => s,
                    _ => JStr::EMPTY,
                };
                let url = match Self::arg(args, 1) {
                    Value::Str(s) => s,
                    _ => JStr::EMPTY,
                };
                value::prop_set(xhr, value::arena_str("__method"), Value::Str(method));
                value::prop_set(xhr, value::arena_str("__url"), Value::Str(url));
                value::prop_set(xhr, value::arena_str("readyState"), Value::Num(1.0));
                super::fetch::xhr_headers_clear(xhr);
                self.xhr_fire(xhr, b"onreadystatechange");
                Ok(Value::Undefined)
            }
            N_XHR_SET_HDR => {
                let xhr = match self.this {
                    Value::Obj(o) if value::obj_kind(o) == value::OBJ_XHR => o,
                    _ => return Err(JErr::new(ERR_TYPE)),
                };
                let name = match a0 {
                    Value::Str(s) => s,
                    _ => return Ok(Value::Undefined),
                };
                let value = match Self::arg(args, 1) {
                    Value::Str(s) => s,
                    _ => return Ok(Value::Undefined),
                };
                super::fetch::xhr_header_add(xhr, name.bytes(), value.bytes());
                Ok(Value::Undefined)
            }
            N_XHR_SEND => {
                let xhr = match self.this {
                    Value::Obj(o) if value::obj_kind(o) == value::OBJ_XHR => o,
                    _ => return Err(JErr::new(ERR_TYPE)),
                };
                let url = match value::prop_get(xhr, value::arena_str("__url")) {
                    Value::Str(s) => s,
                    _ => return Err(JErr::new(ERR_TYPE)),
                };
                let method = match value::prop_get(xhr, value::arena_str("__method")) {
                    Value::Str(s) => s,
                    _ => JStr::EMPTY,
                };
                let post = method.eq_ascii(b"POST") || method.eq_ascii(b"PUT");
                let body: &[u8] = if post {
                    match a0 {
                        Value::Str(s) => s.bytes(),
                        _ => b"",
                    }
                } else {
                    b""
                };
                let ctype: &[u8] = if post { b"text/plain;charset=UTF-8" } else { b"" };
                let mut pairs: [(&[u8], &[u8]); super::fetch::MAX_REQ_HDRS] =
                    [(b"", b""); super::fetch::MAX_REQ_HDRS];
                let mut np = 0usize;
                let hn = super::fetch::xhr_header_count(xhr);
                let mut k = 0usize;
                while k < hn {
                    pairs[np] = super::fetch::xhr_header_at(xhr, k);
                    np += 1;
                    k += 1;
                }
                let idx =
                    super::fetch::begin_xhr(url.bytes(), post, body, ctype, &pairs[..np], xhr);
                if idx >= super::fetch::MAX_FETCH {
                    self.io.log(2, b"xhr: too many requests");
                    value::prop_set(xhr, value::arena_str("readyState"), Value::Num(4.0));
                    value::prop_set(xhr, value::arena_str("status"), Value::Num(0.0));
                    self.xhr_fire(xhr, b"onreadystatechange");
                    self.xhr_fire(xhr, b"onerror");
                } else {
                    value::prop_set(xhr, value::arena_str("readyState"), Value::Num(1.0));
                }
                Ok(Value::Undefined)
            }
            N_XHR_GET_ALL => {
                let xhr = match self.this {
                    Value::Obj(o) if value::obj_kind(o) == value::OBJ_XHR => o,
                    _ => return Ok(Value::Str(JStr::EMPTY)),
                };
                let fi = match value::prop_get(xhr, value::arena_str("__fi")) {
                    Value::Num(n) if n > 0.0 => (n as usize) - 1,
                    _ => return Ok(Value::Str(JStr::EMPTY)),
                };
                let block = super::fetch::header_block(fi);
                // Skip the STATUS line: the JS API exposes response headers
                // only, "HTTP/1.1 200 OK" would confuse pages that parse it.
                let mut start = 0usize;
                while start < block.len() && block[start] != b'\n' {
                    start += 1;
                }
                if start < block.len() {
                    start += 1;
                }
                let mut buf = [0u8; 2048];
                let mut n = 0usize;
                while start < block.len() && n < buf.len() {
                    buf[n] = block[start];
                    n += 1;
                    start += 1;
                }
                match core::str::from_utf8(&buf[..n]) {
                    Ok(s) => Ok(Value::Str(value::arena_str(s))),
                    Err(_) => Ok(Value::Str(JStr::EMPTY)),
                }
            }
            N_XHR_GET_HDR => {
                let xhr = match self.this {
                    Value::Obj(o) if value::obj_kind(o) == value::OBJ_XHR => o,
                    _ => return Ok(Value::Null),
                };
                let name = match a0 {
                    Value::Str(s) => s,
                    _ => return Ok(Value::Null),
                };
                let fi = match value::prop_get(xhr, value::arena_str("__fi")) {
                    Value::Num(n) if n > 0.0 => (n as usize) - 1,
                    _ => return Ok(Value::Null),
                };
                let mut buf = [0u8; 256];
                let n = super::fetch::header(fi, name.bytes(), &mut buf);
                if n > 0 {
                    return Ok(Value::Str(value::arena_alloc(&buf[..n])));
                }
                Ok(Value::Null)
            }
            N_XHR_ABORT => {
                if let Value::Obj(o) = self.this {
                    if value::obj_kind(o) == value::OBJ_XHR {
                        value::prop_set(o, value::arena_str("readyState"), Value::Num(0.0));
                    }
                }
                Ok(Value::Undefined)
            }
            N_ARRAY_ISARRAY => Ok(Value::Bool(matches!(a0, Value::Obj(o) if value::obj_kind(o) == value::OBJ_ARRAY))),
            _ => Err(JErr::new(ERR_UNSUPPORTED)),
        }
    }

    fn log(&mut self, level: u8, args: &[Value]) {
        // Calls carry a fixed eight-slot argument array, so drop the unused
        // tail; the interpreter has no separate argument count here.
        let mut used = args.len();
        while used > 0 && matches!(args[used - 1], Value::Undefined) {
            used -= 1;
        }
        let mut buf = [0u8; 512];
        let mut n = 0usize;
        for (i, &v) in args[..used].iter().enumerate() {
            if i > 0 && n < buf.len() {
                buf[n] = b' ';
                n += 1;
            }
            let s = self.to_str(v);
            let b = s.bytes();
            let k = b.len().min(buf.len() - n);
            buf[n..n + k].copy_from_slice(&b[..k]);
            n += k;
        }
        self.io.log(level, &buf[..n]);
    }

    /// Storage kind for the `localStorage.getItem(...)` style calls: the
    /// receiver object's `aux` is 0 for local and 1 for session.
    fn storage_id(&self) -> u8 {
        match self.this {
            Value::Obj(o) if value::obj_kind(o) == value::OBJ_STORAGE => value::obj_aux(o) as u8,
            _ => 0,
        }
    }

    /// `location <verb> <url>`: navigation is recorded, not performed. The caller's
    /// `Io::log` adds the `js: ` prefix.
    fn log_location(&mut self, verb: &[u8], url: &[u8]) {
        let mut buf = [0u8; 384];
        let mut n = 0usize;
        for part in [&b"location "[..], verb, b" ", url] {
            let k = part.len().min(buf.len() - n);
            buf[n..n + k].copy_from_slice(&part[..k]);
            n += k;
        }
        self.io.log(0, &buf[..n]);
    }

    /// Run the callbacks queued by `setTimeout` / `requestAnimationFrame`
    /// before the script batch ends. Timers scheduled by timers are also run,
    /// bounded by the queue cap and the interpreter budget.
    pub fn run_timers(&mut self) -> bool {
        let mut ran = false;
        let mut guard = 0u32;
        loop {
            let Some(f) = super::platform::timer_pop() else {
                return ran;
            };
            if self.steps >= BUDGET_STEPS || guard >= 64 {
                return ran;
            }
            guard += 1;
            ran = true;
            let _ = self.call_value(Value::Func(f), [Value::Undefined; 8]);
        }
    }

    // -- conversions --------------------------------------------------------

    pub fn to_str(&mut self, v: Value) -> JStr {
        match v {
            Value::Undefined => value::arena_str("undefined"),
            Value::Null => value::arena_str("null"),
            Value::Bool(b) => value::arena_str(if b { "true" } else { "false" }),
            Value::Num(n) => num_to_jstr(n),
            Value::Str(s) => s,
            Value::Func(_) => value::arena_str("function () { [native or script code] }"),
            Value::Obj(o) => {
                if value::obj_kind(o) == value::OBJ_ARRAY {
                    let mut buf = [0u8; 512];
                    let mut n = 0usize;
                    let len = value::arr_len(o);
                    let mut i = 0usize;
                    while i < len && n < buf.len() {
                        if i > 0 {
                            buf[n] = b',';
                            n += 1;
                        }
                        let e = value::arr_get(o, i);
                        let s = self.to_str(e);
                        let b = s.bytes();
                        let k = b.len().min(buf.len() - n);
                        buf[n..n + k].copy_from_slice(&b[..k]);
                        n += k;
                        i += 1;
                    }
                    value::arena_alloc(&buf[..n])
                } else {
                    value::arena_str("[object Object]")
                }
            }
        }
    }

    // -- string / array methods --------------------------------------------

    fn call_method(&mut self, recv: Value, name: JStr, args: &[Value; 8]) -> Result<Value, JErr> {
        let a0 = Self::arg(args, 0);
        let a1 = Self::arg(args, 1);
        match recv {
            Value::Str(s) => self.string_method(s, name, a0, a1, args),
            Value::Obj(o) if value::obj_kind(o) == value::OBJ_ARRAY => {
                self.array_method(o, name, a0, a1, args)
            }
            Value::Num(n) => {
                if name.eq_ascii(b"toString") {
                    Ok(Value::Str(num_to_jstr(n)))
                } else if name.eq_ascii(b"toFixed") {
                    let d = a0.to_num();
                    let digits = if d.is_finite() { (d as i32).clamp(0, 8) as u32 } else { 0 };
                    let mut buf = [0u8; 40];
                    let k = value::fmt_num(n, &mut buf);
                    let _ = digits;
                    Ok(Value::Str(value::arena_alloc(&buf[..k])))
                } else {
                    Err(JErr::new(ERR_TYPE))
                }
            }
            Value::Obj(o) => {
                // DOM wrappers route every call through `dom_method`.
                if matches!(
                    value::obj_kind(o),
                    value::OBJ_ELEMENT | value::OBJ_STYLE | value::OBJ_CLASSLIST
                        | super::dom::OBJ_DATASET
                ) {
                    if let Some(r) = self.dom_method(o, name, args) {
                        return r;
                    }
                }
                // Builtin namespaces (Math/console/JSON/document) resolve their
                // members through `obj_member`, which yields a native function.
                if value::obj_kind(o) != value::OBJ_PLAIN {
                    let f = self.obj_member(o, name);
                    if let Value::Func(_) = f {
                        // Storage/location methods read their receiver from
                        // `this`, so bind it for the duration of the call.
                        let save_this = self.this;
                        self.this = Value::Obj(o);
                        let r = self.call_value(f, *args);
                        self.this = save_this;
                        return r;
                    }
                }
                // Generic object methods.
                if name.eq_ascii(b"hasOwnProperty") && !matches!(a0, Value::Undefined) {
                    if let Value::Str(k) = a0 {
                        let v = value::prop_get(o, k);
                        return Ok(Value::Bool(!matches!(v, Value::Undefined)));
                    }
                }
                // Plain objects can hold functions (`{ get: function() {} }`).
                let p = value::prop_get(o, name);
                if let Value::Func(_) = p {
                    let save_this = self.this;
                    self.this = Value::Obj(o);
                    let r = self.call_value(p, *args);
                    self.this = save_this;
                    return r;
                }
                Err(JErr::new(ERR_TYPE))
            }
            _ => Err(JErr::new(ERR_TYPE)),
        }
    }

    fn string_method(
        &mut self,
        s: JStr,
        name: JStr,
        a0: Value,
        a1: Value,
        args: &[Value; 8],
    ) -> Result<Value, JErr> {
        let b = s.bytes();
        let n = b.len();
        let nm = name.bytes();
        match nm {
            b"charAt" => {
                let i = a0.to_num();
                let idx = if i.is_finite() && i >= 0.0 { i as usize } else { 0 };
                if idx < n {
                    Ok(Value::Str(value::arena_alloc(&b[idx..idx + 1])))
                } else {
                    Ok(Value::Str(JStr::EMPTY))
                }
            }
            b"charCodeAt" => {
                let i = a0.to_num();
                let idx = if i.is_finite() && i >= 0.0 { i as usize } else { 0 };
                if idx < n {
                    Ok(Value::Num(b[idx] as f64))
                } else {
                    Ok(Value::Num(f64::NAN))
                }
            }
            b"slice" | b"substring" => {
                let mut start = a0.to_num();
                let mut end = a1.to_num();
                if !start.is_finite() {
                    start = 0.0;
                }
                if !end.is_finite() {
                    end = n as f64;
                }
                if nm == b"slice" && start < 0.0 {
                    start = (n as f64 + start).max(0.0);
                }
                if nm == b"slice" && end < 0.0 {
                    end = (n as f64 + end).max(0.0);
                }
                let mut i = start.max(0.0) as usize;
                let mut j = end.max(0.0) as usize;
                if nm == b"substring" && i > j {
                    core::mem::swap(&mut i, &mut j);
                }
                let i = i.min(n);
                let j = j.min(n);
                if j <= i {
                    return Ok(Value::Str(JStr::EMPTY));
                }
                Ok(Value::Str(value::arena_alloc(&b[i..j])))
            }
            b"indexOf" => {
                let needle = self.to_str(a0);
                let nb = needle.bytes();
                if nb.is_empty() {
                    return Ok(Value::Num(0.0));
                }
                let mut i = 0usize;
                while i + nb.len() <= n {
                    if &b[i..i + nb.len()] == nb {
                        return Ok(Value::Num(i as f64));
                    }
                    i += 1;
                }
                Ok(Value::Num(-1.0))
            }
            b"lastIndexOf" => {
                let needle = self.to_str(a0);
                let nb = needle.bytes();
                if nb.is_empty() || nb.len() > n {
                    return Ok(Value::Num(-1.0));
                }
                let mut i = n - nb.len();
                loop {
                    if &b[i..i + nb.len()] == nb {
                        return Ok(Value::Num(i as f64));
                    }
                    if i == 0 {
                        break;
                    }
                    i -= 1;
                }
                Ok(Value::Num(-1.0))
            }
            b"toUpperCase" => Ok(Value::Str(upper(b))),
            b"toLowerCase" => Ok(Value::Str(lower(b))),
            b"trim" => {
                let mut i = 0usize;
                let mut j = n;
                while i < j && value::is_js_ws(b[i]) {
                    i += 1;
                }
                while j > i && value::is_js_ws(b[j - 1]) {
                    j -= 1;
                }
                Ok(Value::Str(value::arena_alloc(&b[i..j])))
            }
            b"includes" => {
                let needle = self.to_str(a0);
                Ok(Value::Bool(find_bytes(b, needle.bytes()).is_some()))
            }
            b"startsWith" => {
                let needle = self.to_str(a0);
                let nb = needle.bytes();
                Ok(Value::Bool(nb.len() <= n && &b[..nb.len()] == nb))
            }
            b"endsWith" => {
                let needle = self.to_str(a0);
                let nb = needle.bytes();
                Ok(Value::Bool(nb.len() <= n && &b[n - nb.len()..] == nb))
            }
            b"split" => {
                let sep = self.to_str(a0);
                let sb = sep.bytes();
                let o = value::arr_new();
                if sb.is_empty() {
                    let mut i = 0usize;
                    while i < n {
                        value::arr_push(o, Value::Str(value::arena_alloc(&b[i..i + 1])));
                        i += 1;
                    }
                    return Ok(Value::Obj(o));
                }
                let mut start = 0usize;
                let mut i = 0usize;
                while i + sb.len() <= n {
                    if &b[i..i + sb.len()] == sb {
                        value::arr_push(o, Value::Str(value::arena_alloc(&b[start..i])));
                        i += sb.len();
                        start = i;
                    } else {
                        i += 1;
                    }
                }
                value::arr_push(o, Value::Str(value::arena_alloc(&b[start..])));
                Ok(Value::Obj(o))
            }
            b"replace" => {
                let pat = self.to_str(a0);
                let rep = self.to_str(a1);
                let pb = pat.bytes();
                match find_bytes(b, pb) {
                    Some(i) => {
                        let before = value::arena_alloc(&b[..i]);
                        let after = value::arena_alloc(&b[i + pb.len()..]);
                        let mid = jstr_concat(before, rep);
                        Ok(Value::Str(jstr_concat(mid, after)))
                    }
                    None => Ok(Value::Str(s)),
                }
            }
            b"concat" => {
                let mut acc = s;
                for &x in args.iter() {
                    if !matches!(x, Value::Undefined) {
                        let t = self.to_str(x);
                        acc = jstr_concat(acc, t);
                    }
                }
                Ok(Value::Str(acc))
            }
            b"toString" => Ok(Value::Str(s)),
            _ => Err(JErr::new(ERR_TYPE)),
        }
    }

    fn array_method(
        &mut self,
        o: u16,
        name: JStr,
        a0: Value,
        a1: Value,
        args: &[Value; 8],
    ) -> Result<Value, JErr> {
        let len = value::arr_len(o);
        let nm = name.bytes();
        match nm {
            b"push" => {
                for &x in args.iter() {
                    if !matches!(x, Value::Undefined) {
                        value::arr_push(o, x);
                    }
                }
                Ok(Value::Num(value::arr_len(o) as f64))
            }
            b"pop" => Ok(value::arr_pop(o)),
            b"shift" => {
                if len == 0 {
                    return Ok(Value::Undefined);
                }
                let first = value::arr_get(o, 0);
                let mut i = 1usize;
                let mut vals = [Value::Undefined; 64];
                let mut n = 0usize;
                while i < len && n < vals.len() {
                    vals[n] = value::arr_get(o, i);
                    n += 1;
                    i += 1;
                }
                value::arr_truncate(o, 0);
                let mut k = 0usize;
                while k < n {
                    value::arr_push(o, vals[k]);
                    k += 1;
                }
                Ok(first)
            }
            b"join" => {
                let sep = if matches!(a0, Value::Undefined) {
                    value::arena_str(",")
                } else {
                    self.to_str(a0)
                };
                let sb = sep.bytes();
                let mut buf = [0u8; 1024];
                let mut n = 0usize;
                let mut i = 0usize;
                while i < len {
                    if i > 0 {
                        let k = sb.len().min(buf.len() - n);
                        buf[n..n + k].copy_from_slice(&sb[..k]);
                        n += k;
                    }
                    let s = self.to_str(value::arr_get(o, i));
                    let b = s.bytes();
                    let k = b.len().min(buf.len() - n);
                    buf[n..n + k].copy_from_slice(&b[..k]);
                    n += k;
                    i += 1;
                    if n >= buf.len() {
                        break;
                    }
                }
                Ok(Value::Str(value::arena_alloc(&buf[..n])))
            }
            b"indexOf" => {
                let want = a0;
                let mut i = 0usize;
                while i < len {
                    let v = value::arr_get(o, i);
                    if self.strict_eq(v, want) {
                        return Ok(Value::Num(i as f64));
                    }
                    i += 1;
                }
                Ok(Value::Num(-1.0))
            }
            b"map" | b"filter" | b"forEach" => {
                let cb = a0;
                let out = if nm == b"map" || nm == b"filter" {
                    value::arr_new()
                } else {
                    NIL16
                };
                let mut i = 0usize;
                while i < len {
                    let v = value::arr_get(o, i);
                    let mut cargs = [Value::Undefined; 8];
                    cargs[0] = v;
                    cargs[1] = Value::Num(i as f64);
                    cargs[2] = Value::Obj(o);
                    let r = self.call_value(cb, cargs)?;
                    if nm == b"map" {
                        value::arr_push(out, r);
                    } else if nm == b"filter" {
                        if r.truthy() {
                            value::arr_push(out, v);
                        }
                    }
                    i += 1;
                }
                if nm == b"forEach" {
                    Ok(Value::Undefined)
                } else {
                    Ok(Value::Obj(out))
                }
            }
            b"slice" => {
                let mut start = a0.to_num();
                let mut end = a1.to_num();
                if !start.is_finite() {
                    start = 0.0;
                }
                if !end.is_finite() {
                    end = len as f64;
                }
                if start < 0.0 {
                    start = (len as f64 + start).max(0.0);
                }
                if end < 0.0 {
                    end = (len as f64 + end).max(0.0);
                }
                let i = (start as usize).min(len);
                let j = (end as usize).min(len);
                let out = value::arr_new();
                let mut k = i;
                while k < j {
                    value::arr_push(out, value::arr_get(o, k));
                    k += 1;
                }
                Ok(Value::Obj(out))
            }
            b"concat" => {
                let out = value::arr_new();
                let mut i = 0usize;
                while i < len {
                    value::arr_push(out, value::arr_get(o, i));
                    i += 1;
                }
                for &x in args.iter() {
                    match x {
                        Value::Undefined => {}
                        Value::Obj(a) if value::obj_kind(a) == value::OBJ_ARRAY => {
                            let al = value::arr_len(a);
                            let mut k = 0usize;
                            while k < al {
                                value::arr_push(out, value::arr_get(a, k));
                                k += 1;
                            }
                        }
                        other => value::arr_push(out, other),
                    }
                }
                Ok(Value::Obj(out))
            }
            b"includes" => {
                let mut i = 0usize;
                while i < len {
                    if self.strict_eq(value::arr_get(o, i), a0) {
                        return Ok(Value::Bool(true));
                    }
                    i += 1;
                }
                Ok(Value::Bool(false))
            }
            b"reverse" => {
                let mut vals = [Value::Undefined; 64];
                let n = len.min(vals.len());
                let mut i = 0usize;
                while i < n {
                    vals[i] = value::arr_get(o, i);
                    i += 1;
                }
                value::arr_truncate(o, 0);
                let mut k = n;
                while k > 0 {
                    value::arr_push(o, vals[k - 1]);
                    k -= 1;
                }
                Ok(Value::Obj(o))
            }
            b"toString" => self.call_method(Value::Obj(o), value::arena_str("join"), args),
            _ => Err(JErr::new(ERR_TYPE)),
        }
    }

    // -- public helpers -----------------------------------------------------

    pub fn aborted(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Numeric helpers (core only; no libm)
// ---------------------------------------------------------------------------

pub fn fabs(x: f64) -> f64 {
    if x < 0.0 {
        -x
    } else if x.is_nan() {
        x
    } else {
        x
    }
}

pub fn floor(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    let t = x as i64 as f64;
    if t > x {
        t - 1.0
    } else {
        t
    }
}

pub fn ceil(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    let t = x as i64 as f64;
    if t < x {
        t + 1.0
    } else {
        t
    }
}

pub fn round(x: f64) -> f64 {
    floor(x + 0.5)
}

pub fn sqrt(x: f64) -> f64 {
    if x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let mut g = x;
    let mut i = 0;
    while i < 40 {
        let next = 0.5 * (g + x / g);
        if fabs(next - g) < 1e-12 {
            return next;
        }
        g = next;
        i += 1;
    }
    g
}

pub fn pow(base: f64, exp: f64) -> f64 {
    if !exp.is_finite() {
        return f64::NAN;
    }
    // Integer exponents are exact and cover the common page uses.
    if exp == floor(exp) && fabs(exp) <= 64.0 {
        let mut n = exp as i32;
        let neg = n < 0;
        if neg {
            n = -n;
        }
        let mut v = 1.0f64;
        let mut k = 0;
        while k < n {
            v *= base;
            k += 1;
        }
        return if neg { 1.0 / v } else { v };
    }
    if base <= 0.0 {
        return f64::NAN;
    }
    // General case: exp(exp * ln(base)).
    let l = ln(base);
    exp_val(exp * l)
}

fn ln(x: f64) -> f64 {
    // ln(x) = k*ln2 + ln(m), m in [1,2).
    let mut m = x;
    let mut k = 0.0f64;
    while m >= 2.0 {
        m *= 0.5;
        k += 1.0;
    }
    while m < 1.0 {
        m *= 2.0;
        k -= 1.0;
    }
    // atanh series: ln(m) = 2*(t + t^3/3 + t^5/5 + ...), t=(m-1)/(m+1).
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let mut term = t;
    let mut sum = 0.0f64;
    let mut d = 1.0f64;
    let mut i = 0;
    while i < 12 {
        sum += term / d;
        term *= t2;
        d += 2.0;
        i += 1;
    }
    k * 0.6931471805599453 + 2.0 * sum
}

fn exp_val(x: f64) -> f64 {
    if x > 700.0 {
        return f64::INFINITY;
    }
    if x < -700.0 {
        return 0.0;
    }
    // Range reduction by ln2.
    let n = round(x / 0.6931471805599453);
    let r = x - n * 0.6931471805599453;
    let mut term = 1.0f64;
    let mut sum = 1.0f64;
    let mut i = 1;
    while i < 18 {
        term *= r / i as f64;
        sum += term;
        i += 1;
    }
    // Multiply by 2^n.
    let mut v = sum;
    let ni = n as i32;
    if ni >= 0 {
        let mut k = 0;
        while k < ni {
            v *= 2.0;
            k += 1;
        }
    } else {
        let mut k = 0;
        while k < -ni {
            v *= 0.5;
            k += 1;
        }
    }
    v
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn parse_index(b: &[u8]) -> Option<usize> {
    if b.is_empty() || b.len() > 6 {
        return None;
    }
    let mut v = 0usize;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as usize;
    }
    Some(v)
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > hay.len() {
        return None;
    }
    let mut i = 0usize;
    while i + needle.len() <= hay.len() {
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn lower(b: &[u8]) -> JStr {
    let mut tmp = [0u8; 512];
    let n = b.len().min(tmp.len());
    let mut i = 0usize;
    while i < n {
        let c = b[i];
        tmp[i] = if c.is_ascii_uppercase() { c + 32 } else { c };
        i += 1;
    }
    value::arena_alloc(&tmp[..n])
}

fn upper(b: &[u8]) -> JStr {
    let mut tmp = [0u8; 512];
    let n = b.len().min(tmp.len());
    let mut i = 0usize;
    while i < n {
        let c = b[i];
        tmp[i] = if c.is_ascii_lowercase() { c - 32 } else { c };
        i += 1;
    }
    value::arena_alloc(&tmp[..n])
}

fn assign_to_binary(a: u8) -> u8 {
    match a {
        parse::A_ADD => parse::OP_ADD,
        parse::A_SUB => parse::OP_SUB,
        parse::A_MUL => parse::OP_MUL,
        parse::A_DIV => parse::OP_DIV,
        parse::A_MOD => parse::OP_MOD,
        _ => parse::OP_ADD,
    }
}

fn _unused(_v: &[Value; 8], _s: &Stmt, _e: &Expr) {}