//! JavaScript values, the script heap and the string arena.
//!
//! Everything here is fixed-size and separate from the DOM arena: a runaway
//! script can exhaust the script heap, but it can never corrupt the parsed
//! document. Indices into the heaps are `u16`; `NIL` marks "no object".
//!
//! The interpreter is single threaded and every allocation attempt returns a
//! valid index or `NIL`; exhaustion is reported through `take_overflow()`,
//! which callers surface as a JavaScript error.

#![allow(static_mut_refs)]

pub const NIL: u16 = 0xFFFF;

// ---------------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------------

/// A byte range in the script string arena. Strings are byte slices; every
/// producer in this engine emits UTF-8, so byte length is enough.
#[derive(Clone, Copy)]
pub struct JStr {
    pub off: u32,
    pub len: u32,
}

impl JStr {
    pub const EMPTY: JStr = JStr { off: 0, len: 0 };

    /// Bytes of this string. The arena never moves, so the slice outlives the
    /// call; callers must not hold it across an arena allocation.
    pub fn bytes(self) -> &'static [u8] {
        if self.len == 0 {
            return &[];
        }
        let off = self.off as usize;
        let len = self.len as usize;
        let n = unsafe { STR_LEN };
        if off >= n || off + len > n {
            return &[];
        }
        // SAFETY: bounds checked above; the arena is a fixed static.
        unsafe { core::slice::from_raw_parts(STR_BUF.as_ptr().add(off), len) }
    }

    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    /// Parse this string as a decimal number (ECMAScript `ToNumber` shape for
    /// the forms the engine produces).
    pub fn to_num(self) -> f64 {
        parse_num_bytes(self.bytes())
    }

    /// ASCII-only comparison against a literal, used for builtin dispatch.
    pub fn eq_ascii(self, lit: &[u8]) -> bool {
        let b = self.bytes();
        b.len() == lit.len() && b == lit
    }
}

pub const STR_CAP: usize = 96 * 1024;
static mut STR_BUF: [u8; STR_CAP] = [0; STR_CAP];
static mut STR_LEN: usize = 0;
static mut OVERFLOW: bool = false;

/// Append bytes to the script arena.
pub fn arena_alloc(bytes: &[u8]) -> JStr {
    let n = unsafe { STR_LEN };
    if n + bytes.len() > STR_CAP {
        unsafe {
            OVERFLOW = true;
        }
        return JStr::EMPTY;
    }
    // SAFETY: bounds checked; single-threaded interpreter.
    unsafe {
        let p = STR_BUF.as_mut_ptr().add(n);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        STR_LEN = n + bytes.len();
    }
    JStr {
        off: n as u32,
        len: bytes.len() as u32,
    }
}

pub fn arena_str(s: &str) -> JStr {
    arena_alloc(s.as_bytes())
}

pub fn arena_reset() {
    unsafe {
        STR_LEN = 0;
        OVERFLOW = false;
    }
}

pub fn take_overflow() -> bool {
    let v = unsafe { OVERFLOW };
    unsafe {
        OVERFLOW = false;
    }
    v
}

pub fn jstr_eq(a: JStr, b: JStr) -> bool {
    if a.len != b.len {
        return false;
    }
    a.bytes() == b.bytes()
}

/// Concatenate two strings into a fresh arena string.
pub fn jstr_concat(a: JStr, b: JStr) -> JStr {
    let ab = a.bytes();
    let bb = b.bytes();
    let mut tmp = [0u8; 256];
    if ab.len() + bb.len() <= tmp.len() {
        tmp[..ab.len()].copy_from_slice(ab);
        tmp[ab.len()..ab.len() + bb.len()].copy_from_slice(bb);
        return arena_alloc(&tmp[..ab.len() + bb.len()]);
    }
    // Long concatenations: copy through a scratch arena region appended at
    // once (avoid a second temporary buffer).
    let n = unsafe { STR_LEN };
    if n + ab.len() + bb.len() > STR_CAP {
        unsafe {
            OVERFLOW = true;
        }
        return JStr::EMPTY;
    }
    // SAFETY: bounds checked just above.
    unsafe {
        let p = STR_BUF.as_mut_ptr().add(n);
        core::ptr::copy_nonoverlapping(ab.as_ptr(), p, ab.len());
        core::ptr::copy_nonoverlapping(bb.as_ptr(), p.add(ab.len()), bb.len());
        STR_LEN = n + ab.len() + bb.len();
    }
    JStr {
        off: n as u32,
        len: (ab.len() + bb.len()) as u32,
    }
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(JStr),
    Obj(u16),
    Func(u16),
}

impl Value {
    pub fn truthy(self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(b) => b,
            Value::Num(n) => n != 0.0 && !n.is_nan(),
            Value::Str(s) => !s.is_empty(),
            Value::Obj(_) | Value::Func(_) => true,
        }
    }

    pub fn to_num(self) -> f64 {
        match self {
            Value::Undefined => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => {
                if b {
                    1.0
                } else {
                    0.0
                }
            }
            Value::Num(n) => n,
            Value::Str(s) => s.to_num(),
            Value::Obj(_) | Value::Func(_) => f64::NAN,
        }
    }

    pub fn type_name(self) -> &'static str {
        match self {
            Value::Undefined => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Func(_) => "function",
            Value::Obj(_) => "object",
        }
    }

    pub fn is_nullish(self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }
}

// ---------------------------------------------------------------------------
// Number formatting and parsing
// ---------------------------------------------------------------------------

/// Format a number the way `String(n)` would for the shapes pages produce.
/// Integers print without a decimal point; fractions use up to six decimals
/// and lose trailing zeros.
pub fn fmt_num(n: f64, out: &mut [u8; 40]) -> usize {
    if n.is_nan() {
        out[..3].copy_from_slice(b"NaN");
        return 3;
    }
    if n.is_infinite() {
        if n < 0.0 {
            out[..9].copy_from_slice(b"-Infinity");
            return 9;
        }
        out[..8].copy_from_slice(b"Infinity");
        return 8;
    }
    let mut i = 0usize;
    let mut v = n;
    if v < 0.0 {
        out[0] = b'-';
        i = 1;
        v = -v;
    }
    if v == 0.0 {
        out[i] = b'0';
        return i + 1;
    }
    // Large magnitudes switch to exponent notation like ECMAScript does.
    if v >= 1e21 {
        // 1e21 and above: e+21 style.
        let mut e = 0i32;
        while v >= 10.0 && e < 308 {
            v /= 10.0;
            e += 1;
        }
        let mut whole = v as u64;
        let frac = v - whole as f64;
        if whole > 9 {
            whole = 9;
        }
        out[i] = b'0' + whole as u8;
        i += 1;
        let mut f = frac;
        if f > 0.0 {
            out[i] = b'.';
            i += 1;
            let mut k = 0;
            while k < 6 {
                f *= 10.0;
                let d = f as u32;
                out[i] = b'0' + (d % 10) as u8;
                i += 1;
                f -= d as f64;
                k += 1;
            }
        }
        out[i] = b'e';
        out[i + 1] = b'+';
        i += 2;
        let e2 = e as u32;
        if e2 >= 100 {
            out[i] = b'0' + (e2 / 100) as u8;
            i += 1;
        }
        if e2 >= 10 {
            out[i] = b'0' + ((e2 / 10) % 10) as u8;
            i += 1;
        }
        out[i] = b'0' + (e2 % 10) as u8;
        return i + 1;
    }
    if v < 1e-6 {
        // Very small numbers: print as 0 (pages never rely on denormals).
        out[i] = b'0';
        return i + 1;
    }
    let whole = v as u64;
    let mut frac = v - whole as f64;
    // Integer fast path.
    if whole as f64 == v && whole < (1u64 << 53) {
        return i + put_u64(whole, &mut out[i..]);
    }
    i += put_u64(whole, &mut out[i..]);
    out[i] = b'.';
    i += 1;
    let mut k = 0;
    while k < 9 && frac > 0.0 {
        frac *= 10.0;
        let d = frac as u32;
        out[i] = b'0' + (d % 10) as u8;
        i += 1;
        frac -= d as f64;
        k += 1;
    }
    while i > 0 && out[i - 1] == b'0' {
        i -= 1;
    }
    if i > 0 && out[i - 1] == b'.' {
        i -= 1;
    }
    i
}

fn put_u64(mut v: u64, out: &mut [u8]) -> usize {
    let mut tmp = [0u8; 20];
    let mut n = 0usize;
    loop {
        tmp[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let mut i = 0usize;
    while n > 0 {
        out[i] = tmp[n - 1];
        i += 1;
        n -= 1;
    }
    i
}

pub fn num_to_jstr(n: f64) -> JStr {
    let mut buf = [0u8; 40];
    let k = fmt_num(n, &mut buf);
    arena_alloc(&buf[..k])
}

/// Parse a decimal / exponent number from bytes; returns NaN when invalid.
pub fn parse_num_bytes(bytes: &[u8]) -> f64 {
    let mut i = 0usize;
    while i < bytes.len() && is_js_ws(bytes[i]) {
        i += 1;
    }
    let mut neg = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        neg = bytes[i] == b'-';
        i += 1;
    }
    let mut any = false;
    let mut val = 0.0f64;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        val = val * 10.0 + (bytes[i] - b'0') as f64;
        any = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let mut scale = 0.1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            val += (bytes[i] - b'0') as f64 * scale;
            scale *= 0.1;
            any = true;
            i += 1;
        }
    }
    if !any {
        return f64::NAN;
    }
    let mut exp = 0i32;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let save = i;
        i += 1;
        let mut eneg = false;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            eneg = bytes[i] == b'-';
            i += 1;
        }
        let mut anyd = false;
        let mut e = 0i32;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            if e < 1000 {
                e = e * 10 + (bytes[i] - b'0') as i32;
            }
            anyd = true;
            i += 1;
        }
        if !anyd {
            i = save;
        } else {
            exp = if eneg { -e } else { e };
        }
    }
    // Trailing junk means "not a number" for ToNumber.
    while i < bytes.len() && is_js_ws(bytes[i]) {
        i += 1;
    }
    if i != bytes.len() {
        return f64::NAN;
    }
    let mut v = val;
    if exp != 0 {
        let e = if exp > 0 { exp as u32 } else { (-exp) as u32 };
        if exp > 0 {
            let mut k = 0;
            while k < e && k < 330 {
                v *= 10.0;
                k += 1;
            }
        } else {
            let mut k = 0;
            while k < e && k < 330 {
                v *= 0.1;
                k += 1;
            }
        }
    }
    if neg {
        -v
    } else {
        v
    }
}

pub fn is_js_ws(b: u8) -> bool {
    b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' || b == 0x0b || b == 0x0c
}

/// Parse leading digits (used by `parseInt`).
pub fn parse_int_prefix(bytes: &[u8], radix_in: i32) -> (f64, usize) {
    let mut i = 0usize;
    while i < bytes.len() && is_js_ws(bytes[i]) {
        i += 1;
    }
    let mut neg = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        neg = bytes[i] == b'-';
        i += 1;
    }
    let mut radix = radix_in;
    if radix == 0 {
        radix = 10;
        if i + 1 < bytes.len() && bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            radix = 16;
            i += 2;
        }
    } else if radix == 16 && i + 1 < bytes.len() && bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
        i += 2;
    }
    if radix < 2 || radix > 36 {
        return (f64::NAN, 0);
    }
    let start = i;
    let mut v = 0.0f64;
    while i < bytes.len() {
        let d = match digit_val(bytes[i]) {
            Some(d) => d as i32,
            None => break,
        };
        if d >= radix {
            break;
        }
        v = v * radix as f64 + d as f64;
        i += 1;
    }
    if i == start {
        return (f64::NAN, 0);
    }
    (if neg { -v } else { v }, i)
}

fn digit_val(b: u8) -> Option<u8> {
    if b.is_ascii_digit() {
        Some(b - b'0')
    } else if b.is_ascii_uppercase() {
        Some(b - b'A' + 10)
    } else if b.is_ascii_lowercase() {
        Some(b - b'a' + 10)
    } else {
        None
    }
}

/// Parse a float prefix for `parseFloat` (leading "Infinity" included).
pub fn parse_float_prefix(bytes: &[u8]) -> (f64, usize) {
    let mut i = 0usize;
    while i < bytes.len() && is_js_ws(bytes[i]) {
        i += 1;
    }
    let mut j = i;
    if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
        j += 1;
    }
    if starts_with_ci(&bytes[j..], b"infinity") {
        let neg = i < bytes.len() && bytes[i] == b'-';
        return (
            if neg { f64::NEG_INFINITY } else { f64::INFINITY },
            j + 8,
        );
    }
    let start = i;
    while i < bytes.len()
        && (bytes[i].is_ascii_digit() || bytes[i] == b'.' || bytes[i] == b'e' || bytes[i] == b'E'
            || bytes[i] == b'+' || bytes[i] == b'-')
    {
        // Stop at a sign that is not part of an exponent.
        if (bytes[i] == b'+' || bytes[i] == b'-')
            && (i == start || !(bytes[i - 1] == b'e' || bytes[i - 1] == b'E'))
        {
            break;
        }
        i += 1;
    }
    if i == start {
        return (f64::NAN, 0);
    }
    (parse_num_bytes(&bytes[start..i]), i)
}

fn starts_with_ci(hay: &[u8], lit: &[u8]) -> bool {
    hay.len() >= lit.len() && hay[..lit.len()].eq_ignore_ascii_case(lit)
}

// ---------------------------------------------------------------------------
// Object heap
// ---------------------------------------------------------------------------

pub const MAX_OBJS: usize = 512;
pub const MAX_PROPS: usize = 2048;
pub const MAX_ELEMS: usize = 8192;
pub const MAX_FUNCS: usize = 128;

pub const OBJ_PLAIN: u8 = 0;
pub const OBJ_ARRAY: u8 = 1;
pub const OBJ_MATH: u8 = 2;
pub const OBJ_CONSOLE: u8 = 3;
pub const OBJ_JSON: u8 = 4;
pub const OBJ_DOCUMENT: u8 = 5;
/// A DOM element wrapper: `aux` holds the node id.
pub const OBJ_ELEMENT: u8 = 6;
/// An `element.style` wrapper: `aux` holds the node id.
pub const OBJ_STYLE: u8 = 7;
/// An `element.classList` wrapper: `aux` holds the node id.
pub const OBJ_CLASSLIST: u8 = 8;
/// `localStorage` / `sessionStorage`: `aux` holds 0 for local, 1 for session.
pub const OBJ_STORAGE: u8 = 9;
/// The `location` singleton (its parts are plain string properties).
pub const OBJ_LOCATION: u8 = 10;
/// A `matchMedia()` result; the methods are no-op natives.
pub const OBJ_MEDIA: u8 = 11;
/// A promise: `aux` is the slot in the interpreter's promise table.
pub const OBJ_PROMISE: u8 = 12;
/// A `Response`; `aux` is the network request index.
pub const OBJ_RESPONSE: u8 = 13;
/// A `Headers` object; `aux` is the network request index.
pub const OBJ_HEADERS: u8 = 14;
/// An `XMLHttpRequest`; `aux` is its network request index (0 until `send`).
pub const OBJ_XHR: u8 = 15;

#[derive(Clone, Copy)]
pub struct Obj {
    pub kind: u8,
    /// Wrapper payload: the DOM node id for the element / style / classList
    /// object kinds, 0 for everything else.
    pub aux: u16,
    pub head: u16,
    pub tail: u16,
}

const OBJ_EMPTY: Obj = Obj {
    kind: OBJ_PLAIN,
    aux: 0,
    head: NIL,
    tail: NIL,
};

#[derive(Clone, Copy)]
pub struct Prop {
    pub name: JStr,
    pub val: Value,
    pub next: u16,
}

const PROP_EMPTY: Prop = Prop {
    name: JStr::EMPTY,
    val: Value::Undefined,
    next: NIL,
};

#[derive(Clone, Copy)]
pub struct Elem {
    pub val: Value,
    pub next: u16,
}

const ELEM_EMPTY: Elem = Elem {
    val: Value::Undefined,
    next: NIL,
};

#[derive(Clone, Copy)]
pub struct Func {
    /// 0 for user functions, 1.. for native implementations.
    pub native: u8,
    pub nparams: u8,
    pub params: [JStr; 4],
    pub body: u32,
    pub env: u16,
    pub name: JStr,
}

const FUNC_EMPTY: Func = Func {
    native: 0,
    nparams: 0,
    params: [JStr::EMPTY; 4],
    body: 0,
    env: NIL,
    name: JStr::EMPTY,
};

static mut OBJS: [Obj; MAX_OBJS] = [OBJ_EMPTY; MAX_OBJS];
static mut OBJ_N: usize = 0;
static mut PROPS: [Prop; MAX_PROPS] = [PROP_EMPTY; MAX_PROPS];
static mut PROP_N: usize = 0;
static mut ELEMS: [Elem; MAX_ELEMS] = [ELEM_EMPTY; MAX_ELEMS];
static mut ELEM_N: usize = 0;
static mut FUNCS: [Func; MAX_FUNCS] = [FUNC_EMPTY; MAX_FUNCS];
static mut FUNC_N: usize = 0;

pub fn heap_reset() {
    unsafe {
        OBJ_N = 0;
        PROP_N = 0;
        ELEM_N = 0;
        FUNC_N = 0;
    }
}

/// Static bytes held by the value heaps and string arena (memory probe).
pub fn static_bytes() -> u64 {
    (STR_CAP
        + core::mem::size_of::<Obj>() * MAX_OBJS
        + core::mem::size_of::<Prop>() * MAX_PROPS
        + core::mem::size_of::<Elem>() * MAX_ELEMS
        + core::mem::size_of::<Func>() * MAX_FUNCS) as u64
}

pub fn obj_new(kind: u8) -> u16 {
    obj_new_aux(kind, 0)
}

/// Allocate an object carrying a wrapper payload (`aux`). Used by the DOM
/// layer to bind a JavaScript object to a document node id.
pub fn obj_new_aux(kind: u8, aux: u16) -> u16 {
    let n = unsafe { OBJ_N };
    if n >= MAX_OBJS {
        unsafe {
            OVERFLOW = true;
        }
        return NIL;
    }
    unsafe {
        OBJS[n] = Obj {
            kind,
            aux,
            head: NIL,
            tail: NIL,
        };
        OBJ_N = n + 1;
    }
    n as u16
}

/// Wrapper payload of an object (node id for element/style/classList kinds).
pub fn obj_aux(o: u16) -> u16 {
    match obj_get_opt(o) {
        Some(ob) => ob.aux,
        None => 0,
    }
}

/// Set the wrapper payload (`XMLHttpRequest` records its request index here
/// when `send` runs).
pub fn obj_set_aux(o: u16, aux: u16) {
    if let Some(ob) = obj_get_opt(o) {
        ob.aux = aux;
    }
}

pub fn obj_get_opt(o: u16) -> Option<&'static mut Obj> {
    if o == NIL || o as usize >= unsafe { OBJ_N } {
        return None;
    }
    // SAFETY: bounds checked; callers own the value for the duration of the
    // statement (single-threaded interpreter).
    unsafe { Some(&mut *OBJS.as_mut_ptr().add(o as usize)) }
}

pub fn obj_kind(o: u16) -> u8 {
    match obj_get_opt(o) {
        Some(ob) => ob.kind,
        None => OBJ_PLAIN,
    }
}

pub fn prop_get(o: u16, name: JStr) -> Value {
    let mut k = match obj_get_opt(o) {
        Some(ob) => ob.head,
        None => return Value::Undefined,
    };
    let mut guard = 0;
    while k != NIL && (k as usize) < unsafe { PROP_N } && guard < MAX_PROPS {
        guard += 1;
        // SAFETY: index checked.
        let p = unsafe { &*PROPS.as_ptr().add(k as usize) };
        if jstr_eq(p.name, name) {
            return p.val;
        }
        k = p.next;
    }
    Value::Undefined
}

pub fn prop_set(o: u16, name: JStr, v: Value) {
    if o == NIL {
        return;
    }
    // Update in place, then append so enumeration order stays insertion order.
    let mut k = match obj_get_opt(o) {
        Some(ob) => ob.head,
        None => return,
    };
    let mut guard = 0;
    while k != NIL && (k as usize) < unsafe { PROP_N } && guard < MAX_PROPS {
        guard += 1;
        let p = unsafe { &mut *PROPS.as_mut_ptr().add(k as usize) };
        if jstr_eq(p.name, name) {
            p.val = v;
            return;
        }
        k = p.next;
    }
    let n = unsafe { PROP_N };
    if n >= MAX_PROPS {
        unsafe {
            OVERFLOW = true;
        }
        return;
    }
    unsafe {
        PROPS[n] = Prop {
            name,
            val: v,
            next: NIL,
        };
        PROP_N = n + 1;
        if let Some(ob) = obj_get_opt(o) {
            if ob.head == NIL {
                ob.head = n as u16;
            } else if ob.tail != NIL {
                PROPS[ob.tail as usize].next = n as u16;
            }
            ob.tail = n as u16;
        }
    }
}

pub fn obj_first_prop(o: u16) -> u16 {
    match obj_get_opt(o) {
        Some(ob) => ob.head,
        None => NIL,
    }
}

pub fn prop_at(k: u16) -> Option<&'static Prop> {
    if k == NIL || k as usize >= unsafe { PROP_N } {
        return None;
    }
    // SAFETY: index checked.
    unsafe { Some(&*PROPS.as_ptr().add(k as usize)) }
}

// Arrays: a singly linked element list, appended at the tail.

pub fn arr_new() -> u16 {
    obj_new(OBJ_ARRAY)
}

pub fn arr_push(o: u16, v: Value) {
    let n = unsafe { ELEM_N };
    if n >= MAX_ELEMS {
        unsafe {
            OVERFLOW = true;
        }
        return;
    }
    unsafe {
        ELEMS[n] = Elem { val: v, next: NIL };
        ELEM_N = n + 1;
        if let Some(ob) = obj_get_opt(o) {
            if ob.head == NIL {
                ob.head = n as u16;
            } else if ob.tail != NIL {
                ELEMS[ob.tail as usize].next = n as u16;
            }
            ob.tail = n as u16;
        }
    }
}

pub fn arr_len(o: u16) -> usize {
    let mut k = match obj_get_opt(o) {
        Some(ob) => ob.head,
        None => return 0,
    };
    let mut n = 0usize;
    let mut guard = 0;
    while k != NIL && (k as usize) < unsafe { ELEM_N } && guard < MAX_ELEMS {
        guard += 1;
        n += 1;
        // SAFETY: index checked.
        k = unsafe { (*ELEMS.as_ptr().add(k as usize)).next };
    }
    n
}

pub fn arr_get(o: u16, idx: usize) -> Value {
    let mut k = match obj_get_opt(o) {
        Some(ob) => ob.head,
        None => return Value::Undefined,
    };
    let mut i = 0usize;
    let mut guard = 0;
    while k != NIL && (k as usize) < unsafe { ELEM_N } && guard < MAX_ELEMS {
        guard += 1;
        let e = unsafe { &*ELEMS.as_ptr().add(k as usize) };
        if i == idx {
            return e.val;
        }
        i += 1;
        k = e.next;
    }
    Value::Undefined
}

pub fn arr_set(o: u16, idx: usize, v: Value) {
    let mut k = match obj_get_opt(o) {
        Some(ob) => ob.head,
        None => return,
    };
    let mut i = 0usize;
    let mut guard = 0;
    while k != NIL && (k as usize) < unsafe { ELEM_N } && guard < MAX_ELEMS {
        guard += 1;
        let e = unsafe { &mut *ELEMS.as_mut_ptr().add(k as usize) };
        if i == idx {
            e.val = v;
            return;
        }
        i += 1;
        k = e.next;
    }
    // Out of range writes append (ECMAScript hole semantics are irrelevant to
    // the pages this engine targets).
    arx_extend(o, idx, v);
}

fn arx_extend(o: u16, idx: usize, v: Value) {
    let mut i = arr_len(o);
    while i < idx {
        arr_push(o, Value::Undefined);
        i += 1;
    }
    arr_push(o, v);
}

pub fn arr_pop(o: u16) -> Value {
    let mut k = match obj_get_opt(o) {
        Some(ob) => ob.head,
        None => return Value::Undefined,
    };
    let mut prev = NIL;
    let mut guard = 0;
    let mut last_val = Value::Undefined;
    while k != NIL && (k as usize) < unsafe { ELEM_N } && guard < MAX_ELEMS {
        guard += 1;
        let e = unsafe { &*ELEMS.as_ptr().add(k as usize) };
        last_val = e.val;
        prev = k;
        k = e.next;
    }
    if prev != NIL {
        if let Some(ob) = obj_get_opt(o) {
            if ob.head == prev {
                ob.head = NIL;
                ob.tail = NIL;
            } else {
                let mut j = ob.head;
                let mut g = 0;
                while j != NIL && (j as usize) < unsafe { ELEM_N } && g < MAX_ELEMS {
                    g += 1;
                    let e = unsafe { &mut *ELEMS.as_mut_ptr().add(j as usize) };
                    if e.next == prev {
                        e.next = NIL;
                        ob.tail = j;
                        break;
                    }
                    j = e.next;
                }
            }
        }
    }
    last_val
}

pub fn arr_truncate(o: u16, keep: usize) {
    let mut k = match obj_get_opt(o) {
        Some(ob) => ob.head,
        None => return,
    };
    if keep == 0 {
        if let Some(ob) = obj_get_opt(o) {
            ob.head = NIL;
            ob.tail = NIL;
        }
        return;
    }
    let mut i = 0usize;
    let mut guard = 0;
    while k != NIL && (k as usize) < unsafe { ELEM_N } && guard < MAX_ELEMS {
        guard += 1;
        let e = unsafe { &mut *ELEMS.as_mut_ptr().add(k as usize) };
        if i + 1 == keep {
            e.next = NIL;
            if let Some(ob) = obj_get_opt(o) {
                ob.tail = k;
            }
            return;
        }
        i += 1;
        k = e.next;
    }
}

// ---------------------------------------------------------------------------
// Function heap
// ---------------------------------------------------------------------------

pub fn func_new_user(params: &[JStr], body: u32, env: u16, name: JStr) -> u16 {
    let n = unsafe { FUNC_N };
    if n >= MAX_FUNCS {
        unsafe {
            OVERFLOW = true;
        }
        return NIL;
    }
    let mut f = FUNC_EMPTY;
    let mut k = 0usize;
    while k < params.len() && k < 4 {
        f.params[k] = params[k];
        k += 1;
    }
    f.nparams = k as u8;
    f.body = body;
    f.env = env;
    f.name = name;
    unsafe {
        FUNCS[n] = f;
        FUNC_N = n + 1;
    }
    n as u16
}

pub fn func_new_native(id: u8, nparams: u8, name: JStr) -> u16 {
    let n = unsafe { FUNC_N };
    if n >= MAX_FUNCS {
        unsafe {
            OVERFLOW = true;
        }
        return NIL;
    }
    unsafe {
        let mut f = FUNC_EMPTY;
        f.native = id;
        f.nparams = nparams;
        f.name = name;
        FUNCS[n] = f;
        FUNC_N = n + 1;
    }
    n as u16
}

pub fn func_get(u: u16) -> Option<&'static Func> {
    if u == NIL || u as usize >= unsafe { FUNC_N } {
        return None;
    }
    // SAFETY: index checked.
    unsafe { Some(&*FUNCS.as_ptr().add(u as usize)) }
}

pub fn func_set_env(u: u16, env: u16) {
    if u == NIL || u as usize >= unsafe { FUNC_N } {
        return;
    }
    // SAFETY: index checked; single-threaded interpreter.
    unsafe {
        FUNCS[u as usize].env = env;
    }
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

/// Stringify a value. Returns an empty string on unsupported input or arena
/// exhaustion; the interpreter reports that as a normal (empty) result.
pub fn json_stringify(v: Value) -> JStr {
    arena_reset_str();
    let mut scratch = [0u8; 2048];
    let n = write_json(v, 0, &mut scratch, 0);
    arena_alloc(&scratch[..n])
}

// `json_stringify` needs a fresh arena region but must not wipe strings the
// program still references, so it appends and copies into a scratch buffer
// instead. (The helper below exists only for call-site symmetry.)
fn arena_reset_str() {}

fn write_json(v: Value, depth: u8, out: &mut [u8; 2048], mut n: usize) -> usize {
    if depth > 8 {
        return n;
    }
    let mut num = [0u8; 40];
    match v {
        Value::Undefined => {
            // In arrays this becomes null; at the top level the caller gets ""
            return n;
        }
        Value::Null => {
            if n + 4 <= out.len() {
                out[n..n + 4].copy_from_slice(b"null");
                n += 4;
            }
        }
        Value::Bool(b) => {
            if b {
                if n + 4 <= out.len() {
                    out[n..n + 4].copy_from_slice(b"true");
                    n += 4;
                }
            } else if n + 5 <= out.len() {
                out[n..n + 5].copy_from_slice(b"false");
                n += 5;
            }
        }
        Value::Num(f) => {
            if f.is_finite() {
                let k = fmt_num(f, &mut num);
                if n + k <= out.len() {
                    out[n..n + k].copy_from_slice(&num[..k]);
                    n += k;
                }
            } else {
                if n + 4 <= out.len() {
                    out[n..n + 4].copy_from_slice(b"null");
                    n += 4;
                }
            }
        }
        Value::Str(s) => {
            n = write_json_str(s, out, n);
        }
        Value::Func(_) => return n,
        Value::Obj(o) => {
            if obj_kind(o) == OBJ_ARRAY {
                if n < out.len() {
                    out[n] = b'[';
                    n += 1;
                }
                let len = arr_len(o);
                let mut i = 0usize;
                while i < len {
                    if i > 0 && n < out.len() {
                        out[n] = b',';
                        n += 1;
                    }
                    let e = arr_get(o, i);
                    if matches!(e, Value::Undefined) {
                        if n + 4 <= out.len() {
                            out[n..n + 4].copy_from_slice(b"null");
                            n += 4;
                        }
                    } else {
                        n = write_json(e, depth + 1, out, n);
                    }
                    i += 1;
                }
                if n < out.len() {
                    out[n] = b']';
                    n += 1;
                }
            } else {
                if n < out.len() {
                    out[n] = b'{';
                    n += 1;
                }
                let mut k = obj_first_prop(o);
                let mut first = true;
                let mut guard = 0;
                while k != NIL && guard < MAX_PROPS {
                    guard += 1;
                    if let Some(p) = prop_at(k) {
                        if !matches!(p.val, Value::Undefined | Value::Func(_)) {
                            if !first && n < out.len() {
                                out[n] = b',';
                                n += 1;
                            }
                            first = false;
                            n = write_json_str(p.name, out, n);
                            if n < out.len() {
                                out[n] = b':';
                                n += 1;
                            }
                            n = write_json(p.val, depth + 1, out, n);
                        }
                        k = p.next;
                    } else {
                        break;
                    }
                }
                if n < out.len() {
                    out[n] = b'}';
                    n += 1;
                }
            }
        }
    }
    n
}

fn write_json_str(s: JStr, out: &mut [u8; 2048], mut n: usize) -> usize {
    if n < out.len() {
        out[n] = b'"';
        n += 1;
    }
    let b = s.bytes();
    for &c in b.iter() {
        match c {
            b'"' | b'\\' => {
                if n + 2 <= out.len() {
                    out[n] = b'\\';
                    out[n + 1] = c;
                    n += 2;
                }
            }
            b'\n' => n = push_esc(b'n', out, n),
            b'\r' => n = push_esc(b'r', out, n),
            b'\t' => n = push_esc(b't', out, n),
            0x08 => n = push_esc(b'b', out, n),
            0x0c => n = push_esc(b'f', out, n),
            c if c < 0x20 => {
                if n + 6 <= out.len() {
                    out[n..n + 6].copy_from_slice(b"\\u00");
                    let hi = c >> 4;
                    let lo = c & 0xf;
                    out[n + 4] = hex_digit(hi);
                    out[n + 5] = hex_digit(lo);
                    n += 6;
                }
            }
            c => {
                if n + 1 <= out.len() {
                    out[n] = c;
                    n += 1;
                }
            }
        }
    }
    if n < out.len() {
        out[n] = b'"';
        n += 1;
    }
    n
}

fn push_esc(c: u8, out: &mut [u8; 2048], mut n: usize) -> usize {
    if n + 2 <= out.len() {
        out[n] = b'\\';
        out[n + 1] = c;
        n += 2;
    }
    n
}

fn hex_digit(d: u8) -> u8 {
    if d < 10 {
        b'0' + d
    } else {
        b'a' + (d - 10)
    }
}

/// Parse JSON text. The grammar accepted here is the common subset pages use:
/// objects, arrays, strings, numbers, true/false/null.
pub fn json_parse(s: JStr) -> Option<Value> {
    let b = s.bytes();
    let mut p = JsonParser { b, i: 0 };
    let v = p.value()?;
    p.ws();
    if p.i != b.len() {
        return None;
    }
    Some(v)
}

struct JsonParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && is_js_ws(self.b[self.i]) {
            self.i += 1;
        }
    }

    fn value(&mut self) -> Option<Value> {
        self.ws();
        if self.i >= self.b.len() {
            return None;
        }
        match self.b[self.i] {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => {
                let s = self.string()?;
                Some(Value::Str(s))
            }
            b't' => {
                if self.take(b"true") {
                    Some(Value::Bool(true))
                } else {
                    None
                }
            }
            b'f' => {
                if self.take(b"false") {
                    Some(Value::Bool(false))
                } else {
                    None
                }
            }
            b'n' => {
                if self.take(b"null") {
                    Some(Value::Null)
                } else {
                    None
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = self.i;
                if self.b[self.i] == b'-' {
                    self.i += 1;
                }
                let mut digits = false;
                while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                    self.i += 1;
                    digits = true;
                }
                if self.i < self.b.len() && self.b[self.i] == b'.' {
                    self.i += 1;
                    while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                        self.i += 1;
                        digits = true;
                    }
                }
                if self.i < self.b.len() && (self.b[self.i] == b'e' || self.b[self.i] == b'E') {
                    self.i += 1;
                    if self.i < self.b.len() && (self.b[self.i] == b'+' || self.b[self.i] == b'-') {
                        self.i += 1;
                    }
                    while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                        self.i += 1;
                    }
                }
                if !digits {
                    return None;
                }
                Some(Value::Num(parse_num_bytes(&self.b[start..self.i])))
            }
            _ => None,
        }
    }

    fn take(&mut self, lit: &[u8]) -> bool {
        if self.i + lit.len() <= self.b.len() && &self.b[self.i..self.i + lit.len()] == lit {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn string(&mut self) -> Option<JStr> {
        if self.i >= self.b.len() || self.b[self.i] != b'"' {
            return None;
        }
        self.i += 1;
        let mut out = [0u8; 1024];
        let mut n = 0usize;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return Some(arena_alloc(&out[..n]));
            }
            if c == b'\\' {
                if self.i >= self.b.len() {
                    return None;
                }
                let e = self.b[self.i];
                self.i += 1;
                let ch = match e {
                    b'"' => b'"',
                    b'\\' => b'\\',
                    b'/' => b'/',
                    b'b' => 0x08,
                    b'f' => 0x0c,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'u' => {
                        let mut cp = 0u32;
                        let mut k = 0;
                        while k < 4 && self.i < self.b.len() {
                            cp = cp * 16 + digit_val(self.b[self.i]).unwrap_or(0) as u32;
                            self.i += 1;
                            k += 1;
                        }
                        // Only ASCII escapes survive the byte arena; other code
                        // points become '?' so parsing cannot fail on them.
                        if cp < 0x80 {
                            cp as u8
                        } else {
                            b'?'
                        }
                    }
                    _ => return None,
                };
                if n < out.len() {
                    out[n] = ch;
                    n += 1;
                }
                continue;
            }
            if n < out.len() {
                out[n] = c;
                n += 1;
            }
        }
        None
    }

    fn object(&mut self) -> Option<Value> {
        self.i += 1;
        let o = obj_new(OBJ_PLAIN);
        if o == NIL {
            return None;
        }
        loop {
            self.ws();
            if self.i < self.b.len() && self.b[self.i] == b'}' {
                self.i += 1;
                return Some(Value::Obj(o));
            }
            let key = self.string()?;
            self.ws();
            if self.i >= self.b.len() || self.b[self.i] != b':' {
                return None;
            }
            self.i += 1;
            let v = self.value()?;
            prop_set(o, key, v);
            self.ws();
            if self.i < self.b.len() && self.b[self.i] == b',' {
                self.i += 1;
                continue;
            }
            if self.i < self.b.len() && self.b[self.i] == b'}' {
                self.i += 1;
                return Some(Value::Obj(o));
            }
            return None;
        }
    }

    fn array(&mut self) -> Option<Value> {
        self.i += 1;
        let o = arr_new();
        if o == NIL {
            return None;
        }
        loop {
            self.ws();
            if self.i < self.b.len() && self.b[self.i] == b']' {
                self.i += 1;
                return Some(Value::Obj(o));
            }
            let v = self.value()?;
            arr_push(o, v);
            self.ws();
            if self.i < self.b.len() && self.b[self.i] == b',' {
                self.i += 1;
                continue;
            }
            if self.i < self.b.len() && self.b[self.i] == b']' {
                self.i += 1;
                return Some(Value::Obj(o));
            }
            return None;
        }
    }
}