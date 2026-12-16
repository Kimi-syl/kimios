//! Stylesheet parsing and the cascade.
//!
//! `collect` walks every `<style>` element and parses its text children into
//! `Sheet`. `compute` fills one computed `Style` per node: UA defaults by tag,
//! then author rules ordered by (specificity, source order), then the inline
//! `style=""` attribute, with the inheritable properties propagated from the
//! parent's computed style.
//!
//! The selector subset is: tag, `.class`, `#id`, `*`, compounds of those, one
//! ancestor compound joined by a descendant or child combinator, and comma
//! separated selector lists. Attribute selectors are matched against the
//! attributes the parser keeps (`id`, `class`, `style`, `href`, `src`, `alt`,
//! `name`, `value`, `type`, `width`, `height`, `checked`) and support `[a]`,
//! `[a=v]`, `[a~=v]`, `[a^=v]`, `[a$=v]`, `[a*=v]`, `[a|=v]` plus the ` i`
//! case-insensitive flag and optional quotes; any attribute the parser drops is
//! treated as absent. Pseudo classes are matched against the state the DOM
//! carries: `:link` needs an `<a>` with an `href`, `:checked` the `checked`
//! attribute, `:enabled` a form control, `:root` the `<html>` element;
//! `:first-child`/`:last-child`/`:only-child`/`:nth-child()`(`odd`/`even`/small
//! integers only)/`-of-type` use real sibling position and `:not()` accepts one
//! simple selector. Rules whose selector needs any other state (`:visited`,
//! `:hover`, `:active`, `:focus`, `:target`, `:disabled`, `:required`, ...)
//! never match, and pseudo elements, `:is()`/`:where()`/`:has()` drop the
//! rule. The sibling combinators `a + b` (immediately preceding element
//! sibling) and `a ~ b` (any preceding element sibling) are supported. A
//! `Selector` holds one subject compound plus one ancestor compound, so a
//! longer chain is skipped entirely rather than reduced to a broader suffix:
//! dropping a guard compound would style elements the author excluded.
//! `@import`/`@charset` are skipped,
//! `@font-face`/`@keyframes`/other at-rules are skipped with brace matching;
//! `@media` rules keep their prelude on `Rule::media` and are re-evaluated
//! against the real content window on every compute (see
//! [`compute_window`]), so a resize flips mobile/desktop blocks and
//! `@supports` bodies are kept.
//!
//! Percentages of the containing block for `width`/`height` are kept apart in
//! `Style::width_pct`/`height_pct` so layout can resolve them; percentages of
//! the containing block elsewhere (margin, padding, border, radius) are stored
//! as 0; percentages of the parent font size (`font-size`, `line-height`) are
//! resolved during the cascade.
//!
//! The value keywords `inherit`, `initial`, `unset` and `revert` keep the
//! ordinary property slot: `apply_keywords` copies the parent's computed value
//! for `inherit` and the node's UA base value for the other three. `cursor`
//! is parsed into `Style::cursor` (an inert id: nothing paints a cursor) with
//! `!important` handling, and `pointer-events` goes into `Style::pointer`,
//! inherited by descendants, which [`Styles::clickable`] exposes for engine hit
//! testing.

use super::{
    parse_color, Align, Decl, Display, Dom, Edges, Node, Prop, Rule, Selector, Sheet, Str, Style,
    Styles, Tag, Val, WhiteSpace, CSS_CONTENT_HEIGHT, CSS_CONTENT_WIDTH, MAX_NODES, MAX_RULES, NIL,
    RULE_DECLS,
};
use core::sync::atomic::{AtomicI32, Ordering};

/// Interactive state for `:active`: the node the pointer is currently pressing.
/// Set by the engine (host harnesses use `kimi_test_tap`); `NIL` means no press.
/// `:active` matches the node itself and every ancestor, as browsers do.
pub static mut ACTIVE_NODE: u16 = NIL;
/// Interactive state for `:focus`/`:focus-visible`/`:focus-within`.
pub static mut FOCUS_NODE: u16 = NIL;

/// True when `id` is `target` or one of its ancestors.
fn is_self_or_ancestor(dom: &Dom, id: u16, target: u16) -> bool {
    if target == NIL {
        return false;
    }
    let mut cur = target;
    let mut guard = 0u16;
    while cur != NIL && guard < 4096 {
        if cur == id {
            return true;
        }
        cur = dom.node(cur).parent;
        guard += 1;
    }
    false
}

/// Root font size (px) used to resolve `rem` lengths. `compute_ctx` set it
/// from the computed `<html>` font size before any `rem` value is applied; the
/// viewport-driven `media_px` keeps the initial 16 px because media queries
/// resolve `rem` against the initial font size.
static REM_BASE: AtomicI32 = AtomicI32::new(16);

fn rem_base() -> i32 {
    REM_BASE.load(Ordering::Relaxed)
}

fn set_rem_base(px: i32) {
    REM_BASE.store(px.clamp(8, 32), Ordering::Relaxed);
}

/// Number of slots in the per-property cascade, one per `Prop` variant.
///
/// Derived from the last variant rather than written down: this was a hand
/// count of 71 while `Prop` had 73 variants, so `table-layout` and
/// `vertical-align` keywords were silently dropped in `Cascade::offer` before
/// they could ever win, and no assertion caught it. `Prop::VAlignKw` sits last
/// in the enum, so adding a variant after it must move this constant's anchor
/// too: the `const _` check below fails the build if `ALL_PROPS` then names a
/// property with no cascade slot.
const NPROPS: usize = Prop::GapRow as usize + 1;

/// Every property the cascade can carry must have a slot above.
const _: () = assert!(ALL_PROPS.len() <= NPROPS);

/// Declarations buffered per selector before they are split into rules. A
/// single CSS block can hold many longhands once shorthands are expanded
/// (`font:16px/1.6` -> size + line-height, `margin:a b c d` -> four sides),
/// and RULE_DECLS is only 8, so overflow continues in extra rules rather
/// than being dropped.
const MAX_DECLS: usize = 32;

/// `Node::flags` bit the HTML parser sets for `hidden` or
/// `aria-hidden="true"`. Those nodes are never painted, like a `[hidden]`
/// user agent rule (`display: none`) would do.
pub const FLAG_ATTR_HIDDEN: u8 = 1 << 5;

// ---------------------------------------------------------------------------
// Custom properties and `var()`
// ---------------------------------------------------------------------------
//
// A `Decl` only carries a property enum and an already-typed value, so a
// declaration whose value must be resolved at computed-value time (`var()`) or
// that defines a custom property cannot be stored in the rule itself. Those
// declarations keep their raw name/value text in a side table and ride in the
// rule as `Prop::Unknown` with a negative `Val::Px(-(index + 1))`. The cascade
// resolves them per node with the node's inherited custom-property
// environment, then feeds the substituted text back through the normal
// declaration parser. That keeps specificity/order handling in one place.
const MAX_RAW_DECLS: usize = 2048;

#[derive(Clone, Copy)]
struct RawDecl {
    name: Str,
    value: Str,
    important: bool,
}

const RAW_DECL_EMPTY: RawDecl = RawDecl {
    name: Str::EMPTY,
    value: Str::EMPTY,
    important: false,
};

static mut RAW_DECLS: [RawDecl; MAX_RAW_DECLS] = [RAW_DECL_EMPTY; MAX_RAW_DECLS];
static mut RAW_COUNT: usize = 0;

/// Resolved custom properties of one element: a singly linked chain into the
/// shared entry table, `next` pointing at the inherited set.
const MAX_ENV_ENTRIES: usize = 4096;

/// One custom-property declaration that matched an element. `spec`/`ord`/
/// `important` let a lookup pick the cascaded winner among duplicates instead
/// of relying on insertion order: a theme sheet can define the same name in
/// many rules (base, media, dark mode) and the highest-priority one must win.
#[derive(Clone, Copy)]
struct EnvEntry {
    name: Str,
    value: Str,
    next: u16,
    spec: u16,
    ord: u32,
    important: bool,
}

const ENV_ENTRY_EMPTY: EnvEntry = EnvEntry {
    name: Str::EMPTY,
    value: Str::EMPTY,
    next: NIL,
    spec: 0,
    ord: 0,
    important: false,
};

static mut ENV_ENTRIES: [EnvEntry; MAX_ENV_ENTRIES] = [ENV_ENTRY_EMPTY; MAX_ENV_ENTRIES];
static mut ENV_COUNT: usize = 0;

/// Head of each node's custom-property chain, indexed by node id.
static mut ENV_HEAD: [u16; MAX_NODES] = [NIL; MAX_NODES];

/// Which generated boxes (`::before` = 1, `::after` = 2) exist for each node.
/// Filled while the cascade walks the rules; layout asks [`generated`] before
/// calling [`pseudo_style`] so the per-node `Style` array stays one entry per
/// element.
static mut GEN_MASK: [u8; MAX_NODES] = [0; MAX_NODES];

fn raw_decl(idx: usize) -> Option<RawDecl> {
    if idx >= MAX_RAW_DECLS {
        return None;
    }
    let n = unsafe { RAW_COUNT };
    if idx >= n {
        return None;
    }
    Some(unsafe { RAW_DECLS[idx] })
}

fn push_raw_decl(name: Str, value: Str, important: bool) -> Option<usize> {
    let idx = unsafe { RAW_COUNT };
    if idx >= MAX_RAW_DECLS {
        return None;
    }
    unsafe {
        RAW_DECLS[idx] = RawDecl {
            name,
            value,
            important,
        };
        RAW_COUNT = idx + 1;
    }
    Some(idx)
}

fn push_env(name: Str, value: Str, next: u16, spec: u16, ord: u32, important: bool) -> u16 {
    let idx = unsafe { ENV_COUNT };
    if idx >= MAX_ENV_ENTRIES {
        return next;
    }
    unsafe {
        ENV_ENTRIES[idx] = EnvEntry {
            name,
            value,
            next,
            spec,
            ord,
            important,
        };
        ENV_COUNT = idx + 1;
    }
    idx as u16
}

/// Cascaded value of `name` for the element whose chain starts at `head`.
///
/// Every matching declaration is kept in the chain, so the lookup walks the
/// whole chain and returns the winner by (important, specificity, order); the
/// chain length stays small because entries only exist for elements that
/// match a rule declaring custom properties.
fn env_lookup(dom: &Dom, mut head: u16, name: &[u8]) -> Option<Str> {
    let mut best: Option<(bool, u16, u32, Str)> = None;
    let mut steps = 0usize;
    while head != NIL && steps < MAX_ENV_ENTRIES {
        let idx = head as usize;
        if idx >= unsafe { ENV_COUNT } {
            return None;
        }
        let e = unsafe { ENV_ENTRIES[idx] };
        if eq_bytes(dom.bytes(e.name), name) {
            let better = match best {
                None => true,
                Some((bi, bs, bo, _)) => {
                    (e.important, e.spec, e.ord) > (bi, bs, bo)
                }
            };
            if better {
                best = Some((e.important, e.spec, e.ord, e.value));
            }
        }
        head = e.next;
        steps += 1;
    }
    best.map(|(_, _, _, v)| v)
}

fn eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0usize;
    while i < a.len() {
        let x = a[i];
        let y = b[i];
        if x != y && !(x.is_ascii_alphabetic() && y.is_ascii_alphabetic() && x | 32 == y | 32) {
            return false;
        }
        i += 1;
    }
    true
}

fn contains_var(text: &[u8]) -> bool {
    find_var(text, 0).is_some()
}

/// Index of the next case-insensitive `var(` at or after `from`.
fn find_var(text: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 3 < text.len() {
        if (text[i] | 32) == b'v'
            && (text[i + 1] | 32) == b'a'
            && (text[i + 2] | 32) == b'r'
            && text[i + 3] == b'('
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn copy_bytes(out: &mut [u8], o: &mut usize, bytes: &[u8]) -> bool {
    if *o + bytes.len() > out.len() {
        return false;
    }
    let mut i = 0usize;
    while i < bytes.len() {
        out[*o + i] = bytes[i];
        i += 1;
    }
    *o += bytes.len();
    true
}

/// Substitute `var()` references in `text` using the custom-property chain
/// `head`, writing to `out`. Returns `false` when a reference has no value and
/// no fallback: the declaration is then invalid at computed-value time.
fn subst_vars(
    dom: &Dom,
    text: &[u8],
    head: u16,
    depth: u8,
    out: &mut [u8],
    o: &mut usize,
) -> bool {
    if depth > 8 {
        return false;
    }
    let mut i = 0usize;
    while i <= text.len() {
        let v = match find_var(text, i) {
            Some(v) => v,
            None => return copy_bytes(out, o, &text[i..]),
        };
        if !copy_bytes(out, o, &text[i..v]) {
            return false;
        }
        let mut p = v + 4;
        while p < text.len() && is_space_byte(text[p]) {
            p += 1;
        }
        let ns = p;
        while p < text.len() && text[p] != b',' && text[p] != b')' {
            p += 1;
        }
        let (ns, ne) = trim_range(text, ns, p);
        if ne <= ns {
            return false;
        }
        let name = &text[ns..ne];
        // The fallback runs to the matching `)`, nested parentheses included.
        let mut fallback: Option<(usize, usize)> = None;
        if p < text.len() && text[p] == b',' {
            let fs = p + 1;
            let mut q = fs;
            let mut d = 1i32;
            while q < text.len() {
                match text[q] {
                    b'(' => d += 1,
                    b')' => {
                        d -= 1;
                        if d == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                q += 1;
            }
            if q >= text.len() {
                return false;
            }
            fallback = Some((fs, q));
            p = q;
        }
        if p >= text.len() || text[p] != b')' {
            return false;
        }
        i = p + 1;
        match env_lookup(dom, head, name) {
            Some(value) => {
                let bytes = dom.bytes(value);
                if !subst_vars(dom, bytes, head, depth + 1, out, o) {
                    return false;
                }
            }
            None => match fallback {
                Some((fs, fe)) => {
                    let f = &text[fs..fe];
                    let (a, b) = trim_range(f, 0, f.len());
                    if !subst_vars(dom, &f[a..b], head, depth + 1, out, o) {
                        return false;
                    }
                }
                None => return false,
            },
        }
    }
    true
}

/// Index into [`RAW_DECLS`] when `decl` is a deferred (custom property or
/// `var()`) declaration, both encoded as a negative `Val::Px`.
fn raw_index(decl: Decl) -> Option<usize> {
    if decl.prop != Prop::Unknown {
        return None;
    }
    match decl.val {
        Val::Px(code) if code < 0 => Some((-code - 1) as usize),
        _ => None,
    }
}

/// A custom property name always starts with `--`.
fn is_custom_name(name: &[u8]) -> bool {
    name.len() >= 2 && name[0] == b'-' && name[1] == b'-'
}

/// Cheap check for any `--` occurrence (inline style holding a custom
/// property definition).
fn has_custom_bytes(bytes: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'-' && bytes[i + 1] == b'-' {
            return true;
        }
        i += 1;
    }
    false
}

/// No arena offset is available (inline styles reparsed from a scratch
/// buffer): image URLs in such declarations are dropped.
const NO_BASE: u32 = u32::MAX;

/// Image URLs interned while parsing `url(...)` values. `Style.bg_img` /
/// `Style.mask_img` are arena `Str`s; the cascade carries the table index
/// packed with flags in a `Val::Px` because `Val` has no string variant.
const MAX_IMG_URLS: usize = 512;

#[derive(Clone, Copy)]
struct ImgUrl {
    url: Str,
}

const IMG_URL_EMPTY: ImgUrl = ImgUrl { url: Str::EMPTY };

static mut IMG_URLS: [ImgUrl; MAX_IMG_URLS] = [IMG_URL_EMPTY; MAX_IMG_URLS];
static mut IMG_COUNT: usize = 0;

/// Mask flags carried in `Style.mask_flags`.
pub const MASK_FLAG_SET: u8 = 1 << 0;
pub const MASK_FLAG_TINTED: u8 = 1 << 1;
pub const MASK_FLAG_DATA: u8 = 1 << 2;

/// Low two bits of the packed image value.
const IMG_FLAG_DATA: i16 = 2;

fn push_img_url(url: Str) -> Option<usize> {
    let idx = unsafe { IMG_COUNT };
    if idx >= MAX_IMG_URLS {
        return None;
    }
    unsafe {
        IMG_URLS[idx] = ImgUrl { url };
        IMG_COUNT = idx + 1;
    }
    Some(idx)
}

fn img_url_at(idx: usize) -> Option<Str> {
    if idx >= MAX_IMG_URLS || idx >= unsafe { IMG_COUNT } {
        return None;
    }
    Some(unsafe { IMG_URLS[idx].url })
}

/// Decode a packed `Val::Px` image value into `(table index, flags)`.
fn decode_img(packed: i16) -> (usize, i16) {
    (
        ((packed >> 2) & 0x3fff) as usize,
        packed & 0b11,
    )
}

/// `grid-template-columns` keeps its raw value text: web-layout parses the
/// tracks, so the cascade only has to carry the arena `Str` along.
const MAX_GRID_STRS: usize = 256;

static mut GRID_STRS: [Str; MAX_GRID_STRS] = [Str::EMPTY; MAX_GRID_STRS];
static mut GRID_STRS_N: usize = 0;

fn push_grid_str(s: Str) -> Option<usize> {
    let idx = unsafe { GRID_STRS_N };
    if idx >= MAX_GRID_STRS {
        return None;
    }
    unsafe {
        GRID_STRS[idx] = s;
        GRID_STRS_N = idx + 1;
    }
    Some(idx)
}

pub(crate) fn grid_str_at(idx: usize) -> Option<Str> {
    if idx >= MAX_GRID_STRS || idx >= unsafe { GRID_STRS_N } {
        return None;
    }
    Some(unsafe { GRID_STRS[idx] })
}

/// Encode a slice of a declaration value as raw text carried by the cascade:
/// on the stylesheet path the arena already holds it, so only an offset/length
/// is stored; on the inline/`var()` path the bytes live in a scratch buffer and
/// are copied into the text pool. The `Val::Px` index is only a handle into
/// [`GRID_STRS`], never a length.
fn raw_text_val(value: &[u8], base: u32, a: usize, b: usize) -> Option<Val> {
    if b <= a || b > value.len() {
        return None;
    }
    let s = if base == NO_BASE {
        push_grid_text(&value[a..b])?
    } else {
        Str {
            off: base + a as u32,
            len: (b - a) as u32,
        }
    };
    let idx = push_grid_str(s)?;
    Some(Val::Px(idx as i16))
}

/// Flip a raw-text handle to the NEGATIVE convention the apply side decodes.
/// Positive `Val::Px` is reserved for the packed image-URL index, so raw text
/// must never share that space.
fn neg_handle(v: Val) -> Val {
    match v {
        Val::Px(i) if i >= 0 => Val::Px(-i - 1),
        other => other,
    }
}

/// Index inside [`GRID_STRS`] encoded in a negative handle.
fn neg_index(v: Val) -> Option<usize> {
    match v {
        Val::Px(i) if i < 0 => Some((-i - 1) as usize),
        _ => None,
    }
}

/// One grid line number: `2`, `-1` (from the end) or `auto`/`span N` (no line).
/// Clamped to +/-63 so a packed pair still fits in a signed 16-bit [`Val`].
fn parse_grid_line(t: &[u8]) -> Option<i16> {
    let t = trim_bytes(t);
    if t.is_empty() || t.eq_ignore_ascii_case(b"auto") || starts_ci(t, b"span") {
        return None;
    }
    let (neg, digits) = match t[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    let mut n: i32 = 0;
    for &b in digits {
        if !b.is_ascii_digit() {
            return None;
        }
        n = n * 10 + (b - b'0') as i32;
    }
    if neg {
        n = -n;
    }
    Some(n.clamp(-63, 63) as i16)
}

/// Pack a start/end line pair (each biased by 64) into one [`Val::Px`].
fn pack_lines(start: i16, end: i16) -> Val {
    let a = (start.clamp(-63, 63) + 64) as u16;
    let b = (end.clamp(-63, 63) + 64) as u16;
    Val::Px(((a << 8) | b) as i16)
}

/// Split a declaration value at its first `/`, returning both sides (the right
/// side is empty when there is no slash).
fn split_slash(t: &[u8]) -> (&[u8], &[u8]) {
    let mut i = 0usize;
    while i < t.len() {
        if t[i] == b'/' {
            return (&t[..i], &t[i + 1..]);
        }
        i += 1;
    }
    (t, &t[..0])
}

/// Range of a `linear-gradient(...)` / `radial-gradient(...)` /
/// `repeating-*-gradient(...)` / `conic-gradient(...)` function inside a value,
/// or `None` when the value is not a gradient.
fn gradient_range(value: &[u8]) -> Option<(usize, usize)> {
    let (a, b) = trim_range(value, 0, value.len());
    let text = &value[a..b];
    let mut at = 0usize;
    let mut found = false;
    for name in [
        &b"linear-gradient"[..],
        &b"radial-gradient"[..],
        &b"repeating-linear-gradient"[..],
        &b"repeating-radial-gradient"[..],
        &b"conic-gradient"[..],
        &b"repeating-conic-gradient"[..],
    ] {
        if starts_ci(text, name) {
            at = name.len();
            found = true;
            break;
        }
    }
    if !found {
        return None;
    }
    if at >= text.len() || text[at] != b'(' {
        return None;
    }
    let mut depth = 0i32;
    let mut q = 0u8;
    let mut i = at;
    while i < text.len() {
        let c = text[i];
        if q != 0 {
            if c == q {
                q = 0;
            }
        } else if c == b'"' || c == b'\'' {
            q = c;
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
            if depth == 0 {
                let start = a;
                let end = a + i + 1;
                return Some(trim_range(value, start, end));
            }
        }
        i += 1;
    }
    None
}

/// Text pool for `grid-template-columns` values that had to be assembled at
/// compute time (`var()` substitution). The DOM text arena is immutable while
/// computing, so such values live here and are marked with a high `Str.off`
/// sentinel; `grid_text` resolves both kinds.
const GRID_TEXT_CAP: usize = 8192;
/// `Str.off` values at or above this are pool offsets, not arena offsets.
const GRID_TEXT_MAGIC: u32 = 0xF000_0000;

static mut GRID_TEXT: [u8; GRID_TEXT_CAP] = [0; GRID_TEXT_CAP];
static mut GRID_TEXT_N: usize = 0;

/// Copies `bytes` into the grid text pool and returns a sentinel `Str`.
fn push_grid_text(bytes: &[u8]) -> Option<Str> {
    let len = bytes.len();
    if len == 0 || len > u32::MAX as usize {
        return None;
    }
    let start = unsafe { GRID_TEXT_N };
    if start.saturating_add(len) > GRID_TEXT_CAP {
        return None;
    }
    let mut k = 0usize;
    while k < len {
        unsafe {
            GRID_TEXT[start + k] = bytes[k];
        }
        k += 1;
    }
    unsafe {
        GRID_TEXT_N = start + len;
    }
    Some(Str {
        off: GRID_TEXT_MAGIC + start as u32,
        len: len as u32,
    })
}

/// Decode a CSS string body into the generated-text pool. Handles `\XXXXXX`
/// code-point escapes, escaped newlines and escaped literals, and maps every
/// code point through `html::push_cp` so generated content uses the same
/// font-aware encoding as HTML entities (no silent `?` for CJK text).
fn push_content_text(src: &[u8]) -> Option<Str> {
    let mut buf = [0u8; 256];
    let mut o = 0usize;
    let mut i = 0usize;
    while i < src.len() {
        let b = src[i];
        if b != b'\\' {
            let adv = utf8_seq_len(b);
            let end = (i + adv).min(src.len());
            if o + (end - i) > buf.len() {
                return None;
            }
            buf[o..o + (end - i)].copy_from_slice(&src[i..end]);
            o += end - i;
            i = end;
            continue;
        }
        i += 1;
        if i >= src.len() {
            break;
        }
        let c = src[i];
        if c == b'\n' || c == b'\r' {
            // Escaped newline: the line break is removed.
            i += 1;
            continue;
        }
        if c.is_ascii_hexdigit() {
            let mut cp: u32 = 0;
            let mut n = 0usize;
            while i < src.len() && n < 6 && src[i].is_ascii_hexdigit() {
                cp = cp.saturating_mul(16).saturating_add(hex_nibble(src[i]));
                i += 1;
                n += 1;
            }
            if i < src.len() && is_space_byte(src[i]) {
                i += 1;
            }
            let mut tmp = [0u8; 8];
            let m = crate::web::html::push_cp(cp, &mut tmp);
            if o + m > buf.len() {
                return None;
            }
            buf[o..o + m].copy_from_slice(&tmp[..m]);
            o += m;
            continue;
        }
        if o >= buf.len() {
            return None;
        }
        buf[o] = c;
        o += 1;
        i += 1;
    }
    push_grid_text(&buf[..o])
}

fn utf8_seq_len(b: u8) -> usize {
    if b < 0xc0 {
        1
    } else if b < 0xe0 {
        2
    } else if b < 0xf0 {
        3
    } else {
        4
    }
}

fn hex_nibble(b: u8) -> u32 {
    match b {
        b'0'..=b'9' => (b - b'0') as u32,
        b'a'..=b'f' => (b - b'a') as u32 + 10,
        _ => (b - b'A') as u32 + 10,
    }
}

/// Bytes of a `Style::grid_cols` value: arena text or the compute-time pool.
pub fn grid_text<'a>(dom: &'a Dom, s: Str) -> &'a [u8] {
    if s.off >= GRID_TEXT_MAGIC && s.len > 0 {
        let start = (s.off - GRID_TEXT_MAGIC) as usize;
        let len = s.len as usize;
        if start <= GRID_TEXT_CAP && start.saturating_add(len) <= GRID_TEXT_CAP {
            // SAFETY: `start..start+len` was bounds-checked against the static
            // pool; the pool is only appended to, never moved or freed.
            return unsafe { &GRID_TEXT[start..start + len] };
        }
        return &[];
    }
    dom.bytes(s)
}

/// Bytes of a raw text value when the caller may not hold the DOM (the public
/// [`inline_style_vp`] entry point): pool-backed values are readable without
/// it, arena-backed ones fall back to empty.
fn bg_text<'a>(dom: Option<&'a Dom>, s: Str) -> &'a [u8] {
    match dom {
        Some(d) => grid_text(d, s),
        None => {
            if s.off >= GRID_TEXT_MAGIC && s.len > 0 {
                let start = (s.off - GRID_TEXT_MAGIC) as usize;
                let len = s.len as usize;
                if start <= GRID_TEXT_CAP && start.saturating_add(len) <= GRID_TEXT_CAP {
                    // SAFETY: bounds-checked above against the static pool;
                    // the pool is only appended to, never moved or freed.
                    return unsafe { &GRID_TEXT[start..start + len] };
                }
            }
            &[]
        }
    }
}

/// Replace one part of the `Style::bg_spec` value (`<size>;<position>;<repeat>`,
/// `slot` 0/1/2) and return the rebuilt string. Parts are kept as raw declared
/// text; web-image parses them. Missing parts stay empty, matching the
/// documented `cover;;` / `;50% 50%;no-repeat` shape.
fn bg_spec_set(dom: Option<&Dom>, cur: Str, slot: usize, part: &[u8]) -> Option<Str> {
    let cur_bytes: &[u8] = if cur.is_empty() {
        &[]
    } else {
        bg_text(dom, cur)
    };
    // Split the existing value into at most three `;`-separated parts. The
    // source borrow is only read to fill `buf` below, before the pool grows.
    let mut buf = [0u8; 512];
    let mut o = 0usize;
    let mut j = 0usize;
    while j < 3 {
        if j > 0 {
            if o >= buf.len() {
                return None;
            }
            buf[o] = b';';
            o += 1;
        }
        if j == slot.min(2) {
            for &b in part {
                if o >= buf.len() {
                    return None;
                }
                buf[o] = b;
                o += 1;
            }
        } else {
            // Copy the j-th existing part.
            let mut start = 0usize;
            let mut k = 0usize;
            let mut seen = 0usize;
            while k <= cur_bytes.len() {
                if k == cur_bytes.len() || cur_bytes[k] == b';' {
                    if seen == j {
                        let mut p = start;
                        while p < k {
                            if o >= buf.len() {
                                return None;
                            }
                            buf[o] = cur_bytes[p];
                            o += 1;
                            p += 1;
                        }
                        break;
                    }
                    seen += 1;
                    start = k + 1;
                }
                k += 1;
            }
        }
        j += 1;
    }
    push_grid_text_dedup(&buf[..o])
}

/// Like [`push_grid_text`] but reuses an identical copy that is already in the
/// pool. The cascade rebuilds the same `<size>;<position>;<repeat>` string for
/// every element sharing a rule, so without deduplication a page with many
/// background boxes would fill the fixed pool and silently lose the values of
/// the later ones.
fn push_grid_text_dedup(bytes: &[u8]) -> Option<Str> {
    let len = bytes.len();
    if len == 0 {
        return None;
    }
    let n = unsafe { GRID_TEXT_N };
    let mut start = 0usize;
    while start.saturating_add(len) <= n {
        let mut k = 0usize;
        let mut same = true;
        while k < len {
            let b = unsafe { GRID_TEXT[start + k] };
            if b != bytes[k] {
                same = false;
                break;
            }
            k += 1;
        }
        if same {
            return Some(Str {
                off: GRID_TEXT_MAGIC + start as u32,
                len: len as u32,
            });
        }
        start += 1;
    }
    push_grid_text(bytes)
}

/// `true` when a `bg_spec` value carries no part at all (`""` or only `;`
/// separators), which is the same as "nothing declared".
fn bg_spec_all_empty(dom: Option<&Dom>, s: Str) -> bool {
    let b = bg_text(dom, s);
    let mut i = 0usize;
    while i < b.len() {
        if b[i] != b';' {
            return false;
        }
        i += 1;
    }
    true
}

/// Clear one part of `bg_spec` (slot 0 size, 1 position, 2 repeat) while
/// keeping the others: `background-size: initial` must not wipe an explicit
/// position that a different rule declared.
fn bg_spec_clear(dom: Option<&Dom>, cur: Str, slot: usize) -> Str {
    if cur.is_empty() {
        return Str::EMPTY;
    }
    match bg_spec_set(dom, cur, slot, &[]) {
        Some(j) if !bg_spec_all_empty(dom, j) => j,
        _ => Str::EMPTY,
    }
}

/// Extract the URL from a `url(...)` function at `at` (index of `u`), returning
/// the trimmed inner range and the index after the closing `)`.
fn url_inner(value: &[u8], at: usize) -> Option<(usize, usize, usize)> {
    let mut i = at + 4;
    while i < value.len() && is_space_byte(value[i]) {
        i += 1;
    }
    let mut q = 0u8;
    if i < value.len() && (value[i] == b'"' || value[i] == b'\'') {
        q = value[i];
        i += 1;
    }
    let start = i;
    while i < value.len() {
        let c = value[i];
        if q != 0 {
            if c == q {
                break;
            }
        } else if c == b')' {
            break;
        }
        i += 1;
    }
    let (a, b) = trim_range(value, start, i);
    if q != 0 {
        if i >= value.len() || value[i] != q {
            return None;
        }
        i += 1;
    }
    while i < value.len() && is_space_byte(value[i]) {
        i += 1;
    }
    if i >= value.len() || value[i] != b')' {
        return None;
    }
    Some((a, b, i + 1))
}

/// Find a case-insensitive `url(` at or after `from`.
fn find_url(value: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 3 < value.len() {
        if (value[i] | 32) == b'u'
            && (value[i + 1] | 32) == b'r'
            && (value[i + 2] | 32) == b'l'
            && value[i + 3] == b'('
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Build the custom-property chain for `id`: inherited chain `parent_env`
/// extended with the winning `--*` declarations of the rules matching the
/// element and of its inline `style` attribute (inline wins, as in CSS).
fn build_env(
    dom: &Dom,
    id: u16,
    node: &Node,
    parent_env: u16,
    sheet: &Sheet,
    media_ok: &[bool; MAX_RULES],
) -> u16 {
    // Every matching custom declaration is pushed (the chain is the budget),
    // not just the winners: the lookup compares (important, specificity,
    // order) so a base `:root` value and a later dark-mode override can both
    // live in the chain and the right one wins.
    let mut head = parent_env;
    let mut r = 0usize;
    while r < sheet.count && r < MAX_RULES {
        if !media_ok[r] {
            r += 1;
            continue;
        }
        let rule = &sheet.rules[r];
        if rule.sel.pseudo != 0 {
            // Custom properties declared inside `::before`/`::after` rules
            // belong to the generated box, not to the element.
            r += 1;
            continue;
        }
        if match_selector(dom, id, &rule.sel) {
            let nd = (rule.ndecl as usize).min(RULE_DECLS);
            let mut d = 0usize;
            while d < nd {
                if let Some(idx) = raw_index(rule.decls[d]) {
                    if let Some(raw) = raw_decl(idx) {
                        if is_custom_name(dom.bytes(raw.name)) {
                            head = push_env(
                                raw.name,
                                raw.value,
                                head,
                                rule.sel.specificity,
                                ((rule.order as u32) << 3) | (d as u32),
                                raw.important,
                            );
                        }
                    }
                }
                d += 1;
            }
        }
        r += 1;
    }
    if !node.style.is_empty() {
        head = scan_inline_custom(dom, node.style, head);
    }
    head
}

/// Push the `--*` declarations of an inline `style="..."` text onto the chain.
/// Inline declarations use `u16::MAX` specificity so they beat author rules,
/// while `!important` still ranks by importance first.
fn scan_inline_custom(dom: &Dom, style: Str, mut head: u16) -> u16 {
    let src = dom.bytes(style);
    let base = style.off;
    let mut i = 0usize;
    let mut ord = 0u32;
    while i < src.len() {
        let ps = i;
        let mut depth = 0i32;
        while i < src.len() {
            let c = src[i];
            if c == b'(' {
                depth += 1;
            } else if c == b')' {
                if depth > 0 {
                    depth -= 1;
                }
            } else if c == b';' && depth == 0 {
                break;
            }
            i += 1;
        }
        let pe = i;
        if i < src.len() {
            i += 1;
        }
        let mut k = ps;
        let mut q = 0u8;
        let mut d = 0i32;
        let mut colon = None;
        while k < pe {
            let c = src[k];
            if q != 0 {
                if c == q {
                    q = 0;
                }
            } else if c == b'"' || c == b'\'' {
                q = c;
            } else if c == b'(' {
                d += 1;
            } else if c == b')' {
                if d > 0 {
                    d -= 1;
                }
            } else if c == b':' && d == 0 {
                colon = Some(k);
                break;
            }
            k += 1;
        }
        let ci = match colon {
            Some(v) => v,
            None => continue,
        };
        let (a, b) = trim_range(src, ps, ci);
        if b <= a || !is_custom_name(&src[a..b]) {
            ord += 1;
            continue;
        }
        let (vs, ve) = trim_range(src, ci + 1, pe);
        let (vs2, ve2) = strip_important(src, vs, ve);
        head = push_env(
            Str {
                off: base + a as u32,
                len: (b - a) as u32,
            },
            Str {
                off: base + vs2 as u32,
                len: (ve2 - vs2) as u32,
            },
            head,
            u16::MAX,
            ord,
            ve2 != ve,
        );
        ord += 1;
    }
    head
}

/// Reset the per-[`compute_ctx`] custom-property tables.
fn reset_env(dom: &Dom) {
    unsafe {
        ENV_COUNT = 0;
        let mut k = 0usize;
        while k < dom.count && k < MAX_NODES {
            ENV_HEAD[k] = NIL;
            GEN_MASK[k] = 0;
            k += 1;
        }
    }
}

// ---------------------------------------------------------------------------
// Visibility-only declarations
// ---------------------------------------------------------------------------
//
// `visibility`, `opacity`, `transform`, far off-screen `left`/`right` offsets
// and `text-indent` are not part of `Prop`: they do not paint, they decide
// whether the box exists at all. The cascade tracks them in separate slots and
// `compute` mirrors a "hidden" verdict with `display: none`, which the layout
// pass already skips (taking the whole subtree with it).

/// Visibility channels tracked by [`Cascade`].
const NHIDE: usize = 6;
const HIDE_VIS: usize = 0;
const HIDE_OPACITY: usize = 1;
const HIDE_TRANSFORM: usize = 2;
const HIDE_OFFSET: usize = 3;
const HIDE_INDENT: usize = 4;
const HIDE_CLIP: usize = 5;

/// `border-collapse: collapse` marker stored in `Style.inset_pct` bit 4. All
/// inset consumers mask the per-side bits 0..3 (`inset_pct & (1 << side)`), so
/// this bit is invisible to layout while still being a cascadeable flag. The
/// user agent default is `collapse` (the pragmatic choice: it is what almost
/// every real sheet asks for, and it keeps the single-pixel grid the engine
/// has always painted); `border-collapse: separate` clears the bit and cells
/// keep both border boxes.
pub const BORDER_COLLAPSE_BIT: u8 = 1 << 4;

/// Base of the hide-channel encoding: hide declarations ride inside rule
/// `Decl`s as `Decl { prop: Prop::Unknown, val: Val::Px(HIDE_BASE + ch * 4 +
/// kind) }`.
const HIDE_BASE: i16 = 1000;

/// Second sentinel base for `Unknown` declarations that carry a
/// `list-style-position` verdict (kind 0 = outside, 1 = inside). Kept far from
/// [`HIDE_BASE`] so the two decoders cannot overlap.
const LISTPOS_BASE: i16 = 2000;

/// Carrier bases for cascade channels that have no `Prop` slot yet must
/// survive into rule declarations (inline styles go through the cascade
/// directly and never need them): `pointer-events`, `cursor`,
/// `border-collapse` and length `vertical-align` values.
const POINTER_BASE: i16 = 3200;
const CURSOR_BASE: i16 = 3300;
const COLLAPSE_BASE: i16 = 3400;
/// `vertical-align` baseline shifts keep their original [`Val`] shape. Each
/// shape gets a base plus an offset so signed values stay positive.
const VALIGN_EM_BASE: i16 = 3500;
const VALIGN_EM_OFF: i16 = 512;
const VALIGN_PX_BASE: i16 = 4600;
const VALIGN_PX_OFF: i16 = 2048;
const VALIGN_PCT_BASE: i16 = 8700;
const VALIGN_PCT_OFF: i16 = 1000;
const VALIGN_REM_BASE: i16 = 10800;
const VALIGN_REM_OFF: i16 = 512;

/// Hide verdicts.
const HIDE_OFF: u8 = 0;
const HIDE_ON: u8 = 1;
/// Hidden only when the element is the first child of `<body>` (a right-hand
/// drawer parked at `translateX(100%)`; the same offset anywhere else is a
/// normal layout technique).
const HIDE_ON_FIRST_CHILD: u8 = 2;

// ---------------------------------------------------------------------------
// Keyword table (`Val::Kw`)
// ---------------------------------------------------------------------------

pub const KW_NONE: u8 = 0;
pub const KW_BLOCK: u8 = 1;
pub const KW_INLINE: u8 = 2;
pub const KW_INLINE_BLOCK: u8 = 3;
pub const KW_LIST_ITEM: u8 = 4;
pub const KW_TABLE: u8 = 5;
pub const KW_TABLE_ROW: u8 = 6;
pub const KW_TABLE_CELL: u8 = 7;
pub const KW_TABLE_ROW_GROUP: u8 = 8;
pub const KW_TABLE_HEADER_GROUP: u8 = 9;
pub const KW_BOLD: u8 = 10;
pub const KW_NORMAL: u8 = 11;
pub const KW_ITALIC: u8 = 12;
pub const KW_OBLIQUE: u8 = 13;
pub const KW_UNDERLINE: u8 = 14;
pub const KW_LINE_THROUGH: u8 = 15;
pub const KW_OVERLINE: u8 = 16;
pub const KW_LEFT: u8 = 17;
pub const KW_CENTER: u8 = 18;
pub const KW_RIGHT: u8 = 19;
pub const KW_JUSTIFY: u8 = 20;
pub const KW_PRE: u8 = 21;
pub const KW_PRE_WRAP: u8 = 22;
pub const KW_PRE_LINE: u8 = 23;
pub const KW_NOWRAP: u8 = 24;
pub const KW_AUTO: u8 = 25;
pub const KW_DISC: u8 = 26;
pub const KW_DECIMAL: u8 = 27;
pub const KW_CIRCLE: u8 = 28;
pub const KW_SQUARE: u8 = 29;
pub const KW_TRANSPARENT: u8 = 30;
pub const KW_INHERIT: u8 = 31;
pub const KW_INITIAL: u8 = 32;
pub const KW_SOLID: u8 = 33;
pub const KW_DASHED: u8 = 34;
pub const KW_DOTTED: u8 = 35;
pub const KW_THIN: u8 = 36;
pub const KW_MEDIUM: u8 = 37;
pub const KW_THICK: u8 = 38;
pub const KW_SMALLER: u8 = 39;
pub const KW_LARGER: u8 = 40;
// `position` values (stored in `Style::position` as 0..4).
pub const KW_STATIC: u8 = 41;
pub const KW_RELATIVE: u8 = 42;
pub const KW_ABSOLUTE: u8 = 43;
pub const KW_FIXED: u8 = 44;
pub const KW_STICKY: u8 = 45;
/// `display: flex` / `display: inline-flex`: block-level boxes that also start
/// a row flex container. web-layout approximates flex with inline rows, so the
/// display value stays block/inline-block.
pub const KW_FLEX: u8 = 46;
pub const KW_INLINE_FLEX: u8 = 47;
/// `flex-direction` keywords.
pub const KW_ROW: u8 = 48;
pub const KW_COLUMN: u8 = 49;
/// `display: grid` / `inline-grid`: block-level boxes web-layout may arrange
/// with the tracks from `grid-template-columns`.
pub const KW_GRID: u8 = 50;
pub const KW_INLINE_GRID: u8 = 51;
/// `justify-content` distribution keywords. web-layout distributes flex rows
/// for 3/4/5; 0/1/2 are start/centre/end as before.
pub const KW_SPACE_BETWEEN: u8 = 52;
pub const KW_SPACE_AROUND: u8 = 53;
pub const KW_SPACE_EVENLY: u8 = 54;

// Default logical viewport for parse-time length math (`calc()`/`min()` free of
// window context). Runtime `@media` evaluation and `vw`/`vh`/`vmin`/`vmax`
// resolution use the real content window from `Styles::window_w`/`window_h`;
// these constants only mirror [`CSS_CONTENT_WIDTH`]/[`CSS_CONTENT_HEIGHT`].
pub const MEDIA_VW: i32 = CSS_CONTENT_WIDTH;
pub const MEDIA_VH: i32 = CSS_CONTENT_HEIGHT;

// `pointer-events` values (stored in `Style::pointer`).
pub const POINTER_AUTO: u8 = 0;
pub const POINTER_NONE: u8 = 1;
pub const POINTER_ALL: u8 = 2;

// `cursor` ids. Inert documentation: nothing paints a cursor in this engine,
// but the cascade keeps the author value exactly like a browser would.
pub const CURSOR_AUTO: u8 = 0;
pub const CURSOR_DEFAULT: u8 = 1;
pub const CURSOR_URL: u8 = 2;
pub const CURSOR_ZOOM_IN: u8 = 3;
pub const CURSOR_ZOOM_OUT: u8 = 4;
pub const CURSOR_PROGRESS: u8 = 5;
pub const CURSOR_GRAB: u8 = 6;
pub const CURSOR_GRABBING: u8 = 7;
pub const CURSOR_HELP: u8 = 8;
pub const CURSOR_WAIT: u8 = 9;
pub const CURSOR_MOVE: u8 = 10;
pub const CURSOR_NONE: u8 = 11;
pub const CURSOR_NOT_ALLOWED: u8 = 12;
pub const CURSOR_CROSSHAIR: u8 = 13;
pub const CURSOR_POINTER: u8 = 14;

/// Keyword code for a CSS identifier, used in `Val::Kw`.
pub fn keyword(name: &str) -> Option<u8> {
    let b = name.trim().as_bytes();
    Some(match b {
        b"none" => KW_NONE,
        b"block" => KW_BLOCK,
        b"inline" => KW_INLINE,
        b"inline-block" => KW_INLINE_BLOCK,
        b"list-item" => KW_LIST_ITEM,
        b"table" => KW_TABLE,
        b"table-row" => KW_TABLE_ROW,
        b"table-cell" => KW_TABLE_CELL,
        b"table-row-group" => KW_TABLE_ROW_GROUP,
        b"table-header-group" => KW_TABLE_HEADER_GROUP,
        b"bold" | b"bolder" => KW_BOLD,
        b"normal" => KW_NORMAL,
        b"italic" => KW_ITALIC,
        b"oblique" => KW_OBLIQUE,
        b"underline" => KW_UNDERLINE,
        b"line-through" => KW_LINE_THROUGH,
        b"overline" => KW_OVERLINE,
        b"left" | b"start" => KW_LEFT,
        b"center" => KW_CENTER,
        b"right" | b"end" => KW_RIGHT,
        b"-webkit-center" => KW_CENTER,
        b"-webkit-left" => KW_LEFT,
        b"-webkit-right" => KW_RIGHT,
        b"justify" => KW_JUSTIFY,
        b"flex" => KW_FLEX,
        b"inline-flex" => KW_INLINE_FLEX,
        b"grid" => KW_GRID,
        b"inline-grid" => KW_INLINE_GRID,
        b"flow-root" => KW_BLOCK,
        b"row" | b"row-reverse" => KW_ROW,
        b"column" | b"column-reverse" => KW_COLUMN,
        b"flex-end" => KW_RIGHT,
        b"space-between" => KW_SPACE_BETWEEN,
        b"space-around" => KW_SPACE_AROUND,
        b"space-evenly" => KW_SPACE_EVENLY,
        b"pre" => KW_PRE,
        b"pre-wrap" | b"break-spaces" => KW_PRE_WRAP,
        b"pre-line" => KW_PRE_LINE,
        b"nowrap" => KW_NOWRAP,
        b"auto" => KW_AUTO,
        b"disc" => KW_DISC,
        b"decimal" => KW_DECIMAL,
        b"circle" => KW_CIRCLE,
        b"square" => KW_SQUARE,
        b"transparent" => KW_TRANSPARENT,
        b"inherit" => KW_INHERIT,
        b"initial" | b"unset" => KW_INITIAL,
        b"solid" => KW_SOLID,
        b"dashed" => KW_DASHED,
        b"dotted" => KW_DOTTED,
        b"thin" => KW_THIN,
        b"medium" => KW_MEDIUM,
        b"thick" => KW_THICK,
        b"smaller" => KW_SMALLER,
        b"larger" => KW_LARGER,
        b"static" => KW_STATIC,
        b"relative" => KW_RELATIVE,
        b"absolute" => KW_ABSOLUTE,
        b"fixed" => KW_FIXED,
        b"sticky" => KW_STICKY,
        _ => return None,
    })
}

/// Inverse of [`keyword`] for debugging and tests.
#[allow(dead_code)]
pub fn kw_name(code: u8) -> &'static str {
    match code {
        KW_NONE => "none",
        KW_BLOCK => "block",
        KW_INLINE => "inline",
        KW_INLINE_BLOCK => "inline-block",
        KW_LIST_ITEM => "list-item",
        KW_TABLE => "table",
        KW_TABLE_ROW => "table-row",
        KW_TABLE_CELL => "table-cell",
        KW_BOLD => "bold",
        KW_NORMAL => "normal",
        KW_ITALIC => "italic",
        KW_UNDERLINE => "underline",
        KW_LINE_THROUGH => "line-through",
        KW_LEFT => "left",
        KW_CENTER => "center",
        KW_RIGHT => "right",
        KW_JUSTIFY => "justify",
        KW_PRE => "pre",
        KW_NOWRAP => "nowrap",
        KW_AUTO => "auto",
        KW_DISC => "disc",
        KW_DECIMAL => "decimal",
        KW_TRANSPARENT => "transparent",
        _ => "",
    }
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Collect author rules from `<style>` elements. Returns the sheet rule count.
pub fn collect(dom: &Dom, sheet: &mut Sheet) -> usize {
    // A cleared sheet starts a new document: drop the deferred-declaration
    // table so its indices cannot outlive the rules referencing them.
    if sheet.count == 0 {
        unsafe {
            RAW_COUNT = 0;
            IMG_COUNT = 0;
            GRID_STRS_N = 0;
            GRID_TEXT_N = 0;
        }
        reset_chain();
    }
    let mut order: u16 = 0;
    let mut i = 0usize;
    while i < dom.count {
        let node = *dom.node(i as u16);
        if node.tag == Tag::Style {
            let mut c = node.first;
            while c != NIL && (c as usize) < dom.count {
                let tn = *dom.node(c);
                if tn.is_text && tn.text.len > 0 {
                    let bytes = dom.bytes(tn.text);
                    if !bytes.is_empty() {
                        parse_stylesheet(bytes, tn.text.off, sheet, &mut order);
                    }
                }
                c = tn.next;
            }
        }
        i += 1;
    }
    sheet.count
}

/// Parse an external stylesheet (`<link rel=stylesheet>`) into `sheet`.
///
/// `bytes` must already be interned in the document's text arena at
/// `base`, because selectors and values are stored as offsets into it.
/// Returns the new rule count.
pub fn add_external(sheet: &mut Sheet, bytes: &[u8], base: u32) -> usize {
    let mut order = sheet.count as u16;
    parse_stylesheet(bytes, base, sheet, &mut order);
    sheet.count
}

/// Parse an inline `style="..."` block over `out`.
///
/// Call this after UA defaults and matched rules; inline values win. `em` and
/// `%` values are resolved against `out`'s current font size (the cascade has
/// no parent reference here). Returns `true` when at least one declaration was
/// understood.
#[allow(dead_code)]
pub fn inline_style(src: &str, out: &mut Style) -> bool {
    inline_style_vp(src, out, 440, 504)
}

/// [`inline_style`] with an explicit viewport for `vw`/`vh` values.
pub fn inline_style_vp(src: &str, out: &mut Style, vw: i32, vh: i32) -> bool {
    // No parent style is available through this entry point, so `inherit`
    // resolves against the style the node already has.
    let cur = *out;
    inline_apply(src, None, out, &cur, &cur, vw, vh, NO_BASE)
}

/// Apply a node's inline `style=""` declarations on top of the rule cascade.
/// `parent` and `base` resolve `inherit` / `initial`; inline declarations
/// always outrank the rules because their cascade is applied afterwards.
fn inline_apply(
    src: &str,
    dom: Option<&Dom>,
    s: &mut Style,
    parent: &Style,
    base: &Style,
    vw: i32,
    vh: i32,
    arena_base: u32,
) -> bool {
    let mut casc = Cascade::new();
    parse_inline(src.as_bytes(), arena_base, &mut casc);
    if !casc.any() && !casc.cursor.set && !casc.pointer.set && !casc.collapse.set && !casc.listpos.set {
        return false;
    }
    let base_fs = s.font_size.max(1);
    casc.apply(dom, s, base_fs, vw, vh);
    apply_keywords(s, &casc, parent, base);
    true
}

/// UA default style for a node, before author rules. `parent` is the parent's
/// computed style, used for the inheritable properties and for relative sizes.
pub fn default_style(tag: Tag, parent: Style) -> Style {
    let mut s = Style::EMPTY;
    s.display = tag.default_display();
    s.font_size = parent.font_size.max(1);
    // `color_auto` - not the value - says whether a colour was ever chosen:
    // a declared `#000` is 0 just like the empty style, and comparing the
    // value would silently replace inherited black with the light default.
    s.color = if parent.color_auto {
        0x00e8_e8ec
    } else {
        parent.color
    };
    s.color_auto = parent.color_auto;
    // Inheritable properties. UA rules for the tag may override them below.
    s.bold = parent.bold;
    s.italic = parent.italic;
    s.font_kind = parent.font_kind;
    s.underline = parent.underline;
    s.align = parent.align;
    s.white = parent.white;
    s.line_height = parent.line_height;
    s.list = parent.list;
    // `vertical-align` is not inherited by the letter of CSS, but the box it
    // shifts is; carrying it down keeps the text inside `<sup>` raised when
    // the marker is wrapped in another inline element.
    s.valign = parent.valign;
    s.margin = Edges::ZERO;
    s.padding = Edges::ZERO;
    s.border = Edges::ZERO;
    s.link = NIL;
    match tag {
        Tag::Document | Tag::Html => {
            s.color = 0x0000_0000;
        }
        Tag::Body => {
            s.color = 0x0000_0000;
            // Real browsers give the body an 8 px margin; without it pages
            // touch the window edge and the first line hugs the chrome.
            s.margin = Edges::all(8);
        }
        Tag::H1 => {
            s.font_size = 24;
            s.bold = true;
            s.margin = Edges {
                t: 12,
                r: 0,
                b: 12,
                l: 0,
            };
        }
        Tag::H2 => {
            s.font_size = 20;
            s.bold = true;
            s.margin = Edges {
                t: 10,
                r: 0,
                b: 10,
                l: 0,
            };
        }
        Tag::H3 => {
            s.font_size = 17;
            s.bold = true;
            s.margin = Edges {
                t: 8,
                r: 0,
                b: 8,
                l: 0,
            };
        }
        Tag::H4 => {
            s.font_size = 16;
            s.bold = true;
            s.margin = Edges {
                t: 8,
                r: 0,
                b: 8,
                l: 0,
            };
        }
        Tag::H5 => {
            s.font_size = 13;
            s.bold = true;
            s.margin = Edges {
                t: 6,
                r: 0,
                b: 6,
                l: 0,
            };
        }
        Tag::H6 => {
            s.font_size = 11;
            s.bold = true;
            s.margin = Edges {
                t: 6,
                r: 0,
                b: 6,
                l: 0,
            };
        }
        Tag::P => {
            s.margin = Edges {
                t: 8,
                r: 0,
                b: 8,
                l: 0,
            };
        }
        Tag::Dl | Tag::Figure => {
            s.margin = Edges {
                t: 8,
                r: 0,
                b: 8,
                l: 0,
            };
        }
        Tag::Blockquote => {
            s.margin = Edges {
                t: 8,
                r: 24,
                b: 8,
                l: 24,
            };
        }
        Tag::Ul | Tag::Ol => {
            s.margin = Edges {
                t: 8,
                r: 0,
                b: 8,
                l: 0,
            };
            // Browser-standard indent: 40 px per nesting level, not 24.
            s.padding.l = 40;
            s.list = if tag == Tag::Ol { 2 } else { 1 };
        }
        Tag::Li => {
            // Mirror the parent list so `list-style-type: none` on the list
            // (0) also clears the item's own list type instead of forcing a
            // disc onto every item.
            s.list = parent.list;
            // Negative indent is the `list-style-position: inside` sentinel on
            // the list container (layout draws the marker on the item line).
            s.indent = if parent.indent < 0 { -1 } else { 0 };
        }
        Tag::Pre => {
            s.margin = Edges {
                t: 8,
                r: 0,
                b: 8,
                l: 0,
            };
            s.font_size = 11;
            s.white = WhiteSpace::Pre;
        }
        Tag::Hr => {
            s.margin = Edges {
                t: 8,
                r: 0,
                b: 8,
                l: 0,
            };
        }
        Tag::Details => {
            // Disclosure container. Layout collapses everything after the
            // first <summary> unless Node.open is set, and paints the
            // chevron itself.
            s.display = Display::Block;
            s.margin = Edges {
                t: 8,
                r: 0,
                b: 8,
                l: 0,
            };
        }
        Tag::Summary => {
            // Always-visible summary line of a <details>.
            s.display = Display::Block;
            s.bold = true;
        }
        Tag::A => {
            // UA link colours (a:link). Visited links use the same colour
            // until a history check exists; `LINK_VISITED_COLOR` is ready
            // for it. `color_auto` is cleared so the adaptive text fallback
            // does not turn links black on light pages.
            s.color = LINK_COLOR;
            s.color_auto = false;
            s.underline = true;
        }
        Tag::Strong | Tag::B => s.bold = true,
        Tag::Em | Tag::I => s.italic = true,
        Tag::U | Tag::S => s.underline = true,
        Tag::Small => s.font_size = 9,
        Tag::Big => s.font_size = 15,
        Tag::Mark => {
            s.bg = 0x00ff_ff00;
            s.bg_alpha = 255;
        }
        Tag::Center => s.align = Align::Center,
        Tag::Table | Tag::Thead | Tag::Tbody | Tag::Tfoot => {
            // Block-level table container: layout recognises the tag and runs
            // the real table path over the row/cell children.
            s.display = Display::Block;
            // Browsers default tables to `border-collapse: separate` with a
            // 2 px spacing; `border-collapse: collapse` sets the bit.
            s.inset_pct &= !BORDER_COLLAPSE_BIT;
            s.border_spacing = 2;
        }
        Tag::Tr => {
            // `display: table-row` so layout's anonymous-row / real-row paths
            // both see a row instead of a plain block.
            s.display = Display::TableRow;
        }
        Tag::Td => {
            s.display = Display::TableCell;
            // UA default cell padding so neighbours do not touch; real
            // browsers use 1px, 2px reads better at our small font sizes.
            s.padding = Edges::all(2);
        }
        Tag::Th => {
            s.display = Display::TableCell;
            s.bold = true;
            s.align = Align::Center;
            // Transparent like real browsers; the old dark UA background
            // made unstyled headers dark-on-dark and illegible.
            s.padding = Edges::all(2);
        }
        // Controls are inline-level boxes so they flow with the text around
        // them; a small side margin keeps adjacent controls from touching.
        Tag::Input | Tag::Select | Tag::Textarea | Tag::Button => {
            s.display = Display::Inline;
            s.margin = Edges {
                t: 0,
                r: 2,
                b: 0,
                l: 2,
            };
        }
        // Superscript / subscript: 0.83 em and a baseline shift of +-0.35 em in
        // hundredths of the element's own font size (positive = down).
        Tag::Sup => {
            s.font_size = clamp_font((s.font_size as i32 * 83) / 100);
            s.valign = -35;
        }
        Tag::Sub => {
            s.font_size = clamp_font((s.font_size as i32 * 83) / 100);
            s.valign = 35;
        }
        Tag::Br => s.display = Display::Inline,
        Tag::Svg => s.display = Display::None,
        _ => {}
    }
    s
}

/// Fill `styles` for every node using the default content viewport
/// ([`CSS_CONTENT_WIDTH`] x [`CSS_CONTENT_HEIGHT`]).
#[allow(dead_code)]
pub fn compute(dom: &Dom, sheet: &Sheet, styles: &mut Styles) {
    compute_window(dom, sheet, styles, CSS_CONTENT_WIDTH, CSS_CONTENT_HEIGHT);
}

/// Canonical style entry point: compute every node's style for a content
/// window `w` x `h` (CSS px).
///
/// The engine calls this on load, after a stylesheet download and after a
/// resize, so `vw`/`vh`/`vmin`/`vmax`, `@media` width features and percentage
/// boxes all follow the real window. The window itself is published on
/// [`Styles::window_w`]/[`Styles::window_h`] for layout and paint.
pub fn compute_window(dom: &Dom, sheet: &Sheet, styles: &mut Styles, w: i32, h: i32) {
    compute_ctx(dom, sheet, styles, w, h);
}

/// Generated boxes that exist for `node`: bit 1 = `::before`, bit 2 =
/// `::after`. Layout calls this first and only then asks [`pseudo_style`].
pub fn generated(node: u16) -> u8 {
    if (node as usize) >= MAX_NODES {
        return 0;
    }
    unsafe { GEN_MASK[node as usize] }
}

/// Computed style for the `::before` (`which == 1`) or `::after` (`which == 2`)
/// box of `node`, or `None` when no content is generated.
///
/// The box is layered on top of the element's own computed style (a pseudo
/// box inherits from its originating element) and only the pseudo rules for
/// the requested side are replayed, so the cost stays proportional to the
/// rules that name a pseudo-element.
pub fn pseudo_style(
    dom: &Dom,
    sheet: &Sheet,
    styles: &Styles,
    node: u16,
    which: u8,
) -> Option<Style> {
    let parent = styles.get(node);
    pseudo_box(dom, sheet, parent, node, which, styles.window_w, styles.window_h)
}

/// Stylesheet the last cascade ran on.
///
/// Layout does not receive the sheet, so the cascade publishes it here and
/// [`gen_box`] reads it back while placing `::before`/`::after` text. The
/// engine owns the sheet for the whole page, and a new page publishes its own
/// sheet before any layout runs, so the pointer never outlives its target.
static mut GEN_SHEET: *const Sheet = core::ptr::null();

/// The `::before` (`which == 1`) or `::after` (`which == 2`) box of `node`,
/// for callers that do not hold the stylesheet (layout).
///
/// Returns `None` when the element generates no such box, when the box has no
/// `content`, or when the cascade has not published a sheet yet.
pub fn gen_box(dom: &Dom, styles: &Styles, node: u16, which: u8) -> Option<Style> {
    if generated(node) == 0 {
        return None;
    }
    let sheet = unsafe { GEN_SHEET };
    if sheet.is_null() {
        return None;
    }
    // SAFETY: published by `compute_ctx` from the sheet the engine owns; the
    // GUI is single-threaded, so no other code changes it while layout runs.
    pseudo_style(dom, unsafe { &*sheet }, styles, node, which)
}

/// UTF-8 view of a `Str` that may point into the DOM arena or into the
/// compute-time text pool (generated content, `content: attr(...)`).
///
/// Fragments of generated content carry a pool-backed `Str`, which
/// `Dom::bytes` cannot read; painters and probes go through this instead.
pub fn str_str<'a>(dom: &'a Dom, s: Str) -> &'a str {
    core::str::from_utf8(grid_text(dom, s)).unwrap_or("")
}

/// Same as [`pseudo_style`], but layered on an explicitly supplied element
/// style. The cascade uses this while computing a node (before its own entry
/// exists in `Styles`) for diagnostics.
fn pseudo_box(
    dom: &Dom,
    sheet: &Sheet,
    parent: Style,
    node: u16,
    which: u8,
    window_w: i32,
    window_h: i32,
) -> Option<Style> {
    if which != 1 && which != 2 {
        return None;
    }
    let bit = if which == 2 { 2u8 } else { 1u8 };
    if generated(node) & bit == 0 || (node as usize) >= dom.count {
        return None;
    }
    let mut s = default_style(Tag::Span, parent);
    s.display = Display::InlineBlock;
    s.link = parent.link;
    let vw = window_w.max(1);
    let vh = window_h.max(1);
    let mut media_ok = [false; MAX_RULES];
    let mut mr = 0usize;
    while mr < sheet.count && mr < MAX_RULES {
        let rule = &sheet.rules[mr];
        media_ok[mr] = rule.media.len == 0 || media_matches(dom.bytes(rule.media), vw, vh);
        mr += 1;
    }
    let mut casc = Cascade::new();
    let mut r = 0usize;
    while r < sheet.count && r < MAX_RULES {
        let rule = &sheet.rules[r];
        if rule.sel.pseudo != which || !media_ok[r] || !match_selector(dom, node, &rule.sel) {
            r += 1;
            continue;
        }
        let nd = (rule.ndecl as usize).min(RULE_DECLS);
        let mut d = 0usize;
        while d < nd {
            let decl = rule.decls[d];
            if decl.prop == Prop::Unknown {
                // Raw declarations (custom properties and `var()` values) are
                // not part of a pseudo box unless they resolve here.
                if let Some(idx) = raw_index(decl) {
                    if let Some(raw) = raw_decl(idx) {
                        if !is_custom_name(dom.bytes(raw.name)) {
                            let env = unsafe { ENV_HEAD[node as usize] };
                            let mut buf = [0u8; 512];
                            let mut o = 0usize;
                            if subst_vars(dom, dom.bytes(raw.value), env, 0, &mut buf, &mut o) {
                                parse_declaration(
                                    dom.bytes(raw.name),
                                    &buf[..o],
                                    rule.sel.specificity,
                                    rule.order,
                                    raw.important,
                                    NO_BASE,
                                    &mut casc,
                                );
                            }
                        }
                    }
                }
            } else {
                casc.important = decl.important;
                casc.offer(decl.prop, decl.val, rule.sel.specificity, rule.order);
            }
            d += 1;
        }
        r += 1;
    }
    // `content` decides whether the box exists at all: missing or `none`
    // means no box (the element simply has no generated child).
    let cidx = Prop::Content as usize;
    if !casc.has(cidx) {
        return None;
    }
    // `content: none` means "no box". `content: ""` is declared too but creates
    // an empty box, which layout paints as a background-only square (icons).
    if matches!(casc.vals[cidx], Val::None) {
        return None;
    }
    casc.apply(Some(dom), &mut s, parent.font_size.max(1), vw, vh);
    if s.display == Display::None {
        return None;
    }
    // `attr(x)` is carried as byte 0x01 followed by the attribute name.
    if let Some(text) = grid_str_at(neg_index(casc.vals[cidx]).unwrap_or(usize::MAX)) {
        let bytes = grid_text(dom, text);
        if !bytes.is_empty() && bytes[0] == 0x01 {
            s.content = node_attr_text(dom, node, &bytes[1..]);
        }
    }
    Some(s)
}

/// Text of one of the node's stored attributes (empty when absent), used for
/// `content: attr(...)`.
fn node_attr_text(dom: &Dom, node: u16, name: &[u8]) -> Str {
    if (node as usize) >= dom.count {
        return Str::EMPTY;
    }
    let n = dom.node(node);
    if name.eq_ignore_ascii_case(b"href") {
        n.href
    } else if name.eq_ignore_ascii_case(b"src") {
        n.src
    } else if name.eq_ignore_ascii_case(b"alt") {
        n.alt
    } else if name.eq_ignore_ascii_case(b"title") {
        n.alt
    } else if name.eq_ignore_ascii_case(b"value") {
        n.value
    } else if name.eq_ignore_ascii_case(b"name") {
        n.name
    } else if name.eq_ignore_ascii_case(b"id") {
        n.id
    } else if name.eq_ignore_ascii_case(b"class") {
        n.class
    } else if name.eq_ignore_ascii_case(b"type") {
        n.kind
    } else {
        Str::EMPTY
    }
}

/// Fold the legacy presentational attributes (`bgcolor`, `align`, `border`,
/// `cellpadding`, percentage sizes ??see [`crate::web::Node`]) into a style.
///
/// They are applied before the author cascade, which is what a browser does:
/// a presentational hint loses to any real CSS declaration.
fn apply_hints(dom: &Dom, node: &crate::web::Node, s: &mut Style) {
    use crate::web::{HINT_BG, HINT_BORDER, HINT_FG, HINT_PAD};
    if node.flags & HINT_BG != 0 {
        s.bg = node.hint_bg;
        s.bg_alpha = 255;
    }
    if node.flags & HINT_FG != 0 {
        s.color = node.hint_fg;
        s.color_auto = false;
    }
    if node.flags & HINT_BORDER != 0 {
        let n = node.hint_border as i16;
        s.border = Edges::all(n);
        if n > 0 && s.border_color == 0 {
            s.border_color = 0x0080_8080;
        }
    }
    match node.hint_align {
        1 => s.align = Align::Left,
        2 => s.align = Align::Center,
        3 => s.align = Align::Right,
        _ => {}
    }
    if node.hint_w_pct > 0 {
        s.width_pct = node.hint_w_pct as i16;
    }
    if node.hint_h_pct > 0 {
        s.height_pct = node.hint_h_pct as i16;
    }
    // `cellpadding` is written on the table but pads its cells.
    if matches!(node.tag, Tag::Td | Tag::Th) {
        let mut p = node.parent;
        let mut steps = 0;
        while p != NIL && steps < 8 {
            let pn = dom.node(p);
            if pn.tag == Tag::Table {
                if pn.flags & HINT_PAD != 0 {
                    s.padding = Edges::all(pn.hint_pad as i16);
                }
                break;
            }
            p = pn.parent;
            steps += 1;
        }
    }
}

/* TEMP RULE TRACE: host-harness only. Records the rules that matched one
 * element so a test can print the winning declaration. */
static mut TRACE_NODE: u16 = NIL;
static mut TRACE_N: u32 = 0;
static mut TRACE_ORD: [u16; 32] = [0; 32];
static mut TRACE_SPEC: [u16; 32] = [0; 32];
static mut TRACE_DISP: [u8; 32] = [0; 32];
static mut TRACE_SELLEN: [u8; 32] = [0; 32];
static mut TRACE_SEL: [[u8; 64]; 32] = [[0; 64]; 32];

/// Static bytes held by the cascade/parse tables (memory budget probe).
pub fn static_bytes() -> u64 {
    (core::mem::size_of::<RawDecl>() * MAX_RAW_DECLS
        + core::mem::size_of::<EnvEntry>() * MAX_ENV_ENTRIES
        + core::mem::size_of::<u16>() * MAX_NODES
        + core::mem::size_of::<u8>() * MAX_NODES
        + core::mem::size_of::<ImgUrl>() * MAX_IMG_URLS
        + core::mem::size_of::<Str>() * MAX_GRID_STRS
        + GRID_TEXT_CAP
        + core::mem::size_of::<LongSel>() * LONG_SEL_CAP
        + core::mem::size_of::<Str>() * CHAIN_TOKEN_CAP
        + 64 * 32) as u64
}

/// TEMP: select the element whose matching rules should be recorded.
#[no_mangle]
pub extern "C" fn kimi_test_trace_node(node: u16) {
    unsafe {
        TRACE_NODE = node;
        TRACE_N = 0;
    }
}

/// TEMP: number of recorded rules for the traced element.
#[no_mangle]
pub extern "C" fn kimi_test_trace_count() -> u32 {
    unsafe { TRACE_N }
}

/// TEMP: returns (order << 48 | spec << 32 | display_after << 8 | len) and
/// copies the selector text to `out`.
#[no_mangle]
pub extern "C" fn kimi_test_trace_rule(i: u32, out: *mut u8, cap: u32) -> u64 {
    unsafe {
        if i >= TRACE_N || out.is_null() {
            return 0;
        }
        let k = (i as usize).min(31);
        let len = TRACE_SELLEN[k] as u32;
        let n = if len < cap { len } else { cap };
        let mut j = 0usize;
        while j < n as usize {
            *out.add(j) = TRACE_SEL[k][j];
            j += 1;
        }
        ((TRACE_ORD[k] as u64) << 48)
            | ((TRACE_SPEC[k] as u64) << 32)
            | ((TRACE_DISP[k] as u64) << 8)
            | (n as u64)
    }
}

fn trace_display_state(c: &Cascade) -> u8 {
    let k = Prop::Display as usize;
    if k >= NPROPS || !c.has[k] {
        return 255;
    }
    match c.vals[k] {
        Val::Kw(code) => code,
        Val::None => 254,
        _ => 253,
    }
}

fn trace_selector(dom: &Dom, sel: &Selector, out: &mut [u8; 64]) -> usize {
    let mut n = 0usize;
    if sel.has_parent || sel.descendant {
        n = trace_compound(dom, sel.anc_tag, sel.anc_id, &sel.anc_classes, sel.anc_nclass, out, n);
        if n < out.len() {
            out[n] = if sel.descendant { b' ' } else { b'>' };
            n += 1;
        }
        if !sel.descendant && n < out.len() {
            out[n] = b' ';
            n += 1;
        }
    }
    trace_compound(dom, sel.tag, sel.id, &sel.classes, sel.nclass, out, n)
}

fn trace_compound(
    dom: &Dom,
    tag: Tag,
    id: Str,
    classes: &[Str; 6],
    nclass: u8,
    out: &mut [u8; 64],
    mut n: usize,
) -> usize {
    match tag.name() {
        Some(name) => {
            let b = name.as_bytes();
            let mut i = 0usize;
            while i < b.len() && n < out.len() {
                out[n] = b[i];
                n += 1;
                i += 1;
            }
        }
        None => {
            if n < out.len() {
                out[n] = b'*';
                n += 1;
            }
        }
    }
    if !id.is_empty() {
        if n < out.len() {
            out[n] = b'#';
            n += 1;
        }
        let b = dom.bytes(id);
        let mut i = 0usize;
        while i < b.len() && n < out.len() {
            out[n] = b[i];
            n += 1;
            i += 1;
        }
    }
    let mut c = 0usize;
    while c < 3 && c < nclass as usize {
        if n < out.len() {
            out[n] = b'.';
            n += 1;
        }
        let b = dom.bytes(classes[c]);
        let mut i = 0usize;
        while i < b.len() && n < out.len() {
            out[n] = b[i];
            n += 1;
            i += 1;
        }
        c += 1;
    }
    n
}

/// [`compute`] with an explicit viewport (CSS px) for `vw`/`vh`/`vmin`/`vmax`.
/// Decode a site-builder `locator` attribute: returns `(cells skipped before
/// the item, cells the item occupies)`. `i` and `s` each claim a cell (so
/// `i<span` spans `1 + span` tracks), while any other character (`.`, `-`,
/// `_`, space) skips one cell. An empty or marker-free locator means "one
/// cell at the cursor".
fn locator_cells(loc: &[u8]) -> (u8, u8) {
    let mut gap = 0u8;
    let mut span = 0u8;
    let mut i = 0usize;
    while i < loc.len() {
        let c = loc[i];
        if c == b'i' || c == b'I' || c == b's' || c == b'S' {
            span = span.saturating_add(1).min(64);
        } else if span == 0 {
            gap = gap.saturating_add(1);
        }
        i += 1;
    }
    (gap, span)
}

pub fn compute_ctx(dom: &Dom, sheet: &Sheet, styles: &mut Styles, vw: i32, vh: i32) {
    let vw = vw.max(1);
    let vh = vh.max(1);
    // Publish the sheet for `gen_box`, which layout uses to place the
    // `::before`/`::after` text this pass decides about.
    // SAFETY: single-threaded GUI; the sheet outlives the pass.
    unsafe {
        GEN_SHEET = sheet;
    }
    // Publish the real content window: layout, paint and hit testing read it,
    // and every viewport-relative unit below resolves against it.
    styles.window_w = vw;
    styles.window_h = vh;
    // `rem` resolves against the root font size. Until the `<html>` node has
    // been computed, the initial 16 px applies (also correct for `rem` used on
    // the root element itself, as CSS specifies).
    set_rem_base(16);
    // Custom-property environments are rebuilt from scratch for every pass.
    reset_env(dom);
    // Without a raw (custom property / `var()`) declaration anywhere in the
    // sheet, no environment can exist; skip the per-node env pass entirely.
    let mut has_custom = false;
    let mut r = 0usize;
    while r < sheet.count && !has_custom && r < MAX_RULES {
        let rule = &sheet.rules[r];
        let nd = (rule.ndecl as usize).min(RULE_DECLS);
        let mut d = 0usize;
        while d < nd {
            if let Some(idx) = raw_index(rule.decls[d]) {
                if let Some(raw) = raw_decl(idx) {
                    if is_custom_name(dom.bytes(raw.name)) {
                        has_custom = true;
                        break;
                    }
                }
            }
            d += 1;
        }
        r += 1;
    }
    let base = base_style();
    // Media conditions are evaluated once per compute against the real
    // window, not at parse time: a resize must be able to flip `@media`
    // blocks without reparsing the sheets.
    let mut media_ok = [false; MAX_RULES];
    let mut mr = 0usize;
    while mr < sheet.count && mr < MAX_RULES {
        let rule = &sheet.rules[mr];
        media_ok[mr] = rule.media.len == 0 || media_matches(dom.bytes(rule.media), vw, vh);
        mr += 1;
    }
    let mut i = 0usize;
    while i < dom.count {
        let id = i as u16;
        let node = *dom.node(id);
        let parent_ok = node.parent != NIL && (node.parent as usize) < dom.count;
        let parent_style = if parent_ok {
            styles.get(node.parent)
        } else {
            base
        };
        let parent_tag = if parent_ok {
            dom.node(node.parent).tag
        } else {
            Tag::Document
        };
        // Custom properties inherit, so a node starts from its parent chain.
        let parent_env = if parent_ok {
            unsafe { ENV_HEAD[node.parent as usize] }
        } else {
            NIL
        };
        // A node inside a hidden subtree stays hidden whatever the rules say
        // (a `display: none` box takes its descendants with it).
        let hidden = is_hidden_tag(node.tag)
            || is_hidden_tag(parent_tag)
            || (parent_style.display == Display::None
                && parent_tag != Tag::Document
                && parent_tag != Tag::Html);
        let mut s = if node.is_text {
            text_style(parent_style)
        } else {
            default_style(node.tag, parent_style)
        };
        // Text nodes take their parent's environment; elements extend it with
        // their own matching `--*` declarations (rules and inline style).
        let inline_custom = !node.style.is_empty() && has_custom_bytes(dom.bytes(node.style));
        let env = if node.is_text {
            parent_env
        } else if has_custom || inline_custom {
            build_env(dom, id, &node, parent_env, sheet, &media_ok)
        } else {
            parent_env
        };
        unsafe {
            ENV_HEAD[id as usize] = env;
        }
        if !node.is_text {
            apply_hints(dom, &node, &mut s);
            // UA base this node started from: `initial` / `unset` copy fields
            // back out of it (empty for non-inherited properties).
            let ua_base = s;
            let mut casc = Cascade::new();
            let mut r = 0usize;
            while r < sheet.count && r < MAX_RULES {
                let rule = &sheet.rules[r];
                if !media_ok[r] {
                    r += 1;
                    continue;
                }
                if match_selector(dom, id, &rule.sel) {
                    if rule.sel.pseudo != 0 {
                        // The rule styles a `::before`/`::after` box generated
                        // for this element, not the element itself. Record which
                        // boxes exist so layout can ask `pseudo_style` for them.
                        let bit = if rule.sel.pseudo == 2 { 2u8 } else { 1u8 };
                        unsafe {
                            GEN_MASK[id as usize] |= bit;
                        }
                        r += 1;
                        continue;
                    }
                    // TEMP: remember this rule for the host harness trace.
                    if id == unsafe { TRACE_NODE } && unsafe { TRACE_N } < 32 {
                        unsafe {
                            let t = TRACE_N as usize;
                            TRACE_ORD[t] = rule.order;
                            TRACE_SPEC[t] = rule.sel.specificity;
                            let n = trace_selector(dom, &rule.sel, &mut TRACE_SEL[t]);
                            TRACE_SELLEN[t] = n as u8;
                            TRACE_DISP[t] = 255;
                            TRACE_N += 1;
                        }
                    }
                    let nd = (rule.ndecl as usize).min(RULE_DECLS);
                    let mut d = 0usize;
                    while d < nd {
                        let decl = rule.decls[d];
                        if decl.prop == Prop::Unknown {
                            // A visibility-only or list-position declaration
                            // carried in the rule.
                            if let Val::Px(code) = decl.val {
                                if code < 0 {
                                    // Deferred declaration (`--*` definition or
                                    // a value containing `var()`). Custom
                                    // definitions are already folded into the
                                    // node environment; only real declarations
                                    // are substituted and parsed here. A `var()`
                                    // without a value and without fallback leaves
                                    // the declaration invalid, exactly as CSS
                                    // requires (nothing is offered, so the
                                    // property keeps its inherited/initial value).
                                    if let Some(idx) = raw_index(decl) {
                                        if let Some(raw) = raw_decl(idx) {
                                            if !is_custom_name(dom.bytes(raw.name)) {
                                                let mut buf = [0u8; 512];
                                                let mut o = 0usize;
                                                if subst_vars(
                                                    dom,
                                                    dom.bytes(raw.value),
                                                    env,
                                                    0,
                                                    &mut buf,
                                                    &mut o,
                                                ) {
                                                    parse_declaration(
                                                        dom.bytes(raw.name),
                                                        &buf[..o],
                                                        rule.sel.specificity,
                                                        rule.order,
                                                        raw.important,
                                                        NO_BASE,
                                                        &mut casc,
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    d += 1;
                                    continue;
                                }
                                if let Some(v) = valign_decl(code) {
                                    casc.offer_valign(
                                        v,
                                        rule.sel.specificity,
                                        rule.order,
                                        decl.important,
                                    );
                                    d += 1;
                                    continue;
                                }
                                if code >= COLLAPSE_BASE {
                                    casc.offer_collapse(
                                        (code - COLLAPSE_BASE) as u8,
                                        rule.sel.specificity,
                                        rule.order,
                                        decl.important,
                                    );
                                    d += 1;
                                    continue;
                                }
                                if code >= CURSOR_BASE {
                                    casc.offer_key(
                                        0,
                                        (code - CURSOR_BASE) as u8,
                                        rule.sel.specificity,
                                        rule.order,
                                        decl.important,
                                    );
                                    d += 1;
                                    continue;
                                }
                                if code >= POINTER_BASE {
                                    casc.offer_key(
                                        1,
                                        (code - POINTER_BASE) as u8,
                                        rule.sel.specificity,
                                        rule.order,
                                        decl.important,
                                    );
                                    d += 1;
                                    continue;
                                }
                                if code >= LISTPOS_BASE {
                                    casc.offer_key(
                                        2,
                                        (code - LISTPOS_BASE) as u8,
                                        rule.sel.specificity,
                                        rule.order,
                                        false,
                                    );
                                    d += 1;
                                    continue;
                                }
                                if let Some((ch, kind)) = hide_decl(decl.val) {
                                    casc.offer_hide(ch, kind, rule.sel.specificity, rule.order);
                                }
                            }
                        } else {
                            casc.important = decl.important;
                        casc.offer(decl.prop, decl.val, rule.sel.specificity, rule.order);
                        }
                        d += 1;
                    }
                    // TEMP: record the winning display state after this rule.
                    if id == unsafe { TRACE_NODE } && unsafe { TRACE_N } > 0 {
                        unsafe {
                            let t = (TRACE_N - 1) as usize;
                            TRACE_DISP[t] = trace_display_state(&casc);
                        }
                    }
                }
                r += 1;
            }
            casc.apply(Some(dom), &mut s, parent_style.font_size.max(1), vw, vh);
            // `inherit` / `initial` need the parent's computed style, which is
            // final by now because the walk is top-down.
            apply_keywords(&mut s, &casc, &parent_style, &ua_base);
            if !node.style.is_empty() {
                // Inline declarations may use `var()` too. Substitute the
                // whole declaration list once; a single unresolved reference
                // invalidates only its own declaration, so on failure fall
                // back to parsing the raw text (those declarations then drop).
                let text = dom.bytes(node.style);
                let mut buf = [0u8; 1024];
                let mut o = 0usize;
                let mut applied = false;
                if contains_var(text) && subst_vars(dom, text, env, 0, &mut buf, &mut o) {
                    if let Ok(s2) = core::str::from_utf8(&buf[..o]) {
                        // The scratch buffer has no arena offset, so image URLs
                        // inside substituted inline styles are not interned.
                        inline_apply(s2, Some(dom), &mut s, &parent_style, &ua_base, vw, vh, NO_BASE);
                        applied = true;
                    }
                }
                if !applied {
                    inline_apply(
                        dom.str(node.style),
                        Some(dom),
                        &mut s,
                        &parent_style,
                        &ua_base,
                        vw,
                        vh,
                        node.style.off,
                    );
                }
            }
            // `text-decoration` is propagated, not inherited: a decoration
            // painted by an ancestor reaches every in-flow descendant and a
            // descendant cannot cancel it (`text-decoration: none` on a span
            // inside an underlined paragraph still paints underlined). Only an
            // ancestor's decoration of the same kind remains visible, so ORing
            // the parent's flag in is the whole rule.
            if parent_style.underline {
                s.underline = true;
            }
            // Site-builder `locator` placement: `i`/`s` each claim one grid
            // cell and any other character skips one, so `i<span` spans
            // `1 + span` tracks. Items fill their parent's tracks left to right
            // in DOM order, so the start is the sum of the preceding siblings'
            // spans and gaps. 1-based CSS `grid-column` starts win over the
            // sibling scan when a rule set one explicitly.
            if !node.is_text && !node.locator.is_empty() {
                let (gap, span) = locator_cells(dom.bytes(node.locator));
                let p = node.parent;
                if p != NIL {
                    let mut cursor = 0i32;
                    let mut sib = dom.node(p).first;
                    while sib != NIL && sib != id {
                        let sn = dom.node(sib);
                        if !sn.is_text {
                            let (g2, sp2) = if sn.locator.is_empty() {
                                (0, 1)
                            } else {
                                locator_cells(dom.bytes(sn.locator))
                            };
                            let take = if sp2 == 0 { 1 } else { sp2 };
                            cursor = cursor + i32::from(g2) + i32::from(take);
                        }
                        sib = sn.next;
                    }
                    if s.grid_col_start == 0 {
                        s.grid_col_start = (cursor + i32::from(gap)).clamp(0, 255) as u8;
                    }
                    if span > 0 && s.grid_col_span == 0 {
                        s.grid_col_span = span;
                    }
                }
            }
            // Visibility-only declarations decide whether the box exists at
            // all. Mirroring them with `display: none` is what layout already
            // honours (it skips the whole subtree).
            let mut hid = false;
            let mut ch = 0usize;
            while ch < NHIDE {
                let h = casc.hide[ch];
                if h.set && hide_kind_on(dom, id, ch, h.kind) {
                    hid = true;
                }
                ch += 1;
            }
            if !node.style.is_empty() {
                // An inline declaration outranks any rule.
                match inline_hide(dom, id, &node) {
                    INLINE_HIDDEN => hid = true,
                    INLINE_VISIBLE => hid = false,
                    _ => {}
                }
            }
            // `hidden` / `aria-hidden="true"` is the user agent hide and cannot
            // be overridden by CSS, exactly like `[hidden] { display: none }`
            // with the attribute rule winning over visibility.
            if node.flags & FLAG_ATTR_HIDDEN != 0 {
                hid = true;
            }
            s.hidden = hid;
            // A table cell does not inherit the page's text alignment: browsers
            // let `<center>` (or `body { text-align:center }`) centre the table
            // box itself, not the text inside its cells.
            if matches!(node.tag, Tag::Td | Tag::Th) {
                let mut has_align = casc.has(Prop::TextAlign as usize);
                if !has_align && !node.style.is_empty() {
                    let mut ic = Cascade::new();
                    parse_inline(dom.str(node.style).as_bytes(), node.style.off, &mut ic);
                    has_align = ic.has(Prop::TextAlign as usize);
                }
                if !has_align {
                    s.align = Align::Left;
                }
                // Border collapse: adjacent cells keep their own border boxes,
                // so each shared edge would paint in two adjacent pixel
                // columns (a 2 px mesh). When the table asks for collapsing
                // (the UA default; `border-collapse: separate` opts out) and
                // the cell carries a full frame, drop the edges shared with
                // the following cell/row and let the neighbour's left/top draw
                // that line once. Partial-border tables are left untouched.
                if s.border.t > 0
                    && s.border.r > 0
                    && s.border.b > 0
                    && s.border.l > 0
                    && ancestor_collapses(dom, styles, id)
                {
                    if has_next_cell(dom, id) {
                        s.border.r = 0;
                    }
                    if has_next_row(dom, id) {
                        s.border.b = 0;
                    }
                }
            }
        }
        if hidden || s.hidden {
            s.display = Display::None;
        }
        s.link = if node.tag == Tag::A { id } else { parent_style.link };
        // The root element's computed font size is the `rem` base for every
        // later node (`html { font-size: 62.5% }` -> 10 px). It is only set
        // once, so a `rem` value in the root's own declarations still saw the
        // initial 16 px, exactly like a browser.
        if node.tag == Tag::Html {
            set_rem_base(s.font_size as i32);
        }
        styles.set(id, s);
        i += 1;
    }
    pick_default_canvas(dom, styles);
    adaptive_text(dom, styles);
    resolve_colour_alpha(dom, styles);
}

/// Composite translucent text and border colours (`#rrggbbaa`, `rgba()`,
/// `hsla()`) over the effective background. Paint only knows opaque RGB, so
/// the blend runs once per node after the cascade, the canvas choice and the
/// adaptive text pass.
fn resolve_colour_alpha(dom: &Dom, styles: &mut Styles) {
    let mut i = 0usize;
    while i < dom.count {
        let node = *dom.node(i as u16);
        let mut s = styles.get(i as u16);
        let text_a = (s.color >> 24) as u32;
        let border_a = (s.border_color >> 24) as u32;
        if text_a != 0 || border_a != 0 {
            // Nearest opaque background above this node (its own counts).
            let mut bg = PAGE_BG;
            if s.bg_alpha == 255 {
                bg = s.bg;
            } else {
                let mut p = node.parent;
                let mut guard = 0;
                while p != NIL && guard < 64 {
                    let ps = styles.get(p);
                    if ps.bg_alpha == 255 {
                        bg = ps.bg;
                        break;
                    }
                    p = dom.node(p).parent;
                    guard += 1;
                }
            }
            if text_a != 0 {
                s.color = blend_over(bg, s.color & 0x00ff_ffff, text_a);
            }
            if border_a != 0 {
                s.border_color = blend_over(bg, s.border_color & 0x00ff_ffff, border_a);
            }
            styles.set(i as u16, s);
        }
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// TEMP PROBE (host harness only, removed before hand-off)
//
// The host harness renders the page through `kimi_test_render_page`, which
// leaves the engine holding the loaded document. These exports read the
// cascade result back so a property can be asserted without a screenshot.
// ---------------------------------------------------------------------------

/// Number of nodes in the page the engine currently holds.
#[no_mangle]
pub extern "C" fn kimi_test_node_count() -> u32 {
    crate::web::engine::engine().dom.count as u32
}

/// `Tag` discriminant of node `idx` (`0xffff_ffff` when out of range).
#[no_mangle]
pub extern "C" fn kimi_test_node_tag(idx: u32) -> u32 {
    let e = crate::web::engine::engine();
    if (idx as usize) < e.dom.count {
        e.dom.node(idx as u16).tag as u32
    } else {
        0xffff_ffff
    }
}

/// Copy the lowercase tag name of node `idx` into `out`; returns the byte
/// count (0 when the node is a text run or out of range).
#[no_mangle]
pub extern "C" fn kimi_test_node_tag_name(idx: u32, out: *mut u8, cap: u32) -> u32 {
    let e = crate::web::engine::engine();
    if out.is_null() || (idx as usize) >= e.dom.count {
        return 0;
    }
    let node = e.dom.node(idx as u16);
    if node.is_text {
        return 0;
    }
    let Some(name) = node.tag.name() else {
        return 0;
    };
    let b = name.as_bytes();
    let n = if b.len() < cap as usize {
        b.len()
    } else {
        cap as usize
    };
    unsafe {
        core::ptr::copy_nonoverlapping(b.as_ptr(), out, n);
    }
    n as u32
}

/// One computed style field of node `idx` (`0x7fff_ffff` when out of range):
/// 0..3 = `padding_pct[t/r/b/l]`, 4 = display, 5 = list, 6 = border_spacing,
/// 7 = 1 when the border-collapse bit is set, 8 = background colour,
/// 9 = background alpha, 10 = text colour, 11 = font size, 12 = `Node.open`.
#[no_mangle]
pub extern "C" fn kimi_test_style_word(idx: u32, field: u32) -> i32 {
    let e = crate::web::engine::engine();
    if (idx as usize) >= e.dom.count {
        return 0x7fff_ffff;
    }
    let s = e.styles.get(idx as u16);
    match field {
        0 => s.padding_pct[0] as i32,
        1 => s.padding_pct[1] as i32,
        2 => s.padding_pct[2] as i32,
        3 => s.padding_pct[3] as i32,
        4 => s.display as i32,
        5 => s.list as i32,
        6 => s.border_spacing as i32,
        7 => i32::from((s.inset_pct & BORDER_COLLAPSE_BIT) != 0),
        8 => s.bg as i32,
        9 => s.bg_alpha as i32,
        10 => s.color as i32,
        11 => s.font_size as i32,
        12 => i32::from(e.dom.node(idx as u16).open),
        13 => s.line_height as i32,
        14 => i32::from(s.bold),
        15 => s.font_size as i32,
        16 => s.grid_col_span as i32,
        17 => s.grid_col_start as i32,
        18 => s.font_kind as i32,
        // Flex fields, so host probes and web-layout can read what the
        // cascade produced: grow/shrink are factors times 100, basis is px
        // (positive), `-percent` (negative) or auto (0).
        19 => s.flex_grow as i32,
        20 => s.flex_shrink as i32,
        21 => s.flex_basis as i32,
        22 => s.flex as i32,
        23 => s.flex_wrap as i32,
        // Box width/height produced by `width:`/`height:` (0 = auto).
        25 => s.width as i32,
        26 => s.height as i32,
        _ => 0x7fff_ffff,
    }
}

/// Copy the text bytes of node `idx` into `out`; returns the byte count.
#[no_mangle]
pub extern "C" fn kimi_test_node_text(idx: u32, out: *mut u8, cap: u32) -> u32 {
    if out.is_null() {
        return 0;
    }
    let e = crate::web::engine::engine();
    if (idx as usize) >= e.dom.count {
        return 0;
    }
    let b = e.dom.bytes(e.dom.node(idx as u16).text);
    let n = b.len().min(cap as usize);
    let mut k = 0usize;
    while k < n {
        unsafe {
            *out.add(k) = b[k];
        }
        k += 1;
    }
    n as u32
}

/// Copy the `bg_spec` bytes of node `idx` into `out`; returns the byte count
/// (0 when empty, out of range or `cap` too small).
#[no_mangle]
pub extern "C" fn kimi_test_bg_spec(idx: u32, out: *mut u8, cap: u32) -> u32 {
    if out.is_null() {
        return 0;
    }
    let e = crate::web::engine::engine();
    if (idx as usize) >= e.dom.count {
        return 0;
    }
    let b = grid_text(&e.dom, e.styles.get(idx as u16).bg_spec);
    let n = b.len().min(cap as usize);
    let mut k = 0usize;
    while k < n {
        unsafe {
            *out.add(k) = b[k];
        }
        k += 1;
    }
    n as u32
}

/// Copy the `bg_img` bytes of node `idx` into `out`; returns the byte count.
#[no_mangle]
pub extern "C" fn kimi_test_bg_img(idx: u32, out: *mut u8, cap: u32) -> u32 {
    if out.is_null() {
        return 0;
    }
    let e = crate::web::engine::engine();
    if (idx as usize) >= e.dom.count {
        return 0;
    }
    let b = grid_text(&e.dom, e.styles.get(idx as u16).bg_img);
    let n = b.len().min(cap as usize);
    let mut k = 0usize;
    while k < n {
        unsafe {
            *out.add(k) = b[k];
        }
        k += 1;
    }
    n as u32
}

impl Styles {
    /// `false` when the node (or an ancestor) declared `pointer-events: none`,
    /// i.e. engine hit testing must not activate links or form fields there.
    pub fn clickable(&self, node: u16) -> bool {
        self.get(node).pointer != POINTER_NONE
    }
}

/// Result of the inline `style=""` visibility scan.
const INLINE_NONE: u8 = 0;
const INLINE_VISIBLE: u8 = 1;
const INLINE_HIDDEN: u8 = 2;

/// Resolve the node's inline `style=""` visibility-only declarations with the
/// node in hand (the "first child of body" right-drawer test needs it).
/// Returns [`INLINE_HIDDEN`], [`INLINE_VISIBLE`] when an inline declaration
/// overrides the rules, or [`INLINE_NONE`] when the attribute does not speak
/// about visibility at all.
fn inline_hide(dom: &Dom, id: u16, node: &Node) -> u8 {
    let mut casc = Cascade::new();
    parse_inline(dom.bytes(node.style), node.style.off, &mut casc);
    if !casc.hide_any() {
        return INLINE_NONE;
    }
    let mut ch = 0usize;
    while ch < NHIDE {
        let h = casc.hide[ch];
        if h.set && hide_kind_on(dom, id, ch, h.kind) {
            return INLINE_HIDDEN;
        }
        ch += 1;
    }
    INLINE_VISIBLE
}

/// Default page canvas when nothing opaque covers it: white, like a browser's
/// initial canvas (`engine.rs` fills the page with this colour).
pub const PAGE_BG: u32 = 0x00ff_ffff;

/// Dark canvas kept for pages that declare a light text colour but no
/// background of their own (see [`pick_default_canvas`]).
pub const PAGE_BG_DARK: u32 = 0x0010_1114;

/// UA link colour (`a:link`). Real browsers no longer distinguish visited
/// links by colour here; the constant still exists so a future history check
/// can pass [`LINK_VISITED_COLOR`] instead.
pub const LINK_COLOR: u32 = 0x0000_00ee;

/// UA visited-link colour (`a:visited`).
pub const LINK_VISITED_COLOR: u32 = 0x0055_1a8b;

/// Relative luminance, 0..255.
fn luminance(c: u32) -> i32 {
    let r = ((c >> 16) & 0xff) as i32;
    let g = ((c >> 8) & 0xff) as i32;
    let b = (c & 0xff) as i32;
    (299 * r + 587 * g + 114 * b) / 1000
}

/// Pick the page canvas when neither `<body>` nor `<html>` paints one.
///
/// The canvas is white (a browser's initial canvas), EXCEPT when the page
/// declares its default text colour light, which only makes sense against a
/// dark canvas of its own: `<body style="background:#111; color:#eee">` paints
/// the background itself, but `<body style="color:#eee">` does not. Only the
/// body/html text colour decides; text colours set on descendants are not
/// evidence of a dark page, and text whose colour nobody set is settled by
/// [`adaptive_text`] against the final canvas, so neither branch can produce
/// white-on-white.
fn pick_default_canvas(dom: &Dom, styles: &mut Styles) {
    let mut id = dom.find(dom.root, Tag::Body);
    if id == NIL {
        id = dom.find(dom.root, Tag::Html);
    }
    if id == NIL {
        return;
    }
    let mut body = styles.get(id);
    // Explicit page background: the engine paints it, nothing to decide.
    if body.bg_alpha == 255 {
        return;
    }
    if body.color_auto || luminance(body.color) < 170 {
        return;
    }
    body.bg = PAGE_BG_DARK;
    body.bg_alpha = 255;
    styles.set(id, body);
}

/// Give text whose colour nobody set a readable colour for the background it
/// actually sits on. This is what lets a page that only says
/// `<table bgcolor="#f6f6ef">` come out as dark-on-beige instead of
/// white-on-beige, without inventing a colour for pages that do set one.
fn adaptive_text(dom: &Dom, styles: &mut Styles) {
    let mut i = 0usize;
    while i < dom.count {
        let node = *dom.node(i as u16);
        let mut s = styles.get(i as u16);
        if s.color_auto {
            // Nearest opaque background above this node (its own counts).
            let mut bg = PAGE_BG;
            if s.bg_alpha == 255 {
                bg = s.bg;
            } else {
                let mut p = node.parent;
                let mut guard = 0;
                while p != NIL && guard < 64 {
                    let ps = styles.get(p);
                    if ps.bg_alpha == 255 {
                        bg = ps.bg;
                        break;
                    }
                    p = dom.node(p).parent;
                    guard += 1;
                }
            }
            s.color = if luminance(bg) > 140 {
                0x0000_0000
            } else {
                0x00e6_e6ea
            };
            styles.set(i as u16, s);
        }
        i += 1;
    }
}

/// Tags whose subtrees never take part in layout.
fn is_hidden_tag(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::None | Tag::Svg | Tag::Script | Tag::Style | Tag::Title | Tag::Meta | Tag::Link | Tag::Head
    )
}

/// True when the nearest `table` ancestor asks for collapsed borders. The flag
/// lives in `Style.inset_pct` bit 4 (see [`BORDER_COLLAPSE_BIT`]); tables default
/// to collapsing and `border-collapse: separate` clears the bit. Without a
/// table ancestor there is nothing to collapse, so report `true` (no-op).
fn ancestor_collapses(dom: &Dom, styles: &Styles, id: u16) -> bool {
    let mut p = dom.node(id).parent;
    let mut guard = 0usize;
    while p != NIL && (p as usize) < dom.count && guard < 64 {
        if dom.node(p).tag == Tag::Table {
            return styles.get(p).inset_pct & BORDER_COLLAPSE_BIT != 0;
        }
        p = dom.node(p).parent;
        guard += 1;
    }
    true
}

/// True when `id` has a `td`/`th` sibling that follows it in the same row.
fn has_next_cell(dom: &Dom, id: u16) -> bool {
    let mut n = dom.node(id).next;
    let mut steps = 0usize;
    while n != NIL && steps < 64 {
        steps += 1;
        let node = dom.node(n);
        if !node.is_text && matches!(node.tag, Tag::Td | Tag::Th) {
            return true;
        }
        n = node.next;
    }
    false
}

/// True when the row owning `id` has another row after it in the same table.
fn has_next_row(dom: &Dom, id: u16) -> bool {
    let tr = dom.node(id).parent;
    if tr == NIL {
        return false;
    }
    let mut n = dom.node(tr).next;
    let mut steps = 0usize;
    while n != NIL && steps < 256 {
        steps += 1;
        let node = dom.node(n);
        if node.tag == Tag::Tr {
            return true;
        }
        n = node.next;
    }
    false
}

/// The document `<title>` text, if any.
pub fn title_of(dom: &Dom) -> Str {
    let t = dom.find(dom.root, Tag::Title);
    if t == NIL {
        return Str::EMPTY;
    }
    let mut c = dom.node(t).first;
    while c != NIL && (c as usize) < dom.count {
        let n = *dom.node(c);
        if n.is_text && n.text.len > 0 {
            return trim_str(dom, n.text);
        }
        c = n.next;
    }
    Str::EMPTY
}

// ---------------------------------------------------------------------------
// Cascade
// ---------------------------------------------------------------------------

/// Winning value per property plus the (specificity, order) that won it.
struct Cascade {
    vals: [Val; NPROPS],
    spec: [u16; NPROPS],
    ord: [u16; NPROPS],
    has: [bool; NPROPS],
    /// `!important` of the declaration currently being parsed. `offer` reads
    /// it so every property slot ranks important above normal.
    important: bool,
    imp: [bool; NPROPS],
    hide: [HideState; NHIDE],
    /// Winning `pointer-events` declaration.
    pointer: KeywordState,
    /// Winning `cursor` declaration (inert).
    cursor: KeywordState,
    /// Winning `vertical-align` declaration (`Style::valign`).
    valign: ValignState,
    /// Winning `border-collapse` declaration (0 = separate, 1 = collapse). It
    /// is materialised as [`BORDER_COLLAPSE_BIT`] in `Style.inset_pct`.
    collapse: KeywordState,
    /// Winning `list-style-position` declaration (1 = inside, 0 = outside). It
    /// is materialised as the negative `Style.indent` marker for list items.
    listpos: KeywordState,
}

/// Winning `vertical-align`: a signed baseline shift in hundredths of the
/// element's own font size (positive = down, `sub` = +35, `super` = -35).
#[derive(Clone, Copy)]
struct ValignState {
    set: bool,
    val: Val,
    spec: u16,
    ord: u16,
    important: bool,
}

const VALIGN_STATE_EMPTY: ValignState = ValignState {
    set: false,
    val: Val::Em(0),
    spec: 0,
    ord: 0,
    important: false,
};

/// Winning declaration of one non-`Prop` keyword property (`cursor`,
/// `pointer-events`). `!important` declarations beat every normal one and the
/// last of them wins; among normal declarations specificity and then source
/// order decide.
#[derive(Clone, Copy)]
struct KeywordState {
    set: bool,
    kind: u8,
    spec: u16,
    ord: u16,
    important: bool,
}

const KEYWORD_STATE_EMPTY: KeywordState = KeywordState {
    set: false,
    kind: 0,
    spec: 0,
    ord: 0,
    important: false,
};

/// Winning visibility-only declaration of one [`Cascade`] channel.
#[derive(Clone, Copy)]
struct HideState {
    set: bool,
    kind: u8,
    spec: u16,
    ord: u16,
}

const HIDE_STATE_EMPTY: HideState = HideState {
    set: false,
    kind: HIDE_OFF,
    spec: 0,
    ord: 0,
};

impl Cascade {
    fn new() -> Self {
        Cascade {
            vals: [Val::None; NPROPS],
            spec: [0; NPROPS],
            ord: [0; NPROPS],
            has: [false; NPROPS],
            important: false,
            imp: [false; NPROPS],
            hide: [HIDE_STATE_EMPTY; NHIDE],
            pointer: KEYWORD_STATE_EMPTY,
            cursor: KEYWORD_STATE_EMPTY,
            valign: VALIGN_STATE_EMPTY,
            collapse: KEYWORD_STATE_EMPTY,
            listpos: KEYWORD_STATE_EMPTY,
        }
    }

    /// Offer a `keyword-kind` declaration (`cursor`, `pointer-events`).
    /// `!important` beats every normal declaration; the last `!important`
    /// wins, otherwise specificity and source order decide.
    fn offer_key(&mut self, which: u8, kind: u8, spec: u16, order: u16, important: bool) {
        let cur = if which == 0 {
            self.cursor
        } else if which == 1 {
            self.pointer
        } else {
            self.listpos
        };
        let win = if !cur.set {
            true
        } else if important != cur.important {
            important
        } else {
            spec > cur.spec || (spec == cur.spec && order >= cur.ord)
        };
        if !win {
            return;
        }
        let st = KeywordState {
            set: true,
            kind,
            spec,
            ord: order,
            important,
        };
        if which == 0 {
            self.cursor = st;
        } else if which == 1 {
            self.pointer = st;
        } else {
            self.listpos = st;
        }
    }

    /// Offer a `vertical-align` declaration. Same precedence as
    /// [`Cascade::offer_key`]: `!important` beats normal, the last important
    /// wins, otherwise specificity then source order.
    fn offer_valign(&mut self, val: Val, spec: u16, order: u16, important: bool) {
        let cur = self.valign;
        let win = if !cur.set {
            true
        } else if important != cur.important {
            important
        } else {
            spec > cur.spec || (spec == cur.spec && order >= cur.ord)
        };
        if !win {
            return;
        }
        self.valign = ValignState {
            set: true,
            val,
            spec,
            ord: order,
            important,
        };
    }

    /// Offer a `border-collapse` declaration. Same precedence as
    /// [`Cascade::offer_key`]. `kind` is 1 for `collapse` and 0 for `separate`.
    fn offer_collapse(&mut self, kind: u8, spec: u16, order: u16, important: bool) {
        let cur = self.collapse;
        let win = if !cur.set {
            true
        } else if important != cur.important {
            important
        } else {
            spec > cur.spec || (spec == cur.spec && order >= cur.ord)
        };
        if !win {
            return;
        }
        self.collapse = KeywordState {
            set: true,
            kind,
            spec,
            ord: order,
            important,
        };
    }

    /// Offer a visibility-only declaration. Same precedence rule as
    /// [`Cascade::offer`]: higher specificity wins, equal specificity means
    /// the later declaration wins (an inline `visibility: visible` therefore
    /// overrides a rule, but a rule cannot resurrect an attribute-hidden node).
    fn offer_hide(&mut self, ch: usize, kind: u8, spec: u16, order: u16) {
        if ch >= NHIDE {
            return;
        }
        let cur = self.hide[ch];
        if !cur.set || spec > cur.spec || (spec == cur.spec && order >= cur.ord) {
            self.hide[ch] = HideState {
                set: true,
                kind,
                spec,
                ord: order,
            };
        }
    }

    /// `true` when any visibility-only declaration was seen (even one that
    /// turned hiding back off, such as `visibility: visible`).
    fn hide_any(&self) -> bool {
        let mut ch = 0usize;
        while ch < NHIDE {
            if self.hide[ch].set {
                return true;
            }
            ch += 1;
        }
        false
    }

    fn offer(&mut self, prop: Prop, val: Val, spec: u16, order: u16) {
        if prop == Prop::Unknown {
            return;
        }
        let k = prop as usize;
        if k >= NPROPS {
            return;
        }
        if self.has[k] {
            // An important declaration beats any normal one; two declarations
            // of the same importance fall back to specificity then source
            // order.
            let newer = match (self.imp[k], self.important) {
                (false, true) => true,
                (true, false) => false,
                _ => spec > self.spec[k] || (spec == self.spec[k] && order >= self.ord[k]),
            };
            if !newer {
                return;
            }
        }
        self.vals[k] = val;
        self.spec[k] = spec;
        self.ord[k] = order;
        self.imp[k] = self.important;
        self.has[k] = true;
    }

    fn any(&self) -> bool {
        let mut k = 0usize;
        while k < NPROPS {
            if self.has[k] {
                return true;
            }
            k += 1;
        }
        false
    }

    fn has(&self, prop: usize) -> bool {
        prop < NPROPS && self.has[prop]
    }

    fn apply(&self, dom: Option<&Dom>, s: &mut Style, base_fs: i16, vw: i32, vh: i32) {
        for &prop in APPLY_ORDER.iter() {
            let k = prop as usize;
            if k < NPROPS && self.has[k] {
                apply_val(dom, s, prop, self.vals[k], base_fs, vw, vh);
            }
        }
    }
}

const ALL_PROPS: [Prop; 91] = [
    Prop::Unknown,
    Prop::Color,
    Prop::BgColor,
    Prop::FontSize,
    Prop::FontWeight,
    Prop::FontStyle,
    // Font family class, inherited like the other typographic longhands.
    Prop::FontFamily,
    Prop::TextDecoration,
    Prop::TextAlign,
    Prop::Display,
    Prop::Margin,
    Prop::MarginTop,
    Prop::MarginRight,
    Prop::MarginBottom,
    Prop::MarginLeft,
    Prop::Padding,
    Prop::PaddingTop,
    Prop::PaddingRight,
    Prop::PaddingBottom,
    Prop::PaddingLeft,
    Prop::Border,
    Prop::BorderWidth,
    Prop::BorderColor,
    Prop::BorderRadius,
    Prop::LineHeight,
    Prop::WhiteSpace,
    Prop::ListStyle,
    Prop::Width,
    Prop::Height,
    Prop::MaxWidth,
    Prop::MinWidth,
    // Out-of-flow positioning. Applied after the box properties so layout sees
    // the final flow box alongside the offsets.
    Prop::Position,
    Prop::Top,
    Prop::Right,
    Prop::Bottom,
    Prop::Left,
    // Box constraints and floats.
    Prop::MaxHeight,
    Prop::Float,
    // Flex-row approximation for web-layout: `display: flex` sets `flex = 1`,
    // `flex-direction: column` narrows it to 2, `justify-content` positions
    // the row items.
    Prop::FlexDir,
    Prop::Justify,
    // Per-side border longhands. Applied after the `border` shorthands so
    // `border` followed by `border-bottom: none` clears just that edge.
    Prop::BorderTop,
    Prop::BorderRight,
    Prop::BorderBottom,
    Prop::BorderLeft,
    // Background / mask images, spacing and the geometry keywords web-layout
    // and web-image consume.
    Prop::BgImage,
    Prop::MaskImage,
    Prop::Gap,
    Prop::GapRow,
    Prop::Aspect,
    Prop::TextTransform,
    Prop::OverflowX,
    Prop::OverflowY,
    Prop::FlexWrap,
    Prop::Order,
    Prop::BgRepeat,
    Prop::BgPos,
    Prop::BgSize,
    // Grid track text, box model and line-breaking hints layout consumes.
    Prop::GridCols,
    Prop::GridRows,
    Prop::GridColSpan,
    Prop::GridColStart,
    Prop::GridAreas,
    Prop::GridArea,
    Prop::GridRowLines,
    Prop::GridColLines,
    Prop::BoxSizing,
    Prop::Clear,
    Prop::AlignItems,
    Prop::WordBreak,
    Prop::NoOp,
    // Paint-only hints: stacking order, text overflow and the raw shadow text
    // (web-image parses the shadow). Accepted rather than ignored so sheets
    // using them are not reported as unsupported.
    Prop::ZIndex,
    Prop::TextOverflow,
    Prop::BoxShadow,
    Prop::FlexGrow,
    Prop::FlexShrink,
    Prop::FlexBasis,
    Prop::Content,
    // Table geometry channels read by web-layout's table builder.
    Prop::BorderSpacing,
    Prop::TableLayout,
    Prop::VAlignKw,
    // Replaced-content fitting, subtree alpha and the extra text decorations.
    Prop::ObjectFit,
    Prop::ObjectPos,
    Prop::Opacity,
    Prop::DecoColor,
    // CSS transitions: target mask, duration, easing and delay are read by the
    // timeline in `web::engine`, never by layout.
    Prop::TransitionProperty,
    Prop::TransitionDuration,
    Prop::TransitionTimingFunction,
    Prop::TransitionDelay,
    Prop::TransitionBez,
    // Static transforms: paint-only, parsed by the painter into a matrix.
    Prop::Transform,
    Prop::TransformOrigin,
];

// Order in which winning declarations are applied. Flex factors and generated
// content apply last; `content` only ever fires for `::before`/`::after` rules.
const APPLY_ORDER: [Prop; 87] = [
    Prop::Display,
    // `flex-direction` and `justify-content` apply after `display` so a
    // `display: flex; flex-direction: column` pair ends with `flex = 2`.
    Prop::FlexDir,
    Prop::Justify,
    Prop::Color,
    Prop::BgColor,
    Prop::FontSize,
    Prop::FontWeight,
    Prop::FontStyle,
    Prop::FontFamily,
    Prop::TextDecoration,
    Prop::TextAlign,
    Prop::WhiteSpace,
    Prop::MarginTop,
    Prop::MarginRight,
    Prop::MarginBottom,
    Prop::MarginLeft,
    Prop::PaddingTop,
    Prop::PaddingRight,
    Prop::PaddingBottom,
    Prop::PaddingLeft,
    Prop::Border,
    Prop::BorderWidth,
    Prop::BorderColor,
    Prop::BorderRadius,
    Prop::LineHeight,
    Prop::ListStyle,
    Prop::Width,
    Prop::Height,
    Prop::MaxWidth,
    Prop::MinWidth,
    Prop::Position,
    Prop::Top,
    Prop::Right,
    Prop::Bottom,
    Prop::Left,
    Prop::MaxHeight,
    Prop::Float,
    Prop::BorderTop,
    Prop::BorderRight,
    Prop::BorderBottom,
    Prop::BorderLeft,
    // Images after the colours: a mask icon's tint depends on the background
    // colour already being applied, and `gap` is spacing only.
    Prop::BgImage,
    Prop::MaskImage,
    Prop::Gap,
    Prop::GapRow,
    Prop::Aspect,
    Prop::TextTransform,
    Prop::OverflowX,
    Prop::OverflowY,
    Prop::FlexWrap,
    Prop::Order,
    // Tiling sub-values build `Style::bg_spec` one part at a time, so they
    // must be applied at all (and after the image itself, which must not
    // touch the spec). Order inside the group only matters when one part is
    // cleared: the later parts preserve earlier ones.
    Prop::BgSize,
    Prop::BgPos,
    Prop::BgRepeat,
    // Box model, floats and line breaking: harmless at the end of the list.
    Prop::GridCols,
    Prop::GridRows,
    Prop::GridColSpan,
    Prop::GridColStart,
    Prop::GridAreas,
    Prop::GridArea,
    Prop::GridRowLines,
    Prop::GridColLines,
    Prop::BoxSizing,
    Prop::Clear,
    Prop::AlignItems,
    Prop::WordBreak,
    // Paint-only hints last: they never feed back into layout.
    Prop::TextOverflow,
    Prop::BoxShadow,
    Prop::ZIndex,
    // Flex factors and generated content: layout and paint read them last.
    Prop::FlexGrow,
    Prop::FlexShrink,
    Prop::FlexBasis,
    Prop::Content,
    // Table geometry channels sit last: layout reads them after the cascade.
    Prop::BorderSpacing,
    Prop::TableLayout,
    Prop::VAlignKw,
    // Replaced-content fitting, subtree alpha and the extra text decorations.
    Prop::ObjectFit,
    Prop::ObjectPos,
    Prop::Opacity,
    Prop::DecoColor,
    // CSS transitions: target mask, duration, easing and delay are read by the
    // timeline in `web::engine`, never by layout.
    Prop::TransitionProperty,
    Prop::TransitionDuration,
    Prop::TransitionTimingFunction,
    Prop::TransitionDelay,
    Prop::TransitionBez,
    // Static transforms are paint-only: the painter reads the raw text.
    Prop::Transform,
    Prop::TransformOrigin,
];

fn apply_val(dom: Option<&Dom>, s: &mut Style, prop: Prop, val: Val, base_fs: i16, vw: i32, vh: i32) {
    // Relative lengths (em/ex/ch) use the element's own font size; the
    // font-size property itself uses the parent size passed in `base_fs`.
    let fs = s.font_size.max(1);
    match prop {
        Prop::Display => match val {
            Val::Kw(k) => {
                if let Some(d) = display_of(k) {
                    s.display = d;
                }
                // `display: flex` keeps its block-level display but also turns
                // on web-layout's row approximation; `flex-direction` can then
                // switch it to column.
                if k == KW_FLEX || k == KW_INLINE_FLEX {
                    s.flex = 1;
                }
            }
            Val::None => s.display = Display::None,
            _ => {}
        },
        Prop::Color => {
            if let Val::Color(c) = val {
                s.color = c;
                s.color_auto = false;
            }
        }
        Prop::BgColor => match val {
            Val::Color(c) => {
                // The high byte carries the alpha the author wrote (#rgba,
                // rgb(0 0 0 / 50%), ...). A zero byte means "opaque", the
                // convention every colour produced by `parse_color_bytes`
                // uses, so plain #rrggbb keeps a solid fill.
                let a = color_alpha(c);
                if a <= 1 {
                    // `rgba(..., 0)`: fully transparent, the same result as
                    // the `transparent` keyword.
                    s.bg_alpha = 0;
                } else {
                    s.bg = color_rgb(c);
                    s.bg_alpha = a;
                }
            }
            Val::Kw(k) => {
                if k == KW_TRANSPARENT || k == KW_NONE || k == KW_INITIAL {
                    s.bg_alpha = 0;
                }
            }
            Val::None => s.bg_alpha = 0,
            _ => {}
        },
        Prop::FontSize => match val {
            Val::Px(v) => s.font_size = clamp_font(v as i32),
            // `em`/`%` on font-size resolve against the parent's font size.
            Val::Em(e) => s.font_size = clamp_font((base_fs as i32 * e as i32) / 100),
            // `rem` is the ROOT font size (set from the `<html>` node).
            Val::Rem(r) => s.font_size = clamp_font((rem_base() * r as i32) / 100),
            Val::Pct(p) => s.font_size = clamp_font((base_fs as i32 * p as i32) / 100),
            Val::Vw(v) => s.font_size = clamp_font((vw * v as i32) / 10000),
            Val::Vh(v) => s.font_size = clamp_font((vh * v as i32) / 10000),
            Val::Vmin(v) => {
                s.font_size = clamp_font((vw.min(vh) * v as i32) / 10000);
            }
            Val::Vmax(v) => {
                s.font_size = clamp_font((vw.max(vh) * v as i32) / 10000);
            }
            Val::Kw(k) => {
                if k == KW_INHERIT {
                    s.font_size = clamp_font(base_fs as i32);
                } else if k == KW_SMALLER {
                    s.font_size = clamp_font((base_fs as i32 * 83) / 100);
                } else if k == KW_LARGER {
                    s.font_size = clamp_font((base_fs as i32 * 120) / 100);
                }
            }
            Val::None => s.font_size = clamp_font(base_fs as i32),
            _ => {}
        },
        Prop::FontWeight => match val {
            Val::Kw(k) => {
                if k == KW_BOLD {
                    s.bold = true;
                } else if k == KW_NORMAL || k == KW_INITIAL {
                    s.bold = false;
                }
            }
            _ => {}
        },
        Prop::FontStyle => match val {
            Val::Kw(k) => {
                if k == KW_ITALIC || k == KW_OBLIQUE {
                    s.italic = true;
                } else if k == KW_NORMAL || k == KW_INITIAL {
                    s.italic = false;
                }
            }
            _ => {}
        },
        Prop::FontFamily => match val {
            // Only the three atlases exist; anything else (including a
            // `Val::None` clear) goes back to the default serif class.
            Val::Kw(k) => s.font_kind = if k <= 2 { k as u8 } else { 0 },
            Val::None => s.font_kind = 0,
            _ => {}
        },
        Prop::TextDecoration => match val {
            // Bit mask from `parse_text_decoration`: 1 underline, 2 overline,
            // 4 line-through. `underline` keeps its own flag so nothing that
            // reads it has to know about the mask.
            Val::Px(m) => {
                s.underline = (m & 1) != 0;
                s.deco = ((m >> 1) & 3) as u8;
            }
            Val::None => {
                s.underline = false;
                s.deco = 0;
            }
            Val::Kw(k) => {
                if k == KW_UNDERLINE || k == KW_LINE_THROUGH {
                    s.underline = true;
                } else if k == KW_NONE || k == KW_NORMAL || k == KW_INITIAL {
                    s.underline = false;
                }
            }
            _ => {}
        },
        Prop::TextAlign => match val {
            Val::Kw(k) => {
                if k == KW_CENTER {
                    s.align = Align::Center;
                } else if k == KW_RIGHT {
                    s.align = Align::Right;
                } else if k == KW_JUSTIFY {
                    s.align = Align::Justify;
                } else if k == KW_LEFT {
                    s.align = Align::Left;
                }
            }
            _ => {}
        },
        Prop::WhiteSpace => match val {
            Val::Kw(k) => {
                if k == KW_PRE || k == KW_PRE_WRAP {
                    s.white = WhiteSpace::Pre;
                } else if k == KW_PRE_LINE {
                    // pre-line keeps newlines but collapses spaces; layout has a
                    // dedicated mode for it (wraps and breaks on \n only).
                    s.white = WhiteSpace::PreLine;
                } else if k == KW_NOWRAP {
                    s.white = WhiteSpace::NoWrap;
                } else if k == KW_NORMAL || k == KW_INITIAL {
                    s.white = WhiteSpace::Normal;
                }
            }
            Val::None => s.white = WhiteSpace::Normal,
            _ => {}
        },
        Prop::MarginTop => s.margin.t = edge_px(val, -2048, fs, vw, vh),
        Prop::MarginRight => margin_right(s, val, fs, vw, vh),
        Prop::MarginBottom => s.margin.b = edge_px(val, -2048, fs, vw, vh),
        Prop::MarginLeft => margin_left(s, val, fs, vw, vh),
        Prop::PaddingTop => padding_side(s, 0, val, fs, vw, vh),
        Prop::PaddingRight => padding_side(s, 1, val, fs, vw, vh),
        Prop::PaddingBottom => padding_side(s, 2, val, fs, vw, vh),
        Prop::PaddingLeft => padding_side(s, 3, val, fs, vw, vh),
        Prop::Border => match val {
            Val::Px(v) => s.border = Edges::all(clamp_border(v as i32)),
            Val::None => s.border = Edges::ZERO,
            Val::Kw(k) => {
                if k == KW_NONE || k == KW_NORMAL || k == KW_INITIAL {
                    s.border = Edges::ZERO;
                }
            }
            _ => {
                if let Some(px) = len_px(val, fs, vw, vh) {
                    s.border = Edges::all(clamp_border(px));
                }
            }
        },
        Prop::BorderWidth => match val {
            Val::Px(v) => s.border = Edges::all(clamp_border(v as i32)),
            Val::None => s.border = Edges::ZERO,
            Val::Kw(k) => s.border = Edges::all(kw_border(k)),
            _ => {
                if let Some(px) = len_px(val, fs, vw, vh) {
                    s.border = Edges::all(clamp_border(px));
                }
            }
        },
        Prop::BorderColor => {
            if let Val::Color(c) = val {
                s.border_color = c;
            } else if let Val::Kw(k) = val {
                if k == KW_TRANSPARENT || k == KW_NONE {
                    // An invisible border: keep the reservation-free box.
                    s.border = Edges::ZERO;
                }
            }
        }
        // A percentage radius means "as round as the box allows"; paint clamps the
        // radius to min(w,h)/2, so the sentinel produces a circle/stadium.
        Prop::BorderRadius => match val {
            Val::Pct(_) => s.radius = 4096,
            _ => s.radius = clamp_range(len_px(val, fs, vw, vh).unwrap_or(0), 0, 4096),
        },
        // Per-side border longhands: touch exactly one edge of `Style.border`.
        Prop::BorderTop | Prop::BorderRight | Prop::BorderBottom | Prop::BorderLeft => {
            let w = match val {
                Val::Px(v) => clamp_border(v as i32),
                Val::None => 0,
                Val::Kw(k) => {
                    if k == KW_NONE || k == KW_NORMAL || k == KW_INITIAL {
                        0
                    } else {
                        kw_border(k)
                    }
                }
                _ => len_px(val, fs, vw, vh).map(clamp_border).unwrap_or(0),
            };
            match prop {
                Prop::BorderTop => s.border.t = w,
                Prop::BorderRight => s.border.r = w,
                Prop::BorderBottom => s.border.b = w,
                _ => s.border.l = w,
            }
        }
        // Layout stores this as a percentage of the element's own font size
        // (`layout.rs` feeds it to `pct_h(size, value)`), so every length form
        // is converted back to a percentage here: 24px text on 16px font is
        // 150, a unitless `1.4` is already 140.
        Prop::LineHeight => match val {
            Val::Px(v) => {
                s.line_height = clamp_range((v as i32 * 100) / fs as i32, 0, 4096)
            }
            Val::Em(e) => s.line_height = clamp_range(e as i32, 0, 4096),
            Val::Pct(p) => s.line_height = clamp_range(p as i32, 0, 4096),
            Val::Vw(_) | Val::Vh(_) | Val::Vmin(_) | Val::Vmax(_) | Val::Rem(_) => {
                if let Some(px) = len_px(val, fs, vw, vh) {
                    s.line_height = clamp_range((px * 100) / fs as i32, 0, 4096);
                }
            }
            Val::Kw(k) => {
                if k == KW_NORMAL || k == KW_NONE || k == KW_INITIAL {
                    s.line_height = 0;
                }
            }
            Val::None => s.line_height = 0,
            _ => {}
        },
        Prop::ListStyle => match val {
            // 0 none, 1 disc, 2 decimal, 3 circle, 4 square, 5 lower-roman,
            // 6 upper-roman, 7 lower-alpha, 8 upper-alpha.
            Val::Px(code) => s.list = code.clamp(0, 8) as u8,
            Val::Kw(k) => {
                if k == KW_DECIMAL {
                    s.list = 2;
                } else if k == KW_CIRCLE {
                    s.list = 3;
                } else if k == KW_SQUARE {
                    s.list = 4;
                } else if k == KW_DISC {
                    s.list = 1;
                } else if k == KW_NONE || k == KW_INITIAL {
                    s.list = 0;
                }
            }
            Val::None => {
                s.list = 0;
            }
            _ => {}
        },
        // A percentage size has to stay a percentage: layout resolves it
        // against the containing block, which the cascade cannot know here.
        Prop::Width => match val {
            Val::Pct(p) => s.width_pct = p,
            _ => s.width = box_px(val, fs, vw, vh),
        },
        Prop::Height => match val {
            Val::Pct(p) => s.height_pct = p,
            _ => s.height = box_px(val, fs, vw, vh),
        },
        // A percentage max-width has to stay a percentage: layout resolves it
        // against the containing block, which the cascade cannot know here.
        Prop::MaxWidth => match val {
            Val::Pct(p) => s.max_width_pct = clamp_u8(p),
            _ => {
                s.max_width = box_px(val, fs, vw, vh);
                s.max_width_pct = 0;
            }
        },
        Prop::MinWidth => s.min_width = box_px(val, fs, vw, vh),
        Prop::MaxHeight => match val {
            Val::Pct(p) => s.max_height_pct = clamp_u8(p),
            _ => {
                s.max_height = box_px(val, fs, vw, vh);
                s.max_height_pct = 0;
            }
        },
        Prop::Float => {
            if let Val::Px(v) = val {
                s.float = if v >= 2 { 2 } else if v == 1 { 1 } else { 0 };
            }
        }
        // `flex-direction` only means something inside a flex container, and
        // layout ignores `flex` unless `display` made one. Row (and every
        // unknown value, since row is the initial value) is 1, column is 2.
        Prop::FlexDir => {
            s.flex = match val {
                Val::Kw(KW_COLUMN) => 2,
                _ => 1,
            };
        }
        // `justify-content` on a row container: 1 = centre, 2 = end, and the
        // distribution modes web-layout spreads the free space with.
        Prop::Justify => {
            s.justify = match val {
                Val::Kw(KW_CENTER) => 1,
                Val::Kw(KW_RIGHT) => 2,
                Val::Kw(KW_SPACE_BETWEEN) => 3,
                Val::Kw(KW_SPACE_AROUND) => 4,
                Val::Kw(KW_SPACE_EVENLY) => 5,
                _ => 0,
            };
        }
        Prop::Position => {
            if let Val::Kw(k) = val {
                s.position = match k {
                    KW_RELATIVE => 1,
                    KW_ABSOLUTE => 2,
                    KW_FIXED => 3,
                    KW_STICKY => 4,
                    _ => 0,
                };
            }
        }
        Prop::Top | Prop::Right | Prop::Bottom | Prop::Left => {
            let i = match prop {
                Prop::Top => 0,
                Prop::Right => 1,
                Prop::Bottom => 2,
                _ => 3,
            };
            let bit = 1u8 << i;
            match val {
                // `auto` keeps the side out of the layout equations.
                Val::None => {
                    s.inset_auto |= bit;
                    s.inset_pct &= !bit;
                }
                // Percentages are stored in the `i16` slot and flagged so
                // layout resolves them against the containing block.
                Val::Pct(p) => {
                    s.inset[i] = p.clamp(-4096, 4096);
                    s.inset_pct |= bit;
                    s.inset_auto &= !bit;
                }
                _ => {
                    if let Some(px) = len_px(val, fs, vw, vh) {
                        s.inset[i] = clamp_range(px, -1_000, 1_000);
                        s.inset_auto &= !bit;
                        s.inset_pct &= !bit;
                    }
                }
            }
        }
        // `background-image` / `mask-image`: both carry an arena table index
        // plus flags in the low bits; nothing resolves a URL at cascade time.
        Prop::BgImage => match val {
            Val::None => {
                s.bg_img = Str::EMPTY;
                s.mask_flags &= !MASK_FLAG_DATA;
            }
            // Negative index: a gradient (or any non-`url()`) background kept
            // as raw text for web-image to rasterise.
            Val::Px(p) if p < 0 => {
                if let Some(t) = grid_str_at((-p - 1) as usize) {
                    s.bg_img = t;
                    s.mask_flags &= !MASK_FLAG_DATA;
                }
            }
            Val::Px(p) => {
                let (idx, flags) = decode_img(p);
                if let Some(u) = img_url_at(idx) {
                    s.bg_img = u;
                    if flags & IMG_FLAG_DATA != 0 {
                        s.mask_flags |= MASK_FLAG_DATA;
                    } else {
                        s.mask_flags &= !MASK_FLAG_DATA;
                    }
                }
            }
            _ => {}
        },
        Prop::MaskImage => match val {
            Val::None => {
                s.mask_img = Str::EMPTY;
                s.mask_flags &= !(MASK_FLAG_SET | MASK_FLAG_DATA);
            }
            // Negative index: raw mask text (gradient) for web-image.
            Val::Px(p) if p < 0 => {
                if let Some(t) = grid_str_at((-p - 1) as usize) {
                    s.mask_img = t;
                    s.mask_flags |= MASK_FLAG_SET;
                }
            }
            Val::Px(p) => {
                let (idx, flags) = decode_img(p);
                if let Some(u) = img_url_at(idx) {
                    s.mask_img = u;
                    s.mask_flags |= MASK_FLAG_SET;
                    // Icons are `background-color` + a mask that tints it.
                    if s.bg_alpha > 0 {
                        s.mask_flags |= MASK_FLAG_TINTED;
                    }
                    if flags & IMG_FLAG_DATA != 0 {
                        s.mask_flags |= MASK_FLAG_DATA;
                    } else {
                        s.mask_flags &= !MASK_FLAG_DATA;
                    }
                }
            }
            _ => {}
        },
        Prop::Gap => {
            if let Val::Px(v) = val {
                s.gap = clamp_range(v as i32, 0, 4096);
            }
        }
        // `row-gap`: packed into the high byte of `grid_rows` (0 = unset, so
        // the row spacing falls back to the column gap).
        Prop::GapRow => {
            if let Val::Px(v) = val {
                let code = (clamp_range(v as i32, 0, 254) + 1) as u16;
                s.grid_rows = (s.grid_rows & 0x00FF) | (code << 8);
            }
        }
        Prop::Aspect => {
            if let Val::Px(v) = val {
                s.aspect = clamp_range(v as i32, 0, 10000);
            }
        }
        Prop::TextTransform => {
            if let Val::Px(v) = val {
                s.transform = v.clamp(0, 3) as u8;
            }
        }
        Prop::OverflowX => {
            if let Val::Px(v) = val {
                s.overflow_x = v.clamp(0, 3) as u8;
            }
        }
        Prop::OverflowY => {
            if let Val::Px(v) = val {
                s.overflow_y = v.clamp(0, 3) as u8;
            }
        }
        Prop::FlexWrap => {
            if let Val::Px(v) = val {
                s.flex_wrap = v.clamp(0, 2) as u8;
            }
        }
        Prop::Order => {
            if let Val::Px(v) = val {
                s.order = v.clamp(-1000, 1000);
            }
        }
        // Painting-only background sub-values: kept as one raw string
        // `<size>;<position>;<repeat>` (empty part = unset) so web-image can
        // parse whichever parts the sheet declared.
        Prop::BgSize => {
            if let Val::None = val {
                s.bg_spec = bg_spec_clear(dom, s.bg_spec, 0);
            } else if let Some(idx) = neg_index(val) {
                if let Some(t) = grid_str_at(idx) {
                    if let Some(j) = bg_spec_set(dom, s.bg_spec, 0, bg_text(dom, t)) {
                        s.bg_spec = j;
                    }
                }
            }
        }
        Prop::BgPos => {
            if let Val::None = val {
                s.bg_spec = bg_spec_clear(dom, s.bg_spec, 1);
            } else if let Some(idx) = neg_index(val) {
                if let Some(t) = grid_str_at(idx) {
                    if let Some(j) = bg_spec_set(dom, s.bg_spec, 1, bg_text(dom, t)) {
                        s.bg_spec = j;
                    }
                }
            }
        }
        Prop::BgRepeat => {
            if let Val::None = val {
                s.bg_spec = bg_spec_clear(dom, s.bg_spec, 2);
            } else if let Some(idx) = neg_index(val) {
                if let Some(t) = grid_str_at(idx) {
                    if let Some(j) = bg_spec_set(dom, s.bg_spec, 2, bg_text(dom, t)) {
                        s.bg_spec = j;
                    }
                }
            }
        }
        // `text-overflow: ellipsis` (1) or clip (0).
        Prop::TextOverflow => match val {
            Val::Px(v) => s.text_overflow = v.clamp(0, 1) as u8,
            Val::None => s.text_overflow = 0,
            _ => {}
        },
        // `box-shadow`: raw text for web-image; `none` clears it.
        Prop::BoxShadow => match val {
            Val::None => s.box_shadow = Str::EMPTY,
            Val::Px(_) => {
                if let Some(idx) = neg_index(val) {
                    if let Some(t) = grid_str_at(idx) {
                        s.box_shadow = t;
                    }
                }
            }
            _ => {}
        },
        // Static transforms: the raw declaration text is kept verbatim and parsed
        // by the painter (which falls back to identity on anything unknown).
        Prop::Transform => match val {
            Val::None => s.tf = Str::EMPTY,
            Val::Px(_) => {
                if let Some(idx) = neg_index(val) {
                    if let Some(t) = grid_str_at(idx) {
                        unsafe {
                            TF_APPLIED += 1;
                        }
                        s.tf = t;
                    }
                }
            }
            _ => {}
        },
        // `transform-origin`: raw text, default 50% 50% when empty.
        Prop::TransformOrigin => match val {
            Val::None => s.tf_origin = Str::EMPTY,
            Val::Px(_) => {
                if let Some(idx) = neg_index(val) {
                    if let Some(t) = grid_str_at(idx) {
                        s.tf_origin = t;
                    }
                }
            }
            _ => {}
        },
        // `z-index` (auto is ignored).
        Prop::ZIndex => {
            if let Val::Px(v) = val {
                s.z_index = v;
            }
        }
        // Accepted-but-unconsumed properties: the audit counts them as known,
        // no style state is created for them.
        Prop::NoOp => {}
        // Grid tracks are kept as raw text; layout parses them.
        Prop::GridCols => match val {
            Val::None => s.grid_cols = Str::EMPTY,
            // Raw track text travels as a negative handle into `GRID_STRS`.
            Val::Px(_) => {
                if let Some(idx) = neg_index(val) {
                    if let Some(g) = grid_str_at(idx) {
                        s.grid_cols = g;
                    }
                }
            }
            _ => {}
        },
        // `grid-template-rows`: 1-based handle into `GRID_STRS`, low byte of
        // `Style.grid_rows` (the high byte holds the row gap).
        Prop::GridRows => match val {
            Val::None => s.grid_rows &= 0xFF00,
            Val::Px(_) => {
                if let Some(idx) = neg_index(val) {
                    let handle = (idx as u16).saturating_add(1) & 0x00FF;
                    s.grid_rows = (s.grid_rows & 0xFF00) | handle;
                }
            }
            _ => {}
        },
        // Grid item placement (`grid-column: span N`, `grid-column: 2 / span 3`).
        // Small integers, clamped; 0 means auto for both.
        Prop::GridColSpan => match val {
            Val::None => s.grid_col_span = 0,
            Val::Px(v) => s.grid_col_span = v.clamp(0, 64) as u8,
            _ => {}
        },
        Prop::GridColStart => match val {
            Val::None => s.grid_col_start = 0,
            Val::Px(v) => s.grid_col_start = v.clamp(0, 255) as u8,
            _ => {}
        },
        // `grid-template-areas`: the quoted rows as raw text (negative handle
        // into `GRID_STRS`, exactly like `grid_cols`).
        Prop::GridAreas => match val {
            Val::None => s.grid_areas = Str::EMPTY,
            Val::Px(_) => {
                if let Some(idx) = neg_index(val) {
                    if let Some(g) = grid_str_at(idx) {
                        s.grid_areas = g;
                    }
                }
            }
            _ => {}
        },
        // `grid-area: <name>`; the layout pass resolves it against the
        // container's area map.
        Prop::GridArea => match val {
            Val::None => s.grid_area = Str::EMPTY,
            Val::Px(_) => {
                if let Some(idx) = neg_index(val) {
                    if let Some(g) = grid_str_at(idx) {
                        s.grid_area = g;
                    }
                }
            }
            _ => {}
        },
        // Line placement, both components packed into one slot: each line is
        // biased by 64 so `-1` (the last line) survives, then 8 bits each.
        Prop::GridRowLines => match val {
            Val::None => {
                s.grid_row_line = 0;
                s.grid_row_line_end = 0;
            }
            Val::Px(v) => {
                let p = v as u16;
                s.grid_row_line = (p >> 8) as i16 - 64;
                s.grid_row_line_end = (p & 0xff) as i16 - 64;
            }
            _ => {}
        },
        Prop::GridColLines => match val {
            Val::None => {
                s.grid_col_line = 0;
                s.grid_col_line_end = 0;
            }
            Val::Px(v) => {
                let p = v as u16;
                s.grid_col_line = (p >> 8) as i16 - 64;
                s.grid_col_line_end = (p & 0xff) as i16 - 64;
            }
            _ => {}
        },
        Prop::BoxSizing => {
            if let Val::Px(v) = val {
                s.box_sizing = v.clamp(0, 1) as u8;
            }
        }
        Prop::Clear => {
            if let Val::Px(v) = val {
                s.clear = v.clamp(0, 3) as u8;
            }
        }
        Prop::AlignItems => {
            if let Val::Px(v) = val {
                s.align_items = v.clamp(0, 4) as u8;
            }
        }
        Prop::WordBreak => {
            if let Val::Px(v) = val {
                s.word_break = v.clamp(0, 2) as u8;
            }
        }
        Prop::FlexGrow => {
            if let Val::Px(v) = val {
                s.flex_grow = v.clamp(0, 255) as u8;
            }
        }
        Prop::FlexShrink => {
            if let Val::Px(v) = val {
                s.flex_shrink = v.clamp(0, 255) as u8;
            }
        }
        Prop::FlexBasis => match val {
            Val::Px(v) => s.flex_basis = v.clamp(0, 4096),
            Val::Em(v) => s.flex_basis = (fs as i32 * v as i32 / 100).clamp(0, 4096) as i16,
            // A percentage basis is stored as `-percent` so layout can resolve
            // it against the container's content width (which only layout
            // knows). Positive values stay px, 0 stays `auto`.
            Val::Pct(p) => {
                let pct = (p as i32).clamp(0, 4096);
                s.flex_basis = if pct > 0 { -(pct as i16) } else { 0 };
            }
            // `auto`/`content` keep the item at its own content size.
            _ => s.flex_basis = 0,
        },
        // Literal generated text, or an empty box for `content: ""`. Layout and
        // paint read it back through `css::grid_text`.
        Prop::Content => match val {
            Val::None => s.content = Str::EMPTY,
            Val::Px(_) => {
                if let Some(idx) = neg_index(val) {
                    if let Some(g) = grid_str_at(idx) {
                        s.content = g;
                    }
                }
            }
            _ => {}
        },
        // `border-spacing`: the larger of the two lengths, in px; web-layout
        // adds it between cells of a `border-collapse: separate` table.
        Prop::BorderSpacing => match val {
            Val::None => s.border_spacing = 0,
            _ => {
                if let Some(v) = len_px(val, fs, vw, vh) {
                    s.border_spacing = clamp_range(v, 0, 65_535) as i16;
                }
            }
        },
        // `table-layout: fixed` makes the first row decide the columns.
        Prop::TableLayout => match val {
            Val::Px(v) => s.table_layout = (v != 0) as u8,
            Val::Kw(k) => s.table_layout = (k == KW_FIXED) as u8,
            Val::None => s.table_layout = 0,
            _ => {}
        },
        // `vertical-align` keyword: baseline/top/middle/bottom. Lengths and
        // `sub`/`super` still go through `Style.valign`.
        Prop::VAlignKw => match val {
            Val::Px(v) => s.valign_kw = v.clamp(0, 3) as u8,
            Val::None => s.valign_kw = 0,
            _ => {}
        },
        // `object-fit` for replaced content; `contain` is the default so an
        // image never distorts unless the sheet asks for `fill`.
        Prop::ObjectFit => match val {
            Val::Px(v) => s.object_fit = v.clamp(0, 4) as u8,
            Val::None => s.object_fit = 1,
            _ => {}
        },
        // `object-position`: kept as the raw declared text (hundredths) and
        // split by the painter, exactly like `bg_spec`.
        Prop::ObjectPos => match val {
            Val::None => s.object_pos = Str::EMPTY,
            Val::Px(_) => {
                if let Some(idx) = neg_index(val) {
                    if let Some(t) = grid_str_at(idx) {
                        s.object_pos = t;
                    }
                }
            }
            _ => {}
        },
        // `opacity` as a 0..=255 alpha multiplier for paint.
        Prop::Opacity => match val {
            Val::Px(v) => s.opacity = v.clamp(0, 255) as u8,
            Val::None => s.opacity = 255,
            _ => {}
        },
        // `text-decoration-color`; 0 falls back to the text colour.
        Prop::DecoColor => match val {
            Val::Color(c) => s.deco_color = c,
            Val::Kw(k) if k == KW_NONE || k == KW_INITIAL => s.deco_color = 0,
            _ => {}
        },
        // Shorthands are expanded while parsing; they never reach this table.
        Prop::Margin | Prop::Padding | Prop::Unknown => {}
        // `transition-*`. The mask arrives as a bit set, durations and the
        // delay in whole milliseconds and the timing function as an id, all
        // through `Val::Px`, so specificity and `!important` are handled by
        // the cascade like every other property. The timeline in
        // `web::engine` is the only consumer.
        Prop::TransitionProperty => match val {
            Val::Px(v) => s.transition_mask = v.clamp(0, 31) as u8,
            Val::None => s.transition_mask = 0,
            _ => {}
        },
        Prop::TransitionDuration => match val {
            Val::Px(v) => s.transition_ms = v.clamp(0, 30_000) as u16,
            Val::None => s.transition_ms = 0,
            _ => {}
        },
        Prop::TransitionTimingFunction => match val {
            Val::Px(v) => s.transition_ease = v.clamp(0, 5) as u8,
            Val::None => s.transition_ease = 0,
            _ => {}
        },
        Prop::TransitionBez => match val {
            Val::Px(i) if i >= 0 && (i as usize) < unsafe { BEZ_N } => {
                // Stored 1-based so 0 keeps meaning "no curve".
                s.transition_bez = (i as u8) + 1;
            }
            Val::None => s.transition_bez = 0,
            _ => {}
        },
        Prop::TransitionDelay => match val {
            Val::Px(v) => s.transition_delay = v.clamp(0, 30_000) as u16,
            Val::None => s.transition_delay = 0,
            _ => {}
        },
    }
}

/// `true` for the `auto` keyword (used by the margin shorthand).
fn is_auto(val: Val) -> bool {
    matches!(val, Val::Kw(k) if k == KW_AUTO)
}

/// Resolve a length value to px against `fs` (the element's own font size) and
/// the viewport. `Pct` is deliberately not handled here: the containing block
/// width is only known to layout, so callers treat it as 0.
fn len_px(val: Val, fs: i16, vw: i32, vh: i32) -> Option<i32> {
    match val {
        Val::Px(v) => Some(v as i32),
        Val::Em(e) => Some((fs as i32 * e as i32) / 100),
        Val::Rem(r) => Some((rem_base().saturating_mul(r as i32)) / 100),
        Val::Vw(v) => Some((vw.saturating_mul(v as i32)) / 10000),
        Val::Vh(v) => Some((vh.saturating_mul(v as i32)) / 10000),
        Val::Vmin(v) => Some((vw.min(vh).saturating_mul(v as i32)) / 10000),
        Val::Vmax(v) => Some((vw.max(vh).saturating_mul(v as i32)) / 10000),
        _ => None,
    }
}

fn margin_left(s: &mut Style, val: Val, fs: i16, vw: i32, vh: i32) {
    if is_auto(val) {
        s.margin.l = 0;
        s.margin_auto |= 1;
    } else {
        s.margin_auto &= !1;
        s.margin.l = edge_px(val, -2048, fs, vw, vh);
    }
}

fn margin_right(s: &mut Style, val: Val, fs: i16, vw: i32, vh: i32) {
    if is_auto(val) {
        s.margin.r = 0;
        s.margin_auto |= 2;
    } else {
        s.margin_auto &= !2;
        s.margin.r = edge_px(val, -2048, fs, vw, vh);
    }
}

/// An explicit box width/height/max/min-width: auto, `none` and percentages
/// all clear to 0 (layout cannot resolve them at cascade time).
fn box_px(val: Val, fs: i16, vw: i32, vh: i32) -> i16 {
    match len_px(val, fs, vw, vh) {
        Some(v) => clamp_range(v, 0, 4096),
        None => 0,
    }
}

fn display_of(k: u8) -> Option<Display> {
    Some(match k {
        KW_NONE => Display::None,
        KW_BLOCK => Display::Block,
        KW_INLINE => Display::Inline,
        KW_INLINE_BLOCK => Display::InlineBlock,
        KW_LIST_ITEM => Display::ListItem,
        KW_TABLE | KW_TABLE_ROW_GROUP | KW_TABLE_HEADER_GROUP => Display::Block,
        KW_TABLE_ROW => Display::TableRow,
        KW_TABLE_CELL => Display::TableCell,
        // Flex containers are still block/inline-block boxes in layout; the
        // `Style::flex` flag carries the row-flow approximation.
        KW_FLEX => Display::Block,
        KW_INLINE_FLEX => Display::InlineBlock,
        // Grid containers stay block-level boxes; the tracks live in
        // `Style::grid_cols` and layout falls back to block flow when it
        // cannot parse them.
        KW_GRID | KW_INLINE_GRID => Display::Grid,
        _ => return None,
    })
}

fn edge_px(val: Val, min: i32, fs: i16, vw: i32, vh: i32) -> i16 {
    match len_px(val, fs, vw, vh) {
        Some(v) => clamp_range(v, min, 2048),
        None => 0,
    }
}

fn pad_px(val: Val, fs: i16, vw: i32, vh: i32) -> i16 {
    match len_px(val, fs, vw, vh) {
        Some(v) => clamp_range(v, 0, 2048),
        None => 0,
    }
}

/// Percentage padding, in hundredths of a percent, encoded as a negative
/// `Val::Px` (`56.25%` -> `-5626`). Layout is the only place that knows the
/// containing block width, so the cascade must not resolve it; positive px
/// stays untouched and `padding_side` routes the two apart.
const PAD_PCT_MAX: i32 = 30_000;

fn pad_len(tok: &[u8]) -> Option<Val> {
    let t = trim_bytes(tok);
    if t.is_empty() {
        return None;
    }
    if t[t.len() - 1] == b'%' {
        let (bp, used) = parse_num(&t[..t.len() - 1])?;
        if used != t.len() - 1 || bp < 0 {
            return None;
        }
        return Some(Val::Px(-((bp.min(PAD_PCT_MAX)) as i16) - 1));
    }
    match parse_len(t) {
        // Padding cannot be negative; clamp instead of treating `-5px` as a
        // percentage sentinel.
        Some(Val::Px(v)) if v < 0 => Some(Val::Px(0)),
        other => other,
    }
}

/// Apply one padding side: percentages fill `Style.padding_pct` and leave the
/// px edge at 0, px lengths fill the edge and clear the percentage slot.
fn padding_side(s: &mut Style, side: usize, val: Val, fs: i16, vw: i32, vh: i32) {
    if side >= 4 {
        return;
    }
    if let Val::Px(v) = val {
        if v <= -1 {
            let bp = (-(v as i32) - 1).clamp(0, PAD_PCT_MAX);
            s.padding_pct[side] = bp as i16;
            match side {
                0 => s.padding.t = 0,
                1 => s.padding.r = 0,
                2 => s.padding.b = 0,
                _ => s.padding.l = 0,
            }
            return;
        }
    }
    s.padding_pct[side] = 0;
    let px = pad_px(val, fs, vw, vh);
    match side {
        0 => s.padding.t = px,
        1 => s.padding.r = px,
        2 => s.padding.b = px,
        _ => s.padding.l = px,
    }
}

fn kw_border(k: u8) -> i16 {
    match k {
        KW_THIN => 1,
        KW_MEDIUM => 3,
        KW_THICK => 5,
        KW_NONE => 0,
        _ => 0,
    }
}

fn clamp_range(v: i32, lo: i32, hi: i32) -> i16 {
    if v < lo {
        lo as i16
    } else if v > hi {
        hi as i16
    } else {
        v as i16
    }
}

/// A percentage stored in a `u8` Style slot (0..=100).
fn clamp_u8(v: i16) -> u8 {
    if v < 0 {
        0
    } else if v > 100 {
        100
    } else {
        v as u8
    }
}

fn clamp_font(v: i32) -> i16 {
    clamp_range(v, 1, 200)
}

fn clamp_border(v: i32) -> i16 {
    clamp_range(v, 0, 64)
}

fn base_style() -> Style {
    let mut s = Style::EMPTY;
    s.color = 0x0000_0000;
    s.font_size = 16;
    s.display = Display::None;
    s
}

/// Style for a text run: the parent's inherited style, forced inline.
fn text_style(parent: Style) -> Style {
    let mut s = parent;
    s.display = if parent.display == Display::None {
        Display::None
    } else {
        Display::Inline
    };
    s.bg_alpha = 0;
    s.margin = Edges::ZERO;
    s.padding = Edges::ZERO;
    s.border = Edges::ZERO;
    s.radius = 0;
    s.indent = 0;
    s.width = 0;
    s.height = 0;
    s.max_width = 0;
    s.max_width_pct = 0;
    s.max_height = 0;
    s.max_height_pct = 0;
    s.min_width = 0;
    s.float = 0;
    s.margin_auto = 0;
    s
}

// ---------------------------------------------------------------------------
// Selector matching
// ---------------------------------------------------------------------------

fn match_selector(dom: &Dom, id: u16, sel: &Selector) -> bool {
    // Three- and four-compound selectors live in the long-selector side table;
    // their chain is matched exactly (never a truncated, broader suffix).
    if sel.chain != 0 {
        return chain_matches(dom, id, sel);
    }
    let node = *dom.node(id);
    if node.is_text {
        return false;
    }
    if !compound_matches(
        dom,
        id,
        &node,
        sel.tag,
        sel.id,
        &sel.classes,
        sel.nclass,
    ) {
        return false;
    }
    if !sel.has_parent {
        return true;
    }
    // `a + b` / `a ~ b`: relation is between siblings, not ancestors.
    if sel.anc_nclass & (ANCN_ADJ | ANCN_GEN) != 0 {
        return sibling_precedes(dom, id, sel);
    }
    let anc_nclass = sel.anc_nclass & ANCN_MASK;
    if sel.descendant {
        let mut p = node.parent;
        while p != NIL && (p as usize) < dom.count {
            let pn = *dom.node(p);
            if !pn.is_text
                && compound_matches(
                    dom,
                    p,
                    &pn,
                    sel.anc_tag,
                    sel.anc_id,
                    &sel.anc_classes,
                    anc_nclass,
                )
            {
                return true;
            }
            p = pn.parent;
        }
        false
    } else {
        let p = node.parent;
        if p == NIL || (p as usize) >= dom.count {
            return false;
        }
        let pn = *dom.node(p);
        !pn.is_text
            && compound_matches(
                dom,
                p,
                &pn,
                sel.anc_tag,
                sel.anc_id,
                &sel.anc_classes,
                anc_nclass,
            )
    }
}

/// `sel.anc_nclass` carries the class count in its low bits; the two high bits
/// are private markers for the sibling combinators (see `parse_selector`).
const ANCN_MASK: u8 = 0b0011_1111;
const ANCN_GEN: u8 = 0b0100_0000;
const ANCN_ADJ: u8 = 0b1000_0000;

/// True when some preceding element sibling of `id` matches the ancestor
/// compound; for `a + b` only the immediately preceding element counts.
fn sibling_precedes(dom: &Dom, id: u16, sel: &Selector) -> bool {
    let node = *dom.node(id);
    if node.parent == NIL || (node.parent as usize) >= dom.count {
        return false;
    }
    let adjacent = sel.anc_nclass & ANCN_ADJ != 0;
    let nclass = sel.anc_nclass & ANCN_MASK;
    let mut p = dom.node(node.parent).first;
    let mut prev = NIL;
    let mut guard = 0u16;
    while p != NIL && p != id && guard < 4096 {
        let pn = *dom.node(p);
        if !pn.is_text {
            prev = p;
        }
        p = pn.next;
        guard += 1;
    }
    if p != id {
        return false;
    }
    if adjacent {
        if prev == NIL {
            return false;
        }
        let pn = *dom.node(prev);
        return !pn.is_text
            && compound_matches(
                dom,
                prev,
                &pn,
                sel.anc_tag,
                sel.anc_id,
                &sel.anc_classes,
                nclass,
            );
    }
    // `a ~ b`: any earlier element sibling (not only the first one).
    let mut q = dom.node(node.parent).first;
    let mut g2 = 0u16;
    while q != NIL && q != id && g2 < 4096 {
        let qn = *dom.node(q);
        if !qn.is_text
            && compound_matches(
                dom,
                q,
                &qn,
                sel.anc_tag,
                sel.anc_id,
                &sel.anc_classes,
                nclass,
            )
        {
            return true;
        }
        q = qn.next;
        g2 += 1;
    }
    false
}

fn compound_matches(
    dom: &Dom,
    id: u16,
    node: &Node,
    tag: Tag,
    idv: Str,
    classes: &[Str; 6],
    nclass: u8,
) -> bool {
    if tag != Tag::Other && node.tag != tag {
        return false;
    }
    if !idv.is_empty() && !str_eq(dom, node.id, idv) {
        return false;
    }
    let n = ((nclass & ANCN_MASK) as usize).min(6);
    let mut k = 0usize;
    while k < n {
        if !token_matches(dom, id, node, classes[k]) {
            return false;
        }
        k += 1;
    }
    true
}

/// Matches one constraint token of a compound: an attribute test (`[...]`), a
/// pseudo-class (`:...`), a `:not(...)` or a plain class name.
fn token_matches(dom: &Dom, id: u16, node: &Node, tok: Str) -> bool {
    let entry = dom.bytes(tok);
    if entry.first() == Some(&b'[') {
        attr_sel_matches(dom, node, tok)
    } else if starts_ci(entry, b":not(") {
        not_sel_matches(dom, id, node, entry)
    } else if entry.first() == Some(&b':') {
        pseudo_sel_matches(dom, id, node, entry)
    } else {
        class_list_has(dom, node.class, tok)
    }
}

/// A compound of a long (three- or four-compound) selector chain. Long
/// selectors do not fit the two compounds a `Selector` carries inline, so they
/// live in `LONG_SELS` and are matched exactly instead of being truncated.
#[derive(Clone, Copy)]
struct ChainPart {
    tag: Tag,
    id: Str,
    tok_start: u16,
    tok_len: u8,
}

const CHAIN_PART_EMPTY: ChainPart = ChainPart {
    tag: Tag::Other,
    id: Str::EMPTY,
    tok_start: 0,
    tok_len: 0,
};

#[derive(Clone, Copy)]
struct LongSel {
    parts: [ChainPart; 4],
    /// `combs[k - 1]` joins `parts[k - 1]` and `parts[k]`; 1 = descendant,
    /// 2 = child, 3 = adjacent sibling, 4 = general sibling.
    combs: [u8; 3],
    nparts: u8,
}

const LONG_SEL_EMPTY: LongSel = LongSel {
    parts: [CHAIN_PART_EMPTY; 4],
    combs: [0u8; 3],
    nparts: 0,
};

/// Sized from the measured demand on the reference pages: the highest count
/// seen is 602 (`wiki_vr.htm`), so 2048 gives more than three times that. A
/// slot is about 68 bytes (~139 KiB) plus the 64 KiB token pool.
const LONG_SEL_CAP: usize = 2048;
/// Constraint tokens for the chain compounds (about 64 KiB). Running out skips
/// the rule, it never widens it.
const CHAIN_TOKEN_CAP: usize = 8192;
/// Enables three- and four-compound selectors through the long-selector table.
const CHAIN_ENABLED: bool = true;
static mut LONG_SELS: [LongSel; LONG_SEL_CAP] = [LONG_SEL_EMPTY; LONG_SEL_CAP];
static mut LONG_N: usize = 0;
/// Highest number of long selectors seen since the last `collect` reset.
static mut CHAIN_PEAK: usize = 0;
static mut CHAIN_TOKENS: [Str; CHAIN_TOKEN_CAP] = [Str::EMPTY; CHAIN_TOKEN_CAP];
static mut CHAIN_TOKEN_N: usize = 0;

/// Peak number of three- or four-compound selectors stored for one sheet.
/// A host harness can print this to confirm the table size headroom.
#[allow(dead_code)]
pub fn chain_peak() -> usize {
    unsafe { CHAIN_PEAK }
}

/// Host-harness probe: peak long-selector demand for the last parsed sheet.
#[no_mangle]
#[allow(dead_code)]
pub extern "C" fn kimi_test_chain_peak() -> usize {
    unsafe { CHAIN_PEAK }
}


fn chain_token(i: usize) -> Str {
    // SAFETY: all callers bounds-check against CHAIN_TOKEN_N / CHAIN_TOKEN_CAP.
    unsafe { core::ptr::read(core::ptr::addr_of!(CHAIN_TOKENS).cast::<Str>().add(i)) }
}

fn chain_sel(i: usize) -> LongSel {
    // SAFETY: all callers bounds-check against LONG_N / LONG_SEL_CAP.
    unsafe { core::ptr::read(core::ptr::addr_of!(LONG_SELS).cast::<LongSel>().add(i)) }
}

fn chain_len() -> usize {
    unsafe { LONG_N }
}

/// Clears the long-selector tables; called by `collect` for a fresh sheet.
fn reset_chain() {
    unsafe {
        LONG_N = 0;
        CHAIN_TOKEN_N = 0;
        CHAIN_PEAK = 0;
    }
}

/// True when the immediately preceding element sibling of `id` (skipping text)
/// exists and matches `part`.
fn chain_part_matches(dom: &Dom, id: u16, part: &ChainPart) -> bool {
    if (id as usize) >= dom.count {
        return false;
    }
    let node = *dom.node(id);
    if node.is_text {
        return false;
    }
    if part.tag != Tag::Other && node.tag != part.tag {
        return false;
    }
    if !part.id.is_empty() && !str_eq(dom, node.id, part.id) {
        return false;
    }
    let start = part.tok_start as usize;
    let n = part.tok_len as usize;
    if start.saturating_add(n) > CHAIN_TOKEN_CAP {
        return false;
    }
    let mut k = 0usize;
    while k < n {
        if !token_matches(dom, id, &node, chain_token(start + k)) {
            return false;
        }
        k += 1;
    }
    true
}

/// Matches `parts[0 ..= k]` with `parts[k]` on node `id`, right to left.
fn chain_matches_at(dom: &Dom, id: u16, ls: &LongSel, k: usize) -> bool {
    if k >= 4 || !chain_part_matches(dom, id, &ls.parts[k]) {
        return false;
    }
    if k == 0 {
        return true;
    }
    match ls.combs[k - 1] {
        1 => {
            // Descendant: any ancestor, with backtracking so `.a .b .c` can
            // retry an outer `.b` when an inner one fails the rest.
            let mut a = dom.node(id).parent;
            let mut g = 0u32;
            while a != NIL && (a as usize) < dom.count && g < 4096 {
                if chain_matches_at(dom, a, ls, k - 1) {
                    return true;
                }
                a = dom.node(a).parent;
                g += 1;
            }
            false
        }
        2 => {
            let p = dom.node(id).parent;
            p != NIL && (p as usize) < dom.count && chain_matches_at(dom, p, ls, k - 1)
        }
        3 => {
            let p = prev_element_sibling(dom, id);
            p != NIL && chain_matches_at(dom, p, ls, k - 1)
        }
        4 => {
            let mut p = prev_element_sibling(dom, id);
            let mut g = 0u32;
            while p != NIL && g < 4096 {
                if chain_matches_at(dom, p, ls, k - 1) {
                    return true;
                }
                p = prev_element_sibling(dom, p);
                g += 1;
            }
            false
        }
        _ => false,
    }
}

fn chain_matches(dom: &Dom, id: u16, sel: &Selector) -> bool {
    if sel.chain == 0 {
        return false;
    }
    let idx = sel.chain as usize - 1;
    if idx >= chain_len() {
        return false;
    }
    let ls = chain_sel(idx);
    let n = ls.nparts as usize;
    if n == 0 || n > 4 {
        return false;
    }
    chain_matches_at(dom, id, &ls, n - 1)
}

/// Last element sibling before `id`, or `NIL`.
fn prev_element_sibling(dom: &Dom, id: u16) -> u16 {
    let node = *dom.node(id);
    if node.parent == NIL || (node.parent as usize) >= dom.count {
        return NIL;
    }
    let mut p = dom.node(node.parent).first;
    let mut prev = NIL;
    let mut guard = 0u16;
    while p != NIL && p != id && guard < 4096 {
        let pn = *dom.node(p);
        if !pn.is_text {
            prev = p;
        }
        p = pn.next;
        guard += 1;
    }
    if p == id {
        prev
    } else {
        NIL
    }
}

/// Pseudo-classes that describe state this DOM cannot carry. They must never
/// match: `a:visited { color: grey }` would otherwise grey out every link.
fn is_never_pseudo(name: &[u8]) -> bool {
    const NEVER: [&[u8]; 29] = [
        b"visited",
        b"hover",
        b"target",
        b"disabled",
        b"invalid",
        b"valid",
        b"required",
        b"optional",
        b"placeholder-shown",
        b"read-only",
        b"read-write",
        b"default",
        b"indeterminate",
        b"fullscreen",
        b"popover-open",
        b"user-invalid",
        b"user-valid",
        b"autofill",
        b"open",
        // Shadow DOM and framework plumbing: these are not ordinary element
        // states and must not match in a flat document. Keeping them matching
        // let a single `:host { display: inline-flex }` rule restyle every
        // element on MDN.
        b"host",
        b"host-context",
        b"state",
        b"part",
        b"slotted",
        b"has-slotted",
        b"scope",
        b"target-within",
        b"local-link",
        b"active-view-transition",
    ];
    let mut k = 0usize;
    while k < NEVER.len() {
        if name.eq_ignore_ascii_case(NEVER[k]) {
            return true;
        }
        k += 1;
    }
    false
}

/// Match one pseudo-class token, stored as its raw source span `:name` or
/// `:name(arg)`.
fn pseudo_sel_matches(dom: &Dom, id: u16, node: &Node, tok: &[u8]) -> bool {
    if tok.len() < 2 || tok[0] != b':' {
        return false;
    }
    let mut i = 1usize;
    let ns = i;
    while i < tok.len() && tok[i] != b'(' {
        i += 1;
    }
    let name = &tok[ns..i];
    let mut arg: &[u8] = b"";
    if i < tok.len() && tok[i] == b'(' {
        let a0 = i + 1;
        let mut e = tok.len();
        if e > a0 && tok[e - 1] == b')' {
            e -= 1;
        }
        arg = &tok[a0..e];
    }
    if name.eq_ignore_ascii_case(b"where")
        || name.eq_ignore_ascii_case(b"is")
        || name.eq_ignore_ascii_case(b"matches")
    {
        // Functional selector lists: match when any argument compound matches.
        return list_sel_matches(dom, id, node, arg);
    }
    if name.eq_ignore_ascii_case(b"has") {
        return false;
    }
    if name.eq_ignore_ascii_case(b"link") || name.eq_ignore_ascii_case(b"any-link") {
        return node.tag == Tag::A && !node.href.is_empty();
    }
    if name.eq_ignore_ascii_case(b"root") {
        return node.tag == Tag::Html || node.parent == NIL;
    }
    if name.eq_ignore_ascii_case(b"checked") {
        return node.checked;
    }
    if name.eq_ignore_ascii_case(b"enabled") {
        return matches!(
            node.tag,
            Tag::Input | Tag::Button | Tag::Select | Tag::Textarea | Tag::Option
        );
    }
    if name.eq_ignore_ascii_case(b"empty") {
        return node.first == NIL;
    }
    if name.eq_ignore_ascii_case(b"defined") {
        // Every element a static document can hold is "defined": custom
        // elements only become undefined until script upgrades them, and this
        // engine never hides a tag waiting for JavaScript. Reporting false
        // here made `*:not(:defined) { display: none }` (Shreddit's resets)
        // hide the whole page.
        return true;
    }
    if name.eq_ignore_ascii_case(b"active") {
        // `:active` matches the pressed node and its ancestor chain (browsers
        // mark the link around the tapped text too).
        let active = unsafe { ACTIVE_NODE };
        return active != NIL && is_self_or_ancestor(dom, id, active);
    }
    if name.eq_ignore_ascii_case(b"focus") || name.eq_ignore_ascii_case(b"focus-visible") {
        let f = unsafe { FOCUS_NODE };
        return f != NIL && f == id;
    }
    if name.eq_ignore_ascii_case(b"focus-within") {
        let f = unsafe { FOCUS_NODE };
        return f != NIL && is_self_or_ancestor(dom, id, f);
    }
    if is_never_pseudo(name) {
        return false;
    }
    let of_type = name.eq_ignore_ascii_case(b"first-of-type")
        || name.eq_ignore_ascii_case(b"last-of-type")
        || name.eq_ignore_ascii_case(b"only-of-type")
        || name.eq_ignore_ascii_case(b"nth-of-type")
        || name.eq_ignore_ascii_case(b"nth-last-of-type");
    let (pos, count) = sibling_pos(dom, id, of_type);
    if name.eq_ignore_ascii_case(b"first-child") || name.eq_ignore_ascii_case(b"first-of-type") {
        return pos == 1;
    }
    if name.eq_ignore_ascii_case(b"last-child") || name.eq_ignore_ascii_case(b"last-of-type") {
        return count > 0 && pos == count;
    }
    if name.eq_ignore_ascii_case(b"only-child") || name.eq_ignore_ascii_case(b"only-of-type") {
        return count == 1;
    }
    if name.eq_ignore_ascii_case(b"nth-child") || name.eq_ignore_ascii_case(b"nth-of-type")
        || name.eq_ignore_ascii_case(b"nth-last-child")
        || name.eq_ignore_ascii_case(b"nth-last-of-type")
    {
        let from_end = name.eq_ignore_ascii_case(b"nth-last-child")
            || name.eq_ignore_ascii_case(b"nth-last-of-type");
        let p = if from_end { count - pos + 1 } else { pos };
        return nth_matches(arg, p);
    }
    // Any other pseudo-class is kept matching (zero specificity) rather than
    // silently dropping the whole rule.
    true
}

/// `:not(<simple>)`: matches when the simple selector argument does NOT match.
/// The argument subset mirrors a compound: a tag, `.class`, `#id`, `[attr]`
/// (presence only) and a single pseudo-class such as `:focus`.
fn not_sel_matches(dom: &Dom, id: u16, node: &Node, tok: &[u8]) -> bool {
    let arg = not_arg(tok);
    if arg.is_empty() {
        return false;
    }
    // A selector list is allowed inside `:not()` in CSS Selectors 4: the
    // negation matches when no argument matches.
    !list_sel_matches(dom, id, node, arg)
}

/// Extract the argument of `:not(...)` from its stored token.
fn not_arg(tok: &[u8]) -> &[u8] {
    let mut i = 0usize;
    while i < tok.len() && tok[i] != b'(' {
        i += 1;
    }
    if i >= tok.len() {
        return b"";
    }
    let a0 = i + 1;
    let mut e = tok.len();
    if e > a0 && tok[e - 1] == b')' {
        e -= 1;
    }
    if a0 <= e {
        trim_bytes(&tok[a0..e])
    } else {
        b""
    }
}

/// Match one simple selector (no combinators) against a node.
fn simple_sel_matches(dom: &Dom, id: u16, node: &Node, t: &[u8]) -> bool {
    let mut x = t;
    if !x.is_empty() && x[0] == b'*' {
        x = &x[1..];
    } else if !x.is_empty() && is_ident_start(x[0]) {
        let mut i = 0usize;
        while i < x.len() && is_ident_char(x[i]) {
            i += 1;
        }
        let tag = Tag::parse(&x[..i]);
        if tag == Tag::Other || node.tag != tag {
            return false;
        }
        x = &x[i..];
    }
    let mut i = 0usize;
    while i < x.len() {
        let c = x[i];
        if c == b'.' {
            i += 1;
            let st = i;
            while i < x.len() && is_ident_char(x[i]) {
                i += 1;
            }
            if i == st || !class_bytes_has(dom, node.class, &x[st..i]) {
                return false;
            }
        } else if c == b'#' {
            i += 1;
            let st = i;
            while i < x.len() && is_ident_char(x[i]) {
                i += 1;
            }
            if i == st {
                return false;
            }
            let nb = dom.bytes(node.id);
            if nb.is_empty() || nb != &x[st..i] {
                return false;
            }
        } else if c == b'[' {
            let st = i;
            let mut depth = 0i32;
            while i < x.len() {
                if x[i] == b'[' {
                    depth += 1;
                } else if x[i] == b']' {
                    depth -= 1;
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                    continue;
                }
                i += 1;
            }
            if !attr_bytes_present(node, &x[st..i]) {
                return false;
            }
        } else if c == b':' {
            let st = i;
            i += 1;
            if i < x.len() && x[i] == b':' {
                return false;
            }
            while i < x.len() && is_ident_char(x[i]) {
                i += 1;
            }
            if i < x.len() && x[i] == b'(' {
                let mut depth = 0i32;
                while i < x.len() {
                    if x[i] == b'(' {
                        depth += 1;
                    } else if x[i] == b')' {
                        depth -= 1;
                        i += 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    i += 1;
                }
            }
            if !pseudo_sel_matches(dom, id, node, &x[st..i]) {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

/// Selector-list argument of `:is()` / `:where()` / `:matches()`: matches when
/// any comma-separated part matches the node.
fn list_sel_matches(dom: &Dom, id: u16, node: &Node, arg: &[u8]) -> bool {
    let mut s = 0usize;
    let mut depth = 0i32;
    let mut i = 0usize;
    while i <= arg.len() {
        let at_end = i == arg.len();
        if !at_end {
            match arg[i] {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                _ => {}
            }
        }
        if at_end || (arg[i] == b',' && depth <= 0) {
            let seg = trim_bytes(&arg[s..i]);
            if !seg.is_empty() && simple_sel_matches(dom, id, node, seg) {
                return true;
            }
            s = i + 1;
        }
        i += 1;
    }
    false
}

/// Class presence without an arena `Str` (the argument is raw source bytes).
fn class_bytes_has(dom: &Dom, class: Str, name: &[u8]) -> bool {
    if name.is_empty() {
        return false;
    }
    let b = dom.bytes(class);
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && is_space_byte(b[i]) {
            i += 1;
        }
        let st = i;
        while i < b.len() && !is_space_byte(b[i]) {
            i += 1;
        }
        if i > st && b[st..i] == *name {
            return true;
        }
    }
    false
}

/// Attribute presence for the attributes the parser stores on `Node`.
/// Unknown attribute names report presence so `:not([unknown])` keeps the
/// conservative "does not match" behaviour of older builds.
fn attr_bytes_present(node: &Node, tok: &[u8]) -> bool {
    let mut s = 1usize;
    let mut e = tok.len();
    if e > s && tok[e - 1] == b']' {
        e -= 1;
    }
    while s < e && !is_ident_start(tok[s]) {
        s += 1;
    }
    let mut k = s;
    while k < e && (is_ident_char(tok[k]) || tok[k] == b'*') {
        k += 1;
    }
    let name = &tok[s..k];
    if name.is_empty() {
        return true;
    }
    // Operators (`=`, `~=`, `*=`) are not evaluated; the value part is ignored.
    if k < e && tok[k] == b'=' {
        return true;
    }
    if name.eq_ignore_ascii_case(b"id") {
        return !node.id.is_empty();
    }
    if name.eq_ignore_ascii_case(b"class") {
        return !node.class.is_empty();
    }
    if name.eq_ignore_ascii_case(b"style") {
        return !node.style.is_empty();
    }
    if name.eq_ignore_ascii_case(b"href") {
        return !node.href.is_empty();
    }
    if name.eq_ignore_ascii_case(b"src") {
        return !node.src.is_empty();
    }
    if name.eq_ignore_ascii_case(b"alt") {
        return !node.alt.is_empty();
    }
    if name.eq_ignore_ascii_case(b"name") {
        return !node.name.is_empty();
    }
    if name.eq_ignore_ascii_case(b"value") {
        return !node.value.is_empty();
    }
    if name.eq_ignore_ascii_case(b"type") {
        return !node.kind.is_empty();
    }
    if name.eq_ignore_ascii_case(b"width") {
        return node.width > 0;
    }
    if name.eq_ignore_ascii_case(b"height") {
        return node.height > 0;
    }
    if name.eq_ignore_ascii_case(b"checked") {
        return node.checked;
    }
    if name.eq_ignore_ascii_case(b"hidden") {
        return node.flags & FLAG_ATTR_HIDDEN != 0;
    }
    true
}

/// 1-based position among the element siblings and the sibling count. With
/// `same_tag` only siblings with the same tag are counted (`-of-type` forms).
fn sibling_pos(dom: &Dom, id: u16, same_tag: bool) -> (i32, i32) {
    let node = *dom.node(id);
    if node.parent == NIL || (node.parent as usize) >= dom.count {
        return (1, 1);
    }
    let parent = *dom.node(node.parent);
    let mut c = parent.first;
    let mut pos = 0i32;
    let mut count = 0i32;
    let mut guard = 0usize;
    while c != NIL && (c as usize) < dom.count && guard < 9100 {
        let sib = *dom.node(c);
        if !sib.is_text && (!same_tag || sib.tag == node.tag) {
            count = count.saturating_add(1);
            if c == id {
                pos = count;
            }
        }
        c = sib.next;
        guard += 1;
    }
    (pos, count)
}

/// `:nth-child(an+b)` argument match, with `odd`/`even`/plain integers.
fn nth_matches(expr: &[u8], pos: i32) -> bool {
    if pos < 1 || expr.is_empty() {
        return false;
    }
    let mut buf = [0u8; 16];
    let mut n = 0usize;
    let mut i = 0usize;
    while i < expr.len() && n < buf.len() {
        let ch = expr[i];
        if !is_space_byte(ch) {
            buf[n] = ch.to_ascii_lowercase();
            n += 1;
        }
        i += 1;
    }
    let b = &buf[..n];
    if b == b"odd" {
        return pos % 2 == 1;
    }
    if b == b"even" {
        return pos % 2 == 0;
    }
    let mut i = 0usize;
    let mut sign = 1i32;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        if b[i] == b'-' {
            sign = -1;
        }
        i += 1;
    }
    let mut a = 0i32;
    let mut saw_digit = false;
    while i < b.len() && b[i].is_ascii_digit() {
        a = a.saturating_mul(10).saturating_add((b[i] - b'0') as i32);
        saw_digit = true;
        i += 1;
    }
    if i < b.len() && b[i] == b'n' {
        i += 1;
        let av = if saw_digit { sign * a } else { sign };
        let mut bs = 1i32;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            if b[i] == b'-' {
                bs = -1;
            }
            i += 1;
        }
        let mut bb = 0i32;
        while i < b.len() && b[i].is_ascii_digit() {
            bb = bb.saturating_mul(10).saturating_add((b[i] - b'0') as i32);
            i += 1;
        }
        let off = bs * bb;
        if av == 0 {
            return pos == off;
        }
        let d = pos - off;
        return d % av == 0 && d / av >= 0;
    }
    if !saw_digit || i != b.len() {
        return false;
    }
    pos == sign * a
}

fn str_eq(dom: &Dom, a: Str, b: Str) -> bool {
    let ab = dom.bytes(a);
    let bb = dom.bytes(b);
    !bb.is_empty() && ab == bb
}

fn class_list_has(dom: &Dom, list: Str, want: Str) -> bool {
    let b = dom.bytes(list);
    let w = dom.bytes(want);
    if w.is_empty() {
        return false;
    }
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && is_space_byte(b[i]) {
            i += 1;
        }
        let s = i;
        while i < b.len() && !is_space_byte(b[i]) {
            i += 1;
        }
        if i > s && &b[s..i] == w {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Attribute selectors
// ---------------------------------------------------------------------------

/// Operators an attribute selector can carry.
const ATTR_EQ: u8 = 1;
const ATTR_INCLUDE: u8 = 2;
const ATTR_PREFIX: u8 = 3;
const ATTR_SUFFIX: u8 = 4;
const ATTR_SUBSTR: u8 = 5;
const ATTR_DASH: u8 = 6;

/// Match one attribute selector, stored as its raw source span `[a=v]`.
///
/// The attribute name is looked up through `attr_value`, which only knows the
/// attributes `html::apply_attrs` keeps; everything else counts as absent.
fn attr_sel_matches(dom: &Dom, node: &Node, sel: Str) -> bool {
    let b = dom.bytes(sel);
    if b.len() < 3 || b[0] != b'[' || b[b.len() - 1] != b']' {
        return false;
    }
    let body = &b[1..b.len() - 1];
    let mut i = 0usize;
    while i < body.len() && is_space_byte(body[i]) {
        i += 1;
    }
    let ns = i;
    while i < body.len() && (is_ident_char(body[i]) || body[i] == b':') {
        i += 1;
    }
    let name = &body[ns..i];
    if name.is_empty() {
        return false;
    }
    while i < body.len() && is_space_byte(body[i]) {
        i += 1;
    }
    let mut present = [0u8; 12];
    if i >= body.len() {
        // `[checked]`: presence only.
        return attr_value(dom, node, name, &mut present).is_some();
    }
    let op = if body[i] == b'=' {
        i += 1;
        ATTR_EQ
    } else if i + 1 < body.len() && body[i + 1] == b'=' {
        let op = match body[i] {
            b'~' => ATTR_INCLUDE,
            b'^' => ATTR_PREFIX,
            b'$' => ATTR_SUFFIX,
            b'*' => ATTR_SUBSTR,
            b'|' => ATTR_DASH,
            _ => return false,
        };
        i += 2;
        op
    } else {
        return false;
    };
    while i < body.len() && is_space_byte(body[i]) {
        i += 1;
    }
    let vs;
    let ve;
    let ci;
    if i < body.len() && (body[i] == b'"' || body[i] == b'\'') {
        let q = body[i];
        i += 1;
        vs = i;
        while i < body.len() && body[i] != q {
            i += 1;
        }
        ve = i;
        if i < body.len() {
            i += 1;
        }
        ci = attr_flag_ci(body, i);
    } else {
        vs = i;
        while i < body.len() && !is_space_byte(body[i]) {
            i += 1;
        }
        ve = i;
        ci = attr_flag_ci(body, i);
    }
    let want = &body[vs.min(ve)..ve];
    let mut buf = [0u8; 12];
    let hay = match attr_value(dom, node, name, &mut buf) {
        Some(v) => v,
        None => return false,
    };
    match op {
        ATTR_EQ => bytes_eq(hay, want, ci),
        ATTR_INCLUDE => list_has_ci(hay, want, ci),
        ATTR_PREFIX => hay.len() >= want.len() && bytes_eq(&hay[..want.len()], want, ci),
        ATTR_SUFFIX => {
            hay.len() >= want.len() && bytes_eq(&hay[hay.len() - want.len()..], want, ci)
        }
        ATTR_SUBSTR => bytes_contains(hay, want, ci),
        ATTR_DASH => {
            bytes_eq(hay, want, ci)
                || (hay.len() > want.len()
                    && hay[want.len()] == b'-'
                    && bytes_eq(&hay[..want.len()], want, ci))
        }
        _ => false,
    }
}

/// `true` when the text after the value is the ` i` case-insensitive flag.
fn attr_flag_ci(body: &[u8], mut i: usize) -> bool {
    while i < body.len() && is_space_byte(body[i]) {
        i += 1;
    }
    i < body.len() && (body[i] == b'i' || body[i] == b'I')
}

/// Value of one HTML attribute as bytes. Numeric `width`/`height` are written
/// into `buf` (the parser keeps them as numbers, not as source text).
fn attr_value<'a>(
    dom: &'a Dom,
    node: &Node,
    name: &[u8],
    buf: &'a mut [u8; 12],
) -> Option<&'a [u8]> {
    let text = |s: Str| -> Option<&'a [u8]> {
        let b = dom.bytes(s);
        if b.is_empty() {
            None
        } else {
            Some(b)
        }
    };
    if name.eq_ignore_ascii_case(b"id") {
        text(node.id)
    } else if name.eq_ignore_ascii_case(b"class") {
        text(node.class)
    } else if name.eq_ignore_ascii_case(b"style") {
        text(node.style)
    } else if name.eq_ignore_ascii_case(b"href") {
        text(node.href)
    } else if name.eq_ignore_ascii_case(b"src") {
        text(node.src)
    } else if name.eq_ignore_ascii_case(b"alt") {
        text(node.alt)
    } else if name.eq_ignore_ascii_case(b"name") {
        text(node.name)
    } else if name.eq_ignore_ascii_case(b"value") {
        text(node.value)
    } else if name.eq_ignore_ascii_case(b"type") || name.eq_ignore_ascii_case(b"rel") {
        text(node.kind)
    } else if name.eq_ignore_ascii_case(b"checked") {
        if node.checked {
            Some(b"checked")
        } else {
            None
        }
    } else if name.eq_ignore_ascii_case(b"width") {
        dim_text(node.width, node.hint_w_pct, buf)
    } else if name.eq_ignore_ascii_case(b"height") {
        dim_text(node.height, node.hint_h_pct, buf)
    } else {
        None
    }
}

/// Render a `width`/`height` attribute value into `buf` (`"840"`, `"50%"`).
fn dim_text<'a>(px: i16, pct: u8, buf: &'a mut [u8; 12]) -> Option<&'a [u8]> {
    let mut n = 0usize;
    if px > 0 {
        n = write_dec(buf, 0, px as u32);
    } else if pct > 0 {
        n = write_dec(buf, 0, pct as u32);
        if n < buf.len() {
            buf[n] = b'%';
            n += 1;
        }
    }
    if n == 0 {
        None
    } else {
        Some(&buf[..n])
    }
}

/// Write `v` in decimal at `buf[at..]`, returning the number of bytes used.
fn write_dec(buf: &mut [u8; 12], at: usize, v: u32) -> usize {
    let mut tmp = [0u8; 12];
    let mut k = 0usize;
    let mut x = v;
    loop {
        tmp[k] = b'0' + (x % 10) as u8;
        k += 1;
        x /= 10;
        if x == 0 || k >= tmp.len() {
            break;
        }
    }
    let mut n = 0usize;
    while k > 0 && at + n < buf.len() {
        k -= 1;
        buf[at + n] = tmp[k];
        n += 1;
    }
    n
}

fn bytes_eq(a: &[u8], b: &[u8], ci: bool) -> bool {
    if ci {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn list_has_ci(hay: &[u8], want: &[u8], ci: bool) -> bool {
    if want.is_empty() {
        return false;
    }
    let mut i = 0usize;
    while i < hay.len() {
        while i < hay.len() && is_space_byte(hay[i]) {
            i += 1;
        }
        let s = i;
        while i < hay.len() && !is_space_byte(hay[i]) {
            i += 1;
        }
        if i > s && bytes_eq(&hay[s..i], want, ci) {
            return true;
        }
    }
    false
}

fn bytes_contains(hay: &[u8], want: &[u8], ci: bool) -> bool {
    if want.is_empty() || want.len() > hay.len() {
        return false;
    }
    let mut i = 0usize;
    while i + want.len() <= hay.len() {
        if bytes_eq(&hay[i..i + want.len()], want, ci) {
            return true;
        }
        i += 1;
    }
    false
}

// ---------------------------------------------------------------------------
// Stylesheet parsing
// ---------------------------------------------------------------------------

fn parse_stylesheet(src: &[u8], base: u32, sheet: &mut Sheet, order: &mut u16) {
    parse_rule_list(src, base, 0, src.len(), Str::EMPTY, sheet, order, 0);
}

/// Parse the rules in `src[from..to]`.
///
/// `media` is the prelude of the enclosing `@media` block (empty outside a
/// media block). Rules keep it verbatim so the cascade can re-evaluate it
/// against the real content window on every compute: a browser flips those
/// rules when the window resizes, and parsing happens only once.
fn parse_rule_list(
    src: &[u8],
    base: u32,
    mut i: usize,
    to: usize,
    media: Str,
    sheet: &mut Sheet,
    order: &mut u16,
    depth: u8,
) {
    let to = to.min(src.len());
    while i < to {
        i = skip_ws_comments(src, i);
        if i >= to {
            break;
        }
        let c = src[i];
        if c == b'}' || c == b';' {
            i += 1;
            continue;
        }
        if c == b'@' {
            i = parse_at_rule(src, base, i, to, media, sheet, order, depth);
            continue;
        }
        // Selector list up to `{`.
        let sel_start = i;
        let mut j = i;
        let mut found = false;
        while j < to {
            let ch = src[j];
            if ch == b'{' {
                found = true;
                break;
            }
            if ch == b';' || ch == b'}' {
                break;
            }
            j += 1;
        }
        if !found {
            i = if j < to { j + 1 } else { to };
            continue;
        }
        let sel_end = j;
        i = j + 1;
        let mut decls = [Decl::EMPTY; MAX_DECLS];
        let (nd, next) = parse_decls(src, base, i, &mut decls, 0);
        i = next;
        if nd == 0 {
            continue;
        }
        emit_rules(src, base, sel_start, sel_end, &decls, nd, media, sheet, order);
    }
}

/// Handle an at-rule: recurse into `@media`/`@supports` bodies, skip every
/// other at-rule block (`@font-face`, `@keyframes`, `@page`, `@import`, ...).
fn parse_at_rule(
    src: &[u8],
    base: u32,
    i: usize,
    to: usize,
    media: Str,
    sheet: &mut Sheet,
    order: &mut u16,
    depth: u8,
) -> usize {
    let mut j = i + 1;
    while j < to && (src[j].is_ascii_alphanumeric() || src[j] == b'-' || src[j] == b'_') {
        j += 1;
    }
    let name_end = j;
    let name = &src[i + 1..name_end];
    // Prelude up to `{` or `;`, quote/paren aware.
    let mut k = j;
    let mut q = 0u8;
    let mut parens = 0i32;
    while k < to {
        let c = src[k];
        if q != 0 {
            if c == q {
                q = 0;
            }
        } else if c == b'"' || c == b'\'' {
            q = c;
        } else if c == b'/' && k + 1 < to && src[k + 1] == b'*' {
            k = skip_comment(src, k);
            continue;
        } else if c == b'(' {
            parens += 1;
        } else if c == b')' {
            if parens > 0 {
                parens -= 1;
            }
        } else if c == b'{' {
            break;
        } else if c == b';' {
            return k + 1;
        }
        k += 1;
    }
    if k >= to || src[k] != b'{' {
        return to;
    }
    let after = skip_block(src, k);
    let body_end = if after > k + 1 { after - 1 } else { to };
    if name.eq_ignore_ascii_case(b"media") && depth < 4 {
        // Only one prelude fits in a `Rule`, and keeping the outer condition
        // would broaden a nested rule. Drop nested media blocks instead of
        // widening them.
        if media.len != 0 {
            return after;
        }
        let (pa, pb) = trim_range(src, name_end, k);
        let cond = if pb > pa {
            Str {
                off: base + pa as u32,
                len: (pb - pa) as u32,
            }
        } else {
            Str::EMPTY
        };
        parse_rule_list(src, base, k + 1, body_end, cond, sheet, order, depth + 1);
        return after;
    }
    if name.eq_ignore_ascii_case(b"supports") && depth < 4 {
        // Feature queries decide whether a block applies at all -- MDN wraps
        // its grid layout in `@supports (display: grid)`. Include the body only
        // when the condition is one we can satisfy with the real parser.
        if supports_eval(src, name_end, k) {
            parse_rule_list(src, base, k + 1, body_end, media, sheet, order, depth + 1);
        }
        return after;
    }
    after
}

// ---------------------------------------------------------------------------
// @supports feature queries
// ---------------------------------------------------------------------------

/// Does `src[i..]` start with the whole word `w` (ASCII case-insensitive) and
/// end at a non-identifier boundary before `e`?
fn word_at(src: &[u8], i: usize, e: usize, w: &[u8]) -> bool {
    let n = w.len();
    if i + n > e {
        return false;
    }
    if !src[i..i + n].eq_ignore_ascii_case(w) {
        return false;
    }
    let before_ok = i == 0 || !is_ident_char(src[i - 1]);
    let after_ok = i + n >= e || !is_ident_char(src[i + n]);
    before_ok && after_ok
}

/// Case-insensitive substring search for ASCII needles.
fn contains_fold(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    let mut i = 0usize;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            return true;
        }
        i += 1;
    }
    false
}

/// Index of the first `:` outside parentheses/brackets in `src[s..e]`.
fn top_colon_idx(src: &[u8], s: usize, e: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = s;
    while i < e {
        match src[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = (depth - 1).max(0),
            b':' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Skip spaces and `/* ... */` comments in `src[i..e]`, returning the first
/// index that is neither.
fn supports_skip_ws(src: &[u8], mut i: usize, e: usize) -> usize {
    while i < e {
        if is_space_byte(src[i]) {
            i += 1;
        } else if src[i] == b'/' && i + 1 < e && src[i + 1] == b'*' {
            let next = skip_comment(src, i);
            if next <= i {
                return e;
            }
            i = next.min(e);
        } else {
            break;
        }
    }
    i
}

/// Trim spaces and comments from both ends of `src[s..e]`. Comments are
/// legal between the operands of an `@supports` condition, so both the
/// scanner and the operand trimmer have to look through them.
fn trim_supports(src: &[u8], s: usize, e: usize) -> (usize, usize) {
    let e = e.min(src.len());
    let mut a = s.min(e);
    a = supports_skip_ws(src, a, e);
    let mut b = e;
    loop {
        if b <= a {
            break;
        }
        if is_space_byte(src[b - 1]) {
            b -= 1;
            continue;
        }
        if b >= a + 4 && src[b - 2] == b'*' && src[b - 1] == b'/' {
            let mut j = b - 2;
            let mut found = false;
            while j >= a + 1 {
                if src[j - 1] == b'/' && src[j] == b'*' {
                    b = j - 1;
                    found = true;
                    break;
                }
                j -= 1;
            }
            if found {
                continue;
            }
        }
        break;
    }
    (a, b)
}

/// One `@supports` feature test, e.g. `(display: grid)`.
fn supports_feature(src: &[u8], name_s: usize, name_e: usize, val_s: usize, val_e: usize) -> bool {
    let (a, b) = trim_supports(src, name_s, name_e);
    if b <= a {
        return false;
    }
    let name = &src[a..b];
    if prop_for_name(name) == Prop::Unknown {
        return false;
    }
    let (va, vb) = trim_supports(src, val_s, val_e);
    if vb <= va {
        // `(display)` tests the property alone.
        return true;
    }
    let value = &src[va..vb];
    // Values built on functions the engine does not implement must test false,
    // otherwise we would apply blocks written for a richer renderer.
    const UNSUPPORTED: [&[u8]; 14] = [
        b"color-mix(",
        b"light-dark(",
        b"oklch(",
        b"oklab(",
        b"lch(",
        b"lab(",
        b"env(",
        b"anchor(",
        b"anchor-size(",
        b"attr(",
        b"image-set(",
        b"cross-fade(",
        b"paint(",
        b"element(",
    ];
    let mut k = 0usize;
    while k < UNSUPPORTED.len() {
        if contains_fold(value, UNSUPPORTED[k]) {
            return false;
        }
        k += 1;
    }
    // Accept the feature when the real declaration parser stores a value for it.
    let mut probe = Cascade::new();
    parse_declaration(name, value, 1, 0, false, NO_BASE, &mut probe);
    probe.any()
}

/// A single operand of an `and`/`or` chain.
///
/// The operand may be wrapped in any number of parentheses and prefixed with
/// `not` at any of those levels (`(not (display: x))`, `((not (display: x)))`),
/// so negation and unwrapping are decided in a loop: each unwrap exposes the
/// next operand, including a leading `not`.
fn supports_atom(src: &[u8], s0: usize, e0: usize) -> bool {
    let (mut a, mut b) = trim_supports(src, s0, e0);
    loop {
        if b <= a {
            return false;
        }
        if word_at(src, a, b, b"not") {
            let k = supports_skip_ws(src, a + 3, b);
            return !supports_atom(src, k, b);
        }
        if src[a] != b'(' {
            break;
        }
        // Strip one pair of parentheses that wraps the whole operand.
        let mut depth = 0i32;
        let mut k = a;
        let mut close = usize::MAX;
        while k < b {
            if src[k] == b'(' {
                depth += 1;
            } else if src[k] == b')' {
                depth -= 1;
                if depth == 0 {
                    close = k;
                    break;
                }
            }
            k += 1;
        }
        if close == usize::MAX || close + 1 != b {
            break;
        }
        let (a2, b2) = trim_supports(src, a + 1, close);
        a = a2;
        b = b2;
    }
    if let Some(ci) = top_colon_idx(src, a, b) {
        return supports_feature(src, a, ci, ci + 1, b);
    }
    // A bare property name, or a nested condition without its own parentheses.
    let bare = &src[a..b];
    if prop_for_name(bare) != Prop::Unknown {
        return true;
    }
    // Only recurse into the boolean evaluator when the operand really holds a
    // top-level `and`/`or`. Calling it unconditionally sends this same range
    // straight back here (supports_eval -> supports_and_list -> here), which
    // used to recurse until the stack ran out on atoms such as
    // `(font-tech(color-COLRv1))` or `selector(:has(a))`.
    if !has_top_level_bool_word(src, a, b) {
        return false;
    }
    supports_eval(src, a, b)
}

/// Whether `[s, e)` has an `and` or `or` keyword outside any brackets.
fn has_top_level_bool_word(src: &[u8], s: usize, e: usize) -> bool {
    let mut i = s;
    let mut depth = 0i32;
    while i < e {
        if src[i] == b'/' && i + 1 < e && src[i + 1] == b'*' {
            i = skip_comment(src, i).min(e);
            continue;
        }
        match src[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = (depth - 1).max(0),
            _ => {}
        }
        if depth == 0 && (word_at(src, i, e, b"and") || word_at(src, i, e, b"or")) {
            return true;
        }
        i += 1;
    }
    false
}

/// `and` binds tighter than `or`.
fn supports_and_list(src: &[u8], s0: usize, e0: usize) -> bool {
    let (s, e) = trim_supports(src, s0, e0);
    if e <= s {
        return false;
    }
    let mut start = s;
    let mut i = s;
    let mut depth = 0i32;
    while i < e {
        if src[i] == b'/' && i + 1 < e && src[i + 1] == b'*' {
            i = skip_comment(src, i).min(e);
            continue;
        }
        match src[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = (depth - 1).max(0),
            _ => {}
        }
        if depth == 0 && word_at(src, i, e, b"and") {
            if !supports_atom(src, start, i) {
                return false;
            }
            start = i + 3;
            i = start;
            continue;
        }
        i += 1;
    }
    supports_atom(src, start, e)
}

/// Evaluate an `@supports` prelude.
fn supports_eval(src: &[u8], s0: usize, e0: usize) -> bool {
    let (s, e) = trim_supports(src, s0, e0);
    if e <= s {
        return false;
    }
    let mut start = s;
    let mut i = s;
    let mut depth = 0i32;
    while i < e {
        if src[i] == b'/' && i + 1 < e && src[i + 1] == b'*' {
            i = skip_comment(src, i).min(e);
            continue;
        }
        match src[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = (depth - 1).max(0),
            _ => {}
        }
        if depth == 0 && word_at(src, i, e, b"or") {
            if supports_and_list(src, start, i) {
                return true;
            }
            start = i + 2;
            i = start;
            continue;
        }
        i += 1;
    }
    supports_and_list(src, start, e)
}

fn emit_rules(
    src: &[u8],
    base: u32,
    s0: usize,
    e0: usize,
    decls: &[Decl; MAX_DECLS],
    nd: usize,
    media: Str,
    sheet: &mut Sheet,
    order: &mut u16,
) {
    let mut s = s0;
    while s <= e0 {
        let mut e = s;
        let mut depth = 0i32;
        let mut q = 0u8;
        while e < e0 {
            let c = src[e];
            if q != 0 {
                if c == q {
                    q = 0;
                }
            } else if c == b'"' || c == b'\'' {
                q = c;
            } else if c == b'(' {
                depth += 1;
            } else if c == b')' {
                if depth > 0 {
                    depth -= 1;
                }
            } else if c == b',' && depth == 0 {
                break;
            }
            e += 1;
        }
        let (a, b) = trim_range(src, s, e);
        if b > a {
            if let Some(sel) = parse_selector(src, base, a, b) {
                // A rule holds at most RULE_DECLS declarations, so rules with
                // many longhands (e.g. padding: a b c d after font:) continue
                // in extra rules with the same selector and order. That keeps
                // every declaration instead of silently dropping the tail.
                let mut off = 0usize;
                while off < nd && sheet.count < MAX_RULES {
                    let take = if nd - off > RULE_DECLS { RULE_DECLS } else { nd - off };
                    let mut rule = Rule {
                        sel,
                        decls: [Decl::EMPTY; RULE_DECLS],
                        ndecl: take as u8,
                        order: *order,
                        media,
                    };
                    let mut k = 0usize;
                    while k < take {
                        rule.decls[k] = decls[off + k];
                        k += 1;
                    }
                    sheet.rules[sheet.count] = rule;
                    sheet.count += 1;
                    off += take;
                }
            }
            *order = order.saturating_add(1);
        }
        s = e + 1;
    }
}

/// Parse `name: value; ...` declarations starting at `i`. Returns the new
/// declaration count and the index after the closing `}`.
fn parse_decls(
    src: &[u8],
    base: u32,
    mut i: usize,
    decls: &mut [Decl; MAX_DECLS],
    mut n: usize,
) -> (usize, usize) {
    loop {
        i = skip_ws_comments(src, i);
        if i >= src.len() {
            return (n, i);
        }
        let c = src[i];
        if c == b'}' {
            return (n, i + 1);
        }
        if c == b';' {
            i += 1;
            continue;
        }
        let ps = i;
        let mut j = i;
        while j < src.len() && src[j] != b':' && src[j] != b'}' && src[j] != b';' {
            j += 1;
        }
        if j >= src.len() || src[j] != b':' {
            i = j;
            if i < src.len() && src[i] == b';' {
                i += 1;
            }
            continue;
        }
        let (ps, pe) = trim_range(src, ps, j);
        j += 1;
        let vs = j;
        let mut depth = 0i32;
        let mut q = 0u8;
        while j < src.len() {
            let ch = src[j];
            if q != 0 {
                if ch == q {
                    q = 0;
                }
            } else if ch == b'"' || ch == b'\'' {
                q = ch;
            } else if ch == b'(' {
                depth += 1;
            } else if ch == b')' {
                if depth > 0 {
                    depth -= 1;
                }
            } else if depth == 0 && (ch == b';' || ch == b'}') {
                break;
            }
            j += 1;
        }
        let (vs, ve) = trim_range(src, vs, j);
        let raw_end = ve;
        let (vs, ve) = strip_important(src, vs, ve);
        if pe > ps && ve > vs {
            let important = ve != raw_end;
            // Custom properties and values containing `var()` cannot be typed
            // yet: keep the raw text in the side table and let the cascade
            // resolve them per node with the element's custom-property chain.
            if is_custom_name(&src[ps..pe]) || contains_var(&src[vs..ve]) {
                if n < MAX_DECLS {
                    let name = Str {
                        off: base + ps as u32,
                        len: (pe - ps) as u32,
                    };
                    let value = Str {
                        off: base + vs as u32,
                        len: (ve - vs) as u32,
                    };
                    if let Some(idx) = push_raw_decl(name, value, important) {
                        decls[n] = Decl {
                            prop: Prop::Unknown,
                            val: Val::Px(-(idx as i16) - 1),
                            important,
                        };
                        n += 1;
                    }
                }
            } else {
                let mut tmp = Cascade::new();
                parse_declaration(&src[ps..pe], &src[vs..ve], 0, 0, important, value_base(base, vs), &mut tmp);
                for &p in ALL_PROPS.iter() {
                    let k = p as usize;
                    if k < NPROPS && tmp.has[k] && n < MAX_DECLS {
                        decls[n] = Decl { prop: p, val: tmp.vals[k], important };
                        n += 1;
                    }
                }
                // Visibility-only declarations ride along as Unknown + encoded Px;
                // compute re-derives the channel and applies the node context.
                let mut ch = 0usize;
                while ch < NHIDE {
                    let h = tmp.hide[ch];
                    if h.set && n < MAX_DECLS {
                        decls[n] = Decl {
                            prop: Prop::Unknown,
                            val: Val::Px(HIDE_BASE + (ch as i16) * 4 + h.kind as i16),
                            important,
                        };
                        n += 1;
                    }
                    ch += 1;
                }
                // `list-style-position` lives in its own cascade slot, so it needs
                // its own carrier to reach the rule list.
                if tmp.listpos.set && n < MAX_DECLS {
                    decls[n] = Decl {
                        prop: Prop::Unknown,
                        val: Val::Px(LISTPOS_BASE + tmp.listpos.kind as i16),
                        important,
                    };
                    n += 1;
                }
                // Same treatment for the channels without a `Prop` slot.
                if tmp.pointer.set && n < MAX_DECLS {
                    decls[n] = Decl {
                        prop: Prop::Unknown,
                        val: Val::Px(POINTER_BASE + tmp.pointer.kind as i16),
                        important,
                    };
                    n += 1;
                }
                if tmp.cursor.set && n < MAX_DECLS {
                    decls[n] = Decl {
                        prop: Prop::Unknown,
                        val: Val::Px(CURSOR_BASE + tmp.cursor.kind as i16),
                        important,
                    };
                    n += 1;
                }
                if tmp.collapse.set && n < MAX_DECLS {
                    decls[n] = Decl {
                        prop: Prop::Unknown,
                        val: Val::Px(COLLAPSE_BASE + tmp.collapse.kind as i16),
                        important,
                    };
                    n += 1;
                }
                if tmp.valign.set && n < MAX_DECLS {
                    decls[n] = Decl {
                        prop: Prop::Unknown,
                        val: Val::Px(valign_carrier(tmp.valign.val)),
                        important,
                    };
                    n += 1;
                }
            }
        }
        i = j;
        if i < src.len() && src[i] == b';' {
            i += 1;
        }
        if i < src.len() && src[i] == b'}' {
            return (n, i + 1);
        }
    }
}

/// Parse an inline `prop: value;` list into `casc` (no braces).
fn parse_inline(src: &[u8], base: u32, casc: &mut Cascade) {
    let mut i = 0usize;
    let mut order: u16 = 0;
    while i < src.len() {
        i = skip_ws_comments(src, i);
        if i >= src.len() {
            break;
        }
        if src[i] == b';' || src[i] == b'}' {
            i += 1;
            continue;
        }
        let ps = i;
        let mut j = i;
        while j < src.len() && src[j] != b':' && src[j] != b';' && src[j] != b'}' {
            j += 1;
        }
        if j >= src.len() || src[j] != b':' {
            i = j;
            if i < src.len() {
                i += 1;
            }
            continue;
        }
        let (ps, pe) = trim_range(src, ps, j);
        j += 1;
        let vs = j;
        let mut depth = 0i32;
        let mut q = 0u8;
        while j < src.len() {
            let ch = src[j];
            if q != 0 {
                if ch == q {
                    q = 0;
                }
            } else if ch == b'"' || ch == b'\'' {
                q = ch;
            } else if ch == b'(' {
                depth += 1;
            } else if ch == b')' {
                if depth > 0 {
                    depth -= 1;
                }
            } else if depth == 0 && (ch == b';' || ch == b'}') {
                break;
            }
            j += 1;
        }
        let (vs, ve) = trim_range(src, vs, j);
        let raw_end = ve;
        let (vs, ve) = strip_important(src, vs, ve);
        if pe > ps && ve > vs {
            let important = ve != raw_end;
            parse_declaration(&src[ps..pe], &src[vs..ve], 1, order, important, value_base(base, vs), casc);
            order = order.saturating_add(1);
        }
        i = j;
        if i < src.len() && src[i] == b';' {
            i += 1;
        }
    }
}

// ---------------------------------------------------------------------------
// Visibility-only declarations
// ---------------------------------------------------------------------------

/// Parse one declaration that decides whether the box is painted at all.
/// Returns `(channel, kind)`: `HIDE_OFF` explicitly turns hiding back on (an
/// author `visibility: visible`, `opacity: .5`, `transform: rotate(...)`), so
/// the caller must record it rather than skip it.
fn parse_hide(name: &[u8], value: &[u8]) -> Option<(usize, u8)> {
    if name.eq_ignore_ascii_case(b"visibility") {
        let t = trim_bytes(value);
        if t.eq_ignore_ascii_case(b"hidden") || t.eq_ignore_ascii_case(b"collapse") {
            return Some((HIDE_VIS, HIDE_ON));
        }
        if t.eq_ignore_ascii_case(b"visible") {
            return Some((HIDE_VIS, HIDE_OFF));
        }
        return None;
    }
    if name.eq_ignore_ascii_case(b"opacity") {
        let t = trim_bytes(value);
        if t.is_empty() {
            return None;
        }
        let (h, used) = parse_num(t)?;
        let tail = trim_bytes(&t[used..]);
        if !tail.is_empty() && tail != b"%" {
            return None;
        }
        // Only a literal zero makes the box invisible.
        return Some((HIDE_OPACITY, if h == 0 { HIDE_ON } else { HIDE_OFF }));
    }
    if name.eq_ignore_ascii_case(b"transform") {
        // Recorded by `parse_declaration` directly (it must also reach the
        // real cascade for the painter), so `parse_hide` does not consume it.
        return None;
    }
    if name.eq_ignore_ascii_case(b"left")
        || name.eq_ignore_ascii_case(b"right")
        || name.eq_ignore_ascii_case(b"top")
        || name.eq_ignore_ascii_case(b"bottom")
    {
        // Only the off-canvas trick (`left: -9999px`) is a visibility hint.
        // An ordinary offset MUST fall through to `Prop::Left`/`Right`/... or
        // absolutely positioned boxes would never move (layout bug report).
        if far_offset_value(value) == HIDE_ON {
            return Some((HIDE_OFFSET, HIDE_ON));
        }
        return None;
    }
    if name.eq_ignore_ascii_case(b"text-indent") {
        return Some((HIDE_INDENT, far_offset_value(value)));
    }
    // `clip` / `clip-path` that leave an empty rectangle paint nothing: this is
    // the classic "screen reader only" pattern
    // (`position:absolute; clip:rect(1px,1px,1px,1px)`), so the box is hidden
    // exactly like `visibility: hidden`.
    if name.eq_ignore_ascii_case(b"clip") {
        let t = trim_bytes(value);
        if t.is_empty() || t.eq_ignore_ascii_case(b"auto") {
            return Some((HIDE_CLIP, HIDE_OFF));
        }
        let hidden = starts_ci(t, b"rect(") && clip_rect_empty(t);
        return Some((HIDE_CLIP, if hidden { HIDE_ON } else { HIDE_OFF }));
    }
    if name.eq_ignore_ascii_case(b"clip-path") {
        let t = trim_bytes(value);
        if t.eq_ignore_ascii_case(b"none") {
            return Some((HIDE_CLIP, HIDE_OFF));
        }
        let hidden = starts_ci(t, b"inset(") && clip_inset_empty(t);
        return Some((HIDE_CLIP, if hidden { HIDE_ON } else { HIDE_OFF }));
    }
    None
}

/// `rect(top, right, bottom, left)`: true when the rectangle is empty
/// (`top >= bottom` or `left >= right`) or only a single pixel wide/tall.
/// `auto` sides stay unconstrained.
fn clip_rect_empty(value: &[u8]) -> bool {
    let a0 = 5usize;
    let mut e = value.len();
    while e > a0 && value[e - 1] != b')' {
        e -= 1;
    }
    let mut nums = [-1i32; 4];
    let mut n = 0usize;
    let mut i = a0;
    while i < e && n < 4 {
        while i < e && (is_space_byte(value[i]) || value[i] == b',') {
            i += 1;
        }
        if i >= e {
            break;
        }
        if starts_ci(&value[i..], b"auto") {
            nums[n] = -1;
            n += 1;
            i += 4;
            continue;
        }
        let (h, used) = match parse_num(&value[i..e]) {
            Some(v) => v,
            None => break,
        };
        nums[n] = h / 100;
        n += 1;
        i += used;
        // Skip the unit suffix.
        while i < e && (value[i] == b'%' || value[i].is_ascii_alphabetic()) {
            i += 1;
        }
    }
    if n == 0 {
        return false;
    }
    let top = if nums[0] >= 0 { nums[0] } else { -1 };
    let right = if n > 1 && nums[1] >= 0 { nums[1] } else { -1 };
    let bottom = if n > 2 && nums[2] >= 0 { nums[2] } else { -1 };
    let left = if n > 3 && nums[3] >= 0 { nums[3] } else { -1 };
    // An empty rectangle paints nothing. A ONE-pixel rectangle is the
    // classic "visually hidden" idiom (`clip: rect(1px,1px,1px,1px)`), so a
    // width or height of at most one pixel is hidden as well.
    if top >= 0 && bottom >= 0 && bottom.saturating_sub(top) <= 1 {
        return true;
    }
    if left >= 0 && right >= 0 && right.saturating_sub(left) <= 1 {
        return true;
    }
    false
}

/// `inset(50%)` (and anything that collapses both axes) hides the box.
fn clip_inset_empty(value: &[u8]) -> bool {
    let a0 = 6usize;
    let mut e = value.len();
    while e > a0 && value[e - 1] != b')' {
        e -= 1;
    }
    let mut pct = [0i32; 4];
    let mut known = [false; 4];
    let mut n = 0usize;
    let mut i = a0;
    while i < e && n < 4 {
        while i < e && (is_space_byte(value[i]) || value[i] == b',') {
            i += 1;
        }
        if i >= e {
            break;
        }
        if starts_ci(&value[i..], b"auto") {
            i += 4;
            n += 1;
            continue;
        }
        let (h, used) = match parse_num(&value[i..e]) {
            Some(v) => v,
            None => break,
        };
        i += used;
        let mut is_pct = false;
        while i < e && value[i].is_ascii_alphabetic() {
            if value[i] == b'%' {
                is_pct = true;
            }
            i += 1;
        }
        if i < e && value[i] == b'%' {
            is_pct = true;
            i += 1;
        }
        if is_pct {
            pct[n] = h / 100;
            known[n] = true;
        }
        n += 1;
    }
    if n == 0 || !known[0] {
        return false;
    }
    let top = pct[0];
    let bottom = if n > 2 && known[2] { pct[2] } else { top };
    top >= 50 && bottom >= 50
}

/// `translate`/`translateX`/`translate3d` with a far percentage offset hides
/// the box. Pixel translates never do, so `translateX(2px)` stays visible.
fn transform_kind(value: &[u8]) -> u8 {
    let v = trim_bytes(value);
    if v.is_empty() || v.eq_ignore_ascii_case(b"none") {
        return HIDE_OFF;
    }
    let mut i = 0usize;
    while i + 9 <= v.len() {
        if !starts_ci(&v[i..], b"translate") {
            i += 1;
            continue;
        }
        let mut j = i + 9;
        // Function-name suffix: translateX / translateY / translateZ /
        // translate3d.
        while j < v.len() && (v[j].is_ascii_alphabetic() || v[j].is_ascii_digit()) {
            j += 1;
        }
        while j < v.len() && is_space_byte(v[j]) {
            j += 1;
        }
        if j < v.len() && v[j] == b'(' {
            let end = paren_end(v, j);
            let kind = percent_offscreen(&v[j + 1..end]);
            if kind != HIDE_OFF {
                return kind;
            }
            i = end.saturating_add(1);
        } else {
            i = j;
        }
    }
    HIDE_OFF
}

/// The first percentage argument that is more than 50% away from its origin.
/// Negative values hide anywhere; positive ones only for a right-hand drawer,
/// which the caller checks against "first child of body".
fn percent_offscreen(args: &[u8]) -> u8 {
    let mut i = 0usize;
    while i < args.len() {
        let c = args[i];
        if c.is_ascii_digit() || c == b'-' || c == b'+' || c == b'.' {
            let start = i;
            let (h, used) = match parse_num(&args[start..]) {
                Some(v) => v,
                None => {
                    i += 1;
                    continue;
                }
            };
            let mut j = start + used;
            while j < args.len() && (is_space_byte(args[j]) || args[j] == b'/') {
                j += 1;
            }
            if j < args.len() && args[j] == b'%' && round_h(h).saturating_abs() > 50 {
                return if args[start] == b'-' {
                    HIDE_ON
                } else {
                    HIDE_ON_FIRST_CHILD
                };
            }
            i = if j > start { j } else { start + 1 };
            continue;
        }
        i += 1;
    }
    HIDE_OFF
}

/// Index of the `)` matching the `(` at `open` (`b.len()` when unbalanced).
fn paren_end(b: &[u8], open: usize) -> usize {
    let mut depth = 0i32;
    let mut i = open;
    while i < b.len() {
        if b[i] == b'(' {
            depth += 1;
        } else if b[i] == b')' {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
        i += 1;
    }
    b.len()
}

/// The classic "screen reader off-screen" trick: `left: -9999px`,
/// `right: -9999px`, `text-indent: -9999px`. Only magnitudes of 500px or more
/// count, so ordinary negative margins and offsets stay visible.
fn far_offset_value(value: &[u8]) -> u8 {
    let t = trim_bytes(value);
    if t.is_empty()
        || t.eq_ignore_ascii_case(b"auto")
        || t.eq_ignore_ascii_case(b"inherit")
        || t.eq_ignore_ascii_case(b"initial")
        || t.eq_ignore_ascii_case(b"unset")
        || t.eq_ignore_ascii_case(b"normal")
        || t.eq_ignore_ascii_case(b"none")
    {
        return HIDE_OFF;
    }
    let mut i = 0usize;
    while i < t.len() && is_space_byte(t[i]) {
        i += 1;
    }
    let (h, used) = match parse_num(&t[i..]) {
        Some(v) => v,
        None => return HIDE_OFF,
    };
    let unit = trim_bytes(&t[i + used..]);
    let px = if unit.is_empty() || unit.eq_ignore_ascii_case(b"px") {
        round_h(h)
    } else if unit.eq_ignore_ascii_case(b"rem")
        || unit.eq_ignore_ascii_case(b"em")
        || unit.eq_ignore_ascii_case(b"ex")
        || unit.eq_ignore_ascii_case(b"ch")
    {
        // The element's own font size is not known while parsing; 16px per em
        // is close enough because only huge offsets qualify.
        round_h(h).saturating_mul(16)
    } else {
        return HIDE_OFF;
    };
    if px.saturating_abs() >= 500 {
        HIDE_ON
    } else {
        HIDE_OFF
    }
}

/// Decode the rule encoding of a visibility-only declaration.
fn hide_decl(val: Val) -> Option<(usize, u8)> {
    let code = match val {
        Val::Px(code) => code as i32,
        _ => return None,
    };
    let rel = code - HIDE_BASE as i32;
    if rel < 0 || rel >= (NHIDE as i32) * 4 {
        return None;
    }
    Some(((rel / 4) as usize, (rel % 4) as u8))
}

/// Encode a `vertical-align` baseline shift as a rule declaration value.
/// `Em` is the common shape (`sub`/`super`); px, percent and rem keep their
/// own base so [`valign_decl`] can rebuild the exact [`Val`].
fn valign_carrier(v: Val) -> i16 {
    match v {
        Val::Em(e) => VALIGN_EM_BASE + VALIGN_EM_OFF + e.clamp(-VALIGN_EM_OFF, VALIGN_EM_OFF - 1),
        Val::Px(px) => {
            VALIGN_PX_BASE + VALIGN_PX_OFF + px.clamp(-VALIGN_PX_OFF, VALIGN_PX_OFF - 1)
        }
        Val::Pct(p) => {
            VALIGN_PCT_BASE + VALIGN_PCT_OFF + p.clamp(-VALIGN_PCT_OFF, VALIGN_PCT_OFF - 1)
        }
        Val::Rem(r) => VALIGN_REM_BASE + VALIGN_REM_OFF + r.clamp(-VALIGN_REM_OFF, VALIGN_REM_OFF - 1),
        _ => VALIGN_EM_BASE + VALIGN_EM_OFF,
    }
}

/// Rebuild the original `Val` from [`valign_carrier`], or `None` when the code
/// is not a baseline-shift carrier.
fn valign_decl(code: i16) -> Option<Val> {
    if code >= VALIGN_REM_BASE {
        Some(Val::Rem(code - VALIGN_REM_BASE - VALIGN_REM_OFF))
    } else if code >= VALIGN_PCT_BASE {
        Some(Val::Pct(code - VALIGN_PCT_BASE - VALIGN_PCT_OFF))
    } else if code >= VALIGN_PX_BASE {
        Some(Val::Px(code - VALIGN_PX_BASE - VALIGN_PX_OFF))
    } else if code >= VALIGN_EM_BASE {
        Some(Val::Em(code - VALIGN_EM_BASE - VALIGN_EM_OFF))
    } else {
        None
    }
}

/// Does the winning kind of `ch` hide this node?
fn hide_kind_on(dom: &Dom, id: u16, ch: usize, kind: u8) -> bool {
    if ch >= NHIDE {
        return false;
    }
    match kind {
        HIDE_ON => true,
        HIDE_ON_FIRST_CHILD => first_child_of_body(dom, id),
        _ => false,
    }
}

/// `true` when `id` is the first meaningful child of `<body>` (leading
/// whitespace text nodes and style/script elements are skipped).
fn first_child_of_body(dom: &Dom, id: u16) -> bool {
    if (id as usize) >= dom.count {
        return false;
    }
    let node = *dom.node(id);
    if node.parent == NIL {
        return false;
    }
    let parent = *dom.node(node.parent);
    if parent.tag != Tag::Body {
        return false;
    }
    let mut c = parent.first;
    let mut guard = 0usize;
    while c != NIL && (c as usize) < dom.count && guard <= 64 {
        if c == id {
            return true;
        }
        let sib = *dom.node(c);
        if sib.is_text {
            let b = dom.bytes(sib.text);
            let mut k = 0usize;
            while k < b.len() {
                if !is_space_byte(b[k]) {
                    return false;
                }
                k += 1;
            }
        } else if !matches!(sib.tag, Tag::Style | Tag::Script) {
            return false;
        }
        c = sib.next;
        guard += 1;
    }
    false
}

/// `pointer-events` id for the keyword; `None` for anything unrecognised.
fn pointer_kind(v: &[u8]) -> Option<u8> {
    if v.eq_ignore_ascii_case(b"none") {
        Some(POINTER_NONE)
    } else if v.eq_ignore_ascii_case(b"auto") {
        Some(POINTER_AUTO)
    } else if v.eq_ignore_ascii_case(b"all") {
        Some(POINTER_ALL)
    } else {
        None
    }
}

/// `vertical-align` value, kept as a `Val` so a px length can be converted
/// against the element's own font size when the cascade is applied.
fn valign_value(v: &[u8]) -> Option<Val> {
    let t = trim_bytes(v);
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case(b"sub") {
        // +0.35 em = +35 hundredths of the font size.
        return Some(Val::Em(35));
    }
    if t.eq_ignore_ascii_case(b"super") {
        return Some(Val::Em(-35));
    }
    if t.eq_ignore_ascii_case(b"baseline")
        || t.eq_ignore_ascii_case(b"top")
        || t.eq_ignore_ascii_case(b"bottom")
        || t.eq_ignore_ascii_case(b"text-top")
        || t.eq_ignore_ascii_case(b"text-bottom")
        || t.eq_ignore_ascii_case(b"middle")
        || t.eq_ignore_ascii_case(b"normal")
    {
        return Some(Val::Em(0));
    }
    parse_len(t)
}

/// Resolves a `vertical-align` `Val` to hundredths of the own font size
/// (positive = down).
fn shift_px(val: Val, fs: i16) -> i8 {
    let f = fs.max(1) as i32;
    let shift = match val {
        Val::Em(e) => e as i32,
        Val::Pct(p) => p as i32,
        Val::Px(px) => (px as i32) * 100 / f,
        Val::Rem(r) => (rem_base() * r as i32) / 100 * 100 / f,
        _ => 0,
    };
    shift.clamp(-100, 100) as i8
}

/// `cursor` id for the value, in the order browsers reset it.
fn cursor_kind(v: &[u8]) -> Option<u8> {
    if v.eq_ignore_ascii_case(b"auto") {
        Some(CURSOR_AUTO)
    } else if v.eq_ignore_ascii_case(b"default") {
        Some(CURSOR_DEFAULT)
    } else if starts_ci(v, b"url(") {
        Some(CURSOR_URL)
    } else if v.eq_ignore_ascii_case(b"zoom-in") {
        Some(CURSOR_ZOOM_IN)
    } else if v.eq_ignore_ascii_case(b"zoom-out") {
        Some(CURSOR_ZOOM_OUT)
    } else if v.eq_ignore_ascii_case(b"progress") {
        Some(CURSOR_PROGRESS)
    } else if v.eq_ignore_ascii_case(b"grab") {
        Some(CURSOR_GRAB)
    } else if v.eq_ignore_ascii_case(b"grabbing") {
        Some(CURSOR_GRABBING)
    } else if v.eq_ignore_ascii_case(b"help") {
        Some(CURSOR_HELP)
    } else if v.eq_ignore_ascii_case(b"wait") {
        Some(CURSOR_WAIT)
    } else if v.eq_ignore_ascii_case(b"move") {
        Some(CURSOR_MOVE)
    } else if v.eq_ignore_ascii_case(b"none") {
        Some(CURSOR_NONE)
    } else if v.eq_ignore_ascii_case(b"not-allowed") {
        Some(CURSOR_NOT_ALLOWED)
    } else if v.eq_ignore_ascii_case(b"crosshair") {
        Some(CURSOR_CROSSHAIR)
    } else if v.eq_ignore_ascii_case(b"pointer") {
        Some(CURSOR_POINTER)
    } else {
        None
    }
}

/// Copy one computed property from `src` into `dst`.
fn copy_prop(dst: &mut Style, p: Prop, src: &Style) {
    match p {
        Prop::Color => {
            dst.color = src.color;
            dst.color_auto = src.color_auto;
        }
        Prop::BgColor => {
            dst.bg = src.bg;
            dst.bg_alpha = src.bg_alpha;
        }
        Prop::FontSize => dst.font_size = src.font_size,
        Prop::FontWeight => dst.bold = src.bold,
        Prop::FontStyle => dst.italic = src.italic,
        Prop::FontFamily => dst.font_kind = src.font_kind,
        Prop::TextDecoration => {
            dst.underline = src.underline;
            dst.deco = src.deco;
        }
        Prop::TextAlign => dst.align = src.align,
        Prop::Display => dst.display = src.display,
        Prop::Margin => {
            dst.margin = src.margin;
            dst.margin_auto = src.margin_auto;
        }
        Prop::MarginTop => dst.margin.t = src.margin.t,
        Prop::MarginRight => {
            dst.margin.r = src.margin.r;
            dst.margin_auto = (dst.margin_auto & !2) | (src.margin_auto & 2);
        }
        Prop::MarginBottom => dst.margin.b = src.margin.b,
        Prop::MarginLeft => {
            dst.margin.l = src.margin.l;
            dst.margin_auto = (dst.margin_auto & !1) | (src.margin_auto & 1);
        }
        Prop::Padding => dst.padding = src.padding,
        Prop::PaddingTop => dst.padding.t = src.padding.t,
        Prop::PaddingRight => dst.padding.r = src.padding.r,
        Prop::PaddingBottom => dst.padding.b = src.padding.b,
        Prop::PaddingLeft => dst.padding.l = src.padding.l,
        Prop::Border | Prop::BorderWidth => dst.border = src.border,
        Prop::BorderTop => dst.border.t = src.border.t,
        Prop::BorderRight => dst.border.r = src.border.r,
        Prop::BorderBottom => dst.border.b = src.border.b,
        Prop::BorderLeft => dst.border.l = src.border.l,
        Prop::BorderColor => dst.border_color = src.border_color,
        Prop::BorderRadius => dst.radius = src.radius,
        Prop::LineHeight => dst.line_height = src.line_height,
        Prop::WhiteSpace => dst.white = src.white,
        Prop::ListStyle => {
            dst.list = src.list;
            // Carries the negative "inside" sentinel as well.
            dst.indent = src.indent;
        }
        Prop::Width => {
            dst.width = src.width;
            dst.width_pct = src.width_pct;
        }
        Prop::Height => {
            dst.height = src.height;
            dst.height_pct = src.height_pct;
        }
        Prop::MaxWidth => {
            dst.max_width = src.max_width;
            dst.max_width_pct = src.max_width_pct;
        }
        Prop::MinWidth => dst.min_width = src.min_width,
        Prop::MaxHeight => {
            dst.max_height = src.max_height;
            dst.max_height_pct = src.max_height_pct;
        }
        Prop::Float => dst.float = src.float,
        Prop::FlexDir => dst.flex = src.flex,
        Prop::Justify => dst.justify = src.justify,
        Prop::Gap => dst.gap = src.gap,
        Prop::GapRow => {
            dst.grid_rows = (dst.grid_rows & 0x00FF) | (src.grid_rows & 0xFF00)
        }
        Prop::Aspect => dst.aspect = src.aspect,
        Prop::TextTransform => dst.transform = src.transform,
        Prop::OverflowX => dst.overflow_x = src.overflow_x,
        Prop::OverflowY => dst.overflow_y = src.overflow_y,
        Prop::FlexWrap => dst.flex_wrap = src.flex_wrap,
        Prop::Order => dst.order = src.order,
        // The image spans live in the arena and the flags travel with them.
        Prop::BgImage => {
            dst.bg_img = src.bg_img;
            if src.bg_img.is_empty() {
                dst.mask_flags &= !MASK_FLAG_DATA;
            } else if src.mask_flags & MASK_FLAG_DATA != 0 {
                dst.mask_flags |= MASK_FLAG_DATA;
            }
        }
        Prop::MaskImage => {
            dst.mask_img = src.mask_img;
            dst.mask_flags = src.mask_flags;
        }
        Prop::BgRepeat | Prop::BgPos | Prop::BgSize => dst.bg_spec = src.bg_spec,
        Prop::TextOverflow => dst.text_overflow = src.text_overflow,
        Prop::BoxShadow => dst.box_shadow = src.box_shadow,
        Prop::ZIndex => dst.z_index = src.z_index,
        // Static transforms travel with the computed style as raw text.
        Prop::Transform => dst.tf = src.tf,
        Prop::TransformOrigin => dst.tf_origin = src.tf_origin,
        Prop::NoOp => {}
        Prop::GridCols => dst.grid_cols = src.grid_cols,
        Prop::GridRows => dst.grid_rows = (dst.grid_rows & 0xFF00) | (src.grid_rows & 0x00FF),
        Prop::GridColSpan => dst.grid_col_span = src.grid_col_span,
        Prop::GridColStart => dst.grid_col_start = src.grid_col_start,
        // Named placement and line numbers travel with the computed style.
        Prop::GridAreas => dst.grid_areas = src.grid_areas,
        Prop::GridArea => dst.grid_area = src.grid_area,
        Prop::GridRowLines => {
            dst.grid_row_line = src.grid_row_line;
            dst.grid_row_line_end = src.grid_row_line_end;
        }
        Prop::GridColLines => {
            dst.grid_col_line = src.grid_col_line;
            dst.grid_col_line_end = src.grid_col_line_end;
        }
        Prop::BoxSizing => dst.box_sizing = src.box_sizing,
        Prop::Clear => dst.clear = src.clear,
        Prop::AlignItems => dst.align_items = src.align_items,
        Prop::WordBreak => dst.word_break = src.word_break,
        Prop::FlexGrow => dst.flex_grow = src.flex_grow,
        Prop::FlexShrink => dst.flex_shrink = src.flex_shrink,
        Prop::FlexBasis => dst.flex_basis = src.flex_basis,
        Prop::Content => dst.content = src.content,
        Prop::BorderSpacing => dst.border_spacing = src.border_spacing,
        Prop::TableLayout => dst.table_layout = src.table_layout,
        Prop::VAlignKw => dst.valign_kw = src.valign_kw,
        Prop::ObjectFit => dst.object_fit = src.object_fit,
        Prop::ObjectPos => dst.object_pos = src.object_pos,
        Prop::Opacity => dst.opacity = src.opacity,
        Prop::DecoColor => dst.deco_color = src.deco_color,
        Prop::TransitionProperty => dst.transition_mask = src.transition_mask,
        Prop::TransitionDuration => dst.transition_ms = src.transition_ms,
        Prop::TransitionTimingFunction => dst.transition_ease = src.transition_ease,
        Prop::TransitionDelay => dst.transition_delay = src.transition_delay,
        Prop::TransitionBez => dst.transition_bez = src.transition_bez,
        Prop::Position => dst.position = src.position,
        Prop::Top | Prop::Right | Prop::Bottom | Prop::Left => {
            let i = match p {
                Prop::Top => 0,
                Prop::Right => 1,
                Prop::Bottom => 2,
                _ => 3,
            };
            let bit = 1u8 << i;
            dst.inset[i] = src.inset[i];
            if src.inset_pct & bit != 0 {
                dst.inset_pct |= bit;
            } else {
                dst.inset_pct &= !bit;
            }
            if src.inset_auto & bit != 0 {
                dst.inset_auto |= bit;
            } else {
                dst.inset_auto &= !bit;
            }
        }
        Prop::Unknown => {}
    }
}

/// Resolve the `inherit` / `initial` keywords of the winning declarations.
/// `inherit` copies the parent's computed value, `initial` (and `unset` /
/// `revert`, which share the keyword) copies the UA base this node started
/// from, so non-inherited properties fall back to their empty value.
fn apply_keywords(s: &mut Style, c: &Cascade, parent: &Style, base: &Style) {
    s.pointer = parent.pointer;
    s.cursor = parent.cursor;
    if c.pointer.set {
        s.pointer = c.pointer.kind;
    }
    if c.cursor.set {
        s.cursor = c.cursor.kind;
    }
    // `border-collapse` is carried in `Style.inset_pct` bit 4 (the per-side
    // percentage bits are 0..3). The UA default is set for `table` in
    // `default_style`; an author declaration wins here and an inline one wins
    // again because `inline_apply` calls this function afterwards.
    if c.collapse.set {
        if c.collapse.kind == 1 {
            s.inset_pct |= BORDER_COLLAPSE_BIT;
        } else {
            s.inset_pct &= !BORDER_COLLAPSE_BIT;
        }
    }
    // Marker side for lists: `inside` is a negative indent sentinel that the
    // list items inherit from their list container.
    s.indent = if parent.indent < 0 { -1 } else { 0 };
    if c.listpos.set {
        s.indent = if c.listpos.kind == 1 { -1 } else { 0 };
    }
    // Baseline shift for `sup`/`sub` (and author `vertical-align`).
    if c.valign.set {
        s.valign = shift_px(c.valign.val, s.font_size);
    }
    let mut k = 0usize;
    while k < NPROPS {
        if c.has[k] {
            let kw = match c.vals[k] {
                Val::Kw(kw) => kw,
                _ => 0,
            };
            if kw == KW_INHERIT || kw == KW_INITIAL {
                let mut p = Prop::Unknown;
                let mut i = 0usize;
                while i < ALL_PROPS.len() {
                    if ALL_PROPS[i] as usize == k {
                        p = ALL_PROPS[i];
                        break;
                    }
                    i += 1;
                }
                if p != Prop::Unknown {
                    if kw == KW_INHERIT {
                        copy_prop(s, p, parent);
                    } else {
                        copy_prop(s, p, base);
                    }
                }
            }
        }
        k += 1;
    }
}

/// Resolve the `var(--name, fallback)` and `light-dark(light, dark)` forms
/// into `out`. Nothing is stored for custom properties, so `var()` resolves to
/// its fallback (a `var()` without a fallback invalidates the declaration,
/// which returns `None`); the engine renders light, so `light-dark()` keeps its
/// first argument. Expansion is repeated so nested fallbacks resolve too.
fn expand_vars(v: &[u8], out: &mut [u8; 256], depth: u8) -> Option<usize> {
    if depth > 8 {
        return None;
    }
    let mut n = 0usize;
    let mut i = 0usize;
    while i < v.len() {
        let is_var = starts_ci(&v[i..], b"var(");
        let is_ld = !is_var && starts_ci(&v[i..], b"light-dark(");
        if is_var || is_ld {
            let open = if is_var { i + 3 } else { i + 10 };
            let close = paren_end(v, open);
            if close >= v.len() {
                return None;
            }
            let inner = &v[open + 1..close];
            let pick = match top_comma(inner) {
                Some(c) => {
                    if is_var {
                        &inner[c + 1..]
                    } else {
                        &inner[..c]
                    }
                }
                None => {
                    if is_var {
                        return None;
                    }
                    inner
                }
            };
            let pick = trim_bytes(pick);
            if pick.is_empty() {
                return None;
            }
            let mut sub = [0u8; 256];
            let m = expand_vars(pick, &mut sub, depth + 1)?;
            if n + m > out.len() {
                return None;
            }
            out[n..n + m].copy_from_slice(&sub[..m]);
            n += m;
            i = close + 1;
            continue;
        }
        if n >= out.len() {
            return None;
        }
        out[n] = v[i];
        n += 1;
        i += 1;
    }
    Some(n)
}

/// Index of the first comma outside any `(...)` nesting, if there is one.
fn top_comma(b: &[u8]) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            b'(' => depth += 1,
            b')' => depth = (depth - 1).max(0),
            b',' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Arena offset of the first byte of a declaration value.
///
/// `parse_declaration` stores `url(...)` sources as arena `Str`s, so it needs
/// the arena position of the value text itself: `base` is the arena offset of
/// the stylesheet (or inline `style=""` block) and `vs` is the value's index
/// inside it.
fn value_base(base: u32, vs: usize) -> u32 {
    if base == NO_BASE {
        NO_BASE
    } else {
        base.saturating_add(vs as u32)
    }
}

fn parse_declaration(
    name: &[u8],
    value: &[u8],
    spec: u16,
    order: u16,
    important: bool,
    base: u32,
    c: &mut Cascade,
) {
    // Every declaration parsed from here on carries this flag into the poll,
    // so `!important` ranks above later normal declarations.
    c.important = important;
    if name.is_empty() || value.is_empty() {
        return;
    }
    // Modern sheets express almost every colour and length as
    // `var(--token, fallback)`. Custom properties are not stored, so only the
    // fallback can be resolved; a `var()` without one invalidates the
    // declaration exactly like a browser without a registered value.
    let orig = value;
    let has_var = contains_var(orig);
    let mut expanded = [0u8; 256];
    // Only rewrite values that actually contain `var()`. The scratch buffer is
    // 256 bytes, so copying every value through it would silently drop long
    // ones -- most visibly `url(data:image/...;base64,....)` sources, which are
    // several hundred bytes and need no substitution at all.
    let n = if has_var {
        match expand_vars(orig, &mut expanded, 0) {
            Some(n) => n,
            None => return,
        }
    } else {
        orig.len()
    };
    // `var()` rewrites the value into the local buffer, so any URL bytes in it
    // no longer live in the text arena. Image URLs are stored as arena `Str`s:
    // when the value was rewritten, disable them instead of storing an offset
    // that points at unrelated text.
    let vbase = if has_var { NO_BASE } else { base };
    let value: &[u8] = if has_var { &expanded[..n] } else { orig };
    // `transition` shorthand: which property animates is written before the
    // duration, so it is expanded here (the generic value table only sees
    // values). Only the paint properties this engine can interpolate are
    // accepted; an unrecognised name is a declaration that never animates,
    // which is exactly what CSS does with a property the engine cannot
    // animate.
    if name.eq_ignore_ascii_case(b"transition") {
        parse_transition_shorthand(value, spec, order, c);
        return;
    }
    // `inset` shorthand: same 1-4 value expansion as margin/padding, but the
    // sides are `top/right/bottom/left`.
    if name.eq_ignore_ascii_case(b"inset")
        || name.eq_ignore_ascii_case(b"inset-inline")
        || name.eq_ignore_ascii_case(b"inset-block")
    {
        let mut spans = [(0usize, 0usize); 4];
        let mut tn = 0usize;
        let mut i = 0usize;
        while let Some((s, e, next)) = next_token(value, i) {
            i = next;
            if tn < 4 {
                spans[tn] = (s, e);
                tn += 1;
            }
        }
        if tn > 0 {
            let sides = [Prop::Top, Prop::Right, Prop::Bottom, Prop::Left];
            for k in 0..4usize {
                let idx = match tn {
                    1 => 0,
                    2 => {
                        if k == 0 || k == 2 {
                            0
                        } else {
                            1
                        }
                    }
                    3 => match k {
                        0 => 0,
                        1 | 3 => 1,
                        _ => 2,
                    },
                    _ => k,
                };
                let idx = if idx > tn - 1 { tn - 1 } else { idx };
                let (a, b) = spans[idx];
                if let Some(v) = parse_len(&value[a..b]) {
                    c.offer(sides[k], v, spec, order);
                }
            }
        }
        return;
    }
    // `inherit` / `initial` / `unset` / `revert`: no dedicated `Prop` slot and
    // no sentinel tokens. They ride the ordinary property slot as the special
    // keyword and `apply_keywords` performs the copy in `compute_ctx`, where
    // the parent style is already final.
    let vt = trim_bytes(value);
    if vt.eq_ignore_ascii_case(b"inherit") || vt.eq_ignore_ascii_case(b"initial")
        || vt.eq_ignore_ascii_case(b"unset") || vt.eq_ignore_ascii_case(b"revert") {
        let p = prop_for_name(name);
        if p != Prop::Unknown {
            let kw = if vt.eq_ignore_ascii_case(b"inherit") {
                KW_INHERIT
            } else {
                KW_INITIAL
            };
            c.offer(p, Val::Kw(kw), spec, order);
        }
        return;
    }
    // `pointer-events` has a consumer (engine hit testing) and `cursor` is
    // kept as inert documentation; neither has a `Style` slot driven by
    // `apply_val`, so they use the keyword channels.
    if name.eq_ignore_ascii_case(b"pointer-events") {
        if let Some(k) = pointer_kind(vt) {
            c.offer_key(1, k, spec, order, important);
        }
        return;
    }
    if name.eq_ignore_ascii_case(b"cursor") {
        if let Some(k) = cursor_kind(vt) {
            c.offer_key(0, k, spec, order, important);
        }
        return;
    }
    // `vertical-align` has a `Style` slot (`Style::valign`) but no `Prop`
    // variant: `sup`/`sub` need a baseline shift that layout applies.
    if name.eq_ignore_ascii_case(b"vertical-align") {
        // Keywords map to `Style.valign_kw`; lengths and `sub`/`super` keep
        // using the baseline-shift channel (`Style.valign`).
        let kw = if vt.eq_ignore_ascii_case(b"top") {
            Some(1u8)
        } else if vt.eq_ignore_ascii_case(b"middle") {
            Some(2)
        } else if vt.eq_ignore_ascii_case(b"bottom") {
            Some(3)
        } else if vt.eq_ignore_ascii_case(b"baseline") {
            Some(0)
        } else {
            None
        };
        if let Some(k) = kw {
            c.offer(Prop::VAlignKw, Val::Px(k as i16), spec, order);
        } else if let Some(v) = valign_value(vt) {
            c.offer_valign(v, spec, order, important);
        }
        return;
    }
    // `border-collapse` has no `Prop` slot: the flag rides
    // [`BORDER_COLLAPSE_BIT`] in `Style.inset_pct`. Cells read the nearest
    // `table` ancestor's bit to decide whether shared edges are painted once.
    if name.eq_ignore_ascii_case(b"border-collapse") {
        if vt.eq_ignore_ascii_case(b"collapse") {
            c.offer_collapse(1, spec, order, important);
        } else if vt.eq_ignore_ascii_case(b"separate") {
            c.offer_collapse(0, spec, order, important);
        }
        return;
    }
    // Visibility-only declarations have no `Prop` slot: track them separately
    // and keep the rule's (specificity, order) for the real cascade.
    //
    // `opacity` is the exception: besides deciding invisibility it also holds
    // the alpha multiplier the painter needs, so it is offered to the real
    // cascade here, before `offer_hide` returns.
    if name.eq_ignore_ascii_case(b"opacity") {
        let t = trim_bytes(value);
        if let Some((h, used)) = parse_num(t) {
            let tail = trim_bytes(&t[used..]);
            let raw = if tail == b"%" {
                (h.saturating_mul(255)) / 10_000
            } else {
                (h.saturating_mul(255)) / 100
            };
            c.offer(
                Prop::Opacity,
                Val::Px(clamp_range(raw, 0, 255) as i16),
                spec,
                order,
            );
        }
    }
    // `transform` feeds the paint matrix *and* the legacy hidden-box
    // heuristic (a far percentage translate hides the box). Record the
    // visibility channel here without consuming the declaration, so it also
    // falls through to the real cascade below.
    if name.eq_ignore_ascii_case(b"transform") {
        unsafe {
            TF_OFFERS += 1;
        }
        c.offer_hide(HIDE_TRANSFORM, transform_kind(value), spec, order);
    }
    if let Some((ch, kind)) = parse_hide(name, value) {
        c.offer_hide(ch, kind, spec, order);
        return;
    }
    if name.eq_ignore_ascii_case(b"font") {
        parse_font_shorthand(value, spec, order, c);
        return;
    }
    // `flex` shorthand: `<grow> [<shrink>] [<basis>]` plus the keywords. There
    // is no `Prop::Flex` slot (the longhands carry the values), so it expands
    // here into `FlexGrow`/`FlexShrink`/`FlexBasis` declarations that share
    // this rule's specificity and order. `flex: 1` used to be dropped whole
    // because `prop_for_name` had no `flex` arm.
    if name.eq_ignore_ascii_case(b"flex") {
        parse_flex_shorthand(value, spec, order, c);
        return;
    }
    // `flex-flow` combines `flex-direction` and `flex-wrap`, in either order.
    if name.eq_ignore_ascii_case(b"flex-flow") {
        let t = trim_bytes(value);
        let mut pos = 0usize;
        while let Some((s, e, next)) = next_token(t, pos) {
            pos = next;
            let tok = trim_bytes(&t[s..e]);
            if tok.is_empty() {
                continue;
            }
            if tok.eq_ignore_ascii_case(b"column") || tok.eq_ignore_ascii_case(b"column-reverse") {
                c.offer(Prop::FlexDir, Val::Kw(KW_COLUMN), spec, order);
            } else if tok.eq_ignore_ascii_case(b"row") || tok.eq_ignore_ascii_case(b"row-reverse") {
                c.offer(Prop::FlexDir, Val::Kw(KW_ROW), spec, order);
            } else if tok.eq_ignore_ascii_case(b"wrap-reverse") {
                c.offer(Prop::FlexWrap, Val::Px(2), spec, order);
            } else if tok.eq_ignore_ascii_case(b"wrap") {
                c.offer(Prop::FlexWrap, Val::Px(1), spec, order);
            } else if tok.eq_ignore_ascii_case(b"nowrap") {
                c.offer(Prop::FlexWrap, Val::Px(0), spec, order);
            }
        }
        return;
    }
    // Axis-only background positions (`background-position-x: center` is
    // common in real sheets) share the packed position slot paint reads.
    if name.eq_ignore_ascii_case(b"background-position-x")
        || name.eq_ignore_ascii_case(b"mask-position-x")
        || name.eq_ignore_ascii_case(b"-webkit-mask-position-x")
    {
        bg_axis_value(value, c, spec, order, true);
        return;
    }
    if name.eq_ignore_ascii_case(b"background-position-y")
        || name.eq_ignore_ascii_case(b"mask-position-y")
        || name.eq_ignore_ascii_case(b"-webkit-mask-position-y")
    {
        bg_axis_value(value, c, spec, order, false);
        return;
    }
    let prop = prop_for_name(name);
    match prop {
        Prop::Unknown => {}
        Prop::Margin | Prop::Padding => parse_edges(name, value, spec, order, c),
        Prop::Border => parse_border(value, spec, order, c),
        Prop::BorderTop | Prop::BorderRight | Prop::BorderBottom | Prop::BorderLeft => {
            parse_side_border(value, prop, spec, order, c)
        }
        Prop::BorderWidth => {
            if let Some((s, e, _)) = next_token(value, 0) {
                let tok = &value[s..e];
                if let Some(v) = parse_border_width(tok) {
                    c.offer(Prop::BorderWidth, v, spec, order);
                }
            }
        }
        Prop::BorderColor => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"transparent") {
                c.offer(Prop::BorderColor, Val::Kw(KW_TRANSPARENT), spec, order);
            } else if let Some(col) = parse_color_value(value) {
                c.offer(Prop::BorderColor, Val::Color(col), spec, order);
            }
        }
        Prop::BgColor => {
            // `background` is the shorthand: full grammar (colour, image,
            // position, `/<size>`, repeat, attachment ignored, comma
            // separated layers) and it resets the sub-values it covers.
            // `background-color` is a longhand and must leave the image,
            // position, size and repeat values alone.
            if name.eq_ignore_ascii_case(b"background") {
                parse_background(value, vbase, c, spec, order);
            } else {
                let t = trim_bytes(value);
                if t.eq_ignore_ascii_case(b"inherit") || t.eq_ignore_ascii_case(b"initial") {
                    return;
                }
                if t.eq_ignore_ascii_case(b"transparent") || t.eq_ignore_ascii_case(b"none") {
                    c.offer(Prop::BgColor, Val::Kw(KW_TRANSPARENT), spec, order);
                } else if let Some(col) = parse_color_alpha(t) {
                    c.offer(Prop::BgColor, Val::Color(col), spec, order);
                }
            }
        }
        Prop::Color => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"inherit") || t.eq_ignore_ascii_case(b"initial") {
                return;
            }
            if t.eq_ignore_ascii_case(b"transparent") {
                // Transparent text: the alpha pass blends it into the
                // background, which is what `color: transparent` means.
                c.offer(Prop::Color, Val::Color(pack_color(0, 1)), spec, order);
            } else if let Some(col) = parse_color_alpha(t) {
                c.offer(Prop::Color, Val::Color(col), spec, order);
            }
        }
        Prop::FontSize => {
            if let Some(v) = parse_font_size(value) {
                c.offer(Prop::FontSize, v, spec, order);
            }
        }
        Prop::FontWeight => {
            if let Some(v) = parse_font_weight(value) {
                c.offer(Prop::FontWeight, v, spec, order);
            }
        }
        Prop::FontStyle => {
            if let Some(v) = parse_font_style(value) {
                c.offer(Prop::FontStyle, v, spec, order);
            }
        }
        Prop::FontFamily => {
            if let Some(v) = parse_font_family(value) {
                c.offer(Prop::FontFamily, v, spec, order);
            }
        }
        Prop::TextDecoration => {
            if let Some(v) = parse_text_decoration(value) {
                c.offer(Prop::TextDecoration, v, spec, order);
            }
        }
        Prop::TextAlign => {
            if let Some(v) = parse_single_keyword(value) {
                if v != KW_NONE {
                    c.offer(Prop::TextAlign, Val::Kw(v), spec, order);
                }
            }
        }
        Prop::WhiteSpace => {
            if let Some(v) = parse_single_keyword(value) {
                c.offer(Prop::WhiteSpace, Val::Kw(v), spec, order);
            }
        }
        Prop::Display => {
            if let Some(v) = parse_single_keyword(value) {
                c.offer(Prop::Display, Val::Kw(v), spec, order);
            }
        }
        Prop::ListStyle => {
            // `list-style: <type> || <position> || <image>`, any order. The
            // image is ignored; the type and the marker side are two separate
            // cascade slots so a later `list-style` does not erase the side.
            let mut typ: Option<u8> = None;
            let mut inside = false;
            let mut pos_seen = false;
            let mut i = 0usize;
            while let Some((s, e, next)) = next_token(value, i) {
                i = next;
                let tok = &value[s..e];
                if starts_ci(tok, b"url(") {
                    continue;
                }
                if tok.eq_ignore_ascii_case(b"inside") {
                    inside = true;
                    pos_seen = true;
                    continue;
                }
                if tok.eq_ignore_ascii_case(b"outside") {
                    inside = false;
                    pos_seen = true;
                    continue;
                }
                if typ.is_none() {
                    typ = list_type_code(tok);
                }
            }
            if let Some(v) = typ {
                c.offer(Prop::ListStyle, Val::Px(v as i16), spec, order);
            }
            if pos_seen {
                c.offer_key(2, u8::from(inside), spec, order, important);
            }
        }
        Prop::LineHeight => {
            if let Some(v) = parse_line_height(value) {
                c.offer(Prop::LineHeight, v, spec, order);
            }
        }
        Prop::BorderRadius => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"inherit") {
                return;
            }
            // Only the first radius matters for painting; `50% / 50%` and the
            // multi-corner forms all funnel through it.
            let mut end = 0usize;
            while end < t.len() && !is_space_byte(t[end]) && t[end] != b'/' {
                end += 1;
            }
            let tok = &t[..end];
            if let Some((h, used)) = parse_num(tok) {
                let unit = trim_bytes(&tok[used.min(tok.len())..]);
                if unit == b"%" {
                    let pct = (h.saturating_add(50)) / 100;
                    c.offer(
                        Prop::BorderRadius,
                        Val::Pct(clamp_range(pct, 0, 100)),
                        spec,
                        order,
                    );
                    return;
                }
            }
            if let Some(v) = parse_len(tok) {
                c.offer(Prop::BorderRadius, v, spec, order);
            }
        }
        // CSS transitions: the shorthand is expanded before the match (the
        // `transition` name check higher up), so these arms only ever see the
        // four longhands.
        Prop::TransitionProperty => {
            let mask = trans_property_list(value);
            c.offer(Prop::TransitionProperty, Val::Px(mask as i16), spec, order);
        }
        Prop::TransitionDuration | Prop::TransitionDelay => {
            if let Some(ms) = trans_ms(value) {
                c.offer(prop, Val::Px(ms as i16), spec, order);
            }
        }
        Prop::TransitionTimingFunction => {
            if let Some((e, bez)) = trans_ease(value) {
                c.offer(Prop::TransitionTimingFunction, Val::Px(e as i16), spec, order);
                if e == 5 {
                    if let Some(idx) = bez_push(bez) {
                        c.offer(Prop::TransitionBez, Val::Px(idx as i16), spec, order);
                    }
                }
            }
        }
        Prop::TransitionBez => {}
        Prop::Width | Prop::Height | Prop::MaxWidth | Prop::MinWidth | Prop::MaxHeight => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"inherit") {
                return;
            }
            if let Some(v) = parse_len(t) {
                c.offer(prop, v, spec, order);
            } else {
                // `width: max(0px, 100% - 3em)` and friends: resolve the
                // expression against the perpendicular viewport extent.
                let px = match prop {
                    Prop::Height | Prop::MaxHeight => func_px(t, MEDIA_VH, MEDIA_VH, 16, 0),
                    _ => func_px(t, MEDIA_VW, MEDIA_VH, 16, 0),
                };
                if let Some(px) = px {
                    c.offer(prop, Val::Px(clamp_range(px, 0, 4096)), spec, order);
                }
            }
        }
        // `float`: left/right set it, anything else (none, inline-start ...)
        // clears it. Not inherited and does not touch text-align.
        Prop::Float => {
            let k = keyword_bytes(trim_bytes(value));
            let v = if k == Some(KW_LEFT) {
                1
            } else if k == Some(KW_RIGHT) {
                2
            } else {
                0
            };
            c.offer(Prop::Float, Val::Px(v), spec, order);
        }
        // `flex-direction`: column/column-reverse mean column, row/row-reverse
        // and anything unknown mean row (the initial value).
        Prop::FlexDir => {
            let k = keyword_bytes(trim_bytes(value)).unwrap_or(KW_ROW);
            c.offer(Prop::FlexDir, Val::Kw(k), spec, order);
        }
        // `justify-content`: centre or end; `flex-end`/`right` both map to end,
        // everything else (start, flex-start, space-between ...) is start.
        Prop::Justify => {
            let k = keyword_bytes(trim_bytes(value)).unwrap_or(KW_LEFT);
            c.offer(Prop::Justify, Val::Kw(k), spec, order);
        }
        Prop::Position => {
            if let Some(k) = keyword_bytes(trim_bytes(value)) {
                if matches!(k, KW_STATIC | KW_RELATIVE | KW_ABSOLUTE | KW_FIXED | KW_STICKY) {
                    c.offer(Prop::Position, Val::Kw(k), spec, order);
                }
            }
        }
        // `top`/`right`/`bottom`/`left`: a length goes into the matching inset
        // slot, `auto` marks the side auto, a percentage is flagged for layout.
        Prop::Top | Prop::Right | Prop::Bottom | Prop::Left => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"inherit") {
                return;
            }
            if let Some(v) = parse_len(t) {
                c.offer(prop, v, spec, order);
            } else {
                // `min()` / `max()` / `calc()` mix px with percentages, which
                // have to be resolved here; insets resolve against the
                // containing block width, approximated by the media viewport.
                let px = match prop {
                    Prop::Top | Prop::Bottom => func_px(t, MEDIA_VW, MEDIA_VH, 16, 0),
                    _ => func_px(t, MEDIA_VW, MEDIA_VW, 16, 0),
                };
                if let Some(px) = px {
                    c.offer(prop, Val::Px(clamp_range(px, -1_000, 1_000)), spec, order);
                }
            }
        }
        Prop::MarginTop
        | Prop::MarginRight
        | Prop::MarginBottom
        | Prop::MarginLeft
        | Prop::PaddingTop
        | Prop::PaddingRight
        | Prop::PaddingBottom
        | Prop::PaddingLeft => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"inherit") {
                return;
            }
            let margin = matches!(
                prop,
                Prop::MarginTop | Prop::MarginRight | Prop::MarginBottom | Prop::MarginLeft
            );
            if margin && t.eq_ignore_ascii_case(b"auto") {
                c.offer(prop, Val::Kw(KW_AUTO), spec, order);
                return;
            }
            if let Some(v) = if margin { parse_len(t) } else { pad_len(t) } {
                c.offer(prop, v, spec, order);
            }
        }
        // `background-image: url(...)` (also `none`). The URL is interned and
        // carried as a packed table index; a `data:` source is flagged so the
        // engine can decode it without a fetch. Gradients are not urls: the
        // raw function text is kept for web-image to rasterise.
        Prop::BgImage => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"none") {
                c.offer(Prop::BgImage, Val::None, spec, order);
                return;
            }
            if let Some((a, b)) = gradient_range(value) {
                if let Some(v) = raw_text_val(value, vbase, a, b) {
                    c.offer(Prop::BgImage, neg_handle(v), spec, order);
                }
                return;
            }
            if let Some(at) = find_url(value, 0) {
                if let Some((a, b, _)) = url_inner(value, at) {
                    offer_image(c, Prop::BgImage, &value[a..b], vbase, a, spec, order);
                }
            }
        }
        // `mask-image` / `-webkit-mask-image`: the icon idiom is a mask source
        // tinted with the node's background colour; `mask_flags` records that.
        Prop::MaskImage => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"none") {
                c.offer(Prop::MaskImage, Val::None, spec, order);
                return;
            }
            if let Some((a, b)) = gradient_range(value) {
                if let Some(v) = raw_text_val(value, vbase, a, b) {
                    c.offer(Prop::MaskImage, neg_handle(v), spec, order);
                }
                return;
            }
            if let Some(at) = find_url(value, 0) {
                if let Some((a, b, _)) = url_inner(value, at) {
                    offer_image(c, Prop::MaskImage, &value[a..b], vbase, a, spec, order);
                }
            }
        }
        // `gap` / `row-gap` / `column-gap`: up to two lengths, the row one first
        // (CSS order). A single value sets both axes. The two axes are kept
        // apart so a grid can use different row and column spacing; `GapRow`
        // alone only touches the row axis.
        Prop::Gap | Prop::GapRow => {
            let mut first: i16 = -1;
            let mut last: i16 = -1;
            let mut n = 0usize;
            let mut i = 0usize;
            while let Some((s, e, next)) = next_token(value, i) {
                i = next;
                if let Some(v) = parse_len(&value[s..e]) {
                    if let Some(px) = len_px(v, 16, MEDIA_VW, MEDIA_VH) {
                        let px = clamp_range(px, 0, 4096);
                        if n == 0 {
                            first = px;
                        } else {
                            last = px;
                        }
                        n += 1;
                    }
                }
            }
            if first < 0 {
                return;
            }
            let (row, col) = if last < 0 { (first, first) } else { (first, last) };
            if prop == Prop::GapRow {
                c.offer(Prop::GapRow, Val::Px(first), spec, order);
            } else {
                c.offer(Prop::Gap, Val::Px(col), spec, order);
                c.offer(Prop::GapRow, Val::Px(row), spec, order);
            }
        }
        // `aspect-ratio`: `16 / 9` or a single number, stored x100.
        Prop::Aspect => {
            let t = trim_bytes(value);
            let mut ratio: i32 = 0;
            let mut slash = None;
            let mut k = 0usize;
            while k < t.len() {
                if t[k] == b'/' {
                    slash = Some(k);
                    break;
                }
                k += 1;
            }
            if let Some(sl) = slash {
                let a = parse_num(trim_bytes(&t[..sl]));
                let b = parse_num(trim_bytes(&t[sl + 1..]));
                if let (Some((h1, _)), Some((h2, _))) = (a, b) {
                    if h2 > 0 {
                        ratio = (h1 * 100) / h2;
                    }
                }
            } else if let Some((h, _)) = parse_num(t) {
                ratio = h;
            }
            if ratio > 0 {
                c.offer(Prop::Aspect, Val::Px(clamp_range(ratio, 1, 10000)), spec, order);
            }
        }
        // Text casing / overflow / wrapping keywords keep their own tiny
        // numeric encodings; layout and paint read them when they can.
        Prop::TextTransform => {
            let t = trim_bytes(value);
            let v = if t.eq_ignore_ascii_case(b"uppercase") || t.eq_ignore_ascii_case(b"upper") {
                1
            } else if t.eq_ignore_ascii_case(b"lowercase") || t.eq_ignore_ascii_case(b"lower") {
                2
            } else if t.eq_ignore_ascii_case(b"capitalize") {
                3
            } else {
                0
            };
            c.offer(Prop::TextTransform, Val::Px(v), spec, order);
        }
        Prop::OverflowX | Prop::OverflowY => {
            let t = trim_bytes(value);
            let v = if t.eq_ignore_ascii_case(b"hidden") || t.eq_ignore_ascii_case(b"clip") {
                1
            } else if t.eq_ignore_ascii_case(b"scroll") {
                2
            } else if t.eq_ignore_ascii_case(b"auto") {
                3
            } else {
                0
            };
            c.offer(prop, Val::Px(v), spec, order);
        }
        Prop::FlexWrap => {
            let t = trim_bytes(value);
            let v = if t.eq_ignore_ascii_case(b"wrap-reverse") {
                2
            } else if t.eq_ignore_ascii_case(b"wrap") {
                1
            } else {
                0
            };
            c.offer(Prop::FlexWrap, Val::Px(v), spec, order);
        }
        Prop::Order => {
            if let Some((h, _)) = parse_num(trim_bytes(value)) {
                c.offer(Prop::Order, Val::Px(clamp_range(h / 100, -1000, 1000)), spec, order);
            }
        }
        // `grid-template-columns`: keep the raw text for web-layout, which parses
        // px/%/auto/fr tracks and falls back to block flow otherwise.
        Prop::GridCols => {
            let (a, b) = trim_range(value, 0, value.len());
            if b > a {
                let text = if base == NO_BASE {
                    // Substituted at compute time (inline style with `var()`):
                    // the source bytes are a scratch buffer, so copy them.
                    push_grid_text(&value[a..b])
                } else {
                    Some(Str {
                        off: base + a as u32,
                        len: (b - a) as u32,
                    })
                };
                if let Some(text) = text {
                    if let Some(idx) = push_grid_str(text) {
                        c.offer(Prop::GridCols, Val::Px(-(idx as i16) - 1), spec, order);
                    }
                }
            }
        }
        // `grid-template-rows`: raw row track text, same handle convention as
        // the columns; web-layout parses it into row heights.
        Prop::GridRows => {
            let (a, b) = trim_range(value, 0, value.len());
            if b > a {
                let text = if base == NO_BASE {
                    push_grid_text(&value[a..b])
                } else {
                    Some(Str {
                        off: base + a as u32,
                        len: (b - a) as u32,
                    })
                };
                if let Some(text) = text {
                    if let Some(idx) = push_grid_str(text) {
                        c.offer(Prop::GridRows, Val::Px(-(idx as i16) - 1), spec, order);
                    }
                }
            }
        }
        Prop::BoxSizing => {
            let v = if trim_bytes(value).eq_ignore_ascii_case(b"border-box") {
                1
            } else {
                0
            };
            c.offer(Prop::BoxSizing, Val::Px(v), spec, order);
        }
        // Grid item placement: `span N`, `A`, `A / span N` and `A / B`.
        // `grid-column` carries both components, so the start is offered under
        // `GridColStart` from the same declaration; a later longhand wins.
        Prop::GridColSpan => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"auto") {
                c.offer(Prop::GridColSpan, Val::Px(0), spec, order);
                c.offer(Prop::GridColStart, Val::Px(0), spec, order);
            } else {
                let mut slash = None;
                let mut i = 0usize;
                while i < t.len() {
                    if t[i] == b'/' {
                        slash = Some(i);
                        break;
                    }
                    i += 1;
                }
                let (left, right) = match slash {
                    Some(p) => (&t[..p], &t[p + 1..]),
                    None => (t, &t[..0]),
                };
                let left = trim_bytes(left);
                let right = trim_bytes(right);
                let mut start = 0i16;
                let mut span = 0i16;
                if left.len() > 4 && left[..4].eq_ignore_ascii_case(b"span") {
                    if let Some((n, _)) = parse_num(trim_bytes(&left[4..])) {
                        span = clamp_range(n / 100, 0, 64);
                    }
                } else if let Some((n, _)) = parse_num(left) {
                    start = (clamp_range(n / 100, 1, 256) - 1) as i16;
                }
                if !right.is_empty() {
                    if right.len() > 4 && right[..4].eq_ignore_ascii_case(b"span") {
                        if let Some((n, _)) = parse_num(trim_bytes(&right[4..])) {
                            span = clamp_range(n / 100, 0, 64);
                        }
                    } else if let Some((n, _)) = parse_num(right) {
                        let end = clamp_range(n / 100, 1, 256);
                        span = (end - start - 1).clamp(0, 64);
                    }
                }
                c.offer(Prop::GridColStart, Val::Px(start), spec, order);
                c.offer(Prop::GridColSpan, Val::Px(span), spec, order);
                // Line numbers are a second, independent reading of the same
                // declaration: `1 / -1` means "the full row", which the span
                // form cannot express ("span -1" is not a span). Both are
                // offered and the layout pass prefers line numbers when set.
                let ls = parse_grid_line(left).unwrap_or(0);
                let le = parse_grid_line(right).unwrap_or(0);
                if ls != 0 || le != 0 {
                    c.offer(Prop::GridColLines, pack_lines(ls, le), spec, order);
                }
            }
        }
        // `grid-column: <start> / <end>` as plain line numbers.
        Prop::GridColLines => {
            let t = trim_bytes(value);
            let (left, right) = split_slash(t);
            c.offer(
                Prop::GridColLines,
                pack_lines(
                    parse_grid_line(trim_bytes(left)).unwrap_or(0),
                    parse_grid_line(trim_bytes(right)).unwrap_or(0),
                ),
                spec,
                order,
            );
        }
        // `grid-row: <start> / <end>` as plain line numbers. Row spans are
        // rare next to column spans, so they are only ever lines here.
        Prop::GridRowLines => {
            let t = trim_bytes(value);
            let (left, right) = split_slash(t);
            c.offer(
                Prop::GridRowLines,
                pack_lines(
                    parse_grid_line(trim_bytes(left)).unwrap_or(0),
                    parse_grid_line(trim_bytes(right)).unwrap_or(0),
                ),
                spec,
                order,
            );
        }
        // `grid-template-areas: "head head" "side main"`: raw quoted rows,
        // carried like `grid_cols` so the layout pass parses them.
        Prop::GridAreas => {
            if let Some(v) = raw_text_val(value, base, 0, value.len()) {
                c.offer(Prop::GridAreas, neg_handle(v), spec, order);
            }
        }
        // `grid-area: <name>` (the common modern form) or the four-line
        // shorthand `grid-area: <row-start> / <col-start> / <row-end> / <col-end>`.
        Prop::GridArea => {
            let t = trim_bytes(value);
            let mut parts = [&t[..0]; 4];
            let mut n = 0usize;
            let mut at = 0usize;
            while n < 4 && at <= t.len() {
                let mut end = at;
                while end < t.len() && t[end] != b'/' {
                    end += 1;
                }
                parts[n] = trim_bytes(&t[at..end]);
                n += 1;
                at = end + 1;
            }
            if n >= 4 && !parts[0].is_empty() {
                if let (Some(rs), Some(cs), Some(re_), Some(ce)) = (
                    parse_grid_line(parts[0]),
                    parse_grid_line(parts[1]),
                    parse_grid_line(parts[2]),
                    parse_grid_line(parts[3]),
                ) {
                    c.offer(Prop::GridRowLines, pack_lines(rs, re_), spec, order);
                    c.offer(Prop::GridColLines, pack_lines(cs, ce), spec, order);
                } else if let Some(v) = raw_text_val(value, base, 0, value.len()) {
                    c.offer(Prop::GridArea, neg_handle(v), spec, order);
                }
            } else if let Some(v) = raw_text_val(value, base, 0, value.len()) {
                c.offer(Prop::GridArea, neg_handle(v), spec, order);
            }
        }
        Prop::GridColStart => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"auto") {
                c.offer(Prop::GridColStart, Val::Px(0), spec, order);
            } else if let Some((n, _)) = parse_num(t) {
                let v = (clamp_range(n / 100, 1, 256) - 1) as i16;
                c.offer(Prop::GridColStart, Val::Px(v), spec, order);
            }
        }
        Prop::Clear => {
            let t = trim_bytes(value);
            let v = if t.eq_ignore_ascii_case(b"left") {
                1
            } else if t.eq_ignore_ascii_case(b"right") {
                2
            } else if t.eq_ignore_ascii_case(b"both") {
                3
            } else {
                0
            };
            c.offer(Prop::Clear, Val::Px(v), spec, order);
        }
        Prop::AlignItems => {
            let t = trim_bytes(value);
            let v = if t.eq_ignore_ascii_case(b"flex-start") || t.eq_ignore_ascii_case(b"start") {
                1
            } else if t.eq_ignore_ascii_case(b"center") {
                2
            } else if t.eq_ignore_ascii_case(b"flex-end") || t.eq_ignore_ascii_case(b"end") {
                3
            } else if t.eq_ignore_ascii_case(b"baseline") {
                4
            } else {
                // `stretch` and anything unknown restart at the initial value.
                0
            };
            c.offer(Prop::AlignItems, Val::Px(v), spec, order);
        }
        Prop::WordBreak => {
            let t = trim_bytes(value);
            let v = if t.eq_ignore_ascii_case(b"break-all") {
                1
            } else if t.eq_ignore_ascii_case(b"break-word") || t.eq_ignore_ascii_case(b"anywhere") {
                2
            } else {
                0
            };
            c.offer(Prop::WordBreak, Val::Px(v), spec, order);
        }
        // Accepted-but-unconsumed: values are dropped on purpose, the name is
        // merely no longer reported as an unsupported property.
        Prop::NoOp => {}
        // Background tiling sub-values: the raw text is kept for web-image,
        // which assembles them into `Style::bg_spec` (`size;position;repeat`).
        Prop::BgRepeat | Prop::BgPos | Prop::BgSize => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"none") || t.is_empty() {
                c.offer(prop, Val::None, spec, order);
                return;
            }
            if let Some(v) = raw_text_val(value, vbase, 0, value.len()) {
                c.offer(prop, neg_handle(v), spec, order);
            }
        }
        // `transform` / `transform-origin`: raw text for the painter, which
        // parses it into a 2x3 matrix. `none` clears (identity); an
        // unparsable value also degrades to identity in the painter.
        Prop::Transform | Prop::TransformOrigin => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"none") || t.is_empty() {
                c.offer(prop, Val::None, spec, order);
                return;
            }
            if let Some(v) = raw_text_val(value, vbase, 0, value.len()) {
                c.offer(prop, neg_handle(v), spec, order);
            }
        }
        // `text-overflow`: only the ellipsis idiom matters (`clip` is the
        // default and stays 0).
        Prop::TextOverflow => {
            let t = trim_bytes(value);
            let v: i16 = if t.eq_ignore_ascii_case(b"ellipsis") || t.eq_ignore_ascii_case(b"\"...\"")
            {
                1
            } else {
                0
            };
            c.offer(Prop::TextOverflow, Val::Px(v), spec, order);
        }
        // `box-shadow`: raw text for web-image (it rasterises the shadow);
        // `none` clears.
        Prop::BoxShadow => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"none") {
                c.offer(Prop::BoxShadow, Val::None, spec, order);
                return;
            }
            if let Some(v) = raw_text_val(value, vbase, 0, value.len()) {
                c.offer(Prop::BoxShadow, neg_handle(v), spec, order);
            }
        }
        // `z-index`: signed stacking order; `auto` is ignored (paint treats
        // it as 0 among positioned fragments).
        Prop::ZIndex => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"auto") {
                return;
            }
            if let Some((h, _)) = parse_num(t) {
                c.offer(
                    Prop::ZIndex,
                    Val::Px(clamp_range(h / 100, -32_768, 32_767)),
                    spec,
                    order,
                );
            }
        }
        // `flex` shorthand: `<grow> [<shrink> [<basis>]]`, or one of the
        // keywords `none` (0 0 auto), `auto` (1 1 auto) and `initial`.
        Prop::FlexGrow | Prop::FlexShrink | Prop::FlexBasis => parse_flex(prop, value, spec, order, c),
        // `content` for a generated box: a literal string is kept verbatim,
        // `""` becomes an empty box, `none`/`normal` means "no box", and
        // `attr(x)` keeps a marker (byte 0x01 then the attribute name) so
        // `pseudo_style` can resolve it against the element.
        Prop::Content => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"none") {
                c.offer(Prop::Content, Val::None, spec, order);
                return;
            }
            if t.eq_ignore_ascii_case(b"normal")
                || t.eq_ignore_ascii_case(b"initial")
                || t.eq_ignore_ascii_case(b"inherit")
                || starts_ci(t, b"url(")
                || starts_ci(t, b"counter(")
                || starts_ci(t, b"counters(")
            {
                return;
            }
            if let Some((s, e, _)) = next_token(t, 0) {
                let tok = trim_bytes(&t[s..e]);
                // A quoted string is the whole value: spaces inside it are
                // content text, not token separators, so check the full
                // trimmed value instead of the first token.
                let whole = t;
                if whole.len() >= 2
                    && (whole[0] == b'"' || whole[0] == b'\'')
                    && whole[whole.len() - 1] == whole[0]
                {
                    let inner = &whole[1..whole.len() - 1];
                    if inner.is_empty() {
                        // `content: ""` still generates an (empty) inline box.
                        if let Some(idx) = push_grid_str(Str::EMPTY) {
                            c.offer(Prop::Content, Val::Px(-(idx as i16) - 1), spec, order);
                        }
                    } else {
                        // Copy the literal into the generated-text pool. A
                        // direct arena `Str` would have to account for the
                        // value's position inside the sheet buffer and for
                        // `var()` rewrites; copying keeps one code path.
                        if let Some(text) = push_content_text(inner) {
                            if let Some(idx) = push_grid_str(text) {
                                c.offer(Prop::Content, Val::Px(-(idx as i16) - 1), spec, order);
                            }
                        }
                    }
                    return;
                }
                if starts_ci(tok, b"attr(") {
                    let at = 5usize; // skip `attr(`
                    let mut end = tok.len();
                    while end > at && tok[end - 1] != b')' {
                        end -= 1;
                    }
                    let name = trim_bytes(&tok[at..end.saturating_sub(1)]);
                    let mut buf = [0u8; 96];
                    buf[0] = 0x01;
                    let mut n = 1usize;
                    let mut k = 0usize;
                    while k < name.len() && n < buf.len() {
                        buf[n] = name[k];
                        n += 1;
                        k += 1;
                    }
                    if let Some(text) = push_grid_text(&buf[..n]) {
                        if let Some(idx) = push_grid_str(text) {
                            c.offer(Prop::Content, Val::Px(-(idx as i16) - 1), spec, order);
                        }
                    }
                }
            }
        }
        // `border-spacing: <length> <length>?`: the larger value wins, in px.
        Prop::BorderSpacing => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"normal") {
                c.offer(Prop::BorderSpacing, Val::None, spec, order);
                return;
            }
            let mut big: i32 = 0;
            let mut i = 0usize;
            while let Some((a, b, next)) = next_token(t, i) {
                i = next;
                if let Some(v) = parse_len(&t[a..b]) {
                    if let Some(px) = len_px(v, 16, MEDIA_VW, MEDIA_VH) {
                        if px.abs() > big.abs() {
                            big = px;
                        }
                    }
                }
            }
            c.offer(Prop::BorderSpacing, Val::Px(big.clamp(0, 65_535) as i16), spec, order);
        }
        // `table-layout: fixed` lets the first row fix the column widths.
        Prop::TableLayout => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"fixed") {
                c.offer(Prop::TableLayout, Val::Px(1), spec, order);
            } else if t.eq_ignore_ascii_case(b"auto") {
                c.offer(Prop::TableLayout, Val::Px(0), spec, order);
            }
        }
        // `vertical-align` keywords; reached only through the direct offer in
        // the name-based branch above, kept for symmetry.
        Prop::VAlignKw => {
            let t = trim_bytes(value);
            let k = if t.eq_ignore_ascii_case(b"top") {
                Some(1)
            } else if t.eq_ignore_ascii_case(b"middle") {
                Some(2)
            } else if t.eq_ignore_ascii_case(b"bottom") {
                Some(3)
            } else if t.eq_ignore_ascii_case(b"baseline") {
                Some(0)
            } else {
                None
            };
            if let Some(k) = k {
                c.offer(Prop::VAlignKw, Val::Px(k), spec, order);
            }
        }
        // `object-fit` keywords for replaced content.
        Prop::ObjectFit => {
            let t = trim_bytes(value);
            let k = if t.eq_ignore_ascii_case(b"fill") {
                Some(0)
            } else if t.eq_ignore_ascii_case(b"contain") {
                Some(1)
            } else if t.eq_ignore_ascii_case(b"cover") {
                Some(2)
            } else if t.eq_ignore_ascii_case(b"none") {
                Some(3)
            } else if t.eq_ignore_ascii_case(b"scale-down") {
                Some(4)
            } else {
                None
            };
            if let Some(k) = k {
                c.offer(Prop::ObjectFit, Val::Px(k), spec, order);
            }
        }
        // `object-position`: raw declared text, parsed by the painter.
        Prop::ObjectPos => {
            if let Some(v) = raw_text_val(value, base, 0, value.len()) {
                c.offer(Prop::ObjectPos, neg_handle(v), spec, order);
            }
        }
        // `opacity` as a 0..=255 alpha multiplier.
        Prop::Opacity => {
            let t = trim_bytes(value);
            if let Some((h, used)) = parse_num(t) {
                let tail = trim_bytes(&t[used..]);
                let raw = if tail == b"%" {
                    (h.saturating_mul(255)) / 10_000
                } else {
                    (h.saturating_mul(255)) / 100
                };
                c.offer(
                    Prop::Opacity,
                    Val::Px(clamp_range(raw, 0, 255) as i16),
                    spec,
                    order,
                );
            }
        }
        // `text-decoration-color`; `0` means "use the text colour".
        Prop::DecoColor => {
            let t = trim_bytes(value);
            if t.eq_ignore_ascii_case(b"currentcolor") {
                c.offer(Prop::DecoColor, Val::Px(0), spec, order);
            } else if let Some(col) = parse_color_alpha(t) {
                c.offer(Prop::DecoColor, Val::Color(col), spec, order);
            }
        }
    }
}

/// Parse the `flex` shorthand and its longhands into `Prop::FlexGrow` etc.
/// Factors are stored times 100 so layout can do integer math.
fn parse_flex(prop: Prop, value: &[u8], spec: u16, order: u16, c: &mut Cascade) {
    let t = trim_bytes(value);
    if t.eq_ignore_ascii_case(b"none") {
        c.offer(Prop::FlexGrow, Val::Px(0), spec, order);
        c.offer(Prop::FlexShrink, Val::Px(0), spec, order);
        c.offer(Prop::FlexBasis, Val::Px(0), spec, order);
        return;
    }
    if t.eq_ignore_ascii_case(b"auto") || t.eq_ignore_ascii_case(b"initial") {
        c.offer(Prop::FlexGrow, Val::Px(100), spec, order);
        c.offer(Prop::FlexShrink, Val::Px(100), spec, order);
        c.offer(Prop::FlexBasis, Val::Px(0), spec, order);
        return;
    }
    if prop == Prop::FlexBasis {
        match t {
            b"auto" | b"content" => c.offer(Prop::FlexBasis, Val::Px(0), spec, order),
            _ => {
                if let Some(v) = parse_len(t) {
                    c.offer(Prop::FlexBasis, v, spec, order);
                }
            }
        }
        return;
    }
    if prop == Prop::FlexGrow || prop == Prop::FlexShrink {
        if let Some((h, _)) = parse_num(t) {
            c.offer(prop, Val::Px(clamp_range(h, 0, 25_500)), spec, order);
        }
        return;
    }
    // Shorthand: `<grow> [<shrink>] [<basis>]` in any combination.
    let mut grow = false;
    let mut shrink = false;
    let mut basis = false;
    let mut pos = 0usize;
    while let Some((s, e, next)) = next_token(t, pos) {
        let tok = trim_bytes(&t[s..e]);
        if tok.is_empty() {
            pos = next;
            continue;
        }
        if !grow {
            if let Some((h, _)) = parse_num(tok) {
                c.offer(Prop::FlexGrow, Val::Px(clamp_range(h, 0, 25_500)), spec, order);
                grow = true;
                pos = next;
                continue;
            }
        }
        if !shrink && !basis {
            if let Some((h, _)) = parse_num(tok) {
                c.offer(Prop::FlexShrink, Val::Px(clamp_range(h, 0, 25_500)), spec, order);
                shrink = true;
                pos = next;
                continue;
            }
        }
        if !basis {
            match tok {
                b"auto" | b"content" => c.offer(Prop::FlexBasis, Val::Px(0), spec, order),
                _ => {
                    if let Some(v) = parse_len(tok) {
                        c.offer(Prop::FlexBasis, v, spec, order);
                    }
                }
            }
            basis = true;
        }
        pos = next;
    }
}

/// Expand the `flex` shorthand (`<grow> [<shrink>] [<basis>]`, plus the
/// `none`/`auto`/`initial` keywords) into the three longhand declarations.
///
/// Factors are offered times 100 to match `Style::flex_grow` /
/// `Style::flex_shrink`. The basis keeps the same encoding as the
/// `flex-basis` longhand: `0` means `auto`, a positive number is a px length,
/// and a negative number is `-percent` of the container's content width
/// (layout resolves that, because only layout knows the container width).
fn parse_flex_shorthand(value: &[u8], spec: u16, order: u16, c: &mut Cascade) {
    let t = trim_bytes(value);
    if t.is_empty() {
        return;
    }
    if t.eq_ignore_ascii_case(b"none") {
        // 0 0 auto
        c.offer(Prop::FlexGrow, Val::Px(0), spec, order);
        c.offer(Prop::FlexShrink, Val::Px(0), spec, order);
        c.offer(Prop::FlexBasis, Val::Px(0), spec, order);
        return;
    }
    if t.eq_ignore_ascii_case(b"auto") {
        // 1 1 auto
        c.offer(Prop::FlexGrow, Val::Px(100), spec, order);
        c.offer(Prop::FlexShrink, Val::Px(100), spec, order);
        c.offer(Prop::FlexBasis, Val::Px(0), spec, order);
        return;
    }
    if t.eq_ignore_ascii_case(b"initial") {
        // 0 1 auto
        c.offer(Prop::FlexGrow, Val::Px(0), spec, order);
        c.offer(Prop::FlexShrink, Val::Px(100), spec, order);
        c.offer(Prop::FlexBasis, Val::Px(0), spec, order);
        return;
    }
    // Components: up to two unitless numbers (grow, then shrink) and one
    // length or percentage (basis), in that order. An omitted component keeps
    // its initial value, so `flex: 1` means `1 1 0%`.
    let mut grow: Option<i16> = None;
    let mut shrink: Option<i16> = None;
    let mut basis: Option<Val> = None;
    let mut pos = 0usize;
    while let Some((s, e, next)) = next_token(t, pos) {
        pos = next;
        let tok = trim_bytes(&t[s..e]);
        if tok.is_empty() {
            continue;
        }
        let mut unit = false;
        for &b in tok {
            if b == b'%' || b.is_ascii_alphabetic() {
                unit = true;
            }
        }
        if !unit {
            if let Some((h, used)) = parse_num(tok) {
                if used == tok.len() {
                    let v = clamp_range(h, 0, 25_500);
                    if grow.is_none() {
                        grow = Some(v);
                    } else if shrink.is_none() {
                        shrink = Some(v);
                    }
                    continue;
                }
            }
        }
        if basis.is_none() {
            if let Some(v) = parse_len(tok) {
                basis = Some(v);
            }
        }
    }
    c.offer(Prop::FlexGrow, Val::Px(grow.unwrap_or(100)), spec, order);
    c.offer(
        Prop::FlexShrink,
        Val::Px(shrink.unwrap_or(100)),
        spec,
        order,
    );
    c.offer(Prop::FlexBasis, basis.unwrap_or(Val::Px(0)), spec, order);
}

/// Offer a `url(...)` image value: intern its arena span in the image table and
/// encode `(index << 2) | data-flag` into `Val::Px`.
fn offer_image(
    c: &mut Cascade,
    prop: Prop,
    url: &[u8],
    base: u32,
    off: usize,
    spec: u16,
    order: u16,
) {
    if base == NO_BASE || url.is_empty() {
        return;
    }
    let data = starts_ci(url, b"data:");
    let s = Str {
        off: base + off as u32,
        len: url.len() as u32,
    };
    if let Some(idx) = push_img_url(s) {
        let flags = if data { IMG_FLAG_DATA } else { 0 };
        c.offer(prop, Val::Px(((idx as i16) << 2) | flags), spec, order);
    }
}

/// `true` for a `background-repeat` keyword.
fn is_bg_repeat_word(tok: &[u8]) -> bool {
    tok.eq_ignore_ascii_case(b"no-repeat")
        || tok.eq_ignore_ascii_case(b"repeat")
        || tok.eq_ignore_ascii_case(b"repeat-x")
        || tok.eq_ignore_ascii_case(b"repeat-y")
        || tok.eq_ignore_ascii_case(b"space")
        || tok.eq_ignore_ascii_case(b"round")
}

/// Keywords the `background` shorthand consumes without a Style field:
/// attachment, origin/clip boxes and resets.
fn is_bg_ignored_word(tok: &[u8]) -> bool {
    tok.eq_ignore_ascii_case(b"scroll")
        || tok.eq_ignore_ascii_case(b"fixed")
        || tok.eq_ignore_ascii_case(b"local")
        || tok.eq_ignore_ascii_case(b"border-box")
        || tok.eq_ignore_ascii_case(b"padding-box")
        || tok.eq_ignore_ascii_case(b"content-box")
        || tok.eq_ignore_ascii_case(b"text")
        || tok.eq_ignore_ascii_case(b"none")
        || tok.eq_ignore_ascii_case(b"inherit")
        || tok.eq_ignore_ascii_case(b"initial")
        || tok.eq_ignore_ascii_case(b"unset")
        || tok.eq_ignore_ascii_case(b"repeat-x")
}

/// End of the current comma-separated background layer (paren/quote aware).
fn bg_layer_end(value: &[u8], from: usize) -> usize {
    let mut i = from;
    let mut q = 0u8;
    let mut depth = 0i32;
    while i < value.len() {
        let b = value[i];
        if q != 0 {
            if b == q {
                q = 0;
            }
        } else if b == b'"' || b == b'\'' {
            q = b;
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            if depth > 0 {
                depth -= 1;
            }
        } else if b == b',' && depth == 0 {
            return i;
        }
        i += 1;
    }
    value.len()
}

/// `true` when the token contains a gradient function (vendor prefixes too).
fn is_gradient_token(tok: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 9 <= tok.len() {
        if starts_ci(&tok[i..], b"gradient(") {
            return true;
        }
        i += 1;
    }
    false
}

/// Parse the full `background` shorthand: colour, `url()`/gradient image,
/// 1-2 position values, `/<size>`, repeat keyword, attachment (ignored) and
/// comma-separated layers. Only one image and one geometry tuple are stored,
/// so the first (top-most) layer supplies them and the last layer supplies the
/// colour, matching what the painter can represent.
/// `background-position-x` / `background-position-y` (and the mask
/// equivalents). Paint parses a packed `<x> <y>` pair, so an axis-only value
/// is completed with `center` for the other axis.
fn bg_axis_value(value: &[u8], c: &mut Cascade, spec: u16, order: u16, x: bool) {
    let t = trim_bytes(value);
    if t.is_empty() {
        return;
    }
    if t.eq_ignore_ascii_case(b"inherit")
        || t.eq_ignore_ascii_case(b"initial")
        || t.eq_ignore_ascii_case(b"unset")
        || t.eq_ignore_ascii_case(b"revert")
    {
        return;
    }
    let mut buf = [0u8; 64];
    let mut n = 0usize;
    if !x {
        let word = b"center ";
        let mut k = 0usize;
        while k < word.len() {
            buf[n] = word[k];
            n += 1;
            k += 1;
        }
    }
    let mut k = 0usize;
    while k < t.len() && n + 1 < buf.len() {
        buf[n] = t[k];
        n += 1;
        k += 1;
    }
    if let Some(v) = raw_text_val(&buf[..n], NO_BASE, 0, n) {
        c.offer(Prop::BgPos, neg_handle(v), spec, order);
    }
}

fn parse_background(value: &[u8], base: u32, c: &mut Cascade, spec: u16, order: u16) {
    // A shorthand resets every longhand it covers.
    c.offer(Prop::BgImage, Val::None, spec, order);
    c.offer(Prop::BgColor, Val::None, spec, order);
    c.offer(Prop::BgPos, Val::None, spec, order);
    c.offer(Prop::BgSize, Val::None, spec, order);
    c.offer(Prop::BgRepeat, Val::None, spec, order);
    let mut i = 0usize;
    let mut layer = 0usize;
    let mut have_image = false;
    while i < value.len() {
        let end = bg_layer_end(value, i);
        if end > i {
            let mut t = i;
            let mut pos: (usize, usize) = (0, 0);
            let mut size: (usize, usize) = (0, 0);
            let mut rep: (usize, usize) = (0, 0);
            let mut after_slash = false;
            while t < end {
                while t < end && is_space_byte(value[t]) {
                    t += 1;
                }
                if t >= end {
                    break;
                }
                let ts = t;
                let mut slash = usize::MAX;
                let mut q = 0u8;
                let mut depth = 0i32;
                while t < end {
                    let b = value[t];
                    if q != 0 {
                        if b == q {
                            q = 0;
                        }
                    } else if b == b'"' || b == b'\'' {
                        q = b;
                    } else if b == b'(' {
                        depth += 1;
                    } else if b == b')' {
                        if depth > 0 {
                            depth -= 1;
                        }
                    } else if b == b'/' && depth == 0 {
                        if slash == usize::MAX {
                            slash = t;
                        }
                    } else if is_space_byte(b) && depth == 0 {
                        break;
                    }
                    t += 1;
                }
                let te = t;
                if te <= ts {
                    continue;
                }
                let tok = &value[ts..te];
                if tok == b"/" {
                    // `center / cover`: with spaces around the slash it
                    // arrives as its own token.
                    after_slash = true;
                    continue;
                }
                if starts_ci(tok, b"url(") {
                    if !have_image {
                        if let Some((a, b, _)) = url_inner(value, ts) {
                            offer_image(c, Prop::BgImage, &value[a..b], base, a, spec, order);
                            have_image = true;
                        }
                    }
                    continue;
                }
                if let Some((a, b)) = gradient_range(tok) {
                    if !have_image {
                        if let Some(v) = raw_text_val(value, base, ts + a, ts + b) {
                            c.offer(Prop::BgImage, neg_handle(v), spec, order);
                            have_image = true;
                        }
                    }
                    continue;
                }
                if is_gradient_token(tok) {
                    if !have_image {
                        if let Some(v) = raw_text_val(value, base, ts, te) {
                            c.offer(Prop::BgImage, neg_handle(v), spec, order);
                            have_image = true;
                        }
                    }
                    continue;
                }
                if is_bg_repeat_word(tok) {
                    if layer == 0 {
                        if rep.1 <= rep.0 {
                            rep = (ts, te);
                        } else {
                            rep.1 = te;
                        }
                    }
                    continue;
                }
                if is_bg_ignored_word(tok) {
                    continue;
                }
                if tok.eq_ignore_ascii_case(b"transparent") {
                    // The colour covers the whole element; the last layer wins.
                    c.offer(Prop::BgColor, Val::Kw(KW_TRANSPARENT), spec, order);
                    continue;
                }
                if let Some(col) = parse_color_alpha(tok) {
                    c.offer(Prop::BgColor, Val::Color(col), spec, order);
                    continue;
                }
                // Position, `/<size>`, or a bare size token after the slash.
                if slash != usize::MAX && slash < te {
                    if slash > ts && layer == 0 && pos.1 <= pos.0 {
                        pos = (ts, slash);
                    }
                    if slash + 1 < te && layer == 0 && size.1 <= size.0 {
                        size = (slash + 1, te);
                    }
                    after_slash = true;
                } else if after_slash {
                    if layer == 0 {
                        if size.1 <= size.0 {
                            size = (ts, te);
                        } else {
                            size.1 = te;
                        }
                    }
                } else if layer == 0 {
                    if pos.1 <= pos.0 {
                        pos = (ts, te);
                    } else {
                        pos.1 = te;
                    }
                }
            }
            if layer == 0 {
                if pos.1 > pos.0 {
                    if let Some(v) = raw_text_val(value, base, pos.0, pos.1) {
                        c.offer(Prop::BgPos, neg_handle(v), spec, order);
                    }
                }
                if size.1 > size.0 {
                    if let Some(v) = raw_text_val(value, base, size.0, size.1) {
                        c.offer(Prop::BgSize, neg_handle(v), spec, order);
                    }
                }
                if rep.1 > rep.0 {
                    if let Some(v) = raw_text_val(value, base, rep.0, rep.1) {
                        c.offer(Prop::BgRepeat, neg_handle(v), spec, order);
                    }
                }
            }
        }
        layer += 1;
        if end >= value.len() {
            break;
        }
        i = end + 1;
    }
}

fn parse_edges(name: &[u8], value: &[u8], spec: u16, order: u16, c: &mut Cascade) {
    let margin = name.eq_ignore_ascii_case(b"margin");
    let props: [Prop; 4] = if margin {
        [
            Prop::MarginTop,
            Prop::MarginRight,
            Prop::MarginBottom,
            Prop::MarginLeft,
        ]
    } else {
        [
            Prop::PaddingTop,
            Prop::PaddingRight,
            Prop::PaddingBottom,
            Prop::PaddingLeft,
        ]
    };
    let mut vals = [Val::None; 4];
    let mut cnt = 0usize;
    let mut i = 0usize;
    while cnt < 4 {
        let (s, e, next) = match next_token(value, i) {
            Some(t) => t,
            None => break,
        };
        i = next;
        let tok = &value[s..e];
        if margin && (tok.eq_ignore_ascii_case(b"auto") || tok.eq_ignore_ascii_case(b"inherit")) {
            if tok.eq_ignore_ascii_case(b"inherit") {
                return;
            }
            vals[cnt] = Val::Kw(KW_AUTO);
            cnt += 1;
            continue;
        }
        let parsed = if margin { parse_len(tok) } else { pad_len(tok) };
        match parsed {
            Some(v) => {
                vals[cnt] = v;
                cnt += 1;
            }
            None => return,
        }
    }
    if cnt == 0 {
        return;
    }
    let (t, r, b, l) = match cnt {
        1 => (vals[0], vals[0], vals[0], vals[0]),
        2 => (vals[0], vals[1], vals[0], vals[1]),
        3 => (vals[0], vals[1], vals[2], vals[1]),
        _ => (vals[0], vals[1], vals[2], vals[3]),
    };
    c.offer(props[0], t, spec, order);
    c.offer(props[1], r, spec, order);
    c.offer(props[2], b, spec, order);
    c.offer(props[3], l, spec, order);
}

/// Maps a `list-style` / `list-style-type` token to the shared `Style.list`
/// encoding: 0 none, 1 disc, 2 decimal, 3 circle, 4 square, 5 lower-roman,
/// 6 upper-roman, 7 lower-alpha, 8 upper-alpha. `inside` / `outside` and
/// unknown tokens return `None`; unimplemented counter styles stay decimal.
fn list_type_code(tok: &[u8]) -> Option<u8> {
    let t = trim_bytes(tok);
    if let Some(k) = keyword_bytes(tok) {
        match k {
            KW_NONE => return Some(0),
            KW_DISC => return Some(1),
            KW_DECIMAL => return Some(2),
            KW_CIRCLE => return Some(3),
            KW_SQUARE => return Some(4),
            _ => {}
        }
    }
    if t.eq_ignore_ascii_case(b"decimal-leading-zero") {
        Some(2)
    } else if t.eq_ignore_ascii_case(b"lower-roman") {
        Some(5)
    } else if t.eq_ignore_ascii_case(b"upper-roman") {
        Some(6)
    } else if t.eq_ignore_ascii_case(b"lower-alpha") || t.eq_ignore_ascii_case(b"lower-latin") {
        Some(7)
    } else if t.eq_ignore_ascii_case(b"upper-alpha") || t.eq_ignore_ascii_case(b"upper-latin") {
        Some(8)
    } else if t.eq_ignore_ascii_case(b"lower-greek") {
        Some(2)
    } else {
        None
    }
}

fn parse_border(value: &[u8], spec: u16, order: u16, c: &mut Cascade) {
    let mut width: Option<Val> = None;
    let mut color: Option<u32> = None;
    let mut none = false;
    let mut transparent = false;
    let mut i = 0usize;
    while let Some((s, e, next)) = next_token(value, i) {
        i = next;
        let tok = &value[s..e];
        if starts_ci(tok, b"url(") {
            continue;
        }
        if let Some(k) = keyword_bytes(tok) {
            if k == KW_NONE || k == KW_NORMAL || k == KW_INITIAL {
                none = true;
                continue;
            }
            if k == KW_THIN || k == KW_MEDIUM || k == KW_THICK {
                width = Some(Val::Px(kw_border(k)));
                continue;
            }
            if k == KW_SOLID || k == KW_DASHED || k == KW_DOTTED {
                continue;
            }
        }
        if tok.eq_ignore_ascii_case(b"transparent") {
            color = Some(0);
            transparent = true;
            continue;
        }
        if let Some(v) = parse_len(tok) {
            width = Some(v);
            continue;
        }
        if let Some(col) = parse_color_alpha(tok) {
            color = Some(col);
        }
    }
    if none {
        c.offer(Prop::Border, Val::Px(0), spec, order);
    } else if let Some(w) = width {
        c.offer(Prop::BorderWidth, w, spec, order);
    }
    if transparent {
        c.offer(Prop::BorderColor, Val::Kw(KW_TRANSPARENT), spec, order);
    } else if let Some(col) = color {
        c.offer(Prop::BorderColor, Val::Color(col), spec, order);
    }
}

/// `border-top` / `border-right` / `border-bottom` / `border-left`.
///
/// Same token grammar as the `border` shorthand, but only the named edge is
/// affected: the width goes to that edge, a spelled colour updates the shared
/// border colour, and `none` (or `hidden`) zeroes just that edge. Style
/// keywords are accepted and ignored, matching `parse_border`.
fn parse_side_border(value: &[u8], side: Prop, spec: u16, order: u16, c: &mut Cascade) {
    let mut width: Option<Val> = None;
    let mut color: Option<u32> = None;
    let mut none = false;
    let mut transparent = false;
    let mut i = 0usize;
    while let Some((s, e, next)) = next_token(value, i) {
        i = next;
        let tok = &value[s..e];
        if starts_ci(tok, b"url(") {
            continue;
        }
        if tok.eq_ignore_ascii_case(b"hidden") {
            none = true;
            continue;
        }
        if let Some(k) = keyword_bytes(tok) {
            if k == KW_NONE || k == KW_NORMAL || k == KW_INITIAL {
                none = true;
                continue;
            }
            if k == KW_THIN || k == KW_MEDIUM || k == KW_THICK {
                width = Some(Val::Px(kw_border(k)));
                continue;
            }
            if k == KW_SOLID || k == KW_DASHED || k == KW_DOTTED {
                continue;
            }
        }
        if tok.eq_ignore_ascii_case(b"transparent") {
            transparent = true;
            continue;
        }
        if let Some(v) = parse_len(tok) {
            width = Some(v);
            continue;
        }
        if let Some(col) = parse_color_alpha(tok) {
            color = Some(col);
        }
    }
    if none || transparent {
        c.offer(side, Val::Px(0), spec, order);
    } else if let Some(w) = width {
        c.offer(side, w, spec, order);
    }
    if let Some(col) = color {
        c.offer(Prop::BorderColor, Val::Color(col), spec, order);
    }
}

fn parse_font_shorthand(value: &[u8], spec: u16, order: u16, c: &mut Cascade) {
    // A shorthand resets every longhand it covers: weight and style go back
    // to normal and `line-height` to normal unless the value spells them out.
    // The resets are offered first so explicit values below win.
    c.offer(Prop::FontWeight, Val::Kw(KW_NORMAL), spec, order);
    c.offer(Prop::FontStyle, Val::Kw(KW_NORMAL), spec, order);
    c.offer(Prop::LineHeight, Val::None, spec, order);
    // `font` also resets the family to its initial value (the default atlas).
    c.offer(Prop::FontFamily, Val::Kw(0), spec, order);
    let mut i = 0usize;
    let mut size_seen = false;
    let mut fam_at: Option<usize> = None;
    while let Some((s, e, next)) = next_token(value, i) {
        i = next;
        let tok = &value[s..e];
        if tok.eq_ignore_ascii_case(b"bold") || tok.eq_ignore_ascii_case(b"bolder") {
            c.offer(Prop::FontWeight, Val::Kw(KW_BOLD), spec, order);
            continue;
        }
        if tok.eq_ignore_ascii_case(b"italic") || tok.eq_ignore_ascii_case(b"oblique") {
            c.offer(Prop::FontStyle, Val::Kw(KW_ITALIC), spec, order);
            continue;
        }
        let mut split = false;
        let mut k = 0usize;
        while k < tok.len() {
            if tok[k] == b'/' {
                split = true;
                break;
            }
            k += 1;
        }
        if split {
            let (a, b) = (trim_bytes(&tok[..k]), trim_bytes(&tok[k + 1..]));
            if let Some(v) = parse_font_size(a) {
                c.offer(Prop::FontSize, v, spec, order);
                size_seen = true;
                fam_at = Some(next);
            }
            if let Some(v) = parse_line_height(b) {
                c.offer(Prop::LineHeight, v, spec, order);
            }
            continue;
        }
        if !size_seen {
            if let Some(v) = parse_font_size(tok) {
                c.offer(Prop::FontSize, v, spec, order);
                size_seen = true;
                fam_at = Some(next);
            }
        } else if fam_at.is_none() {
            // The token after the size (and after an optional line-height)
            // starts the family list.
            fam_at = Some(s);
        }
    }
    // `font: ... <family list>`: classify from the first usable candidate.
    if let Some(at) = fam_at {
        let fam = &value[at..];
        if !trim_bytes(fam).is_empty() {
            c.offer(Prop::FontFamily, Val::Kw(classify_family_list(fam)), spec, order);
        }
    }
}

/// `font-family` -> `Val::Kw(class)` where class is 0 serif, 1 sans-serif,
/// 2 monospace. Candidates are tried left to right and an unknown family
/// (a web font that cannot be loaded) is skipped, so
/// `"Custom Web Font", sans-serif` still ends at sans-serif.
fn parse_font_family(value: &[u8]) -> Option<Val> {
    let t = trim_bytes(value);
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case(b"inherit") {
        return Some(Val::Kw(KW_INHERIT));
    }
    if t.eq_ignore_ascii_case(b"initial") || t.eq_ignore_ascii_case(b"unset") {
        return Some(Val::None);
    }
    Some(Val::Kw(classify_family_list(t)))
}

/// Classify a comma-separated family list; 0 (the default serif atlas) when
/// no candidate is recognised.
fn classify_family_list(list: &[u8]) -> u8 {
    let mut i = 0usize;
    while i <= list.len() {
        let start = i;
        let mut quote = 0u8;
        while i < list.len() {
            let b = list[i];
            if quote != 0 {
                if b == quote {
                    quote = 0;
                }
            } else if b == b'"' || b == b'\'' {
                quote = b;
            } else if b == b',' {
                break;
            }
            i += 1;
        }
        let name = trim_bytes(&list[start..i]);
        if !name.is_empty() {
            if let Some(kind) = classify_family(name) {
                return kind;
            }
        }
        if i >= list.len() {
            break;
        }
        i += 1;
    }
    0
}

/// Classify one family name: quotes are ignored and the match is ASCII
/// case-insensitive. Generic keywords (`sans-serif`, `monospace`, `serif`,
/// `system-ui`, `ui-*`) and the common bitmap-era families are known.
fn classify_family(name: &[u8]) -> Option<u8> {
    let mut buf = [0u8; 64];
    let mut n = 0usize;
    let mut k = 0usize;
    while k < name.len() && n < buf.len() {
        let b = name[k];
        k += 1;
        if b == b'"' || b == b'\'' {
            continue;
        }
        buf[n] = if b.is_ascii_uppercase() { b + 32 } else { b };
        n += 1;
    }
    let s = &buf[..n];
    // Generic families first: `sans-serif` also contains `serif`, so the
    // specific checks have to run before the generic serif test.
    if substring(s, b"mono") {
        return Some(2);
    }
    if substring(s, b"sans") {
        return Some(1);
    }
    if substring(s, b"serif") {
        return Some(0);
    }
    const MONO: &[&[u8]] = &[
        b"courier",
        b"consolas",
        b"menlo",
        b"monaco",
        b"sfmono-regular",
        b"lucida console",
    ];
    const SANS: &[&[u8]] = &[
        b"verdana",
        b"arial",
        b"helvetica",
        b"tahoma",
        b"trebuchet",
        b"segoe ui",
        b"system-ui",
        b"-apple-system",
        b"roboto",
        b"liberation sans",
        b"dejavu sans",
    ];
    const SERIF: &[&[u8]] = &[
        b"times",
        b"georgia",
        b"garamond",
        b"palatino",
        b"cambria",
    ];
    let mut i = 0usize;
    while i < MONO.len() {
        if substring(s, MONO[i]) {
            return Some(2);
        }
        i += 1;
    }
    i = 0;
    while i < SANS.len() {
        if substring(s, SANS[i]) {
            return Some(1);
        }
        i += 1;
    }
    i = 0;
    while i < SERIF.len() {
        if substring(s, SERIF[i]) {
            return Some(0);
        }
        i += 1;
    }
    None
}

/// ASCII substring search (`needle` must be non-empty).
fn substring(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || hay.len() < needle.len() {
        return false;
    }
    let last = hay.len() - needle.len();
    let mut i = 0usize;
    while i <= last {
        let mut j = 0usize;
        while j < needle.len() && hay[i + j] == needle[j] {
            j += 1;
        }
        if j == needle.len() {
            return true;
        }
        i += 1;
    }
    false
}

// ---------------------------------------------------------------------------
// Declarations -> Prop
// ---------------------------------------------------------------------------

fn prop_for_name(name: &[u8]) -> Prop {
    if name.eq_ignore_ascii_case(b"color") {
        Prop::Color
    } else if name.eq_ignore_ascii_case(b"background")
        || name.eq_ignore_ascii_case(b"background-color")
    {
        Prop::BgColor
    } else if name.eq_ignore_ascii_case(b"font-size") {
        Prop::FontSize
    } else if name.eq_ignore_ascii_case(b"font-weight") {
        Prop::FontWeight
    } else if name.eq_ignore_ascii_case(b"font-style") {
        Prop::FontStyle
    } else if name.eq_ignore_ascii_case(b"font-family") {
        Prop::FontFamily
    } else if name.eq_ignore_ascii_case(b"text-decoration")
        || name.eq_ignore_ascii_case(b"text-decoration-line")
    {
        Prop::TextDecoration
    } else if name.eq_ignore_ascii_case(b"text-align") {
        Prop::TextAlign
    } else if name.eq_ignore_ascii_case(b"display") {
        Prop::Display
    } else if name.eq_ignore_ascii_case(b"margin") {
        Prop::Margin
    } else if name.eq_ignore_ascii_case(b"margin-top") {
        Prop::MarginTop
    } else if name.eq_ignore_ascii_case(b"margin-right") {
        Prop::MarginRight
    } else if name.eq_ignore_ascii_case(b"margin-bottom") {
        Prop::MarginBottom
    } else if name.eq_ignore_ascii_case(b"margin-left") {
        Prop::MarginLeft
    } else if name.eq_ignore_ascii_case(b"padding") {
        Prop::Padding
    } else if name.eq_ignore_ascii_case(b"padding-top") {
        Prop::PaddingTop
    } else if name.eq_ignore_ascii_case(b"padding-right") {
        Prop::PaddingRight
    } else if name.eq_ignore_ascii_case(b"padding-bottom") {
        Prop::PaddingBottom
    } else if name.eq_ignore_ascii_case(b"padding-left") {
        Prop::PaddingLeft
    } else if name.eq_ignore_ascii_case(b"border") {
        Prop::Border
    } else if name.eq_ignore_ascii_case(b"border-width") {
        Prop::BorderWidth
    } else if name.eq_ignore_ascii_case(b"border-color") {
        Prop::BorderColor
    } else if name.eq_ignore_ascii_case(b"border-radius") {
        Prop::BorderRadius
    } else if name.eq_ignore_ascii_case(b"border-top") {
        Prop::BorderTop
    } else if name.eq_ignore_ascii_case(b"border-right") {
        Prop::BorderRight
    } else if name.eq_ignore_ascii_case(b"border-bottom") {
        Prop::BorderBottom
    } else if name.eq_ignore_ascii_case(b"border-left") {
        Prop::BorderLeft
    } else if name.eq_ignore_ascii_case(b"background-image") {
        Prop::BgImage
    } else if name.eq_ignore_ascii_case(b"mask-image")
        || name.eq_ignore_ascii_case(b"-webkit-mask-image")
        || name.eq_ignore_ascii_case(b"mask")
        || name.eq_ignore_ascii_case(b"-webkit-mask")
    {
        // The shorthands only ever contribute their image here; the other
        // components (repeat/size/position) are painting concerns.
        Prop::MaskImage
    } else if name.eq_ignore_ascii_case(b"row-gap")
        || name.eq_ignore_ascii_case(b"grid-row-gap")
    {
        // The row component travels separately so a grid can have different
        // row and column spacing (`gap: 4px 12px`).
        Prop::GapRow
    } else if name.eq_ignore_ascii_case(b"gap")
        || name.eq_ignore_ascii_case(b"column-gap")
        || name.eq_ignore_ascii_case(b"grid-gap")
        || name.eq_ignore_ascii_case(b"grid-column-gap")
    {
        Prop::Gap
    } else if name.eq_ignore_ascii_case(b"aspect-ratio") {
        Prop::Aspect
    } else if name.eq_ignore_ascii_case(b"text-transform") {
        Prop::TextTransform
    } else if name.eq_ignore_ascii_case(b"overflow-x") {
        Prop::OverflowX
    } else if name.eq_ignore_ascii_case(b"overflow-y") {
        Prop::OverflowY
    } else if name.eq_ignore_ascii_case(b"overflow") {
        // One value sets both axes; two values set x then y.
        Prop::OverflowX
    } else if name.eq_ignore_ascii_case(b"flex-wrap") || name.eq_ignore_ascii_case(b"flex-flow") {
        Prop::FlexWrap
    } else if name.eq_ignore_ascii_case(b"order") {
        Prop::Order
    } else if name.eq_ignore_ascii_case(b"background-repeat")
        || name.eq_ignore_ascii_case(b"mask-repeat")
        || name.eq_ignore_ascii_case(b"-webkit-mask-repeat")
    {
        // Parsed so the audit sees them known; painting owns the values.
        Prop::BgRepeat
    } else if name.eq_ignore_ascii_case(b"background-position")
        || name.eq_ignore_ascii_case(b"mask-position")
        || name.eq_ignore_ascii_case(b"-webkit-mask-position")
    {
        Prop::BgPos
    } else if name.eq_ignore_ascii_case(b"background-size")
        || name.eq_ignore_ascii_case(b"mask-size")
        || name.eq_ignore_ascii_case(b"-webkit-mask-size")
    {
        Prop::BgSize
    } else if name.eq_ignore_ascii_case(b"grid-template-columns")
        || name.eq_ignore_ascii_case(b"grid-template")
        || name.eq_ignore_ascii_case(b"-ms-grid-columns")
    {
        // Raw track text; layout parses it (or falls back to block flow).
        Prop::GridCols
    } else if name.eq_ignore_ascii_case(b"grid-template-rows")
        || name.eq_ignore_ascii_case(b"-ms-grid-rows")
    {
        // Raw row track text, same handling as the columns.
        Prop::GridRows
    } else if name.eq_ignore_ascii_case(b"grid-column") {
        // Item placement: `span N`, `N`, `A / span N` or `A / B`.
        Prop::GridColSpan
    } else if name.eq_ignore_ascii_case(b"grid-column-start") {
        Prop::GridColStart
    } else if name.eq_ignore_ascii_case(b"grid-column-end") {
        Prop::GridColLines
    } else if name.eq_ignore_ascii_case(b"grid-row")
        || name.eq_ignore_ascii_case(b"grid-row-end")
    {
        // grid-row: <line> / <line>; row placement is lines only here.
        Prop::GridRowLines
    } else if name.eq_ignore_ascii_case(b"grid-template-areas") {
        // Named areas: raw quoted rows, parsed by the layout pass.
        Prop::GridAreas
    } else if name.eq_ignore_ascii_case(b"grid-area") {
        // Either an area name or the four-line shorthand.
        Prop::GridArea
    } else if name.eq_ignore_ascii_case(b"box-sizing") {
        Prop::BoxSizing
    } else if name.eq_ignore_ascii_case(b"clear") {
        Prop::Clear
    } else if name.eq_ignore_ascii_case(b"align-items")
        || name.eq_ignore_ascii_case(b"place-items")
    {
        Prop::AlignItems
    } else if name.eq_ignore_ascii_case(b"word-break")
        || name.eq_ignore_ascii_case(b"overflow-wrap")
        || name.eq_ignore_ascii_case(b"word-wrap")
    {
        Prop::WordBreak
    } else if name.eq_ignore_ascii_case(b"line-height") {
        Prop::LineHeight
    } else if name.eq_ignore_ascii_case(b"white-space") {
        Prop::WhiteSpace
    } else if name.eq_ignore_ascii_case(b"list-style")
        || name.eq_ignore_ascii_case(b"list-style-type")
        || name.eq_ignore_ascii_case(b"list-style-position")
        || name.eq_ignore_ascii_case(b"list-style-image")
    {
        // The full `list-style` shorthand: type || position || image, any
        // order. Position and image are accepted and ignored (we only paint
        // disc/circle/square and decimal counters), but a bare `none` must
        // clear the marker just like a browser.
        Prop::ListStyle
    } else if name.eq_ignore_ascii_case(b"width") {
        Prop::Width
    } else if name.eq_ignore_ascii_case(b"height") {
        Prop::Height
    } else if name.eq_ignore_ascii_case(b"max-width")
        || name.eq_ignore_ascii_case(b"max-inline-size")
    {
        Prop::MaxWidth
    } else if name.eq_ignore_ascii_case(b"min-width")
        || name.eq_ignore_ascii_case(b"min-inline-size")
    {
        Prop::MinWidth
    } else if name.eq_ignore_ascii_case(b"max-height") {
        Prop::MaxHeight
    } else if name.eq_ignore_ascii_case(b"float") || name.eq_ignore_ascii_case(b"css-float") {
        Prop::Float
    } else if name.eq_ignore_ascii_case(b"flex-direction") {
        Prop::FlexDir
    } else if name.eq_ignore_ascii_case(b"justify-content") {
        Prop::Justify
    } else if name.eq_ignore_ascii_case(b"position") {
        Prop::Position
    } else if name.eq_ignore_ascii_case(b"top") {
        Prop::Top
    } else if name.eq_ignore_ascii_case(b"right") {
        Prop::Right
    } else if name.eq_ignore_ascii_case(b"bottom") {
        Prop::Bottom
    } else if name.eq_ignore_ascii_case(b"left") {
        Prop::Left
    } else if name.eq_ignore_ascii_case(b"-webkit-text-decoration")
        || name.eq_ignore_ascii_case(b"-webkit-text-decoration-line")
    {
        Prop::TextDecoration
    } else if name.eq_ignore_ascii_case(b"padding-inline-start")
        || name.eq_ignore_ascii_case(b"padding-inline-start")
    {
        Prop::PaddingLeft
    } else if name.eq_ignore_ascii_case(b"padding-inline-end") {
        Prop::PaddingRight
    } else if name.eq_ignore_ascii_case(b"padding-block-start") {
        Prop::PaddingTop
    } else if name.eq_ignore_ascii_case(b"padding-block-end") {
        Prop::PaddingBottom
    } else if name.eq_ignore_ascii_case(b"padding-inline")
        || name.eq_ignore_ascii_case(b"padding-block")
    {
        Prop::Padding
    } else if name.eq_ignore_ascii_case(b"margin-inline-start") {
        Prop::MarginLeft
    } else if name.eq_ignore_ascii_case(b"margin-inline-end") {
        Prop::MarginRight
    } else if name.eq_ignore_ascii_case(b"margin-block-start") {
        Prop::MarginTop
    } else if name.eq_ignore_ascii_case(b"margin-block-end") {
        Prop::MarginBottom
    } else if name.eq_ignore_ascii_case(b"margin-inline")
        || name.eq_ignore_ascii_case(b"margin-block")
    {
        Prop::Margin
    } else if name.eq_ignore_ascii_case(b"inset-inline-start") {
        Prop::Left
    } else if name.eq_ignore_ascii_case(b"inset-inline-end") {
        Prop::Right
    } else if name.eq_ignore_ascii_case(b"inset-block-start") {
        Prop::Top
    } else if name.eq_ignore_ascii_case(b"inset-block-end") {
        Prop::Bottom
    } else if name.eq_ignore_ascii_case(b"z-index") {
        Prop::ZIndex
    } else if name.eq_ignore_ascii_case(b"text-overflow") {
        Prop::TextOverflow
    } else if name.eq_ignore_ascii_case(b"box-shadow") {
        Prop::BoxShadow
    } else if name.eq_ignore_ascii_case(b"flex-grow") {
        Prop::FlexGrow
    } else if name.eq_ignore_ascii_case(b"flex-shrink") {
        Prop::FlexShrink
    } else if name.eq_ignore_ascii_case(b"flex-basis") {
        Prop::FlexBasis
    } else if name.eq_ignore_ascii_case(b"content") {
        Prop::Content
    } else if name.eq_ignore_ascii_case(b"border-spacing") {
        Prop::BorderSpacing
    } else if name.eq_ignore_ascii_case(b"table-layout") {
        Prop::TableLayout
    } else if name.eq_ignore_ascii_case(b"object-fit") {
        Prop::ObjectFit
    } else if name.eq_ignore_ascii_case(b"object-position") {
        Prop::ObjectPos
    } else if name.eq_ignore_ascii_case(b"opacity") {
        Prop::Opacity
    } else if name.eq_ignore_ascii_case(b"text-decoration-color") {
        Prop::DecoColor
    } else if name.eq_ignore_ascii_case(b"transition-property") {
        Prop::TransitionProperty
    } else if name.eq_ignore_ascii_case(b"transition-duration") {
        Prop::TransitionDuration
    } else if name.eq_ignore_ascii_case(b"transition-timing-function") {
        Prop::TransitionTimingFunction
    } else if name.eq_ignore_ascii_case(b"transition-delay") {
        Prop::TransitionDelay
    } else if name.eq_ignore_ascii_case(b"transform") {
        // Raw declaration text: the painter composes the matrix.
        Prop::Transform
    } else if name.eq_ignore_ascii_case(b"transform-origin") {
        Prop::TransformOrigin
    } else if ignored_prop(name) {
        // Parsed and deliberately dropped: paint-only or unimplemented.
        Prop::NoOp
    } else {
        Prop::Unknown
    }
}

/* ------------------------------------------------------------------ */
/* CSS transitions                                                     */
/* ------------------------------------------------------------------ */

/// Bit flags stored in `Style.transition_mask`, one per interpolatable paint
/// property. The engine's timeline (`web::engine`) owns the actual
/// interpolation; the cascade only records which properties are eligible.
pub const TRANS_OPACITY: u8 = 1;
pub const TRANS_COLOR: u8 = 2;
pub const TRANS_BG: u8 = 4;
pub const TRANS_BORDER: u8 = 8;
/// `transform`: interpolated by the painter itself, which is the only layer
/// that knows the box geometry a matrix depends on.
pub const TRANS_TRANSFORM: u8 = 16;
/// `transition-property: all` -- every property this engine can animate.
pub const TRANS_ALL: u8 = TRANS_OPACITY | TRANS_COLOR | TRANS_BG | TRANS_BORDER | TRANS_TRANSFORM;

/// One-shot record of transition syntax the parser deliberately approximates.
/// Bit 0 `steps(...)`/`step-start`/`step-end`, bit 1 `cubic-bezier(...)`.
/// The host harness reads it through [`trans_warn_mask`] so a fallback is
/// visible in a test rather than silently wrong.
static mut TRANS_WARN: u8 = 0;

/// Which transition functions were approximated, for the host harness.
pub fn trans_warn_mask() -> u8 {
    unsafe { TRANS_WARN }
}

fn trans_warn(bit: u8) {
    unsafe {
        TRANS_WARN |= bit;
    }
}

/// Map one `transition-property` name to its bit. `None` means "not a name
/// this engine animates"; that is not an error, it is a property that simply
/// never transitions.
fn trans_name_mask(name: &[u8]) -> Option<u8> {
    let n = trim_bytes(name);
    if n.eq_ignore_ascii_case(b"opacity") {
        Some(TRANS_OPACITY)
    } else if n.eq_ignore_ascii_case(b"color") {
        Some(TRANS_COLOR)
    } else if n.eq_ignore_ascii_case(b"background-color")
        || n.eq_ignore_ascii_case(b"background")
    {
        Some(TRANS_BG)
    } else if n.eq_ignore_ascii_case(b"border-color") || n.eq_ignore_ascii_case(b"border") {
        Some(TRANS_BORDER)
    } else if n.eq_ignore_ascii_case(b"transform") {
        Some(TRANS_TRANSFORM)
    } else if n.eq_ignore_ascii_case(b"all") {
        Some(TRANS_ALL)
    } else if n.eq_ignore_ascii_case(b"none") {
        Some(0)
    } else {
        None
    }
}

/// Parse a CSS `<time>` (`300ms`, `0.3s`, `.3s`) into whole milliseconds.
/// A bare number is not valid CSS; treat it as milliseconds clamped to the
/// same range rather than rejecting the whole declaration.
fn trans_ms(t: &[u8]) -> Option<i32> {
    let t = trim_bytes(t);
    let n = t.len();
    if n == 0 {
        return None;
    }
    let (body, micro) = if n >= 2 && (t[n - 2] | 0x20) == b'm' && (t[n - 1] | 0x20) == b's' {
        (&t[..n - 2], 1i64)
    } else if (t[n - 1] | 0x20) == b's' {
        (&t[..n - 1], 1000i64)
    } else {
        (t, 1i64)
    };
    let mut i = 0usize;
    let mut neg = false;
    if i < body.len() && (body[i] == b'+' || body[i] == b'-') {
        neg = body[i] == b'-';
        i += 1;
    }
    let mut int_part: i64 = 0;
    let mut digits = 0usize;
    while i < body.len() && body[i].is_ascii_digit() {
        int_part = int_part.saturating_mul(10).saturating_add((body[i] - b'0') as i64);
        i += 1;
        digits += 1;
    }
    let mut frac: i64 = 0; // thousandths of a unit
    if i < body.len() && body[i] == b'.' {
        i += 1;
        let mut mul = 100i64;
        while i < body.len() && body[i].is_ascii_digit() && mul > 0 {
            frac = frac.saturating_add(((body[i] - b'0') as i64) * mul);
            mul /= 10;
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    // (units * 1000 + thousandths) * 1000 / 1000 gives microseconds.
    let unit_thousandths = int_part.saturating_mul(1000).saturating_add(frac);
    let micros = unit_thousandths.saturating_mul(micro);
    let mut ms = (micros / 1000) as i32;
    if neg {
        ms = -ms;
    }
    Some(ms.clamp(0, 30_000))
}

/// Parse the first timing function of a list into the engine's id plus, for
/// `cubic-bezier()`, its four control points (thousandths). The named curves
/// are the five CSS keywords; `steps()` falls back to a named curve and is
/// recorded once in [`TRANS_WARN`]; an unreadable `cubic-bezier()` is an
/// invalid declaration and is rejected rather than approximated.
fn trans_ease(t: &[u8]) -> Option<(u8, [i16; 4])> {
    let n = trim_bytes(t);
    if n.eq_ignore_ascii_case(b"linear") {
        Some((0, [0, 0, 0, 0]))
    } else if n.eq_ignore_ascii_case(b"ease") {
        Some((1, [0, 0, 0, 0]))
    } else if n.eq_ignore_ascii_case(b"ease-in") {
        Some((2, [0, 0, 0, 0]))
    } else if n.eq_ignore_ascii_case(b"ease-out") {
        Some((3, [0, 0, 0, 0]))
    } else if n.eq_ignore_ascii_case(b"ease-in-out") {
        Some((4, [0, 0, 0, 0]))
    } else if n.eq_ignore_ascii_case(b"step-start") {
        trans_warn(1);
        Some((1, [0, 0, 0, 0]))
    } else if n.eq_ignore_ascii_case(b"step-end") {
        trans_warn(1);
        Some((0, [0, 0, 0, 0]))
    } else if contains_fold(n, b"steps(") {
        trans_warn(1);
        Some((3, [0, 0, 0, 0]))
    } else if contains_fold(n, b"cubic-bezier(") {
        match trans_bezier(n) {
            Some(b) => Some((5, b)),
            None => None,
        }
    } else {
        None
    }
}

/// `cubic-bezier(a, b, c, d)` control points, in thousandths. CSS requires the
/// x coordinates inside 0..1 (clamped, not an error) while the y coordinates
/// may overshoot; anything else is rejected so the declaration falls back to
/// the property's previous value instead of an invented curve.
fn trans_bezier(v: &[u8]) -> Option<[i16; 4]> {
    let t = trim_bytes(v);
    let needle = b"cubic-bezier(";
    let mut at = None;
    let mut p = 0usize;
    while p + needle.len() <= t.len() {
        if t[p..p + needle.len()].eq_ignore_ascii_case(needle) {
            at = Some(p + needle.len());
            break;
        }
        p += 1;
    }
    let mut i = at?;
    let mut out = [0i16; 4];
    let mut k = 0usize;
    while k < 4 {
        out[k] = bez_num(t, &mut i)?.clamp(-3000, 3000) as i16;
        while i < t.len() && (t[i] == b',' || t[i] == b' ' || t[i] == b'\t') {
            i += 1;
        }
        k += 1;
    }
    out[0] = out[0].clamp(0, 1000);
    out[2] = out[2].clamp(0, 1000);
    Some(out)
}

/// One decimal number in thousandths from `b` at `i` (the bezier argument
/// reader; accepts a sign, digits and up to three fractional digits).
fn bez_num(b: &[u8], i: &mut usize) -> Option<i32> {
    while *i < b.len() && (b[*i] == b' ' || b[*i] == b'\t') {
        *i += 1;
    }
    let mut neg = false;
    if *i < b.len() && (b[*i] == b'-' || b[*i] == b'+') {
        neg = b[*i] == b'-';
        *i += 1;
    }
    let mut int_part = 0i32;
    let mut frac = 0i32;
    let mut mul = 100i32;
    let mut digits = 0u32;
    while *i < b.len() && b[*i].is_ascii_digit() {
        int_part = int_part.saturating_mul(10).saturating_add((b[*i] - b'0') as i32);
        *i += 1;
        digits += 1;
    }
    if *i < b.len() && b[*i] == b'.' {
        *i += 1;
        while *i < b.len() && b[*i].is_ascii_digit() && mul > 0 {
            frac = frac.saturating_add(((b[*i] - b'0') as i32) * mul);
            mul /= 10;
            *i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    let v = int_part.saturating_mul(1000).saturating_add(frac.saturating_mul(10));
    Some(if neg { -v } else { v })
}

/// Bezier control points ride through the cascade as `Val::Px(index)` into
/// this small table (a `Val` carries one i16). Identical curves share a slot.
const MAX_BEZS: usize = 24;
static mut BEZ_TABLE: [[i16; 4]; MAX_BEZS] = [[0; 4]; MAX_BEZS];
static mut BEZ_N: usize = 0;

fn bez_push(b: [i16; 4]) -> Option<usize> {
    let n = unsafe { BEZ_N };
    let mut i = 0usize;
    while i < n {
        let e = unsafe { *core::ptr::addr_of!(BEZ_TABLE[i]) };
        if e == b {
            return Some(i);
        }
        i += 1;
    }
    if n >= MAX_BEZS {
        return None;
    }
    unsafe {
        *core::ptr::addr_of_mut!(BEZ_TABLE[n]) = b;
        BEZ_N = n + 1;
    }
    Some(n)
}

/// Control points of a `transition-timing-function: cubic-bezier(...)` value,
/// looked up by the 1-based index stored in [`Style::transition_bez`] (0 means
/// no curve). Unknown indices read as a flat curve, never as garbage.
pub(crate) fn bez_at(sel: u8) -> [i16; 4] {
    if sel == 0 {
        return [0, 0, 0, 0];
    }
    let i = (sel - 1) as usize;
    if i >= unsafe { BEZ_N } {
        return [0, 0, 0, 0];
    }
    unsafe { *core::ptr::addr_of!(BEZ_TABLE[i]) }
}

/// Union of a `transition-property` comma list into a bit mask.
fn trans_property_list(value: &[u8]) -> u8 {
    let mut mask = 0u8;
    let mut i = 0usize;
    let v = value;
    let mut guard = 0usize;
    while i <= v.len() && guard < 16 {
        guard += 1;
        let mut end = i;
        while end < v.len() && v[end] != b',' {
            end += 1;
        }
        let item = trim_bytes(&v[i..end]);
        if item.eq_ignore_ascii_case(b"none") {
            mask = 0;
        } else if let Some(m) = trans_name_mask(item) {
            mask |= m;
        }
        if end >= v.len() {
            break;
        }
        i = end + 1;
    }
    mask
}

/// Expand `transition: <property> <duration> <timing-function>? <delay>?`
/// (one item; a comma list keeps its first item, which is what hand-written
/// reveal rules use). Offers all four longhands so the cascade ranks them
/// with normal specificity and `!important`.
fn parse_transition_shorthand(value: &[u8], spec: u16, order: u16, c: &mut Cascade) {
    let v = trim_bytes(value);
    if v.is_empty() {
        return;
    }
    // Every comma item contributes its property to the mask; the timing
    // keyword and duration of the first item that has one drive the whole
    // declaration (the engine stores one duration/easing/delay per element).
    let mut mask = 0u8;
    let mut dur = 0i32;
    let mut delay = 0i32;
    let mut ease = 1u8; // CSS initial value
    let mut bez = [0i16; 4];
    let mut have_bez = false;
    let mut have_timing = false;
    let mut item_start = 0usize;
    let mut items = 0usize;
    while items < 8 {
        let mut item_end = v.len();
        let mut i = item_start;
        let mut depth = 0i32;
        while i < v.len() {
            let ch = v[i];
            if ch == b'(' {
                depth += 1;
            } else if ch == b')' {
                if depth > 0 {
                    depth -= 1;
                }
            } else if ch == b',' && depth == 0 {
                item_end = i;
                break;
            }
            i += 1;
        }
        let item = trim_bytes(&v[item_start..item_end]);
        if !item.is_empty() {
            let mut at = 0usize;
            let mut guard = 0usize;
            let mut item_dur = 0i32;
            let mut item_delay = 0i32;
            let mut item_ease = 1u8;
            let mut item_bez = [0i16; 4];
            let mut have_dur = false;
            let mut have_delay = false;
            let mut have_ease = false;
            let mut item_cubic = false;
            // `cubic-bezier(...)` contains commas, so the item splitter above
            // cannot treat its arguments as separate transition items: read
            // the whole item before tokenising, and remember that the easing
            // was already settled.
            if let Some(b) = trans_bezier(item) {
                item_ease = 5;
                item_bez = b;
                item_cubic = true;
                have_ease = true;
            }
            let mut any_timing = item_cubic;
            while guard < 12 {
                guard += 1;
                let (t0, t1, next) = match next_token(item, at) {
                    Some(t) => t,
                    None => break,
                };
                at = next;
                let tok = trim_bytes(&item[t0..t1]);
                if tok.is_empty() {
                    continue;
                }
                if let Some(m) = trans_name_mask(tok) {
                    mask |= m;
                } else if let Some(ms) = trans_ms(tok) {
                    if !have_dur {
                        item_dur = ms;
                        have_dur = true;
                        any_timing = true;
                    } else if !have_delay {
                        item_delay = ms;
                        have_delay = true;
                        any_timing = true;
                    }
                } else if let Some((e, bz)) = trans_ease(tok) {
                    if !have_ease {
                        item_ease = e;
                        item_cubic = e == 5;
                        item_bez = bz;
                        have_ease = true;
                        any_timing = true;
                    }
                }
            }
            if any_timing && !have_timing {
                have_timing = true;
                dur = item_dur;
                delay = item_delay;
                ease = item_ease;
                if item_cubic {
                    bez = item_bez;
                    have_bez = true;
                }
            }
        }
        items += 1;
        if item_end >= v.len() {
            break;
        }
        item_start = item_end + 1;
        if item_start >= v.len() {
            break;
        }
    }
    if mask == 0 {
        mask = TRANS_ALL;
    }
    c.offer(Prop::TransitionProperty, Val::Px(mask as i16), spec, order);
    c.offer(Prop::TransitionDuration, Val::Px(dur as i16), spec, order);
    c.offer(Prop::TransitionTimingFunction, Val::Px(ease as i16), spec, order);
    if have_bez {
        if let Some(idx) = bez_push(bez) {
            c.offer(Prop::TransitionBez, Val::Px(idx as i16), spec, order);
        }
    }
    c.offer(Prop::TransitionDelay, Val::Px(delay as i16), spec, order);
}

/// Names this engine accepts but does not act on. Keeping them out of
/// `Prop::Unknown` makes a real page's unsupported share honest, while no
/// style state is invented for them.
fn ignored_prop(name: &[u8]) -> bool {
    const NAMES: &[&[u8]] = &[
        b"content",
        b"font-display",
        b"font-feature-settings",
        b"font-variation-settings",
        b"font-variant",
        b"font-variant-ligatures",
        b"font-variant-caps",
        b"font-stretch",
        b"font-kerning",
        b"font-optical-sizing",
        b"unicode-range",
        b"size-adjust",
        b"ascent-override",
        b"descent-override",
        b"line-gap-override",
        b"grid-area",
        b"grid-template-rows",
        b"grid-template-areas",
        b"grid-row",
        b"grid-row-start",
        b"grid-row-end",
        b"grid-column",
        b"grid-column-start",
        b"grid-column-end",
        b"grid-auto-flow",
        b"grid-auto-rows",
        b"grid-auto-columns",
        b"grid-gap",
        b"justify-self",
        b"justify-items",
        b"align-content",
        b"align-self",
        b"place-self",
        b"place-content",
        b"outline",
        b"outline-offset",
        b"outline-color",
        b"outline-style",
        b"outline-width",
        b"text-shadow",
        b"filter",
        b"backdrop-filter",
        b"mix-blend-mode",
        b"background-blend-mode",
        b"isolation",
        b"will-change",
        b"contain",
        b"content-visibility",
        b"transition",
        b"transition-property",
        b"transition-duration",
        b"transition-timing-function",
        b"transition-delay",
        b"animation",
        b"animation-name",
        b"animation-duration",
        b"animation-timing-function",
        b"animation-delay",
        b"animation-iteration-count",
        b"animation-direction",
        b"animation-fill-mode",
        b"animation-play-state",
        // `transform` / `transform-origin` are real props now (paint-only).
        b"transform-style",
        b"perspective",
        b"perspective-origin",
        b"backface-visibility",
        b"mask",
        b"mask-repeat",
        b"mask-position",
        b"mask-size",
        b"mask-clip",
        b"mask-origin",
        b"mask-mode",
        b"mask-composite",
        b"mask-type",
        b"-webkit-mask-repeat",
        b"-webkit-mask-position",
        b"-webkit-mask-size",
        b"-webkit-mask-clip",
        b"-webkit-mask-origin",
        b"-webkit-mask-composite",
        b"clip-path",
        b"clip-rule",
        b"stop-color",
        b"stop-opacity",
        b"paint-order",
        b"marker-start",
        b"marker-end",
        b"marker-mid",
        b"scroll-margin",
        b"scroll-margin-top",
        b"scroll-margin-right",
        b"scroll-margin-bottom",
        b"scroll-margin-left",
        b"scroll-padding",
        b"scroll-padding-top",
        b"scroll-padding-right",
        b"scroll-padding-bottom",
        b"scroll-padding-left",
        b"scroll-behavior",
        b"scroll-snap-type",
        b"scroll-snap-align",
        b"text-underline-offset",
        b"text-decoration-style",
        b"text-decoration-thickness",
        b"text-emphasis",
        b"text-emphasis-style",
        b"text-emphasis-color",
        b"text-size-adjust",
        b"text-spacing",
        b"text-wrap",
        b"white-space-collapse",
        b"word-spacing",
        b"letter-spacing",
        b"line-break",
        b"hyphens",
        b"tab-size",
        b"widows",
        b"orphans",
        b"page-break-after",
        b"page-break-before",
        b"page-break-inside",
        b"break-after",
        b"break-before",
        b"break-inside",
        b"counter-reset",
        b"counter-increment",
        b"counter-set",
        b"quotes",
        b"color-scheme",
        b"forced-color-adjust",
        b"accent-color",
        b"caret-color",
        b"appearance",
        b"resize",
        b"user-select",
        b"shape-outside",
        b"shape-margin",
        b"direction",
        b"unicode-bidi",
        b"writing-mode",
        b"text-orientation",
        b"speak",
        b"speak-as",
        b"voice-family",
        b"pitch-range",
        b"stress",
        b"richness",
        b"page",
        b"size",
        b"marks",
        b"bleed",
        b"string-set",
        b"bookmark-label",
        b"-webkit-text-size-adjust",
        b"-moz-osx-font-smoothing",
        b"-webkit-font-smoothing",
        b"text-rendering",
        b"font-smoothing",
        b"text-fill-color",
        b"-webkit-text-fill-color",
        b"-webkit-tap-highlight-color",
        b"overscroll-behavior",
        b"overscroll-behavior-x",
        b"overscroll-behavior-y",
    ];
    let mut i = 0usize;
    while i < NAMES.len() {
        if name.eq_ignore_ascii_case(NAMES[i]) {
            return true;
        }
        i += 1;
    }
    false
}

// ---------------------------------------------------------------------------
// Value parsing
// ---------------------------------------------------------------------------

/// Parse `1.5` style numbers into hundredths (150). Returns `(value, used)`.
fn parse_num(b: &[u8]) -> Option<(i32, usize)> {
    let mut i = 0usize;
    let mut sign: i32 = 1;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        if b[i] == b'-' {
            sign = -1;
        }
        i += 1;
    }
    let ds = i;
    let mut v: i32 = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((b[i] - b'0') as i32);
        if v > 1_000_000 {
            v = 1_000_000;
        }
        i += 1;
    }
    let mut any = i > ds;
    let mut frac: i32 = 0;
    let mut scale: i32 = 1;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let fs = i;
        while i < b.len() && b[i].is_ascii_digit() && scale < 1000 {
            frac = frac * 10 + (b[i] - b'0') as i32;
            scale *= 10;
            i += 1;
        }
        if i > fs {
            any = true;
        }
    }
    if !any {
        return None;
    }
    let mut h = v.saturating_mul(100);
    h = h.saturating_add(frac.saturating_mul(100) / scale);
    Some((sign.saturating_mul(h), i))
}

fn round_h(h: i32) -> i32 {
    if h >= 0 {
        (h + 50) / 100
    } else {
        -((-h + 50) / 100)
    }
}

fn round_pct(h: i32) -> i32 {
    if h >= 0 {
        (h + 50) / 100
    } else {
        -((-h + 50) / 100)
    }
}

/// Parse a length: px (also the default for a unitless non-zero number), em,
/// rem, ex, ch, %, pt, pc, in, cm, mm, vw, vh, vmin, vmax. `em`/`ex`/`ch` stay
/// relative (`Val::Em`) and are resolved against the element's font size during
/// the cascade; `vw`/`vh` stay relative against the viewport. `auto`/`inherit`
/// are `Val::None`.
/// Unit tag used by the CSS math evaluator: 0 unitless/px, 1 px, 2 em,
/// 3 rem, 4 %, 5 vw, 6 vh, 7 vmin, 8 vmax.
fn math_unit_code(u: &[u8]) -> Option<u8> {
    if u.is_empty() || u.eq_ignore_ascii_case(b"px") {
        Some(1)
    } else if u.eq_ignore_ascii_case(b"em") {
        Some(2)
    } else if u.eq_ignore_ascii_case(b"rem") {
        Some(3)
    } else if u == b"%" {
        Some(4)
    } else if u.eq_ignore_ascii_case(b"vw") {
        Some(5)
    } else if u.eq_ignore_ascii_case(b"vh") {
        Some(6)
    } else if u.eq_ignore_ascii_case(b"vmin") {
        Some(7)
    } else if u.eq_ignore_ascii_case(b"vmax") {
        Some(8)
    } else {
        None
    }
}

/// `a + b` for two (hundredths, unit) terms; mixed units are unsupported.
fn math_add(a: (i32, u8), b: (i32, u8), sub: bool) -> Option<(i32, u8)> {
    let b0 = if sub { -b.0 } else { b.0 };
    if a.1 == b.1 {
        Some((a.0.saturating_add(b0), a.1))
    } else if b.0 == 0 {
        Some((a.0, a.1))
    } else if a.0 == 0 {
        Some((b0, b.1))
    } else {
        None
    }
}

/// `a * b` / `a / b`: one side must be a unitless number.
fn math_mul(a: (i32, u8), b: (i32, u8), div: bool) -> Option<(i32, u8)> {
    if div {
        if b.0 == 0 {
            return None;
        }
        let unit = if a.1 == 0 { b.1 } else { a.1 };
        Some((a.0.saturating_mul(100) / b.0, unit))
    } else if b.1 == 0 && a.1 != 0 {
        Some((a.0.saturating_mul(b.0) / 100, a.1))
    } else if a.1 == 0 && b.1 != 0 {
        Some((a.0.saturating_mul(b.0) / 100, b.1))
    } else if a.1 == b.1 {
        Some((a.0.saturating_mul(b.0) / 100, a.1))
    } else {
        None
    }
}

fn skip_math_ws(src: &[u8], i: &mut usize, e: usize) {
    while *i < e && is_space_byte(src[*i]) {
        *i += 1;
    }
}

/// A single primary: `(expr)`, a nested math function, or a number+unit.
fn math_primary(src: &[u8], i: &mut usize, e: usize) -> Option<(i32, u8)> {
    skip_math_ws(src, i, e);
    if *i >= e {
        return None;
    }
    if src[*i] == b'(' {
        *i += 1;
        let r = math_sum(src, i, e)?;
        skip_math_ws(src, i, e);
        if *i < e && src[*i] == b')' {
            *i += 1;
            return Some(r);
        }
        return None;
    }
    if is_alpha_byte(src[*i]) {
        return math_func(src, i, e);
    }
    let (h, used) = parse_num(&src[*i..e])?;
    *i += used;
    let us = *i;
    while *i < e && (is_alpha_byte(src[*i]) || src[*i] == b'%') {
        *i += 1;
    }
    let unit = &src[us..*i];
    Some((h, math_unit_code(unit)?))
}

fn math_prod(src: &[u8], i: &mut usize, e: usize) -> Option<(i32, u8)> {
    let mut acc = math_primary(src, i, e)?;
    loop {
        skip_math_ws(src, i, e);
        if *i >= e {
            break;
        }
        let m = src[*i];
        if m != b'*' && m != b'/' {
            break;
        }
        *i += 1;
        let rhs = math_primary(src, i, e)?;
        acc = math_mul(acc, rhs, m == b'/')?;
    }
    Some(acc)
}

fn math_sum(src: &[u8], i: &mut usize, e: usize) -> Option<(i32, u8)> {
    let mut acc = math_prod(src, i, e)?;
    loop {
        skip_math_ws(src, i, e);
        if *i >= e {
            break;
        }
        let m = src[*i];
        if m != b'+' && m != b'-' {
            break;
        }
        *i += 1;
        let rhs = math_prod(src, i, e)?;
        acc = math_add(acc, rhs, m == b'-')?;
    }
    Some(acc)
}

/// Parse one `calc()`/`min()`/`max()`/`clamp()` call starting at `*i`.
fn math_func(src: &[u8], i: &mut usize, e: usize) -> Option<(i32, u8)> {
    let name_start = *i;
    while *i < e && (is_alpha_byte(src[*i]) || src[*i] == b'-') {
        *i += 1;
    }
    let name = &src[name_start..*i];
    skip_math_ws(src, i, e);
    if *i >= e || src[*i] != b'(' {
        return None;
    }
    *i += 1;
    let r = if name.eq_ignore_ascii_case(b"calc") {
        math_sum(src, i, e)?
    } else if name.eq_ignore_ascii_case(b"min") || name.eq_ignore_ascii_case(b"max") {
        let pick_min = name.eq_ignore_ascii_case(b"min");
        let mut best = math_sum(src, i, e)?;
        loop {
            skip_math_ws(src, i, e);
            if *i >= e || src[*i] != b',' {
                break;
            }
            *i += 1;
            let t = math_sum(src, i, e)?;
            if t.1 != best.1 {
                return None;
            }
            if (pick_min && t.0 < best.0) || (!pick_min && t.0 > best.0) {
                best = t;
            }
        }
        best
    } else if name.eq_ignore_ascii_case(b"clamp") {
        // clamp(min, value, max) == max(min, min(value, max))
        let lo = math_sum(src, i, e)?;
        skip_math_ws(src, i, e);
        if *i >= e || src[*i] != b',' {
            return None;
        }
        *i += 1;
        let val = math_sum(src, i, e)?;
        skip_math_ws(src, i, e);
        if *i >= e || src[*i] != b',' {
            return None;
        }
        *i += 1;
        let hi = math_sum(src, i, e)?;
        if lo.1 != val.1 || hi.1 != val.1 {
            return None;
        }
        let clamped = if val.0 < lo.0 { lo.0 } else if val.0 > hi.0 { hi.0 } else { val.0 };
        (clamped, val.1)
    } else {
        return None;
    };
    skip_math_ws(src, i, e);
    if *i < e && src[*i] == b')' {
        *i += 1;
        Some(r)
    } else {
        None
    }
}

/// Parse a whole-value CSS math function into a `Val`.
fn parse_math_len(t: &[u8]) -> Option<Val> {
    if t.is_empty() || !is_alpha_byte(t[0]) {
        return None;
    }
    let mut i = 0usize;
    let (h, code) = math_func(t, &mut i, t.len())?;
    if i != t.len() {
        return None;
    }
    match code {
        1 => Some(Val::Px(clamp_len(round_h(h)))),
        2 => Some(Val::Em(clamp_em(h))),
        3 => Some(Val::Rem(clamp_em(h))),
        4 => Some(Val::Pct(clamp_pct(round_pct(h)))),
        5 => Some(Val::Vw(clamp_em(h))),
        6 => Some(Val::Vh(clamp_em(h))),
        7 => Some(Val::Vmin(clamp_em(h))),
        8 => Some(Val::Vmax(clamp_em(h))),
        _ => None,
    }
}

/// True for ASCII letters (helper shared by the math evaluator).
fn is_alpha_byte(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

fn parse_len(v: &[u8]) -> Option<Val> {
    let t = trim_bytes(v);
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case(b"auto")
        || t.eq_ignore_ascii_case(b"inherit")
        || t.eq_ignore_ascii_case(b"initial")
        || t.eq_ignore_ascii_case(b"unset")
    {
        return Some(Val::None);
    }
    // CSS math functions first: `calc()`, `min()`, `max()` and `clamp()` can
    // wrap a whole length value. `var()` has already been substituted by
    // `expand_vars`, so the arguments are plain terms by the time we get here.
    if let Some(v) = parse_math_len(t) {
        return Some(v);
    }
    let (h, used) = parse_num(t)?;
    let unit = trim_bytes(&t[used..]);
    if unit.is_empty() {
        return Some(Val::Px(clamp_len(round_h(h))));
    }
    if unit.eq_ignore_ascii_case(b"px") {
        Some(Val::Px(clamp_len(round_h(h))))
    } else if unit.eq_ignore_ascii_case(b"em") {
        Some(Val::Em(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"rem") {
        Some(Val::Rem(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"ex") || unit.eq_ignore_ascii_case(b"ch") {
        // Half an em is a good enough approximation for the bitmap fonts.
        Some(Val::Em(clamp_em(h / 2)))
    } else if unit.eq_ignore_ascii_case(b"vw") {
        Some(Val::Vw(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vh") {
        Some(Val::Vh(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vmin") {
        // Kept symbolic: the smaller window side is only known at compute time.
        Some(Val::Vmin(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vmax") {
        Some(Val::Vmax(clamp_em(h)))
    } else if unit == b"%" {
        Some(Val::Pct(clamp_pct(round_pct(h))))
    } else if unit.eq_ignore_ascii_case(b"pt") {
        Some(Val::Px(clamp_len((h.saturating_mul(4) + 150) / 300)))
    } else if unit.eq_ignore_ascii_case(b"pc") {
        Some(Val::Px(clamp_len((h.saturating_mul(16)) / 100)))
    } else if unit.eq_ignore_ascii_case(b"in") {
        Some(Val::Px(clamp_len((h.saturating_mul(96)) / 100)))
    } else if unit.eq_ignore_ascii_case(b"cm") {
        Some(Val::Px(clamp_len((h.saturating_mul(96)) / 254)))
    } else if unit.eq_ignore_ascii_case(b"mm") {
        Some(Val::Px(clamp_len((h.saturating_mul(96)) / 2540)))
    } else {
        None
    }
}

/// Clamp a hundredths-of-em value into the `Val::Em(i16)` range.
fn clamp_em(h: i32) -> i16 {
    clamp_range(h, -32768, 32767)
}

fn parse_font_size(v: &[u8]) -> Option<Val> {
    let t = trim_bytes(v);
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case(b"inherit") || t.eq_ignore_ascii_case(b"unset") {
        return Some(Val::None);
    }
    if t.eq_ignore_ascii_case(b"medium") {
        return Some(Val::Px(16));
    }
    if t.eq_ignore_ascii_case(b"larger") {
        return Some(Val::Pct(120));
    }
    if t.eq_ignore_ascii_case(b"smaller") {
        return Some(Val::Pct(83));
    }
    if t.eq_ignore_ascii_case(b"x-small") {
        return Some(Val::Px(10));
    }
    if t.eq_ignore_ascii_case(b"small") {
        return Some(Val::Px(13));
    }
    if t.eq_ignore_ascii_case(b"large") {
        return Some(Val::Px(18));
    }
    if t.eq_ignore_ascii_case(b"x-large") {
        return Some(Val::Px(24));
    }
    if t.eq_ignore_ascii_case(b"xx-large") {
        return Some(Val::Px(32));
    }
    let (h, used) = parse_num(t)?;
    let unit = trim_bytes(&t[used..]);
    if unit.is_empty() {
        return None;
    }
    if unit.eq_ignore_ascii_case(b"px") {
        Some(Val::Px(clamp_len(round_h(h))))
    } else if unit.eq_ignore_ascii_case(b"em") {
        // Relative to the parent font size, resolved by the cascade.
        Some(Val::Em(clamp_em(h)))
    } else if unit == b"%" {
        Some(Val::Pct(clamp_pct(round_pct(h))))
    } else if unit.eq_ignore_ascii_case(b"rem") {
        Some(Val::Rem(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"ex") || unit.eq_ignore_ascii_case(b"ch") {
        Some(Val::Em(clamp_em(h / 2)))
    } else if unit.eq_ignore_ascii_case(b"vw") {
        Some(Val::Vw(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vh") {
        Some(Val::Vh(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vmin") {
        Some(Val::Vmin(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vmax") {
        Some(Val::Vmax(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"pt") {
        Some(Val::Px(clamp_len((h.saturating_mul(4) + 150) / 300)))
    } else {
        None
    }
}

fn parse_line_height(v: &[u8]) -> Option<Val> {
    let t = trim_bytes(v);
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case(b"normal") {
        return Some(Val::Kw(KW_NORMAL));
    }
    if t.eq_ignore_ascii_case(b"inherit") || t.eq_ignore_ascii_case(b"initial") {
        return Some(Val::None);
    }
    let (h, used) = parse_num(t)?;
    let unit = trim_bytes(&t[used..]);
    if unit.is_empty() {
        if h == 0 {
            return Some(Val::Px(0));
        }
        // Unitless line-height is a multiplier of the font size. `h` is in
        // hundredths, which is exactly the percentage layout wants
        // (`1.4` -> 140 percent), so it must NOT be divided by 100 again.
        return Some(Val::Pct(clamp_pct(h)));
    }
    if unit.eq_ignore_ascii_case(b"px") {
        Some(Val::Px(clamp_len(round_h(h))))
    } else if unit.eq_ignore_ascii_case(b"em") {
        Some(Val::Em(clamp_em(h)))
    } else if unit == b"%" {
        Some(Val::Pct(clamp_pct(round_pct(h))))
    } else if unit.eq_ignore_ascii_case(b"rem") {
        Some(Val::Rem(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vw") {
        Some(Val::Vw(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vh") {
        Some(Val::Vh(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vmin") {
        Some(Val::Vmin(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"vmax") {
        Some(Val::Vmax(clamp_em(h)))
    } else if unit.eq_ignore_ascii_case(b"pt") {
        Some(Val::Px(clamp_len((h.saturating_mul(4) + 150) / 300)))
    } else {
        None
    }
}

fn parse_border_width(tok: &[u8]) -> Option<Val> {
    if let Some(k) = keyword_bytes(tok) {
        if k == KW_THIN || k == KW_MEDIUM || k == KW_THICK {
            return Some(Val::Px(kw_border(k)));
        }
        if k == KW_NONE {
            return Some(Val::Px(0));
        }
    }
    parse_len(tok)
}

fn parse_font_weight(v: &[u8]) -> Option<Val> {
    let t = trim_bytes(v);
    if t.eq_ignore_ascii_case(b"bold") || t.eq_ignore_ascii_case(b"bolder") {
        return Some(Val::Kw(KW_BOLD));
    }
    if t.eq_ignore_ascii_case(b"normal")
        || t.eq_ignore_ascii_case(b"lighter")
        || t.eq_ignore_ascii_case(b"inherit")
    {
        return Some(Val::Kw(KW_NORMAL));
    }
    let (h, used) = parse_num(t)?;
    if used == t.len() && h >= 0 {
        let n = round_h(h);
        if n >= 600 {
            return Some(Val::Kw(KW_BOLD));
        }
        return Some(Val::Kw(KW_NORMAL));
    }
    None
}

fn parse_font_style(v: &[u8]) -> Option<Val> {
    let t = trim_bytes(v);
    if t.eq_ignore_ascii_case(b"italic") || t.eq_ignore_ascii_case(b"oblique") {
        return Some(Val::Kw(KW_ITALIC));
    }
    if t.eq_ignore_ascii_case(b"normal") || t.eq_ignore_ascii_case(b"inherit") {
        return Some(Val::Kw(KW_NORMAL));
    }
    None
}

fn parse_text_decoration(v: &[u8]) -> Option<Val> {
    let mut i = 0usize;
    let mut bits: i16 = 0;
    let mut seen = false;
    while let Some((s, e, next)) = next_token(v, i) {
        i = next;
        if let Some(k) = keyword_bytes(&v[s..e]) {
            // One `text-decoration-line` may name several decorations, so
            // collect them as bits instead of stopping at the first one:
            // 1 = underline, 2 = overline, 4 = line-through.
            if k == KW_UNDERLINE {
                bits |= 1;
                seen = true;
            } else if k == KW_OVERLINE {
                bits |= 2;
                seen = true;
            } else if k == KW_LINE_THROUGH {
                bits |= 4;
                seen = true;
            } else if k == KW_NONE {
                seen = true;
                bits = 0;
            }
        }
    }
    if seen {
        Some(Val::Px(bits))
    } else {
        None
    }
}

fn parse_single_keyword(v: &[u8]) -> Option<u8> {
    let t = trim_bytes(v);
    keyword_bytes(t)
}

// ---------------------------------------------------------------------------
// Selector parsing
// ---------------------------------------------------------------------------

struct Compound {
    tag: Tag,
    id: Str,
    classes: [Str; 6],
    nclass: u8,
    /// `::before` (1) / `::after` (2) suffix found on this compound, else 0.
    /// `Selector` carries the same bit; rules with a pseudo element style the
    /// generated box, not the element itself.
    pseudo: u8,
}

fn parse_selector(src: &[u8], base: u32, s0: usize, e0: usize) -> Option<Selector> {
    let (s, e) = trim_range(src, s0, e0);
    if e <= s {
        return None;
    }
    let mut comps = [(0usize, 0usize); 4];
    let mut combs = [0u8; 4];
    let mut ncomp = 0usize;
    let mut comb = 0u8;
    let mut start = s;
    let mut i = s;
    let mut depth = 0i32;
    while i < e {
        let c = src[i];
        // Attribute selectors may hold spaces and quotes; keep them in one
        // compound instead of splitting on the inner whitespace.
        if c == b'[' {
            depth += 1;
            i += 1;
            continue;
        }
        if c == b']' {
            depth = (depth - 1).max(0);
            i += 1;
            continue;
        }
        // Functional pseudo-classes (`:is(a, b)`, `:not(...)`) may hold spaces
        // and commas; their parentheses must not split the compound.
        if c == b'(' {
            depth += 1;
            i += 1;
            continue;
        }
        if c == b')' {
            depth = (depth - 1).max(0);
            i += 1;
            continue;
        }
        if depth > 0 {
            i += 1;
            continue;
        }
        if is_space_byte(c) {
            let (a, b) = trim_range(src, start, i);
            if b > a {
                push_comp(&mut comps, &mut combs, &mut ncomp, comb, a, b);
                comb = 1;
            }
            i += 1;
            while i < e && is_space_byte(src[i]) {
                i += 1;
            }
            if i < e && src[i] == b'>' {
                comb = 2;
                i += 1;
                while i < e && is_space_byte(src[i]) {
                    i += 1;
                }
            } else if i < e && src[i] == b'+' {
                comb = 3;
                i += 1;
                while i < e && is_space_byte(src[i]) {
                    i += 1;
                }
            } else if i < e && src[i] == b'~' {
                comb = 4;
                i += 1;
                while i < e && is_space_byte(src[i]) {
                    i += 1;
                }
            }
            start = i;
            continue;
        }
        if c == b'>' {
            let (a, b) = trim_range(src, start, i);
            if b > a {
                push_comp(&mut comps, &mut combs, &mut ncomp, comb, a, b);
                comb = 2;
            }
            i += 1;
            while i < e && is_space_byte(src[i]) {
                i += 1;
            }
            start = i;
            continue;
        }
        // Sibling combinators: `+` is adjacent, `~` is any preceding sibling.
        if c == b'+' || c == b'~' {
            let (a, b) = trim_range(src, start, i);
            if b == a {
                // A leading combinator has nothing to relate to.
                return None;
            }
            push_comp(&mut comps, &mut combs, &mut ncomp, comb, a, b);
            comb = if c == b'+' { 3 } else { 4 };
            i += 1;
            while i < e && is_space_byte(src[i]) {
                i += 1;
            }
            start = i;
            continue;
        }
        i += 1;
    }
    let (a, b) = trim_range(src, start, e);
    if b > a {
        push_comp(&mut comps, &mut combs, &mut ncomp, comb, a, b);
    }
    if ncomp == 0 {
        return None;
    }
    // Specificity covers EVERY compound of the full selector, including the
    // ones that do not fit the inline slots: a chain must not change rank just
    // because it is stored elsewhere.
    let mut spec: u16 = 0;
    let mut k = 0usize;
    while k < ncomp {
        let (a2, b2) = comps[k];
        let (ids, cls, tags) = count_compound(src, a2, b2);
        spec = spec.saturating_add((ids as u16).saturating_mul(100));
        spec = spec.saturating_add((cls as u16).saturating_mul(10));
        spec = spec.saturating_add(tags as u16);
        k += 1;
    }
    // Three- and four-compound chains are kept exactly in the side table.
    // Anything longer cannot be represented; keeping a suffix would broaden the
    // selector (worse than not styling at all), so skip the rule entirely.
    if ncomp > 4 {
        return None;
    }
    // Pseudo elements only make sense on the subject compound. A `::before` on
    // an ancestor would have to match a generated box as an ancestor, which the
    // chain table cannot express, so skip those rules.
    let mut kp = 0usize;
    while kp + 1 < ncomp {
        let (pa, pb) = comps[kp];
        if parse_compound(src, base, pa, pb)?.pseudo != 0 {
            return None;
        }
        kp += 1;
    }
    if ncomp >= 3 {
        // The chain table stores plain compounds only; a pseudo-element suffix
        // on the subject is skipped rather than truncated.
        let (sa, sb) = comps[ncomp - 1];
        if parse_compound(src, base, sa, sb)?.pseudo != 0 {
            return None;
        }
        // Temporary investigation gate: when disabled, three/four-compound
        // selectors are skipped exactly like before the chain table existed.
        if !CHAIN_ENABLED {
            return None;
        }
        return store_chain(src, base, &comps, &combs, ncomp, spec);
    }
    let subject_idx = ncomp - 1;
    let (ss, se) = comps[subject_idx];
    let subject = parse_compound(src, base, ss, se)?;
    let mut sel = Selector::EMPTY;
    sel.tag = subject.tag;
    sel.id = subject.id;
    sel.classes = subject.classes;
    sel.nclass = subject.nclass;
    sel.pseudo = subject.pseudo;
    if subject_idx > 0 {
        let (as_, ae) = comps[subject_idx - 1];
        let anc = parse_compound(src, base, as_, ae)?;
        if anc.pseudo != 0 {
            return None;
        }
        sel.has_parent = true;
        sel.descendant = combs[subject_idx] != 2;
        sel.anc_tag = anc.tag;
        sel.anc_id = anc.id;
        sel.anc_classes = anc.classes;
        sel.anc_nclass = anc.nclass;
        // `Selector` has no sibling bit, so the two sibling relations ride
        // marker bits above the class count in `anc_nclass` (low 6 bits are
        // the count; only this module reads the field).
        if combs[subject_idx] == 3 {
            sel.anc_nclass |= ANCN_ADJ;
        } else if combs[subject_idx] == 4 {
            sel.anc_nclass |= ANCN_GEN;
        }
    }
    let mut spec: u16 = 0;
    let mut k = 0usize;
    while k < ncomp {
        let (a2, b2) = comps[k];
        let (ids, cls, tags) = count_compound(src, a2, b2);
        spec = spec.saturating_add((ids as u16).saturating_mul(100));
        spec = spec.saturating_add((cls as u16).saturating_mul(10));
        spec = spec.saturating_add(tags as u16);
        k += 1;
    }
    sel.specificity = spec;
    Some(sel)
}

/// Stores a three- or four-compound selector in the side table and returns a
/// `Selector` whose `chain` field points at it. Returns `None` when the table
/// or its token pool is full, which skips the rule instead of widening it.
fn store_chain(
    src: &[u8],
    base: u32,
    comps: &[(usize, usize); 4],
    combs: &[u8; 4],
    ncomp: usize,
    spec: u16,
) -> Option<Selector> {
    let mut ls = LONG_SEL_EMPTY;
    ls.nparts = ncomp as u8;
    let mut k = 0usize;
    while k < ncomp {
        let (a, b) = comps[k];
        let c = parse_compound(src, base, a, b)?;
        let ntok = (c.nclass as usize).min(6);
        let tok_start = unsafe { CHAIN_TOKEN_N };
        if tok_start.saturating_add(ntok) > CHAIN_TOKEN_CAP {
            return None;
        }
        let mut t = 0usize;
        while t < ntok {
            unsafe {
                let p = core::ptr::addr_of_mut!(CHAIN_TOKENS)
                    .cast::<Str>()
                    .add(tok_start + t);
                *p = c.classes[t];
            }
            t += 1;
        }
        unsafe {
            CHAIN_TOKEN_N = tok_start + ntok;
        }
        ls.parts[k] = ChainPart {
            tag: c.tag,
            id: c.id,
            tok_start: tok_start as u16,
            tok_len: ntok as u8,
        };
        k += 1;
    }
    let mut j = 1usize;
    while j < ncomp {
        ls.combs[j - 1] = combs[j];
        j += 1;
    }
    let idx = chain_len();
    if idx >= LONG_SEL_CAP {
        return None;
    }
    unsafe {
        let p = core::ptr::addr_of_mut!(LONG_SELS)
            .cast::<LongSel>()
            .add(idx);
        *p = ls;
        LONG_N = idx + 1;
        if LONG_N > CHAIN_PEAK {
            CHAIN_PEAK = LONG_N;
        }
    }
    let subject = ls.parts[ncomp - 1];
    let mut sel = Selector::EMPTY;
    sel.tag = subject.tag;
    sel.id = subject.id;
    let sstart = subject.tok_start as usize;
    let mut q = 0usize;
    while q < (subject.tok_len as usize).min(6) {
        sel.classes[q] = chain_token(sstart + q);
        q += 1;
    }
    sel.nclass = subject.tok_len;
    sel.specificity = spec;
    sel.chain = (idx as u16) + 1;
    Some(sel)
}

fn push_comp(
    comps: &mut [(usize, usize); 4],
    combs: &mut [u8; 4],
    ncomp: &mut usize,
    comb: u8,
    a: usize,
    b: usize,
) {
    // Never shift earlier compounds out: the caller rejects selectors longer
    // than it can represent instead of matching a broader suffix.
    if *ncomp >= 4 {
        return;
    }
    combs[*ncomp] = comb;
    comps[*ncomp] = (a, b);
    *ncomp += 1;
}

fn parse_compound(src: &[u8], base: u32, s: usize, e: usize) -> Option<Compound> {
    let mut c = Compound {
        tag: Tag::Other,
        id: Str::EMPTY,
        classes: [Str::EMPTY; 6],
        nclass: 0,
        pseudo: 0,
    };
    let mut i = s;
    let mut something = false;
    if i < e && src[i] == b'*' {
        something = true;
        i += 1;
    } else if i < e && is_ident_start(src[i]) {
        let st = i;
        while i < e && is_ident_char(src[i]) {
            i += 1;
        }
        let t = Tag::parse(&src[st..i]);
        if t == Tag::Other {
            return None;
        }
        c.tag = t;
        something = true;
    }
    while i < e {
        let ch = src[i];
        if ch == b'#' {
            if c.pseudo != 0 {
                // A pseudo-element must end the compound.
                return None;
            }
            i += 1;
            let st = i;
            while i < e && is_ident_char(src[i]) {
                i += 1;
            }
            if i == st {
                return None;
            }
            if c.id.is_empty() {
                c.id = make_str(base, st, i);
            }
            something = true;
        } else if ch == b'.' {
            if c.pseudo != 0 {
                // A pseudo-element must end the compound.
                return None;
            }
            i += 1;
            let st = i;
            while i < e && is_ident_char(src[i]) {
                i += 1;
            }
            if i == st {
                return None;
            }
            if (c.nclass as usize) >= 6 {
                // More class constraints than the compound can carry. Matching
                // only a prefix would claim the rule matches elements that miss
                // the remaining modifier classes (the destructive/active button
                // states), so drop the selector instead of over-matching.
                return None;
            }
            c.classes[c.nclass as usize] = make_str(base, st, i);
            c.nclass = c.nclass.saturating_add(1);
            something = true;
        } else if ch == b':' {
            // Pseudo-class constraints ride in the class slots of the compound
            // exactly like attribute selectors: the token keeps its ':' prefix
            // so the matcher can tell them apart from real class names.
            let tok_start = i;
            i += 1;
            let dbl = i < e && src[i] == b':';
            if dbl {
                i += 1;
            }
            let st = i;
            while i < e && is_ident_char(src[i]) {
                i += 1;
            }
            if i == st {
                return None;
            }
            let pname = &src[st..i];
            // `::before` / `::after` (and their single-colon spellings) select a
            // box generated before/after the element's children. The rule is
            // kept with `Selector.pseudo` set, and `pseudo_style` recomputes the
            // box on demand; other pseudo elements have no generated box here.
            let mut pseudo = 0u8;
            if pname.eq_ignore_ascii_case(b"before") {
                pseudo = 1;
            } else if pname.eq_ignore_ascii_case(b"after") {
                pseudo = 2;
            } else if dbl {
                return None;
            }
            if pseudo != 0 {
                if c.pseudo != 0 {
                    // Only one generated box per element: `a::before::after`
                    // is not a shape we model.
                    return None;
                }
                c.pseudo = pseudo;
                something = true;
                continue;
            }
            if pname.eq_ignore_ascii_case(b"first-line")
                || pname.eq_ignore_ascii_case(b"first-letter")
            {
                // Pseudo elements do not exist in this engine; the rule cannot
                // match a real box, so drop it.
                return None;
            }
            if i < e && src[i] == b'(' {
                let arg0 = i + 1;
                let mut depth = 0i32;
                while i < e {
                    if src[i] == b'(' {
                        depth += 1;
                    } else if src[i] == b')' {
                        depth -= 1;
                        i += 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    i += 1;
                }
                // Functional selector lists (`:not()`/`:is()`/`:where()`) are
                // matched only for a single simple selector. A combinator
                // inside the argument cannot be represented, and guessing
                // would match elements the author excluded, so skip the rule.
                if pname.eq_ignore_ascii_case(b"not")
                    || pname.eq_ignore_ascii_case(b"is")
                    || pname.eq_ignore_ascii_case(b"where")
                    || pname.eq_ignore_ascii_case(b"matches")
                {
                    let arg_end = if i > arg0 { i - 1 } else { arg0 };
                    let mut has_comma = false;
                    let mut has_space = false;
                    let mut k = arg0;
                    while k < arg_end && k < e {
                        let b = src[k];
                        if b == b'>' || b == b'+' || b == b'~' {
                            // Combinators inside the argument are not modelled.
                            return None;
                        }
                        if b == b',' {
                            has_comma = true;
                        }
                        if is_space_byte(b) {
                            has_space = true;
                        }
                        k += 1;
                    }
                    // A space without a comma is a descendant combinator, which
                    // the simple matcher cannot represent; drop the rule rather
                    // than match the wrong elements.
                    if has_space && !has_comma {
                        return None;
                    }
                }
            }
            if (c.nclass as usize) >= 6 {
                return None;
            }
            c.classes[c.nclass as usize] = make_str(base, tok_start, i);
            c.nclass = c.nclass.saturating_add(1);
            something = true;
        } else if ch == b'[' {
            // Attribute constraints ride in the class slots of the compound:
            // a class token never starts with '[', so the matcher can tell
            // them apart and the shared `Selector` needs no extra fields.
            let at_start = i;
            let mut depth = 0i32;
            let mut closed = false;
            while i < e {
                if src[i] == b'[' {
                    depth += 1;
                } else if src[i] == b']' {
                    depth -= 1;
                    i += 1;
                    if depth == 0 {
                        closed = true;
                        break;
                    }
                    continue;
                }
                i += 1;
            }
            if !closed {
                return None;
            }
            if (c.nclass as usize) >= 6 {
                // More constraints than the compound can carry: dropping the
                // rule is safer than matching it too broadly.
                return None;
            }
            c.classes[c.nclass as usize] = make_str(base, at_start, i);
            c.nclass = c.nclass.saturating_add(1);
            something = true;
        } else {
            return None;
        }
    }
    if !something {
        return None;
    }
    if c.nclass as usize > 6 {
        c.nclass = 6 as u8;
    }
    Some(c)
}

/// Specificity of the highest-specificity selector argument (used by
/// `:not(...)`, `:is(...)` and `:has(...)`, which adopt their strongest arm).
fn max_arg_spec(src: &[u8], s: usize, e: usize) -> (u32, u32, u32) {
    let mut best = (0u32, 0u32, 0u32);
    let mut best_score = 0u32;
    let mut start = s;
    let mut depth = 0i32;
    let mut i = s;
    while i <= e {
        let at_end = i == e;
        if !at_end {
            match src[i] {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth = (depth - 1).max(0),
                _ => {}
            }
        }
        if at_end || (depth == 0 && src[i] == b',') {
            let (a, b) = trim_range(src, start, i);
            if b > a {
                let (ii, cc, tt) = count_compound(src, a, b);
                let score = ii.saturating_mul(100).saturating_add(cc.saturating_mul(10)).saturating_add(tt);
                if score > best_score {
                    best_score = score;
                    best = (ii, cc, tt);
                }
            }
            start = i + 1;
        }
        i += 1;
    }
    best
}

fn count_compound(src: &[u8], s: usize, e: usize) -> (u32, u32, u32) {
    let mut ids = 0u32;
    let mut cls = 0u32;
    let mut tags = 0u32;
    let mut i = s;
    while i < e {
        let c = src[i];
        if c == b'#' {
            ids += 1;
            i += 1;
            while i < e && is_ident_char(src[i]) {
                i += 1;
            }
        } else if c == b'.' {
            cls += 1;
            i += 1;
            while i < e && is_ident_char(src[i]) {
                i += 1;
            }
        } else if c == b':' {
            // `:not()`, `:is()` and `:has()` take the specificity of their
            // highest-specificity argument; `:where()` contributes zero; every
            // other pseudo-class is a class-level selector here.
            i += 1;
            if i < e && src[i] == b':' {
                i += 1;
            }
            let name_start = i;
            while i < e && is_ident_char(src[i]) {
                i += 1;
            }
            let name = &src[name_start..i];
            let takes_args = name.eq_ignore_ascii_case(b"not")
                || name.eq_ignore_ascii_case(b"is")
                || name.eq_ignore_ascii_case(b"has");
            if i < e && src[i] == b'(' {
                let a0 = i + 1;
                let mut depth = 0i32;
                while i < e {
                    if src[i] == b'(' {
                        depth += 1;
                    } else if src[i] == b')' {
                        depth -= 1;
                        i += 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    i += 1;
                }
                if takes_args {
                    let a1 = if i > a0 { i - 1 } else { a0 };
                    let (i2, c2, t2) = max_arg_spec(src, a0, a1);
                    ids += i2;
                    cls += c2;
                    tags += t2;
                } else if !name.eq_ignore_ascii_case(b"where") {
                    // `:nth-child()`, `:lang()` and friends are class-level;
                    // `:where()` always contributes zero specificity.
                    cls += 1;
                }
            } else {
                cls += 1;
            }
        } else if c == b'[' {
            cls += 1;
            let mut depth = 0i32;
            while i < e {
                if src[i] == b'[' {
                    depth += 1;
                } else if src[i] == b']' {
                    depth -= 1;
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                    continue;
                }
                i += 1;
            }
        } else if c == b'*' {
            i += 1;
        } else if is_ident_start(c) {
            tags += 1;
            while i < e && is_ident_char(src[i]) {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    (ids, cls, tags)
}

fn make_str(base: u32, s: usize, e: usize) -> Str {
    Str {
        off: base.saturating_add(s as u32),
        len: (e.saturating_sub(s)) as u32,
    }
}

// ---------------------------------------------------------------------------
// Byte helpers
// ---------------------------------------------------------------------------

fn is_space_byte(b: u8) -> bool {
    b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' || b == 0x0c
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'-'
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn trim_bytes(b: &[u8]) -> &[u8] {
    let (s, e) = trim_range(b, 0, b.len());
    &b[s..e]
}

fn trim_range(src: &[u8], s: usize, e: usize) -> (usize, usize) {
    let e = e.min(src.len());
    let s = s.min(e);
    let mut a = s;
    let mut b = e;
    while a < b && is_space_byte(src[a]) {
        a += 1;
    }
    while b > a && is_space_byte(src[b - 1]) {
        b -= 1;
    }
    (a, b)
}

fn starts_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle)
}

fn keyword_bytes(b: &[u8]) -> Option<u8> {
    let s = core::str::from_utf8(b).ok()?;
    keyword(s)
}

fn parse_color_bytes(b: &[u8]) -> Option<u32> {
    let s = core::str::from_utf8(b).ok()?;
    parse_color(s)
}

/// Alpha byte of a packed colour: a zero high byte keeps the legacy "opaque"
/// meaning so every value produced by [`parse_color_bytes`] stays solid.
fn color_alpha(c: u32) -> u8 {
    let a = (c >> 24) as u8;
    if a == 0 {
        255
    } else {
        a
    }
}

/// RGB part of a packed colour.
fn color_rgb(c: u32) -> u32 {
    c & 0x00ff_ffff
}

/// Pack an sRGB colour with its alpha byte. An explicit alpha of zero is
/// stored as 1: fully transparent and nearly invisible, while 0 in the high
/// byte still means opaque.
fn pack_color(rgb: u32, alpha: u8) -> u32 {
    let a = if alpha == 0 { 1 } else { alpha } as u32;
    (a << 24) | (rgb & 0x00ff_ffff)
}

fn color_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Split the arguments of a colour function into up to four components,
/// separated by commas, slashes or whitespace (the modern space syntax).
/// Returns the number of components; spans index into `t`.
fn color_args(t: &[u8], open: usize, spans: &mut [(usize, usize); 4]) -> usize {
    let mut n = 0usize;
    let mut i = open + 1;
    let mut end = t.len();
    if end > i && t[end - 1] == b')' {
        end -= 1;
    }
    let mut cur = usize::MAX;
    while i < end {
        let b = t[i];
        if b == b',' || b == b'/' || b.is_ascii_whitespace() {
            if cur != usize::MAX {
                if n < 4 {
                    spans[n] = (cur, i);
                }
                n += 1;
                cur = usize::MAX;
            }
        } else if cur == usize::MAX {
            cur = i;
        }
        i += 1;
    }
    if cur != usize::MAX {
        if n < 4 {
            spans[n] = (cur, end);
        }
        n += 1;
    }
    if n > 4 {
        4
    } else {
        n
    }
}

/// Parse one colour component: a number with an optional `%` suffix (or the
/// `deg` hue unit). Returns thousandths of the written value plus whether it
/// was a percentage.
fn color_number(s: &[u8]) -> Option<(i32, bool)> {
    if s.is_empty() {
        return None;
    }
    let mut i = 0usize;
    let mut neg = false;
    if s[0] == b'-' || s[0] == b'+' {
        neg = s[0] == b'-';
        i = 1;
    }
    let mut int = 0i32;
    let mut any = false;
    while i < s.len() && s[i].is_ascii_digit() {
        int = int.saturating_mul(10).saturating_add((s[i] - b'0') as i32);
        i += 1;
        any = true;
    }
    let mut frac = 0i32;
    let mut fk = 0usize;
    if i < s.len() && s[i] == b'.' {
        i += 1;
        while i < s.len() && s[i].is_ascii_digit() && fk < 3 {
            frac = frac * 10 + (s[i] - b'0') as i32;
            fk += 1;
            i += 1;
        }
        any = true;
    }
    if !any {
        return None;
    }
    const POW10: [i32; 4] = [1, 10, 100, 1000];
    let mut v = int
        .saturating_mul(1000)
        .saturating_add(frac.saturating_mul(POW10[3 - fk]));
    if neg {
        v = -v;
    }
    let mut percent = false;
    if i < s.len() && s[i] == b'%' {
        percent = true;
        i += 1;
    }
    if i < s.len() && !s[i..].eq_ignore_ascii_case(b"deg") {
        return None;
    }
    Some((v, percent))
}

/// RGB channel from a parsed component (percentages scale over 255).
fn color_channel(v: i32, percent: bool) -> i32 {
    let x = if percent {
        v.saturating_mul(255) / 100_000
    } else {
        v / 1000
    };
    if x < 0 {
        0
    } else if x > 255 {
        255
    } else {
        x
    }
}

/// Alpha channel from a parsed component (0..255).
fn color_alpha_component(v: i32, percent: bool) -> u8 {
    let x = if percent {
        v.saturating_mul(255) / 100_000
    } else {
        v.saturating_mul(255) / 1000
    };
    if x < 0 {
        0
    } else if x > 255 {
        255
    } else {
        x as u8
    }
}

fn abs_f32(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

/// HSL to packed RGB. Hue is in thousandths of a degree, saturation and
/// lightness in thousandths (0..1000).
fn hsl_to_rgb(h: i32, s: i32, l: i32) -> u32 {
    let mut hf = (h % 360_000) as f32 / 1000.0;
    if hf < 0.0 {
        hf += 360.0;
    }
    let sf = s.clamp(0, 1000) as f32 / 1000.0;
    let lf = l.clamp(0, 1000) as f32 / 1000.0;
    let c = (1.0 - abs_f32(2.0 * lf - 1.0)) * sf;
    let x = c * (1.0 - abs_f32((hf / 60.0) % 2.0 - 1.0));
    let m = lf - c / 2.0;
    let (r, g, b) = if hf < 60.0 {
        (c, x, 0.0)
    } else if hf < 120.0 {
        (x, c, 0.0)
    } else if hf < 180.0 {
        (0.0, c, x)
    } else if hf < 240.0 {
        (0.0, x, c)
    } else if hf < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let chan = |v: f32| -> u32 {
        let y = (v + m) * 255.0 + 0.5;
        if y <= 0.0 {
            0
        } else if y >= 255.0 {
            255
        } else {
            y as u32
        }
    };
    (chan(r) << 16) | (chan(g) << 8) | chan(b)
}

/// Parse a colour into a packed `Val::Color`: `#rgb`, `#rgba`, `#rrggbb`,
/// `#rrggbbaa`, `rgb()`/`rgba()` with integer or percentage channels and the
/// modern space/slash syntax, `hsl()`/`hsla()`, and every named colour.
fn parse_color_alpha(b: &[u8]) -> Option<u32> {
    let t = trim_bytes(b);
    if t.is_empty() {
        return None;
    }
    if t[0] == b'#' {
        let hex = &t[1..];
        let n = hex.len();
        if n != 3 && n != 4 && n != 6 && n != 8 {
            return None;
        }
        let mut v = [0u8; 8];
        let mut k = 0usize;
        while k < n {
            v[k] = color_hex_digit(hex[k])?;
            k += 1;
        }
        let (r, g, bl, a) = if n <= 4 {
            (v[0] * 17, v[1] * 17, v[2] * 17, if n == 4 { v[3] * 17 } else { 255 })
        } else {
            (
                v[0] * 16 + v[1],
                v[2] * 16 + v[3],
                v[4] * 16 + v[5],
                if n == 8 { v[6] * 16 + v[7] } else { 255 },
            )
        };
        let rgb = ((r as u32) << 16) | ((g as u32) << 8) | bl as u32;
        return Some(pack_color(rgb, a));
    }
    if starts_ci(t, b"rgba(") || starts_ci(t, b"rgb(") {
        let open = if starts_ci(t, b"rgba(") { 4 } else { 3 };
        let mut spans = [(0usize, 0usize); 4];
        let n = color_args(t, open, &mut spans);
        if n < 3 {
            return None;
        }
        let mut ch = [0u32; 3];
        for k in 0..3 {
            let (v, p) = color_number(&t[spans[k].0..spans[k].1])?;
            ch[k] = color_channel(v, p) as u32;
        }
        let a = if n > 3 {
            let (v, p) = color_number(&t[spans[3].0..spans[3].1])?;
            color_alpha_component(v, p)
        } else {
            255
        };
        return Some(pack_color((ch[0] << 16) | (ch[1] << 8) | ch[2], a));
    }
    if starts_ci(t, b"hsla(") || starts_ci(t, b"hsl(") {
        let open = if starts_ci(t, b"hsla(") { 4 } else { 3 };
        let mut spans = [(0usize, 0usize); 4];
        let n = color_args(t, open, &mut spans);
        if n < 3 {
            return None;
        }
        let (h, _) = color_number(&t[spans[0].0..spans[0].1])?;
        let (sv, _) = color_number(&t[spans[1].0..spans[1].1])?;
        let (lv, _) = color_number(&t[spans[2].0..spans[2].1])?;
        // Percentages are stored as thousandths scaled by 100; plain numbers
        // are treated as the same 0..100 range.
        let s = (sv / 100).clamp(0, 1000);
        let l = (lv / 100).clamp(0, 1000);
        let a = if n > 3 {
            let (v, p) = color_number(&t[spans[3].0..spans[3].1])?;
            color_alpha_component(v, p)
        } else {
            255
        };
        return Some(pack_color(hsl_to_rgb(h, s, l), a));
    }
    parse_color_bytes(t).map(|c| pack_color(c, 255))
}

/// Blend `fg` over `bg` with `alpha` (0..255).
fn blend_over(bg: u32, fg: u32, alpha: u32) -> u32 {
    let a = alpha.min(255);
    if a >= 255 {
        return fg & 0x00ff_ffff;
    }
    let mix = |shift: u32| -> u32 {
        let fb = (fg >> shift) & 0xff;
        let bb = (bg >> shift) & 0xff;
        ((fb * a + bb * (255 - a)) / 255) & 0xff
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

pub(crate) fn parse_color_value(v: &[u8]) -> Option<u32> {
    let t = trim_bytes(v);
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case(b"inherit")
        || t.eq_ignore_ascii_case(b"initial")
        || t.eq_ignore_ascii_case(b"transparent")
    {
        return None;
    }
    parse_color_alpha(t)
}

fn clamp_len(v: i32) -> i16 {
    if v < -2048 {
        -2048
    } else if v > 2048 {
        2048
    } else {
        v as i16
    }
}

fn clamp_pct(v: i32) -> i16 {
    if v < -1000 {
        -1000
    } else if v > 1000 {
        1000
    } else {
        v as i16
    }
}

/// Trim ASCII whitespace off a `Str` without copying.
fn trim_str(dom: &Dom, s: Str) -> Str {
    let b = dom.bytes(s);
    let (a, e) = trim_range(b, 0, b.len());
    if e <= a {
        return Str::EMPTY;
    }
    Str {
        off: s.off.saturating_add(a as u32),
        len: (e - a) as u32,
    }
}

fn next_token(v: &[u8], from: usize) -> Option<(usize, usize, usize)> {
    let mut i = from;
    while i < v.len() && (is_space_byte(v[i]) || v[i] == b',') {
        i += 1;
    }
    if i >= v.len() {
        return None;
    }
    let s = i;
    let mut depth = 0i32;
    while i < v.len() {
        let c = v[i];
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            if depth > 0 {
                depth -= 1;
            }
        } else if depth == 0 && (is_space_byte(c) || c == b',') {
            break;
        }
        i += 1;
    }
    Some((s, i, i))
}

fn skip_comment(src: &[u8], i: usize) -> usize {
    let mut j = i + 2;
    while j + 1 < src.len() {
        if src[j] == b'*' && src[j + 1] == b'/' {
            return j + 2;
        }
        j += 1;
    }
    src.len()
}

fn skip_ws_comments(src: &[u8], mut i: usize) -> usize {
    loop {
        while i < src.len() && is_space_byte(src[i]) {
            i += 1;
        }
        if i + 1 < src.len() && src[i] == b'/' && src[i + 1] == b'*' {
            i = skip_comment(src, i);
        } else {
            return i;
        }
    }
}

fn skip_block(src: &[u8], open: usize) -> usize {
    let mut depth = 0i32;
    let mut k = open;
    while k < src.len() {
        match src[k] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth <= 0 {
                    return k + 1;
                }
            }
            b'"' | b'\'' => {
                let q = src[k];
                k += 1;
                while k < src.len() && src[k] != q {
                    k += 1;
                }
            }
            b'/' => {
                if k + 1 < src.len() && src[k + 1] == b'*' {
                    k = skip_comment(src, k);
                    continue;
                }
            }
            _ => {}
        }
        k += 1;
    }
    src.len()
}

/// True when any comma separated media query in `src` matches the current
/// content window (`vw` x `vh`, CSS px). Re-evaluated on every compute so a
/// resize can flip rules on and off without reparsing the sheet.
fn media_matches(src: &[u8], vw: i32, vh: i32) -> bool {
    let n = src.len();
    let mut s = 0usize;
    while s <= n {
        let mut e = s;
        while e < n && src[e] != b',' {
            e += 1;
        }
        if media_query_matches(&src[s..e], vw, vh) {
            return true;
        }
        if e >= n {
            break;
        }
        s = e + 1;
    }
    false
}

/// One media query: optional `not`/`only`, a media type, then `and`-joined
/// `(feature: value)` conditions. Unknown features are treated as not
/// matching, which is what a browser does for features it cannot evaluate.
fn media_query_matches(q: &[u8], vw: i32, vh: i32) -> bool {
    let (mut a, b) = trim_range(q, 0, q.len());
    if b <= a {
        return true;
    }
    let mut neg = false;
    if starts_ci(&q[a..b], b"not ") {
        neg = true;
        a += 4;
    } else if starts_ci(&q[a..b], b"only ") {
        a += 5;
    }
    let mut ok = true;
    let mut i = a;
    while i < b && !is_space_byte(q[i]) && q[i] != b'(' {
        i += 1;
    }
    if i > a {
        ok = media_type_ok(trim_bytes(&q[a..i]));
    }
    let mut j = i;
    while j < b {
        if q[j] == b'(' {
            let e = paren_end(q, j);
            if e > j && !media_feature_ok(&q[j + 1..e.min(b)], vw, vh) {
                ok = false;
            }
            j = if e > j { e + 1 } else { j + 1 };
            continue;
        }
        if q[j] == b'a' && starts_ci(&q[j..b], b"and ") {
            j += 4;
            continue;
        }
        j += 1;
    }
    if neg {
        !ok
    } else {
        ok
    }
}

/// `all`, `screen` and an empty type match this device; `print`, speech and
/// anything unknown do not.
fn media_type_ok(t: &[u8]) -> bool {
    t.is_empty() || t.eq_ignore_ascii_case(b"all") || t.eq_ignore_ascii_case(b"screen")
}

/// Evaluate one `(name: value)` condition against the content window.
fn media_feature_ok(f: &[u8], vw: i32, vh: i32) -> bool {
    let (a, b) = trim_range(f, 0, f.len());
    if b <= a {
        return true;
    }
    let mut c = a;
    while c < b && f[c] != b':' {
        c += 1;
    }
    let (na, nb) = trim_range(f, a, c);
    let name = &f[na..nb];
    if c >= b {
        // Boolean feature: only the ones this device always provides.
        return name.eq_ignore_ascii_case(b"color")
            || name.eq_ignore_ascii_case(b"min-color")
            || name.eq_ignore_ascii_case(b"grid")
            || name.eq_ignore_ascii_case(b"scripting");
    }
    let (va, vb) = trim_range(f, c + 1, b);
    let value = &f[va..vb];
    if name.eq_ignore_ascii_case(b"min-width") {
        return vw >= media_px(value, vw, vh);
    }
    if name.eq_ignore_ascii_case(b"max-width") || name.eq_ignore_ascii_case(b"width") {
        return vw <= media_px(value, vw, vh);
    }
    if name.eq_ignore_ascii_case(b"min-height") {
        return vh >= media_px(value, vw, vh);
    }
    if name.eq_ignore_ascii_case(b"max-height") || name.eq_ignore_ascii_case(b"height") {
        return vh <= media_px(value, vw, vh);
    }
    if name.eq_ignore_ascii_case(b"orientation") {
        let portrait = vh >= vw;
        if value.eq_ignore_ascii_case(b"portrait") {
            return portrait;
        }
        if value.eq_ignore_ascii_case(b"landscape") {
            return !portrait;
        }
        return false;
    }
    if name.eq_ignore_ascii_case(b"prefers-color-scheme") {
        if value.eq_ignore_ascii_case(b"dark") {
            return false;
        }
        return value.eq_ignore_ascii_case(b"light");
    }
    if name.eq_ignore_ascii_case(b"prefers-reduced-motion") {
        return value.eq_ignore_ascii_case(b"no-preference");
    }
    if name.eq_ignore_ascii_case(b"prefers-contrast") {
        return value.eq_ignore_ascii_case(b"no-preference");
    }
    if name.eq_ignore_ascii_case(b"hover") || name.eq_ignore_ascii_case(b"any-hover") {
        return value.eq_ignore_ascii_case(b"none");
    }
    if name.eq_ignore_ascii_case(b"pointer") || name.eq_ignore_ascii_case(b"any-pointer") {
        return value.eq_ignore_ascii_case(b"coarse") || value.eq_ignore_ascii_case(b"none");
    }
    false
}

/// Pixels for a media feature length: `px`, `em`/`rem`, `pt`, `pc`, `in`,
/// `cm`, `mm`, `vw`, `vh`, `calc(A - B)` and the `min()` / `max()` forms
/// modern sheets use. Unknown units read as 0 here because a media query
/// condition that cannot be evaluated must simply not match.
fn media_px(v: &[u8], vw: i32, vh: i32) -> i32 {
    func_px(trim_bytes(v), vw, vh, 16, 0).unwrap_or(0)
}

/// Resolve a length expression to px against a percentage basis.
///
/// `basis_w` / `basis_h` are the viewport-like sizes a percentage resolves
/// against (`%` uses `basis_w`), `fs` the font size for `em`, and `depth`
/// guards against pathological nesting. Returns `None` unless every part of
/// the expression is understood - a partial guess would place boxes wrongly.
fn func_px(v: &[u8], basis_w: i32, basis_h: i32, fs: i32, depth: u8) -> Option<i32> {
    let t = trim_bytes(v);
    if t.is_empty() || depth > 6 {
        return None;
    }
    if starts_ci(t, b"min(") || starts_ci(t, b"max(") {
        let is_min = t[1] == b'i';
        let close = paren_end(t, 3);
        if close <= 4 || close > t.len() {
            return None;
        }
        let inner = trim_bytes(&t[4..close]);
        let mut i = 0usize;
        let mut result: Option<i32> = None;
        let mut d = 0usize;
        let mut start = 0usize;
        while i <= inner.len() {
            let at_end = i == inner.len();
            if at_end || (d == 0 && inner[i] == b',') {
                let arg = trim_bytes(&inner[start..i]);
                let px = func_px(arg, basis_w, basis_h, fs, depth + 1)?;
                result = Some(match result {
                    None => px,
                    Some(cur) => {
                        if is_min {
                            cur.min(px)
                        } else {
                            cur.max(px)
                        }
                    }
                });
                start = i + 1;
            } else if inner[i] == b'(' {
                d += 1;
            } else if inner[i] == b')' {
                d = d.saturating_sub(1);
            }
            i += 1;
        }
        return result;
    }
    if starts_ci(t, b"calc(") {
        let close = paren_end(t, 4);
        if close > t.len() {
            return None;
        }
        let inner = trim_bytes(&t[5..close]);
        let mut op = 0usize;
        while op < inner.len() {
            if inner[op] == b'+' || inner[op] == b'-' {
                break;
            }
            op += 1;
        }
        if op == 0 || op >= inner.len() {
            return func_px(inner, basis_w, basis_h, fs, depth + 1);
        }
        let first = func_px(&inner[..op], basis_w, basis_h, fs, depth + 1)?;
        let second = func_px(&inner[op + 1..], basis_w, basis_h, fs, depth + 1)?;
        return Some(if inner[op] == b'+' {
            first.saturating_add(second)
        } else {
            first.saturating_sub(second)
        });
    }
    let (h, used) = parse_num(t)?;
    let unit = trim_bytes(&t[used.min(t.len())..]);
    let h = h as i64;
    let bw = basis_w.max(1) as i64;
    let bh = basis_h.max(1) as i64;
    let f = fs.max(1) as i64;
    let px: i64 = if unit.is_empty() || unit.eq_ignore_ascii_case(b"px") {
        h / 100
    } else if unit.eq_ignore_ascii_case(b"em") {
        h * f / 100
    } else if unit.eq_ignore_ascii_case(b"rem") {
        h * 16 / 100
    } else if unit.eq_ignore_ascii_case(b"ex") || unit.eq_ignore_ascii_case(b"ch") {
        h * f / 200
    } else if unit.eq_ignore_ascii_case(b"pt") {
        h * 4 / 300
    } else if unit.eq_ignore_ascii_case(b"pc") || unit.eq_ignore_ascii_case(b"in") {
        h * 16 / 100
    } else if unit.eq_ignore_ascii_case(b"cm") {
        h * 96 / 254
    } else if unit.eq_ignore_ascii_case(b"mm") {
        h * 96 / 2540
    } else if unit.eq_ignore_ascii_case(b"vw") {
        h * bw / 10000
    } else if unit.eq_ignore_ascii_case(b"vh") {
        h * bh / 10000
    } else if unit == b"%" {
        h * bw / 10000
    } else {
        return None;
    };
    Some(px.clamp(-1_000_000, 1_000_000) as i32)
}

fn strip_important(src: &[u8], vs: usize, ve: usize) -> (usize, usize) {
    let mut e = ve;
    // Look backwards for "important" after a '!'.
    if e >= vs + 9 {
        let tail = &src[e - 9..e];
        if tail.eq_ignore_ascii_case(b"important") {
            let mut k = e - 9;
            while k > vs && is_space_byte(src[k - 1]) {
                k -= 1;
            }
            if k > vs && src[k - 1] == b'!' {
                e = k - 1;
            }
        }
    }
    trim_range(src, vs, e)
}

// Debug counters for the transform plumbing: offers = declarations parsed
// into `Prop::Transform`, applied = cascade writes into `Style::tf`. Read by
// `kimi_test_tf_counts`; both stay at 0 in a release device build that never
// parses a transform declaration.
static mut TF_OFFERS: u32 = 0;
static mut TF_APPLIED: u32 = 0;

#[no_mangle]
pub extern "C" fn kimi_test_tf_counts(out: *mut u64, cap: usize) -> u64 {
    if out.is_null() || cap < 2 {
        return 0;
    }
    unsafe {
        *out = TF_OFFERS as u64;
        *out.add(1) = TF_APPLIED as u64;
    }
    2
}



