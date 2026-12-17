//! JavaScript tokeniser.
//!
//! The token stream is fixed-size and fully materialised before parsing, so a
//! syntax error never leaves half-evaluated state behind. Comments and
//! whitespace are dropped; a `nl` flag records whether a line break preceded a
//! token so automatic semicolon insertion has enough information.

use super::value::{arena_alloc, JStr};

pub const MAX_TOKENS: usize = 8192;

pub const EOF: u8 = 0;
pub const NUM: u8 = 1;
pub const STR: u8 = 2;
pub const IDENT: u8 = 3;

pub const KW_VAR: u8 = 10;
pub const KW_LET: u8 = 11;
pub const KW_CONST: u8 = 12;
pub const KW_FUNCTION: u8 = 13;
pub const KW_RETURN: u8 = 14;
pub const KW_IF: u8 = 15;
pub const KW_ELSE: u8 = 16;
pub const KW_FOR: u8 = 17;
pub const KW_WHILE: u8 = 18;
pub const KW_DO: u8 = 19;
pub const KW_BREAK: u8 = 20;
pub const KW_CONTINUE: u8 = 21;
pub const KW_TRUE: u8 = 22;
pub const KW_FALSE: u8 = 23;
pub const KW_NULL: u8 = 24;
pub const KW_UNDEFINED: u8 = 25;
pub const KW_NEW: u8 = 26;
pub const KW_TYPEOF: u8 = 27;
pub const KW_TRY: u8 = 28;
pub const KW_CATCH: u8 = 29;
pub const KW_THROW: u8 = 30;
pub const KW_OF: u8 = 31;
pub const KW_THIS: u8 = 32;
pub const KW_VOID: u8 = 33;

pub const LPAREN: u8 = 40;
pub const RPAREN: u8 = 41;
pub const LBRACE: u8 = 42;
pub const RBRACE: u8 = 43;
pub const LBRACK: u8 = 44;
pub const RBRACK: u8 = 45;
pub const SEMI: u8 = 46;
pub const COMMA: u8 = 47;
pub const DOT: u8 = 48;
pub const COLON: u8 = 49;
pub const QUESTION: u8 = 50;
pub const ARROW: u8 = 51;

pub const ASSIGN: u8 = 52;
pub const PLUS: u8 = 53;
pub const MINUS: u8 = 54;
pub const STAR: u8 = 55;
pub const SLASH: u8 = 56;
pub const PERCENT: u8 = 57;
pub const EQ: u8 = 58;
pub const NEQ: u8 = 59;
pub const SEQ: u8 = 60;
pub const SNEQ: u8 = 61;
pub const LT: u8 = 62;
pub const GT: u8 = 63;
pub const LE: u8 = 64;
pub const GE: u8 = 65;
pub const AND: u8 = 66;
pub const OR: u8 = 67;
pub const NOT: u8 = 68;
pub const NULLISH: u8 = 69;
pub const INC: u8 = 70;
pub const DEC: u8 = 71;
pub const PLUSEQ: u8 = 72;
pub const MINUSEQ: u8 = 73;
pub const STAREQ: u8 = 74;
pub const SLASHEQ: u8 = 75;
pub const PERCENTEQ: u8 = 76;
pub const AMP: u8 = 77;
pub const PIPE: u8 = 78;
pub const CARET: u8 = 79;
pub const SHL: u8 = 80;
pub const SHR: u8 = 81;
pub const USHR: u8 = 82;
pub const BITNOT: u8 = 83;
pub const SHREQ: u8 = 84;
pub const SHLEQ: u8 = 85;

#[derive(Clone, Copy)]
pub struct Token {
    pub kind: u8,
    pub start: u32,
    pub len: u32,
    pub num: f64,
    /// A line break appeared before this token.
    pub nl: bool,
}

pub const TOKEN_EMPTY: Token = Token {
    kind: EOF,
    start: 0,
    len: 0,
    num: 0.0,
    nl: false,
};

pub struct Lexer<'a> {
    src: &'a [u8],
    i: usize,
    pub toks: [Token; MAX_TOKENS],
    pub n: usize,
    pub err: bool,
    /// Value of the most recently lexed numeric literal.
    num_last: f64,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a [u8]) -> Lexer<'a> {
        Lexer {
            src,
            i: 0,
            toks: [TOKEN_EMPTY; MAX_TOKENS],
            n: 0,
            err: false,
            num_last: 0.0,
        }
    }

    fn push(&mut self, t: Token) {
        if self.n >= MAX_TOKENS {
            self.err = true;
            return;
        }
        self.toks[self.n] = t;
        self.n += 1;
    }

    pub fn run(&mut self) {
        let mut nl = false;
        loop {
            if self.i >= self.src.len() {
                self.push(Token {
                    kind: EOF,
                    start: self.i as u32,
                    len: 0,
                    num: 0.0,
                    nl,
                });
                return;
            }
            let b = self.src[self.i];
            if b == b'\n' || b == b'\r' {
                nl = true;
                self.i += 1;
                continue;
            }
            if b == b' ' || b == b'\t' || b == 0x0b || b == 0x0c {
                self.i += 1;
                continue;
            }
            if b == b'/' && self.i + 1 < self.src.len() && self.src[self.i + 1] == b'/' {
                self.i += 2;
                while self.i < self.src.len() && self.src[self.i] != b'\n' {
                    self.i += 1;
                }
                continue;
            }
            if b == b'/' && self.i + 1 < self.src.len() && self.src[self.i + 1] == b'*' {
                self.i += 2;
                let mut closed = false;
                while self.i + 1 < self.src.len() {
                    if self.src[self.i] == b'*' && self.src[self.i + 1] == b'/' {
                        self.i += 2;
                        closed = true;
                        break;
                    }
                    self.i += 1;
                }
                if !closed {
                    self.err = true;
                    return;
                }
                continue;
            }
            let start = self.i;
            let tok_nl = nl;
            nl = false;
            let kind;
            if b.is_ascii_digit() || (b == b'.' && self.i + 1 < self.src.len() && self.src[self.i + 1].is_ascii_digit()) {
                kind = self.lex_number();
            } else if b == b'"' || b == b'\'' || b == b'`' {
                if b == b'`' {
                    // Templates are only supported without interpolation; the
                    // `${` form would need a real template parser.
                    if self.has_interp() {
                        self.err = true;
                        return;
                    }
                }
                kind = self.lex_string(b);
            } else if is_ident_start(b) {
                let mut j = self.i + 1;
                while j < self.src.len() && is_ident_part(self.src[j]) {
                    j += 1;
                }
                let name = &self.src[self.i..j];
                self.i = j;
                let kw = keyword_of(name);
                if kw != 0 {
                    kind = kw;
                } else {
                    kind = IDENT;
                }
            } else {
                kind = match self.lex_punct() {
                    Some(k) => k,
                    None => {
                        self.err = true;
                        return;
                    }
                };
            }
            self.push(Token {
                kind,
                start: start as u32,
                len: (self.i - start) as u32,
                num: if kind == NUM { self.num_last } else { 0.0 },
                nl: tok_nl,
            });
        }
    }

    fn has_interp(&mut self) -> bool {
        let mut j = self.i + 1;
        while j < self.src.len() && self.src[j] != b'`' {
            if self.src[j] == b'\\' {
                j += 2;
                continue;
            }
            if self.src[j] == b'$' && j + 1 < self.src.len() && self.src[j + 1] == b'{' {
                return true;
            }
            j += 1;
        }
        false
    }

    fn lex_string(&mut self, quote: u8) -> u8 {
        self.i += 1;
        let mut out = [0u8; 1024];
        let mut n = 0usize;
        while self.i < self.src.len() {
            let c = self.src[self.i];
            if c == quote {
                self.i += 1;
                break;
            }
            if c == b'\\' {
                self.i += 1;
                if self.i >= self.src.len() {
                    self.err = true;
                    break;
                }
                let e = self.src[self.i];
                self.i += 1;
                let ch = match e {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'b' => 0x08,
                    b'f' => 0x0c,
                    b'v' => 0x0b,
                    b'0' => 0,
                    b'\\' => b'\\',
                    b'\'' => b'\'',
                    b'"' => b'"',
                    b'`' => b'`',
                    b'\n' => {
                        // Line continuation.
                        continue;
                    }
                    b'x' => {
                        let mut v = 0u8;
                        let mut k = 0;
                        while k < 2 && self.i < self.src.len() {
                            if let Some(d) = hex_val(self.src[self.i]) {
                                v = v * 16 + d;
                                self.i += 1;
                                k += 1;
                            } else {
                                break;
                            }
                        }
                        if k == 0 {
                            b'x'
                        } else {
                            v
                        }
                    }
                    b'u' => {
                        let mut cp = 0u32;
                        let mut k = 0;
                        let braced = self.i < self.src.len() && self.src[self.i] == b'{';
                        if braced {
                            self.i += 1;
                        }
                        while k < 6 && self.i < self.src.len() {
                            if let Some(d) = hex_val(self.src[self.i]) {
                                cp = cp * 16 + d as u32;
                                self.i += 1;
                                k += 1;
                            } else {
                                break;
                            }
                        }
                        if braced && self.i < self.src.len() && self.src[self.i] == b'}' {
                            self.i += 1;
                        }
                        if k == 0 {
                            b'u'
                        } else if cp < 0x80 {
                            cp as u8
                        } else {
                            b'?'
                        }
                    }
                    other => other,
                };
                if n < out.len() {
                    out[n] = ch;
                    n += 1;
                }
                continue;
            }
            if c == b'\n' {
                // Unterminated single/double quoted string: stop politely.
                self.err = true;
                break;
            }
            if n < out.len() {
                out[n] = c;
                n += 1;
            }
            self.i += 1;
        }
        let s: JStr = arena_alloc(&out[..n]);
        // The parser reads the literal back out of the arena; token text
        // cannot hold escapes, so the decoded string is stashed in `num`'s
        // sibling field via a side table.
        push_lit(s);
        STR
    }

    fn set_num_last(&mut self, start: usize) {
        let end = self.i.min(self.src.len());
        self.num_last = if end > start {
            parse_number(&self.src[start..end])
        } else {
            0.0
        };
    }

    fn lex_number(&mut self) -> u8 {
        let start = self.i;
        let b = self.src[self.i];
        // Hex / binary / octal literals.
        if b == b'0' && self.i + 1 < self.src.len() {
            let n = self.src[self.i + 1];
            if n == b'x' || n == b'X' {
                self.i += 2;
                while self.i < self.src.len() && self.src[self.i].is_ascii_hexdigit() {
                    self.i += 1;
                }
                self.set_num_last(start);
                return NUM;
            }
            if n == b'b' || n == b'B' {
                self.i += 2;
                while self.i < self.src.len() && (self.src[self.i] == b'0' || self.src[self.i] == b'1') {
                    self.i += 1;
                }
                self.set_num_last(start);
                return NUM;
            }
            if n == b'o' || n == b'O' {
                self.i += 2;
                while self.i < self.src.len() && (b'0'..=b'7').contains(&self.src[self.i]) {
                    self.i += 1;
                }
                self.set_num_last(start);
                return NUM;
            }
        }
        let mut seen_dot = false;
        while self.i < self.src.len() {
            let c = self.src[self.i];
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !seen_dot {
                seen_dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        // Exponent.
        if self.i < self.src.len() && (self.src[self.i] == b'e' || self.src[self.i] == b'E') {
            let save = self.i;
            self.i += 1;
            if self.i < self.src.len() && (self.src[self.i] == b'+' || self.src[self.i] == b'-') {
                self.i += 1;
            }
            let mut any = false;
            while self.i < self.src.len() && self.src[self.i].is_ascii_digit() {
                self.i += 1;
                any = true;
            }
            if !any {
                self.i = save;
            }
        }
        self.set_num_last(start);
        NUM
    }

    fn lex_punct(&mut self) -> Option<u8> {
        let b = self.src[self.i];
        let next = if self.i + 1 < self.src.len() {
            Some(self.src[self.i + 1])
        } else {
            None
        };
        let next2 = if self.i + 2 < self.src.len() {
            Some(self.src[self.i + 2])
        } else {
            None
        };
        let (kind, len) = match (b, next, next2) {
            (b'=', Some(b'='), Some(b'=')) => (SEQ, 3),
            (b'!', Some(b'='), Some(b'=')) => (SNEQ, 3),
            (b'>', Some(b'>'), Some(b'>')) => (USHR, 3),
            (b'>', Some(b'>'), Some(b'=')) => (SHREQ, 3),
            (b'<', Some(b'<'), Some(b'=')) => (SHLEQ, 3),
            (b'>', Some(b'>'), _) => (SHR, 2),
            (b'<', Some(b'<'), _) => (SHL, 2),
            (b'>', Some(b'='), _) => (GE, 2),
            (b'<', Some(b'='), _) => (LE, 2),
            (b'=', Some(b'='), _) => (EQ, 2),
            (b'!', Some(b'='), _) => (NEQ, 2),
            (b'&', Some(b'&'), _) => (AND, 2),
            (b'|', Some(b'|'), _) => (OR, 2),
            (b'?', Some(b'?'), _) => (NULLISH, 2),
            (b'=', Some(b'>'), _) => (ARROW, 2),
            (b'+', Some(b'+'), _) => (INC, 2),
            (b'-', Some(b'-'), _) => (DEC, 2),
            (b'+', Some(b'='), _) => (PLUSEQ, 2),
            (b'-', Some(b'='), _) => (MINUSEQ, 2),
            (b'*', Some(b'='), _) => (STAREQ, 2),
            (b'/', Some(b'='), _) => (SLASHEQ, 2),
            (b'%', Some(b'='), _) => (PERCENTEQ, 2),
            (b'=', _, _) => (ASSIGN, 1),
            (b'+', _, _) => (PLUS, 1),
            (b'-', _, _) => (MINUS, 1),
            (b'*', _, _) => (STAR, 1),
            (b'/', _, _) => (SLASH, 1),
            (b'%', _, _) => (PERCENT, 1),
            (b'<', _, _) => (LT, 1),
            (b'>', _, _) => (GT, 1),
            (b'!', _, _) => (NOT, 1),
            (b'&', _, _) => (AMP, 1),
            (b'|', _, _) => (PIPE, 1),
            (b'^', _, _) => (CARET, 1),
            (b'~', _, _) => (BITNOT, 1),
            (b'(', _, _) => (LPAREN, 1),
            (b')', _, _) => (RPAREN, 1),
            (b'{', _, _) => (LBRACE, 1),
            (b'}', _, _) => (RBRACE, 1),
            (b'[', _, _) => (LBRACK, 1),
            (b']', _, _) => (RBRACK, 1),
            (b';', _, _) => (SEMI, 1),
            (b',', _, _) => (COMMA, 1),
            (b'.', _, _) => (DOT, 1),
            (b':', _, _) => (COLON, 1),
            (b'?', _, _) => (QUESTION, 1),
            _ => return None,
        };
        self.i += len;
        Some(kind)
    }
}

// ---------------------------------------------------------------------------
// String literal side table
// ---------------------------------------------------------------------------

/// Decoded string literals, in token order. `Token.num` cannot carry a `JStr`,
/// so the parser pairs `STR` tokens with this table by sequence number.
pub const MAX_LITS: usize = 2048;
static mut LITS: [JStr; MAX_LITS] = [JStr::EMPTY; MAX_LITS];
static mut LIT_N: usize = 0;

fn push_lit(s: JStr) {
    let n = unsafe { LIT_N };
    if n < MAX_LITS {
        unsafe {
            LITS[n] = s;
            LIT_N = n + 1;
        }
    }
}

pub fn lit_reset() {
    unsafe {
        LIT_N = 0;
    }
}

/// Static bytes held by the literal table (memory budget probe).
pub fn static_bytes() -> u64 {
    (core::mem::size_of::<JStr>() * MAX_LITS) as u64
}

pub fn lit_at(k: usize) -> JStr {
    if k < unsafe { LIT_N } {
        unsafe { LITS[k] }
    } else {
        JStr::EMPTY
    }
}

pub fn lit_count() -> usize {
    unsafe { LIT_N }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_part(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn hex_val(b: u8) -> Option<u8> {
    if b.is_ascii_digit() {
        Some(b - b'0')
    } else if (b'a'..=b'f').contains(&b) {
        Some(b - b'a' + 10)
    } else if (b'A'..=b'F').contains(&b) {
        Some(b - b'A' + 10)
    } else {
        None
    }
}

fn keyword_of(name: &[u8]) -> u8 {
    match name {
        b"var" => KW_VAR,
        b"let" => KW_LET,
        b"const" => KW_CONST,
        b"function" => KW_FUNCTION,
        b"return" => KW_RETURN,
        b"if" => KW_IF,
        b"else" => KW_ELSE,
        b"for" => KW_FOR,
        b"while" => KW_WHILE,
        b"do" => KW_DO,
        b"break" => KW_BREAK,
        b"continue" => KW_CONTINUE,
        b"true" => KW_TRUE,
        b"false" => KW_FALSE,
        b"null" => KW_NULL,
        b"undefined" => KW_UNDEFINED,
        b"new" => KW_NEW,
        b"typeof" => KW_TYPEOF,
        b"try" => KW_TRY,
        b"catch" => KW_CATCH,
        b"throw" => KW_THROW,
        b"of" => KW_OF,
        b"this" => KW_THIS,
        b"void" => KW_VOID,
        _ => 0,
    }
}

/// Parse a numeric literal byte range (hex, binary, octal, decimal).
pub fn parse_number(src: &[u8]) -> f64 {
    if src.len() > 2 && src[0] == b'0' {
        let base = match src[1] {
            b'x' | b'X' => 16,
            b'b' | b'B' => 2,
            b'o' | b'O' => 8,
            _ => 0,
        };
        if base != 0 {
            let mut v = 0.0f64;
            let mut i = 2usize;
            while i < src.len() {
                let d = match hex_val(src[i]) {
                    Some(d) if (d as i32) < base => d as i32,
                    _ => break,
                };
                v = v * base as f64 + d as f64;
                i += 1;
            }
            return v;
        }
    }
    super::value::parse_num_bytes(src)
}