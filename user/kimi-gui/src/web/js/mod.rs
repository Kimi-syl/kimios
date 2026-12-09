//! Round 1 of the JavaScript engine: a small interpreter with a fixed heap,
//! wired to `<script>` for `document.write` only.
//!
//! Layout of the module:
//!
//! ```text
//! source bytes --lex--> tokens --parse--> tree --eval--> values / DOM writes
//!                                                    \-- console / document
//! ```
//!
//! The interpreter has no DOM API, no events, no timers and no network. Its
//! only side effects are `document.write` (a sink supplied by the caller) and
//! `console.*` (also a caller-supplied sink). A run is bounded by both an
//! instruction budget and a wall-clock deadline; a script that exceeds either
//! is aborted, and the page still renders.

pub mod dom;
pub mod eval;
pub mod fetch;
pub mod lex;
pub mod net;
pub mod parse;
pub mod platform;
pub mod storage;
pub mod value;

use crate::web::{Dom, NIL};
use libkimi as k;
use value::{JStr, Value};

/// Interpreter steps before a script is aborted (roughly ten times what a
/// documentation page's inline script needs).
pub const BUDGET_STEPS: u32 = 2_000_000;
/// Wall-clock budget per script, measured with `k::uptime_ms()`.
pub const BUDGET_MS: u64 = 100;

/// Maximum inline script size accepted; longer scripts are truncated.
pub const MAX_SRC: usize = 128 * 1024;

/// Side-effect sinks for the interpreter. The engine supplies one that writes
/// into the DOM; the host harness supplies one that records into a buffer.
pub trait Io {
    /// `document.write(...)`: HTML or text to append to the document.
    fn write(&mut self, bytes: &[u8]);
    /// `console.log/warn/error`; level 0 = log, 1 = warn, 2 = error.
    fn log(&mut self, level: u8, msg: &[u8]);
    /// The live document, for the DOM APIs of round 2. `None` (the default)
    /// means "no DOM here": DOM calls fail cleanly instead of touching memory.
    fn dom(&mut self) -> Option<&mut Dom> {
        None
    }
    /// The document URL, for `location`. Empty by default (the host harness
    /// has no URL); the engine supplies the real one.
    fn url(&mut self) -> &[u8] {
        b""
    }
}

/// Outcome of one script execution.
#[derive(Clone, Copy)]
pub struct RunResult {
    pub ok: bool,
    pub budget: bool,
    pub err: u8,
    pub steps: u32,
}

static mut SRC: [u8; MAX_SRC] = [0; MAX_SRC];
static mut SRC_LEN: usize = 0;

/// Total static bytes held by the interpreter (memory budget probe).
pub fn static_bytes() -> u64 {
    MAX_SRC as u64
        + 8192 // result capture buffer
        + value::static_bytes()
        + lex::static_bytes()
        + parse::static_bytes()
        + eval::static_bytes()
        + dom::static_bytes()
}

/// Copy a script body into the interpreter's private source buffer. Returns
/// the number of bytes accepted (0 when empty).
pub fn load_source(src: &[u8]) -> usize {
    let mut s = src;
    // Skip a UTF-8 BOM.
    if s.len() >= 3 && s[0] == 0xEF && s[1] == 0xBB && s[2] == 0xBF {
        s = &s[3..];
    }
    let n = s.len().min(MAX_SRC);
    // SAFETY: bounds checked by `n`; single-threaded interpreter.
    unsafe {
        let p = SRC.as_mut_ptr();
        core::ptr::copy_nonoverlapping(s.as_ptr(), p, n);
        SRC_LEN = n;
    }
    n
}

pub fn source() -> &'static [u8] {
    let n = unsafe { SRC_LEN };
    // SAFETY: `SRC_LEN` never exceeds the buffer.
    unsafe { core::slice::from_raw_parts(SRC.as_ptr(), n) }
}

/// Reset the interpreter arenas. Called before every script so one page's
/// objects cannot leak into the next.
pub fn reset() {
    value::arena_reset();
    value::heap_reset();
    parse::ast_reset();
    lex::lit_reset();
    dom::reset();
    // The page global lived in the env heap that was just cleared.
    eval::reset_page_globals();
    // Storage, cookies, the recorded history URL and pending timers are all
    // page-scoped. `platform::reset` flushes persisted storage first;
    // `sessionStorage` deliberately survives a same-process navigation.
    platform::reset();
    // Pending fetches and promise chains belong to the page as well.
    net::reset();
    fetch::reset();
    eval::reset_promises();
}

/// Drain promise callbacks and timer callbacks. Called by the engine pump
/// after a network body arrives, and once after every script batch.
pub fn pump_jobs(io: &mut dyn Io) -> bool {
    // Give the storage debounce a chance to land while the page is alive.
    storage::flush_if_due();
    let mut it = eval::Interp::new(io, deadline_now());
    let mut ran = false;
    let mut guard = 0u32;
    while guard < 64 {
        guard += 1;
        let mut did = it.pump_network();
        did |= it.run_timers();
        if !did {
            break;
        }
        ran = true;
    }
    ran
}

fn syntax_result() -> RunResult {
    // The parse failure happens before the interpreter's status bookkeeping, so
    // record it here; the harness distinguishes syntax from runtime errors.
    unsafe {
        LAST_STATUS = 1;
        LAST_STEPS = 0;
    }
    RunResult {
        ok: false,
        budget: false,
        err: eval::ERR_SYNTAX,
        steps: 0,
    }
}

/// Wall-clock deadline for the current interpreter run.
///
/// A failing uptime syscall returns `u64::MAX`; treat that (and any other
/// implausibly large value) as "no clock", leaving the step budget as the only
/// limit instead of aborting the first script at step 1024.
fn deadline_now() -> u64 {
    let t = k::uptime_ms();
    if t > (1u64 << 40) {
        0
    } else {
        t.saturating_add(BUDGET_MS)
    }
}

/// Execute the source last passed to `load_source`.
pub fn run(io: &mut dyn Io) -> RunResult {
    run_inner(io, true)
}

/// Like [`run`], but keeps the interpreter arenas from the previous script of
/// the same page. Listeners and closures registered by an earlier `<script>`
/// reference heap objects, so the load pass uses this for every script after
/// the first.
pub fn run_keep(io: &mut dyn Io) -> RunResult {
    run_inner(io, false)
}

/// Compile an inline event handler body into a JS function value.
///
/// The body is wrapped as an anonymous function so statement-level handlers
/// (`document.getElementById('x').textContent = 'y'`) behave like a listener.
/// The interpreter arenas are kept, so the returned function stays valid for
/// the life of the page.
pub fn compile_handler(io: &mut dyn Io, body: &[u8]) -> Option<u16> {
    let head: &[u8] = b"(function(){";
    let tail: &[u8] = b"})";
    let total = body.len() + head.len() + tail.len();
    if body.is_empty() || total > MAX_SRC {
        return None;
    }
    // SAFETY: `total <= MAX_SRC`; single-threaded interpreter.
    unsafe {
        let p = SRC.as_mut_ptr();
        core::ptr::copy_nonoverlapping(head.as_ptr(), p, head.len());
        core::ptr::copy_nonoverlapping(body.as_ptr(), p.add(head.len()), body.len());
        core::ptr::copy_nonoverlapping(tail.as_ptr(), p.add(head.len() + body.len()), tail.len());
        SRC_LEN = total;
    }
    let src = source();
    let mut p = parse::Parser::new(src);
    if p.err {
        return None;
    }
    let mut program = [parse::NILX; 4096];
    let n = p.program(&mut program);
    if p.err || n == 0 {
        return None;
    }
    let mut it = eval::Interp::new(io, deadline_now());
    let (code, val) = it.run_program_value(&program[..n]);
    if code != 0 {
        return None;
    }
    match val {
        Some(Value::Func(f)) if f < eval::NATIVE_BASE => Some(f),
        _ => None,
    }
}

fn run_inner(io: &mut dyn Io, fresh: bool) -> RunResult {
    if fresh {
        reset();
    }
    let src = source();
    let mut p = parse::Parser::new(src);
    if p.err {
        return syntax_result();
    }
    let mut program = [parse::NILX; 4096];
    let n = p.program(&mut program);
    if p.err {
        return syntax_result();
    }
    let deadline = deadline_now();
    let mut it = eval::Interp::new(io, deadline);
    let (code, steps) = it.run_program(&program[..n]);
    unsafe {
        LAST_STATUS = match code {
            eval::ERR_NONE => 0,
            eval::ERR_SYNTAX => 1,
            eval::ERR_BUDGET => 3,
            _ => 2,
        };
        LAST_STEPS = steps as u64;
    }
    RunResult {
        ok: code == eval::ERR_NONE,
        budget: code == eval::ERR_BUDGET,
        err: code,
        steps,
    }
}

/// Dispatch `kind` at `node`, bubbling up the ancestor chain like a browser.
/// `node == NIL` targets the document (used for `DOMContentLoaded`). Returns
/// true when at least one listener ran.
pub fn dispatch(io: &mut dyn Io, node: u16, kind: u8) -> bool {
    let mut ran = false;
    let mut cur = node;
    let mut guard = 0usize;
    loop {
        let mut funcs = [0u16; 8];
        let n = dom::listeners_for(cur, kind, &mut funcs);
        let mut i = 0usize;
        while i < n && i < funcs.len() {
            let target = if node == NIL { cur } else { node };
            let event = dom::event_value(kind, target);
            let args = [
                event,
                Value::Undefined,
                Value::Undefined,
                Value::Undefined,
                Value::Undefined,
                Value::Undefined,
                Value::Undefined,
                Value::Undefined,
            ];
            let mut it = eval::Interp::new(io, deadline_now());
            if it.invoke(funcs[i], &args).is_ok() {
                ran = true;
            }
            i += 1;
        }
        if cur == NIL {
            break;
        }
        let parent = match io.dom() {
            Some(d) => {
                if (cur as usize) < d.count {
                    d.node(cur).parent
                } else {
                    NIL
                }
            }
            None => NIL,
        };
        guard += 1;
        if guard > 64 || parent == NIL {
            break;
        }
        cur = parent;
    }
    ran
}

/// Fire the document-level `DOMContentLoaded` listeners.
pub fn fire_dom_content_loaded(io: &mut dyn Io) -> bool {
    dispatch(io, NIL, dom::KIND_DOMCONTENT)
}

/// Evaluate the source and stringify the value of its last expression
/// statement (used by the host harness and by future `javascript:` URLs).
pub fn eval_expr_to_string(io: &mut dyn Io) -> (JStr, RunResult) {
    reset();
    let src = source();
    let mut p = parse::Parser::new(src);
    if p.err {
        return (JStr::EMPTY, syntax_result());
    }
    let mut program = [parse::NILX; 4096];
    let n = p.program(&mut program);
    if p.err {
        return (JStr::EMPTY, syntax_result());
    }
    let deadline = deadline_now();
    let mut it = eval::Interp::new(io, deadline);
    let (code, last) = it.run_program_value(&program[..n]);
    let s = match last {
        Some(v) => it.to_str(v),
        None => JStr::EMPTY,
    };
    unsafe {
        LAST_STATUS = match code {
            eval::ERR_NONE => 0,
            eval::ERR_SYNTAX => 1,
            eval::ERR_BUDGET => 3,
            _ => 2,
        };
        LAST_STEPS = it.steps() as u64;
    }
    (
        s,
        RunResult {
            ok: code == eval::ERR_NONE,
            budget: code == eval::ERR_BUDGET,
            err: code,
            steps: it.steps(),
        },
    )
}

// ---------------------------------------------------------------------------
// Host harness entry points (compiled into the static library like the other
// `kimi_test_*` hooks)
// ---------------------------------------------------------------------------

static mut CAP: [u8; 8192] = [0; 8192];
static mut CAP_N: usize = 0;

struct CaptureIo;

impl Io for CaptureIo {
    fn write(&mut self, bytes: &[u8]) {
        cap_push(bytes);
    }

    fn log(&mut self, _level: u8, msg: &[u8]) {
        cap_push(msg);
    }
}

fn cap_push(bytes: &[u8]) {
    let n = unsafe { CAP_N };
    let cap = unsafe { CAP.len() };
    let k = bytes.len().min(cap.saturating_sub(n));
    // SAFETY: bounds checked by `k`.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), CAP.as_mut_ptr().add(n), k);
        CAP_N = n + k;
    }
}

/// Run `src` as a program, recording document writes / log lines. Returns 1 on
/// success, 0 on a syntax or runtime error, 2 on a budget abort.
#[no_mangle]
pub extern "C" fn kimi_test_js_run(html: *const u8, len: usize) -> u64 {
    if html.is_null() || len == 0 {
        return 0;
    }
    // SAFETY: caller guarantees `len` readable bytes.
    let src = unsafe { core::slice::from_raw_parts(html, len) };
    load_source(src);
    unsafe {
        CAP_N = 0;
    }
    let mut io = CaptureIo;
    let r = run(&mut io);
    if r.budget {
        2
    } else if r.ok {
        1
    } else {
        0
    }
}

/// Evaluate `src` and copy the last expression's string value into `out`.
/// Returns the byte count written (0 for an empty or failed evaluation).
#[no_mangle]
pub extern "C" fn kimi_test_js_eval(
    src: *const u8,
    len: usize,
    out: *mut u8,
    cap: usize,
) -> u64 {
    if src.is_null() || out.is_null() || cap == 0 {
        return 0;
    }
    // SAFETY: caller guarantees the ranges are valid.
    let bytes = unsafe { core::slice::from_raw_parts(src, len) };
    load_source(bytes);
    unsafe {
        CAP_N = 0;
    }
    let mut io = CaptureIo;
    let (s, r) = eval_expr_to_string(&mut io);
    if !r.ok {
        return 0;
    }
    let b = s.bytes();
    let n = b.len().min(cap);
    // SAFETY: `n` bytes fit in `out`.
    unsafe {
        core::ptr::copy_nonoverlapping(b.as_ptr(), out, n);
    }
    n as u64
}

/// Copy the document-write / console capture buffer into `out`.
#[no_mangle]
pub extern "C" fn kimi_test_js_capture(out: *mut u8, cap: usize) -> u64 {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let n = unsafe { CAP_N }.min(cap);
    // SAFETY: `n` bytes fit in `out`.
    unsafe {
        core::ptr::copy_nonoverlapping(CAP.as_ptr(), out, n);
    }
    n as u64
}

/// Last run's status: 0 = ok, 1 = syntax error, 2 = runtime error,
/// 3 = budget abort. (Kept simple for C assertions.)
static mut LAST_STATUS: u64 = 0;

#[no_mangle]
pub extern "C" fn kimi_test_js_status() -> u64 {
    unsafe { LAST_STATUS }
}

/// Steps consumed by the last run.
static mut LAST_STEPS: u64 = 0;

#[no_mangle]
pub extern "C" fn kimi_test_js_steps() -> u64 {
    unsafe { LAST_STEPS }
}
