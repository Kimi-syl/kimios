//! JavaScript parser: token stream to a fixed-size syntax tree.
//!
//! The tree is stored in static arrays of `u32` indices; functions, object
//! keys and variable lists use small side tables. Parsing is recursive descent
//! with precedence climbing for expressions, guarded by a depth cap so a
//! pathological input cannot overflow the stack.

use super::lex::{self, Token};
use super::value::{arena_alloc, JStr, NIL as NIL16};

pub const NILX: u32 = 0xFFFF_FFFF;

pub const MAX_EXPRS: usize = 4096;
pub const MAX_STMTS: usize = 2048;
pub const MAX_AUX: usize = 8192;
pub const MAX_VARS: usize = 512;
pub const MAX_OBJ_KEYS: usize = 1024;

// Expression kinds.
pub const E_NUM: u8 = 1;
pub const E_STR: u8 = 2;
pub const E_BOOL: u8 = 3;
pub const E_NULL: u8 = 4;
pub const E_UNDEF: u8 = 5;
pub const E_IDENT: u8 = 6;
pub const E_ARRAY: u8 = 7;
pub const E_OBJECT: u8 = 8;
pub const E_MEMBER: u8 = 9;
pub const E_INDEX: u8 = 10;
pub const E_CALL: u8 = 11;
pub const E_NEW: u8 = 12;
pub const E_UNARY: u8 = 13;
pub const E_BINARY: u8 = 14;
pub const E_LOGIC: u8 = 15;
pub const E_COND: u8 = 16;
pub const E_ASSIGN: u8 = 17;
pub const E_UPDATE: u8 = 18;
pub const E_FUNC: u8 = 19;
pub const E_SEQ: u8 = 20;
pub const E_THIS: u8 = 21;

// Statement kinds.
pub const S_EXPR: u8 = 1;
pub const S_VAR: u8 = 2;
pub const S_IF: u8 = 3;
pub const S_WHILE: u8 = 4;
pub const S_DO: u8 = 5;
pub const S_FOR: u8 = 6;
pub const S_FOROF: u8 = 7;
pub const S_RETURN: u8 = 8;
pub const S_BREAK: u8 = 9;
pub const S_CONTINUE: u8 = 10;
pub const S_FUNC: u8 = 11;
pub const S_BLOCK: u8 = 12;
pub const S_TRY: u8 = 13;
pub const S_THROW: u8 = 14;
pub const S_EMPTY: u8 = 15;

// Binary operators.
pub const OP_ADD: u8 = 1;
pub const OP_SUB: u8 = 2;
pub const OP_MUL: u8 = 3;
pub const OP_DIV: u8 = 4;
pub const OP_MOD: u8 = 5;
pub const OP_EQ: u8 = 6;
pub const OP_NEQ: u8 = 7;
pub const OP_SEQ: u8 = 8;
pub const OP_SNEQ: u8 = 9;
pub const OP_LT: u8 = 10;
pub const OP_GT: u8 = 11;
pub const OP_LE: u8 = 12;
pub const OP_GE: u8 = 13;
pub const OP_BAND: u8 = 14;
pub const OP_BOR: u8 = 15;
pub const OP_BXOR: u8 = 16;
pub const OP_SHL: u8 = 17;
pub const OP_SHR: u8 = 18;
pub const OP_USHR: u8 = 19;

/// Logical short-circuit operators (stored in `E_LOGIC.a`).
pub const L_AND: u8 = 1;
pub const L_OR: u8 = 2;
pub const L_NULLISH: u8 = 3;

// Unary operators.
pub const U_NOT: u8 = 1;
pub const U_NEG: u8 = 2;
pub const U_POS: u8 = 3;
pub const U_TYPEOF: u8 = 4;
pub const U_BITNOT: u8 = 5;
pub const U_VOID: u8 = 6;

// Assignment operators.
pub const A_SET: u8 = 0;
pub const A_ADD: u8 = 1;
pub const A_SUB: u8 = 2;
pub const A_MUL: u8 = 3;
pub const A_DIV: u8 = 4;
pub const A_MOD: u8 = 5;

#[derive(Clone, Copy)]
pub struct Expr {
    pub kind: u8,
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub num: f64,
    pub s: JStr,
}

const EXPR_EMPTY: Expr = Expr {
    kind: 0,
    a: 0,
    b: 0,
    c: 0,
    num: 0.0,
    s: JStr::EMPTY,
};

#[derive(Clone, Copy)]
pub struct Stmt {
    pub kind: u8,
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub d: u32,
    pub s: JStr,
}

const STMT_EMPTY: Stmt = Stmt {
    kind: 0,
    a: 0,
    b: 0,
    c: 0,
    d: 0,
    s: JStr::EMPTY,
};

static mut EXPRS: [Expr; MAX_EXPRS] = [EXPR_EMPTY; MAX_EXPRS];
static mut EXPR_N: usize = 0;
static mut STMTS: [Stmt; MAX_STMTS] = [STMT_EMPTY; MAX_STMTS];
static mut STMT_N: usize = 0;
static mut AUX: [u32; MAX_AUX] = [0; MAX_AUX];
static mut AUX_N: usize = 0;
/// Chain links for aux slots that belong to a list (block statements, call
/// arguments, array elements, sequence expressions, object pairs). A single
/// shared aux stack cannot keep a contiguous range when a child expression
/// pushes its own entries, so lists are linked instead of sliced.
static mut AUX_NEXT: [u16; MAX_AUX] = [0xFFFF; MAX_AUX];
static mut VARS: [JStr; MAX_VARS] = [JStr::EMPTY; MAX_VARS];
static mut VAR_INITS: [u32; MAX_VARS] = [NILX; MAX_VARS];
static mut VAR_N: usize = 0;
static mut OBJ_KEYS: [JStr; MAX_OBJ_KEYS] = [JStr::EMPTY; MAX_OBJ_KEYS];
static mut OBJ_VALS: [u32; MAX_OBJ_KEYS] = [NILX; MAX_OBJ_KEYS];
static mut OBJ_N: usize = 0;

pub fn ast_reset() {
    unsafe {
        EXPR_N = 0;
        STMT_N = 0;
        AUX_N = 0;
        VAR_N = 0;
        OBJ_N = 0;
    }
}

/// Static bytes held by the AST arenas (memory budget probe).
pub fn static_bytes() -> u64 {
    (core::mem::size_of::<Expr>() * MAX_EXPRS
        + core::mem::size_of::<Stmt>() * MAX_STMTS
        + core::mem::size_of::<u32>() * MAX_AUX
        + core::mem::size_of::<u16>() * MAX_AUX
        + core::mem::size_of::<JStr>() * MAX_VARS
        + core::mem::size_of::<u32>() * MAX_VARS
        + core::mem::size_of::<JStr>() * MAX_OBJ_KEYS
        + core::mem::size_of::<u32>() * MAX_OBJ_KEYS) as u64
}

pub fn expr_at(i: u32) -> Option<&'static Expr> {
    if i == NILX || i as usize >= unsafe { EXPR_N } {
        return None;
    }
    // SAFETY: index checked.
    unsafe { Some(&*EXPRS.as_ptr().add(i as usize)) }
}

pub fn stmt_at(i: u32) -> Option<&'static Stmt> {
    if i == NILX || i as usize >= unsafe { STMT_N } {
        return None;
    }
    // SAFETY: index checked.
    unsafe { Some(&*STMTS.as_ptr().add(i as usize)) }
}

pub fn aux_at(i: u32) -> u32 {
    if i as usize >= unsafe { AUX_N } {
        return NILX;
    }
    // SAFETY: index checked.
    unsafe { *AUX.as_ptr().add(i as usize) }
}

pub fn var_name(i: u32) -> JStr {
    if i as usize >= unsafe { VAR_N } {
        return JStr::EMPTY;
    }
    unsafe { *VARS.as_ptr().add(i as usize) }
}

pub fn var_init(i: u32) -> u32 {
    if i as usize >= unsafe { VAR_N } {
        return NILX;
    }
    unsafe { *VAR_INITS.as_ptr().add(i as usize) }
}

pub fn obj_key(i: u32) -> JStr {
    if i as usize >= unsafe { OBJ_N } {
        return JStr::EMPTY;
    }
    unsafe { *OBJ_KEYS.as_ptr().add(i as usize) }
}

pub fn obj_val(i: u32) -> u32 {
    if i as usize >= unsafe { OBJ_N } {
        return NILX;
    }
    unsafe { *OBJ_VALS.as_ptr().add(i as usize) }
}

pub fn expr_count() -> usize {
    unsafe { EXPR_N }
}

pub fn stmt_count() -> usize {
    unsafe { STMT_N }
}

// ---------------------------------------------------------------------------
// Allocation helpers
// ---------------------------------------------------------------------------

fn new_expr(kind: u8) -> u32 {
    let n = unsafe { EXPR_N };
    if n >= MAX_EXPRS {
        return NILX;
    }
    // SAFETY: bounds checked.
    unsafe {
        EXPRS[n] = Expr {
            kind,
            a: 0,
            b: 0,
            c: 0,
            num: 0.0,
            s: JStr::EMPTY,
        };
        EXPR_N = n + 1;
    }
    n as u32
}

fn set_expr(i: u32, e: Expr) {
    if i != NILX && (i as usize) < unsafe { EXPR_N } {
        // SAFETY: index checked.
        unsafe {
            EXPRS[i as usize] = e;
        }
    }
}

fn new_stmt(kind: u8) -> u32 {
    let n = unsafe { STMT_N };
    if n >= MAX_STMTS {
        return NILX;
    }
    // SAFETY: bounds checked.
    unsafe {
        STMTS[n] = Stmt {
            kind,
            a: 0,
            b: 0,
            c: 0,
            d: 0,
            s: JStr::EMPTY,
        };
        STMT_N = n + 1;
    }
    n as u32
}

fn set_stmt(i: u32, s: Stmt) {
    if i != NILX && (i as usize) < unsafe { STMT_N } {
        // SAFETY: index checked.
        unsafe {
            STMTS[i as usize] = s;
        }
    }
}

fn aux_push(v: u32) -> u32 {
    let n = unsafe { AUX_N };
    if n >= MAX_AUX {
        return NILX;
    }
    // SAFETY: bounds checked. Every slot starts as the end of its chain.
    unsafe {
        AUX[n] = v;
        AUX_NEXT[n] = 0xFFFF;
        AUX_N = n + 1;
    }
    n as u32
}

/// Append `v` to a linked aux list. `head`/`last` are the list's first and most
/// recent slot (NILX when empty). Returns false when the aux arena is full.
fn aux_chain(head: &mut u32, last: &mut u32, v: u32) -> bool {
    let slot = aux_push(v);
    if slot == NILX {
        return false;
    }
    if *last != NILX {
        // SAFETY: `last` is a slot returned by aux_push.
        unsafe { AUX_NEXT[*last as usize] = slot as u16; }
    }
    if *head == NILX {
        *head = slot;
    }
    *last = slot;
    true
}

/// Next slot in a linked aux list, or NILX at the end.
pub fn aux_next(i: u32) -> u32 {
    if i as usize >= unsafe { AUX_N } {
        return NILX;
    }
    // SAFETY: index checked.
    match unsafe { AUX_NEXT[i as usize] } {
        0xFFFF => NILX,
        n => n as u32,
    }
}

fn new_var_slot(name: JStr) -> u32 {
    let n = unsafe { VAR_N };
    if n >= MAX_VARS {
        return NILX;
    }
    // SAFETY: bounds checked. The initializer is filled once parsed, so a
    // nested function expression cannot shift this declaration's slot.
    unsafe {
        VARS[n] = name;
        VAR_INITS[n] = NILX;
        VAR_N = n + 1;
    }
    n as u32
}

fn set_var_init(slot: u32, init: u32) {
    if (slot as usize) < unsafe { VAR_N } {
        // SAFETY: slot came from `new_var_slot`.
        unsafe { VAR_INITS[slot as usize] = init; }
    }
}

fn new_obj_slot(k: JStr) -> u32 {
    let n = unsafe { OBJ_N };
    if n >= MAX_OBJ_KEYS {
        return NILX;
    }
    // SAFETY: bounds checked. The value is filled after the value expression
    // is parsed, so a nested object literal cannot shift this pair.
    unsafe {
        OBJ_KEYS[n] = k;
        OBJ_VALS[n] = NILX;
        OBJ_N = n + 1;
    }
    n as u32
}

fn set_obj_val(slot: u32, v: u32) {
    if (slot as usize) < unsafe { OBJ_N } {
        // SAFETY: slot came from `new_obj_slot`.
        unsafe { OBJ_VALS[slot as usize] = v; }
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

pub struct Parser<'a> {
    src: &'a [u8],
    toks: [Token; lex::MAX_TOKENS],
    n: usize,
    t: usize,
    lit_i: usize,
    depth: u8,
    pub err: bool,
}

impl<'a> Parser<'a> {
    pub fn new(src: &'a [u8]) -> Parser<'a> {
        // The literal table survives across the scripts of a page (the arenas
        // are only cleared when a new document starts), so this script's string
        // tokens live at the end of it and the parser has to start reading
        // there. Starting at zero made a second script reuse the first one's
        // string literals.
        let lit_base = lex::lit_count();
        let mut lx = lex::Lexer::new(src);
        lx.run();
        Parser {
            src,
            toks: lx.toks,
            n: lx.n,
            t: 0,
            lit_i: lit_base,
            depth: 0,
            err: lx.err,
        }
    }

    fn cur(&self) -> Token {
        if self.t < self.n {
            self.toks[self.t]
        } else {
            self.toks[self.n.saturating_sub(1)]
        }
    }

    fn at(&self, k: u8) -> bool {
        self.cur().kind == k
    }

    fn peek(&self, k: usize) -> Token {
        let i = self.t + k;
        if i < self.n {
            self.toks[i]
        } else {
            self.toks[self.n.saturating_sub(1)]
        }
    }

    fn bump(&mut self) -> Token {
        let t = self.cur();
        if self.t < self.n {
            self.t += 1;
        }
        t
    }

    fn expect(&mut self, k: u8) -> bool {
        if self.at(k) {
            self.bump();
            true
        } else {
            self.err = true;
            false
        }
    }

    fn name_of(&self, t: Token) -> JStr {
        let s = t.start as usize;
        let e = s + t.len as usize;
        if e <= self.src.len() && s < e {
            arena_alloc(&self.src[s..e])
        } else {
            JStr::EMPTY
        }
    }

    fn ident(&mut self) -> JStr {
        let t = self.cur();
        let name = self.name_of(t);
        self.bump();
        name
    }

    fn enter(&mut self) -> bool {
        self.depth = self.depth.saturating_add(1);
        if self.depth > 64 {
            self.err = true;
            false
        } else {
            true
        }
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Entry point: parse statements until EOF. Returns the count and collects
    /// the statement indices in `out` (a slice owned by the caller).
    pub fn program(&mut self, out: &mut [u32]) -> usize {
        let mut n = 0usize;
        while !self.at(lex::EOF) && !self.err {
            if n >= out.len() {
                self.err = true;
                break;
            }
            let s = self.parse_stmt();
            if s == NILX {
                break;
            }
            out[n] = s;
            n += 1;
        }
        n
    }

    fn end_stmt(&mut self) {
        if self.at(lex::SEMI) {
            self.bump();
            return;
        }
        if self.at(lex::EOF) || self.at(lex::RBRACE) {
            return;
        }
        // Automatic semicolon insertion: a newline before a token that cannot
        // continue the previous expression ends the statement.
        if self.cur().nl {
            return;
        }
        self.err = true;
    }

    fn parse_stmt(&mut self) -> u32 {
        if !self.enter() {
            return NILX;
        }
        let r = self.parse_stmt_inner();
        self.leave();
        r
    }

    fn parse_stmt_inner(&mut self) -> u32 {
        match self.cur().kind {
            lex::SEMI => {
                self.bump();
                new_stmt(S_EMPTY)
            }
            lex::LBRACE => self.parse_block(),
            lex::KW_VAR | lex::KW_LET | lex::KW_CONST => self.parse_var_stmt(),
            lex::KW_FUNCTION => self.parse_func_decl(),
            lex::KW_IF => self.parse_if(),
            lex::KW_WHILE => self.parse_while(),
            lex::KW_DO => self.parse_do(),
            lex::KW_FOR => self.parse_for(),
            lex::KW_RETURN => self.parse_return(),
            lex::KW_BREAK => {
                self.bump();
                let s = new_stmt(S_BREAK);
                self.end_stmt();
                s
            }
            lex::KW_CONTINUE => {
                self.bump();
                let s = new_stmt(S_CONTINUE);
                self.end_stmt();
                s
            }
            lex::KW_TRY => self.parse_try(),
            lex::KW_THROW => {
                self.bump();
                let e = self.parse_expr();
                let s = new_stmt(S_THROW);
                set_stmt(
                    s,
                    Stmt {
                        kind: S_THROW,
                        a: e,
                        b: 0,
                        c: 0,
                        d: 0,
                        s: JStr::EMPTY,
                    },
                );
                self.end_stmt();
                s
            }
            _ => self.parse_expr_stmt(),
        }
    }

    fn parse_block(&mut self) -> u32 {
        if !self.expect(lex::LBRACE) {
            return NILX;
        }
        let mut start = NILX;
        let mut last = NILX;
        let mut n = 0u32;
        while !self.at(lex::RBRACE) && !self.at(lex::EOF) && !self.err {
            let s = self.parse_stmt();
            if s == NILX {
                break;
            }
            if !aux_chain(&mut start, &mut last, s) {
                self.err = true;
                break;
            }
            n += 1;
        }
        self.expect(lex::RBRACE);
        let b = new_stmt(S_BLOCK);
        set_stmt(
            b,
            Stmt {
                kind: S_BLOCK,
                a: start,
                b: n,
                c: 0,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        b
    }

    fn parse_var_stmt(&mut self) -> u32 {
        self.bump();
        let start = unsafe { VAR_N };
        let mut n = 0u32;
        loop {
            if !self.at(lex::IDENT) {
                self.err = true;
                break;
            }
            let name = self.ident();
            let mut init = NILX;
            if self.at(lex::ASSIGN) {
                self.bump();
                init = self.parse_assign();
            }
            let slot = new_var_slot(name);
            if slot == NILX {
                self.err = true;
                break;
            }
            set_var_init(slot, init);
            n += 1;
            if self.at(lex::COMMA) {
                self.bump();
                continue;
            }
            break;
        }
        let s = new_stmt(S_VAR);
        set_stmt(
            s,
            Stmt {
                kind: S_VAR,
                a: start as u32,
                b: n,
                c: 0,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        self.end_stmt();
        s
    }

    fn parse_func_decl(&mut self) -> u32 {
        self.bump();
        let name = if self.at(lex::IDENT) {
            self.ident()
        } else {
            JStr::EMPTY
        };
        let f = self.parse_function_body(name);
        let s = new_stmt(S_FUNC);
        set_stmt(
            s,
            Stmt {
                kind: S_FUNC,
                a: f,
                b: 0,
                c: 0,
                d: 0,
                s: name,
            },
        );
        s
    }

    /// Parse `(params) { body }` and register a user function; returns its
    /// index in the function heap.
    fn parse_function_body(&mut self, name: JStr) -> u32 {
        let mut params = [JStr::EMPTY; 4];
        let mut np = 0usize;
        if self.expect(lex::LPAREN) {
            while !self.at(lex::RPAREN) && !self.at(lex::EOF) && !self.err {
                if self.at(lex::IDENT) {
                    let p = self.ident();
                    if np < 4 {
                        params[np] = p;
                    }
                    np += 1;
                } else {
                    self.err = true;
                    break;
                }
                if self.at(lex::COMMA) {
                    self.bump();
                } else {
                    break;
                }
            }
            self.expect(lex::RPAREN);
        }
        let body = self.parse_block();
        let f = super::value::func_new_user(&params[..np.min(4)], body, NIL16, name);
        f as u32
    }

    fn parse_if(&mut self) -> u32 {
        self.bump();
        let cond = if self.expect(lex::LPAREN) {
            let c = self.parse_expr();
            self.expect(lex::RPAREN);
            c
        } else {
            NILX
        };
        let then = self.parse_stmt();
        let els = if self.at(lex::KW_ELSE) {
            self.bump();
            self.parse_stmt()
        } else {
            NILX
        };
        let s = new_stmt(S_IF);
        set_stmt(
            s,
            Stmt {
                kind: S_IF,
                a: cond,
                b: then,
                c: els,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        s
    }

    fn parse_while(&mut self) -> u32 {
        self.bump();
        let cond = if self.expect(lex::LPAREN) {
            let c = self.parse_expr();
            self.expect(lex::RPAREN);
            c
        } else {
            NILX
        };
        let body = self.parse_stmt();
        let s = new_stmt(S_WHILE);
        set_stmt(
            s,
            Stmt {
                kind: S_WHILE,
                a: cond,
                b: body,
                c: 0,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        s
    }

    fn parse_do(&mut self) -> u32 {
        self.bump();
        let body = self.parse_stmt();
        let cond = if self.at(lex::KW_WHILE) {
            self.bump();
            if self.expect(lex::LPAREN) {
                let c = self.parse_expr();
                self.expect(lex::RPAREN);
                c
            } else {
                NILX
            }
        } else {
            self.err = true;
            NILX
        };
        if self.at(lex::SEMI) {
            self.bump();
        }
        let s = new_stmt(S_DO);
        set_stmt(
            s,
            Stmt {
                kind: S_DO,
                a: cond,
                b: body,
                c: 0,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        s
    }

    fn parse_for(&mut self) -> u32 {
        self.bump();
        if !self.expect(lex::LPAREN) {
            return NILX;
        }
        // `for (let x of arr)` / `for (var x of arr)`.
        let decl_kind = matches!(self.cur().kind, lex::KW_VAR | lex::KW_LET | lex::KW_CONST);
        if decl_kind {
            let save = self.t;
            self.bump();
            if self.at(lex::IDENT) && self.peek(1).kind == lex::KW_OF {
                let name = self.ident();
                self.bump(); // of
                let iter = self.parse_expr();
                self.expect(lex::RPAREN);
                let body = self.parse_stmt();
                let s = new_stmt(S_FOROF);
                set_stmt(
                    s,
                    Stmt {
                        kind: S_FOROF,
                        a: iter,
                        b: body,
                        c: 0,
                        d: 0,
                        s: name,
                    },
                );
                return s;
            }
            self.t = save;
        }
        let init = if self.at(lex::SEMI) {
            NILX
        } else if matches!(self.cur().kind, lex::KW_VAR | lex::KW_LET | lex::KW_CONST) {
            // A var statement inside for(...) consumes its own semicolon.
            self.parse_var_for_init()
        } else {
            let e = self.parse_expr();
            let s = new_stmt(S_EXPR);
            set_stmt(
                s,
                Stmt {
                    kind: S_EXPR,
                    a: e,
                    b: 0,
                    c: 0,
                    d: 0,
                    s: JStr::EMPTY,
                },
            );
            if self.at(lex::SEMI) {
                self.bump();
            }
            s
        };
        let cond = if self.at(lex::SEMI) {
            NILX
        } else {
            self.parse_expr()
        };
        if self.at(lex::SEMI) {
            self.bump();
        }
        let update = if self.at(lex::RPAREN) {
            NILX
        } else {
            self.parse_expr()
        };
        self.expect(lex::RPAREN);
        let body = self.parse_stmt();
        let s = new_stmt(S_FOR);
        set_stmt(
            s,
            Stmt {
                kind: S_FOR,
                a: init,
                b: cond,
                c: update,
                d: body,
                s: JStr::EMPTY,
            },
        );
        s
    }

    /// `for (var i = 0; ...)` - like parse_var_stmt but does not require a
    /// trailing semicolon (the for header supplies it).
    fn parse_var_for_init(&mut self) -> u32 {
        self.bump();
        let start = unsafe { VAR_N };
        let mut n = 0u32;
        loop {
            if !self.at(lex::IDENT) {
                self.err = true;
                break;
            }
            let name = self.ident();
            let mut init = NILX;
            if self.at(lex::ASSIGN) {
                self.bump();
                init = self.parse_assign();
            }
            let slot = new_var_slot(name);
            if slot == NILX {
                self.err = true;
                break;
            }
            set_var_init(slot, init);
            n += 1;
            if self.at(lex::COMMA) {
                self.bump();
                continue;
            }
            break;
        }
        if self.at(lex::SEMI) {
            self.bump();
        }
        let s = new_stmt(S_VAR);
        set_stmt(
            s,
            Stmt {
                kind: S_VAR,
                a: start as u32,
                b: n,
                c: 0,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        s
    }

    fn parse_return(&mut self) -> u32 {
        self.bump();
        let e = if self.at(lex::SEMI) || self.at(lex::RBRACE) || self.at(lex::EOF) || self.cur().nl
        {
            NILX
        } else {
            self.parse_expr()
        };
        let s = new_stmt(S_RETURN);
        set_stmt(
            s,
            Stmt {
                kind: S_RETURN,
                a: e,
                b: 0,
                c: 0,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        self.end_stmt();
        s
    }

    fn parse_try(&mut self) -> u32 {
        self.bump();
        let body = self.parse_block();
        let mut cname = JStr::EMPTY;
        let mut cbody = NILX;
        if self.at(lex::KW_CATCH) {
            self.bump();
            if self.expect(lex::LPAREN) {
                if self.at(lex::IDENT) {
                    cname = self.ident();
                }
                self.expect(lex::RPAREN);
            }
            cbody = self.parse_block();
        }
        let s = new_stmt(S_TRY);
        set_stmt(
            s,
            Stmt {
                kind: S_TRY,
                a: body,
                b: cbody,
                c: 0,
                d: 0,
                s: cname,
            },
        );
        s
    }

    fn parse_expr_stmt(&mut self) -> u32 {
        let e = self.parse_expr();
        let s = new_stmt(S_EXPR);
        set_stmt(
            s,
            Stmt {
                kind: S_EXPR,
                a: e,
                b: 0,
                c: 0,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        self.end_stmt();
        s
    }

    // -----------------------------------------------------------------------
    // Expressions
    // -----------------------------------------------------------------------

    pub fn parse_expr(&mut self) -> u32 {
        let first = self.parse_assign();
        if self.at(lex::COMMA) {
            let mut start = NILX;
            let mut last = NILX;
            if !aux_chain(&mut start, &mut last, first) {
                self.err = true;
                return first;
            }
            let mut n = 1u32;
            while self.at(lex::COMMA) && !self.err {
                self.bump();
                let e = self.parse_assign();
                if !aux_chain(&mut start, &mut last, e) {
                    self.err = true;
                    break;
                }
                n += 1;
            }
            let s = new_expr(E_SEQ);
            set_expr(
                s,
                Expr {
                    kind: E_SEQ,
                    a: start,
                    b: n,
                    c: 0,
                    num: 0.0,
                    s: JStr::EMPTY,
                },
            );
            return s;
        }
        first
    }

    fn parse_assign(&mut self) -> u32 {
        if !self.enter() {
            return NILX;
        }
        let lhs = self.parse_ternary();
        let op = match self.cur().kind {
            lex::ASSIGN => Some(A_SET),
            lex::PLUSEQ => Some(A_ADD),
            lex::MINUSEQ => Some(A_SUB),
            lex::STAREQ => Some(A_MUL),
            lex::SLASHEQ => Some(A_DIV),
            lex::PERCENTEQ => Some(A_MOD),
            _ => None,
        };
        let r = if let Some(op) = op {
            self.bump();
            let rhs = self.parse_assign();
            let e = new_expr(E_ASSIGN);
            set_expr(
                e,
                Expr {
                    kind: E_ASSIGN,
                    a: op as u32,
                    b: lhs,
                    c: rhs,
                    num: 0.0,
                    s: JStr::EMPTY,
                },
            );
            e
        } else {
            lhs
        };
        self.leave();
        r
    }

    fn parse_ternary(&mut self) -> u32 {
        let cond = self.parse_binary(1);
        if self.at(lex::QUESTION) {
            self.bump();
            let a = self.parse_assign();
            self.expect(lex::COLON);
            let b = self.parse_assign();
            let e = new_expr(E_COND);
            set_expr(
                e,
                Expr {
                    kind: E_COND,
                    a: cond,
                    b: a,
                    c: b,
                    num: 0.0,
                    s: JStr::EMPTY,
                },
            );
            return e;
        }
        cond
    }

    fn bin_prec(&self) -> (u8, u8) {
        match self.cur().kind {
            lex::OR => (1, L_OR),
            lex::NULLISH => (1, L_NULLISH),
            lex::AND => (2, L_AND),
            lex::PIPE => (3, OP_BOR),
            lex::CARET => (4, OP_BXOR),
            lex::AMP => (5, OP_BAND),
            lex::EQ => (6, OP_EQ),
            lex::NEQ => (6, OP_NEQ),
            lex::SEQ => (6, OP_SEQ),
            lex::SNEQ => (6, OP_SNEQ),
            lex::LT => (7, OP_LT),
            lex::GT => (7, OP_GT),
            lex::LE => (7, OP_LE),
            lex::GE => (7, OP_GE),
            lex::SHL => (8, OP_SHL),
            lex::SHR => (8, OP_SHR),
            lex::USHR => (8, OP_USHR),
            lex::PLUS => (9, OP_ADD),
            lex::MINUS => (9, OP_SUB),
            lex::STAR => (10, OP_MUL),
            lex::SLASH => (10, OP_DIV),
            lex::PERCENT => (10, OP_MOD),
            _ => (0, 0),
        }
    }

    fn parse_binary(&mut self, min_prec: u8) -> u32 {
        let mut lhs = self.parse_unary();
        loop {
            let (prec, op) = self.bin_prec();
            if prec == 0 || prec < min_prec {
                return lhs;
            }
            let tok = self.cur().kind;
            self.bump();
            let rhs = self.parse_binary(prec + 1);
            let mut e = new_expr(E_BINARY);
            let mut kind = E_BINARY;
            if tok == lex::AND || tok == lex::OR || tok == lex::NULLISH {
                kind = E_LOGIC;
            }
            set_expr(
                e,
                Expr {
                    kind,
                    a: op as u32,
                    b: lhs,
                    c: rhs,
                    num: 0.0,
                    s: JStr::EMPTY,
                },
            );
            if e == NILX {
                self.err = true;
                return NILX;
            }
            e = e;
            lhs = e;
        }
    }

    fn parse_unary(&mut self) -> u32 {
        if !self.enter() {
            return NILX;
        }
        let kind = self.cur().kind;
        // Prefix increment/decrement: `++i` / `--i`.
        if kind == lex::INC || kind == lex::DEC {
            self.bump();
            let target = self.parse_unary();
            let e = new_expr(E_UPDATE);
            set_expr(
                e,
                Expr {
                    kind: E_UPDATE,
                    a: if kind == lex::INC { 1 } else { 0 },
                    b: target,
                    c: 1,
                    num: 0.0,
                    s: JStr::EMPTY,
                },
            );
            self.leave();
            return e;
        }
        let un = match kind {
            lex::NOT => Some(U_NOT),
            lex::MINUS => Some(U_NEG),
            lex::PLUS => Some(U_POS),
            lex::KW_TYPEOF => Some(U_TYPEOF),
            lex::BITNOT => Some(U_BITNOT),
            lex::KW_VOID => Some(U_VOID),
            _ => None,
        };
        if let Some(op) = un {
            self.bump();
            let operand = self.parse_unary();
            let e = new_expr(E_UNARY);
            set_expr(
                e,
                Expr {
                    kind: E_UNARY,
                    a: op as u32,
                    b: operand,
                    c: 0,
                    num: 0.0,
                    s: JStr::EMPTY,
                },
            );
            self.leave();
            return e;
        }
        if kind == lex::KW_NEW {
            self.bump();
            let callee = self.parse_postfix_target();
            let mut args_start = NILX;
            let mut args_last = NILX;
            let mut nargs = 0u32;
            if self.at(lex::LPAREN) {
                self.bump();
                while !self.at(lex::RPAREN) && !self.at(lex::EOF) && !self.err {
                    let a = self.parse_assign();
                    if !aux_chain(&mut args_start, &mut args_last, a) {
                        self.err = true;
                        break;
                    }
                    nargs += 1;
                    if self.at(lex::COMMA) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect(lex::RPAREN);
            }
            let e = new_expr(E_NEW);
            set_expr(
                e,
                Expr {
                    kind: E_NEW,
                    a: callee,
                    b: args_start,
                    c: nargs,
                    num: 0.0,
                    s: JStr::EMPTY,
                },
            );
            self.leave();
            return e;
        }
        let e = self.parse_postfix();
        self.leave();
        e
    }

    fn parse_postfix_target(&mut self) -> u32 {
        let mut e = self.parse_primary();
        loop {
            if self.at(lex::DOT) {
                self.bump();
                let name = if self.at(lex::IDENT) || self.at(lex::KW_CATCH) || self.at(lex::KW_OF) {
                    self.ident()
                } else {
                    // Property names may be keywords; take the raw text.
                    let t = self.cur();
                    if t.kind == lex::EOF {
                        self.err = true;
                        return e;
                    }
                    let name = self.name_of(t);
                    self.bump();
                    name
                };
                let n = new_expr(E_MEMBER);
                set_expr(
                    n,
                    Expr {
                        kind: E_MEMBER,
                        a: e,
                        b: 0,
                        c: 0,
                        num: 0.0,
                        s: name,
                    },
                );
                e = n;
            } else if self.at(lex::LBRACK) {
                self.bump();
                let idx = self.parse_expr();
                self.expect(lex::RBRACK);
                let n = new_expr(E_INDEX);
                set_expr(
                    n,
                    Expr {
                        kind: E_INDEX,
                        a: e,
                        b: idx,
                        c: 0,
                        num: 0.0,
                        s: JStr::EMPTY,
                    },
                );
                e = n;
            } else {
                return e;
            }
        }
    }

    fn parse_postfix(&mut self) -> u32 {
        let mut e = self.parse_call();
        if self.at(lex::INC) || self.at(lex::DEC) {
            let op = if self.at(lex::INC) { 1u32 } else { 2u32 };
            self.bump();
            let n = new_expr(E_UPDATE);
            set_expr(
                n,
                Expr {
                    kind: E_UPDATE,
                    a: op,
                    b: e,
                    c: 0,
                    num: 0.0,
                    s: JStr::EMPTY,
                },
            );
            e = n;
        }
        e
    }

    fn parse_call(&mut self) -> u32 {
        let mut e = self.parse_primary();
        loop {
            if self.at(lex::DOT) {
                self.bump();
                let name = {
                    let t = self.cur();
                    if t.kind == lex::EOF {
                        self.err = true;
                        return e;
                    }
                    let name = self.name_of(t);
                    self.bump();
                    name
                };
                let n = new_expr(E_MEMBER);
                set_expr(
                    n,
                    Expr {
                        kind: E_MEMBER,
                        a: e,
                        b: 0,
                        c: 0,
                        num: 0.0,
                        s: name,
                    },
                );
                e = n;
            } else if self.at(lex::LBRACK) {
                self.bump();
                let idx = self.parse_expr();
                self.expect(lex::RBRACK);
                let n = new_expr(E_INDEX);
                set_expr(
                    n,
                    Expr {
                        kind: E_INDEX,
                        a: e,
                        b: idx,
                        c: 0,
                        num: 0.0,
                        s: JStr::EMPTY,
                    },
                );
                e = n;
            } else if self.at(lex::LPAREN) {
                self.bump();
                let mut start = NILX;
                let mut last = NILX;
                let mut n = 0u32;
                while !self.at(lex::RPAREN) && !self.at(lex::EOF) && !self.err {
                    let a = self.parse_assign();
                    if !aux_chain(&mut start, &mut last, a) {
                        self.err = true;
                        break;
                    }
                    n += 1;
                    if self.at(lex::COMMA) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect(lex::RPAREN);
                let c = new_expr(E_CALL);
                set_expr(
                    c,
                    Expr {
                        kind: E_CALL,
                        a: e,
                        b: start,
                        c: n,
                        num: 0.0,
                        s: JStr::EMPTY,
                    },
                );
                e = c;
            } else {
                return e;
            }
        }
    }

    fn parse_primary(&mut self) -> u32 {
        let t = self.cur();
        match t.kind {
            lex::NUM => {
                self.bump();
                let e = new_expr(E_NUM);
                let n = lex::parse_number(&self.src[t.start as usize..(t.start + t.len) as usize]);
                set_expr(
                    e,
                    Expr {
                        kind: E_NUM,
                        a: 0,
                        b: 0,
                        c: 0,
                        num: n,
                        s: JStr::EMPTY,
                    },
                );
                e
            }
            lex::STR => {
                self.bump();
                let s = lex::lit_at(self.lit_i);
                self.lit_i += 1;
                let e = new_expr(E_STR);
                set_expr(
                    e,
                    Expr {
                        kind: E_STR,
                        a: 0,
                        b: 0,
                        c: 0,
                        num: 0.0,
                        s,
                    },
                );
                e
            }
            lex::KW_TRUE | lex::KW_FALSE => {
                self.bump();
                let e = new_expr(E_BOOL);
                set_expr(
                    e,
                    Expr {
                        kind: E_BOOL,
                        a: if t.kind == lex::KW_TRUE { 1 } else { 0 },
                        b: 0,
                        c: 0,
                        num: 0.0,
                        s: JStr::EMPTY,
                    },
                );
                e
            }
            lex::KW_NULL => {
                self.bump();
                new_expr(E_NULL)
            }
            lex::KW_UNDEFINED => {
                self.bump();
                new_expr(E_UNDEF)
            }
            lex::KW_THIS => {
                self.bump();
                new_expr(E_THIS)
            }
            lex::IDENT => {
                if self.peek(1).kind == lex::ARROW {
                    let name = self.ident();
                    self.bump(); // =>
                    return self.parse_arrow_body(name);
                }
                let name = self.ident();
                let e = new_expr(E_IDENT);
                set_expr(
                    e,
                    Expr {
                        kind: E_IDENT,
                        a: 0,
                        b: 0,
                        c: 0,
                        num: 0.0,
                        s: name,
                    },
                );
                e
            }
            lex::LPAREN => {
                if self.looks_like_arrow() {
                    self.bump();
                    let mut params = [JStr::EMPTY; 4];
                    let mut np = 0usize;
                    while !self.at(lex::RPAREN) && !self.at(lex::EOF) && !self.err {
                        if self.at(lex::IDENT) {
                            let p = self.ident();
                            if np < 4 {
                                params[np] = p;
                            }
                            np += 1;
                        } else {
                            self.err = true;
                            break;
                        }
                        if self.at(lex::COMMA) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    self.expect(lex::RPAREN);
                    self.expect(lex::ARROW);
                    let body = self.parse_arrow_body_multi(&params[..np.min(4)]);
                    return body;
                }
                self.bump();
                let e = self.parse_expr();
                self.expect(lex::RPAREN);
                e
            }
            lex::LBRACK => {
                self.bump();
                let mut start = NILX;
                let mut last = NILX;
                let mut n = 0u32;
                while !self.at(lex::RBRACK) && !self.at(lex::EOF) && !self.err {
                    let e = self.parse_assign();
                    if !aux_chain(&mut start, &mut last, e) {
                        self.err = true;
                        break;
                    }
                    n += 1;
                    if self.at(lex::COMMA) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect(lex::RBRACK);
                let e = new_expr(E_ARRAY);
                set_expr(
                    e,
                    Expr {
                        kind: E_ARRAY,
                        a: start,
                        b: n,
                        c: 0,
                        num: 0.0,
                        s: JStr::EMPTY,
                    },
                );
                e
            }
            lex::LBRACE => self.parse_object(),
            lex::KW_FUNCTION => {
                self.bump();
                let name = if self.at(lex::IDENT) {
                    self.ident()
                } else {
                    JStr::EMPTY
                };
                let f = self.parse_function_body(name);
                let e = new_expr(E_FUNC);
                set_expr(
                    e,
                    Expr {
                        kind: E_FUNC,
                        a: f,
                        b: 0,
                        c: 0,
                        num: 0.0,
                        s: name,
                    },
                );
                e
            }
            _ => {
                self.err = true;
                NILX
            }
        }
    }

    fn looks_like_arrow(&self) -> bool {
        let mut depth = 0i32;
        let mut i = self.t;
        while i < self.n {
            match self.toks[i].kind {
                lex::LPAREN => depth += 1,
                lex::RPAREN => {
                    depth -= 1;
                    if depth == 0 {
                        let j = i + 1;
                        return j < self.n && self.toks[j].kind == lex::ARROW;
                    }
                }
                lex::EOF => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn parse_arrow_body(&mut self, name: JStr) -> u32 {
        let _ = name;
        self.parse_arrow_body_multi(&[])
    }

    fn parse_arrow_body_multi(&mut self, params: &[JStr]) -> u32 {
        if self.at(lex::LBRACE) {
            let body = self.parse_block();
            let f = super::value::func_new_user(params, body, NIL16, JStr::EMPTY);
            let e = new_expr(E_FUNC);
            set_expr(
                e,
                Expr {
                    kind: E_FUNC,
                    a: f as u32,
                    b: 0,
                    c: 0,
                    num: 0.0,
                    s: JStr::EMPTY,
                },
            );
            return e;
        }
        let val = self.parse_assign();
        // Synthesise `return expr;` so arrow bodies reuse the statement path.
        let r = new_stmt(S_RETURN);
        set_stmt(
            r,
            Stmt {
                kind: S_RETURN,
                a: val,
                b: 0,
                c: 0,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        let b = new_stmt(S_BLOCK);
        let start = aux_push(r);
        set_stmt(
            b,
            Stmt {
                kind: S_BLOCK,
                a: start,
                b: 1,
                c: 0,
                d: 0,
                s: JStr::EMPTY,
            },
        );
        let f = super::value::func_new_user(params, b, NIL16, JStr::EMPTY);
        let e = new_expr(E_FUNC);
        set_expr(
            e,
            Expr {
                kind: E_FUNC,
                a: f as u32,
                b: 0,
                c: 0,
                num: 0.0,
                s: JStr::EMPTY,
            },
        );
        e
    }

    fn parse_object(&mut self) -> u32 {
        self.bump();
        let mut start = NILX;
        let mut last = NILX;
        let mut n = 0u32;
        while !self.at(lex::RBRACE) && !self.at(lex::EOF) && !self.err {
            let key = if self.at(lex::IDENT) || matches!(self.cur().kind, k if k >= lex::KW_VAR && k <= lex::KW_VOID) {
                let t = self.cur();
                let name = self.name_of(t);
                self.bump();
                name
            } else if self.at(lex::STR) {
                self.bump();
                let s = lex::lit_at(self.lit_i);
                self.lit_i += 1;
                s
            } else if self.at(lex::NUM) {
                let t = self.bump();
                let txt = &self.src[t.start as usize..(t.start + t.len) as usize];
                arena_alloc(txt)
            } else {
                self.err = true;
                break;
            };
            let val = if self.at(lex::COLON) {
                self.bump();
                self.parse_assign()
            } else if self.at(lex::COMMA) || self.at(lex::RBRACE) {
                // Shorthand `{a}`.
                let e = new_expr(E_IDENT);
                set_expr(
                    e,
                    Expr {
                        kind: E_IDENT,
                        a: 0,
                        b: 0,
                        c: 0,
                        num: 0.0,
                        s: key,
                    },
                );
                e
            } else {
                self.err = true;
                NILX
            };
            let slot = new_obj_slot(key);
            if slot == NILX {
                self.err = true;
                break;
            }
            set_obj_val(slot, val);
            // Record the pair index in a linked aux list so nested literals
            // cannot interleave their own pairs into this object's range.
            if !aux_chain(&mut start, &mut last, slot) {
                self.err = true;
                break;
            }
            n += 1;
            if self.at(lex::COMMA) {
                self.bump();
            } else {
                break;
            }
        }
        self.expect(lex::RBRACE);
        let e = new_expr(E_OBJECT);
        set_expr(
            e,
            Expr {
                kind: E_OBJECT,
                a: start as u32,
                b: n,
                c: 0,
                num: 0.0,
                s: JStr::EMPTY,
            },
        );
        e
    }
}