//! DOM glue for the JavaScript engine (round 2).
//!
//! A JavaScript object of kind `OBJ_ELEMENT`, `OBJ_STYLE` or `OBJ_CLASSLIST`
//! carries the document node id in `Obj.aux`. This module owns the mapping
//! between node ids and wrapper objects, the small selector subset
//! (`#id`, `.class`, `tag`, `*`, plus one descendant level) and the mutation
//! helpers. Everything works on the engine's existing `Dom`, so the cascade
//! and layout see script changes. Fixed arrays only: no allocation happens
//! outside the interpreter's own arenas.

use crate::web::html;
use crate::web::{Dom, Str, Tag, NIL};

use super::value::{self, JStr, Value};

/// Wrapper cache: one JavaScript object per (node, wrapper kind) pair, so
/// `el === document.getElementById(...)` holds while a script runs.
pub const MAX_WRAPPED: usize = 512;
static mut WRAP_NODE: [u16; MAX_WRAPPED] = [0; MAX_WRAPPED];
static mut WRAP_KIND: [u8; MAX_WRAPPED] = [0; MAX_WRAPPED];
static mut WRAP_OBJ: [u16; MAX_WRAPPED] = [0; MAX_WRAPPED];
static mut WRAP_N: usize = 0;

/// Listener kinds. `node == NIL` means "the document" (`DOMContentLoaded`).
pub const KIND_CLICK: u8 = 0;
pub const KIND_DOMCONTENT: u8 = 1;
pub const KIND_SUBMIT: u8 = 2;
pub const KIND_INPUT: u8 = 3;
pub const KIND_CHANGE: u8 = 4;
pub const KIND_KEYDOWN: u8 = 5;
pub const MAX_LISTENERS: usize = 64;
static mut LSN_NODE: [u16; MAX_LISTENERS] = [NIL; MAX_LISTENERS];
static mut LSN_KIND: [u8; MAX_LISTENERS] = [0; MAX_LISTENERS];
static mut LSN_FUNC: [u16; MAX_LISTENERS] = [0; MAX_LISTENERS];
static mut LSN_N: usize = 0;

/// Scratch used to rebuild inline style / class attribute text.
static mut SCRATCH: [u8; 4096] = [0; 4096];

/// Attributes that have no dedicated `Node` field (`data-*`, `aria-*`,
/// `role`, `title`, ...). The parser and `setAttribute` share the bounded
/// table that lives with the parser (see `web/html.rs`), so attributes that
/// came from markup and attributes written from JavaScript answer the same
/// `getAttribute`/attribute-selector queries.
pub const MAX_EXTRA_ATTRS: usize = super::super::html::MAX_MARKUP_ATTRS;

/// Static bytes held by the wrapper cache and listeners.
pub fn static_bytes() -> u64 {
    (core::mem::size_of::<u16>() * MAX_WRAPPED
        + core::mem::size_of::<u8>() * MAX_WRAPPED
        + core::mem::size_of::<u16>() * MAX_WRAPPED
        + core::mem::size_of::<u16>() * MAX_LISTENERS
        + core::mem::size_of::<u8>() * MAX_LISTENERS
        + core::mem::size_of::<u16>() * MAX_LISTENERS
        + 4096) as u64
}

/// Forget every wrapper and listener; called before a page's scripts run.
/// Retained attributes are owned by the parser and survive (the DOM they
/// describe survives too).
pub fn reset() {
    // SAFETY: plain single-threaded counters.
    unsafe {
        WRAP_N = 0;
        LSN_N = 0;
    }
}

fn extra_attr_get(dom: &Dom, node: u16, name: &[u8]) -> Option<Str> {
    super::super::html::markup_attr_get(dom, node, name)
}

fn extra_attr_set(dom: &mut Dom, node: u16, name: &[u8], val: &[u8]) {
    super::super::html::markup_attr_set(dom, node, name, val);
}

fn extra_attr_remove(dom: &Dom, node: u16, name: &[u8]) {
    super::super::html::markup_attr_remove(dom, node, name);
}

fn wrap_cached(node: u16, kind: u8) -> Value {
    let n = unsafe { WRAP_N };
    let mut i = 0usize;
    while i < n {
        // SAFETY: `i < WRAP_N <= MAX_WRAPPED`.
        let (wn, wk, wo) = unsafe { (WRAP_NODE[i], WRAP_KIND[i], WRAP_OBJ[i]) };
        if wn == node && wk == kind {
            return Value::Obj(wo);
        }
        i += 1;
    }
    if n >= MAX_WRAPPED {
        return Value::Null;
    }
    let o = value::obj_new_aux(kind, node);
    if o == u16::MAX {
        return Value::Null;
    }
    // SAFETY: `n < MAX_WRAPPED`.
    unsafe {
        WRAP_NODE[n] = node;
        WRAP_KIND[n] = kind;
        WRAP_OBJ[n] = o;
        WRAP_N = n + 1;
    }
    Value::Obj(o)
}

/// JavaScript wrapper for a document node (element kind).
pub fn wrap(node: u16) -> Value {
    wrap_cached(node, value::OBJ_ELEMENT)
}

/// `element.style` wrapper.
pub fn wrap_style(node: u16) -> Value {
    wrap_cached(node, value::OBJ_STYLE)
}

/// `element.classList` wrapper.
pub fn wrap_class_list(node: u16) -> Value {
    wrap_cached(node, value::OBJ_CLASSLIST)
}

/// Node id behind an element wrapper.
pub fn node_of(v: Value) -> Option<u16> {
    match v {
        Value::Obj(o) if value::obj_kind(o) == value::OBJ_ELEMENT => Some(value::obj_aux(o)),
        _ => None,
    }
}

fn valid(dom: &Dom, node: u16) -> bool {
    node != NIL && (node as usize) < dom.count
}

// ---------------------------------------------------------------------------
// Text content
// ---------------------------------------------------------------------------

/// Append the text of `node` and its descendants to `out` (document order).
pub fn text_into(dom: &Dom, node: u16, out: &mut [u8]) -> usize {
    let mut n = 0usize;
    let mut stack = [NIL; 64];
    let mut sp = 0usize;
    if valid(dom, node) {
        stack[0] = node;
        sp = 1;
    }
    let mut guard = 0usize;
    while sp > 0 && guard < 16384 {
        guard += 1;
        sp -= 1;
        let cur = stack[sp];
        if !valid(dom, cur) {
            continue;
        }
        let nd = dom.node(cur);
        if nd.is_text {
            let b = dom.bytes(nd.text);
            let k = b.len().min(out.len().saturating_sub(n));
            out[n..n + k].copy_from_slice(&b[..k]);
            n += k;
            continue;
        }
        // Gather children, then push them reversed so they pop in order.
        let mut kids = [NIL; 64];
        let mut c = 0usize;
        let mut kid = nd.first;
        while kid != NIL && c < kids.len() && guard < 16384 {
            guard += 1;
            if valid(dom, kid) {
                kids[c] = kid;
                c += 1;
            }
            kid = dom.node(kid).next;
        }
        while c > 0 && sp < stack.len() {
            c -= 1;
            stack[sp] = kids[c];
            sp += 1;
        }
    }
    n
}

/// `element.textContent` as a JS string value.
pub fn text_value(dom: &Dom, node: u16) -> Value {
    let mut buf = [0u8; 2048];
    let n = text_into(dom, node, &mut buf);
    Value::Str(value::arena_alloc(&buf[..n]))
}

/// `element.textContent = s`: replace the children with one text node.
pub fn set_text(dom: &mut Dom, node: u16, bytes: &[u8]) {
    if !valid(dom, node) {
        return;
    }
    remove_children(dom, node);
    if bytes.is_empty() {
        return;
    }
    let t = dom.alloc(Tag::Other, true);
    if t == NIL {
        return;
    }
    let s = dom.intern(bytes);
    dom.node_mut(t).text = s;
    dom.append(node, t);
}

pub fn inner_html_value(dom: &Dom, node: u16) -> Value {
    // Serialising markup back to source is out of scope; text is the useful
    // approximation for the page kinds this round targets.
    text_value(dom, node)
}

/// `element.innerHTML = s`: drop the current children and parse `s` in place.
pub fn set_inner_html(dom: &mut Dom, node: u16, bytes: &[u8]) {
    if !valid(dom, node) {
        return;
    }
    remove_children(dom, node);
    if !bytes.is_empty() {
        html::parse_fragment(dom, node, bytes);
    }
}

// ---------------------------------------------------------------------------
// Tree mutation
// ---------------------------------------------------------------------------

pub fn remove_children(dom: &mut Dom, node: u16) {
    if !valid(dom, node) {
        return;
    }
    let mut kid = dom.node(node).first;
    let mut guard = 0usize;
    while kid != NIL && guard < 8192 {
        guard += 1;
        let next = dom.node(kid).next;
        detach(dom, kid);
        kid = next;
    }
    if valid(dom, node) {
        dom.node_mut(node).first = NIL;
        dom.node_mut(node).last = NIL;
    }
}

/// Unlink a node from its parent (keeps its own children).
pub fn detach(dom: &mut Dom, node: u16) {
    if !valid(dom, node) {
        return;
    }
    let parent = dom.node(node).parent;
    if !valid(dom, parent) {
        return;
    }
    let mut prev = NIL;
    let mut cur = dom.node(parent).first;
    let mut guard = 0usize;
    while cur != NIL && guard < 8192 {
        guard += 1;
        if cur == node {
            let next = dom.node(cur).next;
            if prev == NIL {
                dom.node_mut(parent).first = next;
            } else {
                dom.node_mut(prev).next = next;
            }
            if dom.node(parent).last == node {
                dom.node_mut(parent).last = prev;
            }
            dom.node_mut(node).parent = NIL;
            dom.node_mut(node).next = NIL;
            return;
        }
        prev = cur;
        cur = dom.node(cur).next;
    }
}

fn is_ancestor(dom: &Dom, anc: u16, node: u16) -> bool {
    let mut cur = node;
    let mut guard = 0usize;
    while cur != NIL && guard < 4096 {
        guard += 1;
        if cur == anc {
            return true;
        }
        let p = dom.node(cur).parent;
        if !valid(dom, p) {
            return false;
        }
        cur = p;
    }
    false
}

/// `parent.appendChild(child)`: move `child` under `parent`.
pub fn append_child(dom: &mut Dom, parent: u16, child: u16) -> bool {
    if !valid(dom, parent) || !valid(dom, child) || parent == child {
        return false;
    }
    if is_ancestor(dom, child, parent) {
        return false;
    }
    detach(dom, child);
    dom.append(parent, child);
    true
}

pub fn remove_child(dom: &mut Dom, parent: u16, child: u16) -> bool {
    if !valid(dom, child) || !valid(dom, parent) || dom.node(child).parent != parent {
        return false;
    }
    detach(dom, child);
    true
}

/// `document.createElement(name)`.
pub fn create_element(dom: &mut Dom, name: &[u8]) -> Option<u16> {
    let t = trim_ascii(name);
    if t.is_empty() || t.len() > 32 {
        return None;
    }
    let tag = Tag::parse(t);
    let id = dom.alloc(tag, false);
    if id == NIL {
        None
    } else {
        Some(id)
    }
}

/// `document.createTextNode(text)`.
pub fn create_text(dom: &mut Dom, bytes: &[u8]) -> Option<u16> {
    let id = dom.alloc(Tag::Other, true);
    if id == NIL {
        return None;
    }
    let s = dom.intern(bytes);
    dom.node_mut(id).text = s;
    Some(id)
}

pub fn parent_of(dom: &Dom, node: u16) -> Value {
    if !valid(dom, node) {
        return Value::Null;
    }
    let p = dom.node(node).parent;
    if valid(dom, p) {
        wrap(p)
    } else {
        Value::Null
    }
}

/// Number of element children of `node`.
pub fn child_count(dom: &Dom, node: u16) -> usize {
    if !valid(dom, node) {
        return 0;
    }
    let mut n = 0usize;
    let mut kid = dom.node(node).first;
    let mut guard = 0usize;
    while kid != NIL && guard < 8192 {
        guard += 1;
        if valid(dom, kid) && dom.node(kid).is_element() {
            n += 1;
        }
        kid = dom.node(kid).next;
    }
    n
}

fn wrap_elem(n: u16) -> Value {
    if n == NIL {
        Value::Null
    } else {
        wrap(n)
    }
}

/// First element child (`element.firstElementChild`).
pub fn first_element_child(dom: &Dom, node: u16) -> Value {
    if !valid(dom, node) {
        return Value::Null;
    }
    let mut kid = dom.node(node).first;
    let mut guard = 0usize;
    while kid != NIL && guard < 8192 {
        guard += 1;
        if valid(dom, kid) && dom.node(kid).is_element() {
            return wrap(kid);
        }
        kid = dom.node(kid).next;
    }
    Value::Null
}

/// Last element child (`element.lastElementChild`).
pub fn last_element_child(dom: &Dom, node: u16) -> Value {
    if !valid(dom, node) {
        return Value::Null;
    }
    let mut last = NIL;
    let mut kid = dom.node(node).first;
    let mut guard = 0usize;
    while kid != NIL && guard < 8192 {
        guard += 1;
        if valid(dom, kid) && dom.node(kid).is_element() {
            last = kid;
        }
        kid = dom.node(kid).next;
    }
    wrap_elem(last)
}

/// Next element sibling (`element.nextElementSibling`).
pub fn next_element_sibling(dom: &Dom, node: u16) -> Value {
    if !valid(dom, node) {
        return Value::Null;
    }
    let mut kid = dom.node(node).next;
    let mut guard = 0usize;
    while kid != NIL && guard < 8192 {
        guard += 1;
        if valid(dom, kid) && dom.node(kid).is_element() {
            return wrap(kid);
        }
        kid = dom.node(kid).next;
    }
    Value::Null
}

/// Previous element sibling (`element.previousElementSibling`).
pub fn previous_element_sibling(dom: &Dom, node: u16) -> Value {
    if !valid(dom, node) {
        return Value::Null;
    }
    let parent = dom.node(node).parent;
    if !valid(dom, parent) {
        return Value::Null;
    }
    let mut prev = NIL;
    let mut kid = dom.node(parent).first;
    let mut guard = 0usize;
    while kid != NIL && guard < 8192 {
        guard += 1;
        if kid == node {
            return wrap_elem(prev);
        }
        if valid(dom, kid) && dom.node(kid).is_element() {
            prev = kid;
        }
        kid = dom.node(kid).next;
    }
    Value::Null
}

/// The `idx`-th element child of `node`.
pub fn child_at(dom: &Dom, node: u16, idx: usize) -> Value {
    if !valid(dom, node) {
        return Value::Null;
    }
    let mut seen = 0usize;
    let mut kid = dom.node(node).first;
    let mut guard = 0usize;
    while kid != NIL && guard < 8192 {
        guard += 1;
        if valid(dom, kid) && dom.node(kid).is_element() {
            if seen == idx {
                return wrap(kid);
            }
            seen += 1;
        }
        kid = dom.node(kid).next;
    }
    Value::Null
}

/// `element.children`: an array of element wrappers.
pub fn children_array(dom: &Dom, node: u16) -> Value {
    let a = value::arr_new();
    if a == u16::MAX {
        return Value::Null;
    }
    if !valid(dom, node) {
        return Value::Obj(a);
    }
    let mut kid = dom.node(node).first;
    let mut guard = 0usize;
    while kid != NIL && guard < 4096 {
        guard += 1;
        if valid(dom, kid) && dom.node(kid).is_element() {
            value::arr_push(a, wrap(kid));
        }
        kid = dom.node(kid).next;
    }
    Value::Obj(a)
}

// ---------------------------------------------------------------------------
// Attributes
// ---------------------------------------------------------------------------

fn attr_str(dom: &Dom, node: u16, name: &[u8]) -> Option<Str> {
    if !valid(dom, node) {
        return None;
    }
    let nd = dom.node(node);
    if name.eq_ignore_ascii_case(b"id") {
        Some(nd.id)
    } else if name.eq_ignore_ascii_case(b"class") {
        Some(nd.class)
    } else if name.eq_ignore_ascii_case(b"style") {
        Some(nd.style)
    } else if name.eq_ignore_ascii_case(b"href") {
        Some(nd.href)
    } else if name.eq_ignore_ascii_case(b"src") {
        Some(nd.src)
    } else if name.eq_ignore_ascii_case(b"alt") {
        Some(nd.alt)
    } else if name.eq_ignore_ascii_case(b"name") {
        Some(nd.name)
    } else if name.eq_ignore_ascii_case(b"value") {
        Some(nd.value)
    } else if name.eq_ignore_ascii_case(b"type") {
        Some(nd.kind)
    } else {
        extra_attr_get(dom, node, name)
    }
}

/// `element.getAttribute(name)`.
pub fn attr_get(dom: &Dom, node: u16, name: &[u8]) -> Value {
    if let Some(s) = attr_str(dom, node, name) {
        let b = dom.bytes(s);
        return Value::Str(value::arena_alloc(b));
    }
    if name.eq_ignore_ascii_case(b"width") && valid(dom, node) {
        return Value::Num(dom.node(node).width as f64);
    }
    if name.eq_ignore_ascii_case(b"height") && valid(dom, node) {
        return Value::Num(dom.node(node).height as f64);
    }
    if name.eq_ignore_ascii_case(b"checked") && valid(dom, node) {
        return Value::Bool(dom.node(node).checked);
    }
    Value::Null
}

/// `element.setAttribute(name, value)`; unsupported names are ignored.
pub fn attr_set(dom: &mut Dom, node: u16, name: &[u8], val: &[u8]) {
    if !valid(dom, node) {
        return;
    }
    if name.eq_ignore_ascii_case(b"width") || name.eq_ignore_ascii_case(b"height") {
        let px = parse_px(val);
        if name.eq_ignore_ascii_case(b"width") {
            dom.node_mut(node).width = px;
        } else {
            dom.node_mut(node).height = px;
        }
        return;
    }
    if name.eq_ignore_ascii_case(b"checked") {
        dom.node_mut(node).checked = !val.is_empty() && !val.eq_ignore_ascii_case(b"false");
        return;
    }
    let s = dom.intern(val);
    let nd = dom.node_mut(node);
    if name.eq_ignore_ascii_case(b"id") {
        nd.id = s;
    } else if name.eq_ignore_ascii_case(b"class") {
        nd.class = s;
    } else if name.eq_ignore_ascii_case(b"style") {
        nd.style = s;
    } else if name.eq_ignore_ascii_case(b"href") {
        nd.href = s;
    } else if name.eq_ignore_ascii_case(b"src") {
        nd.src = s;
    } else if name.eq_ignore_ascii_case(b"alt") {
        nd.alt = s;
    } else if name.eq_ignore_ascii_case(b"name") {
        nd.name = s;
    } else if name.eq_ignore_ascii_case(b"value") {
        nd.value = s;
    } else if name.eq_ignore_ascii_case(b"type") {
        nd.kind = s;
    } else {
        extra_attr_set(dom, node, name, val);
    }
}

pub fn attr_remove(dom: &mut Dom, node: u16, name: &[u8]) {
    if !valid(dom, node) {
        return;
    }
    if name.eq_ignore_ascii_case(b"checked") {
        dom.node_mut(node).checked = false;
        return;
    }
    let nd = dom.node_mut(node);
    if name.eq_ignore_ascii_case(b"id") {
        nd.id = Str::EMPTY;
    } else if name.eq_ignore_ascii_case(b"class") {
        nd.class = Str::EMPTY;
    } else if name.eq_ignore_ascii_case(b"style") {
        nd.style = Str::EMPTY;
    } else if name.eq_ignore_ascii_case(b"href") {
        nd.href = Str::EMPTY;
    } else if name.eq_ignore_ascii_case(b"src") {
        nd.src = Str::EMPTY;
    } else if name.eq_ignore_ascii_case(b"alt") {
        nd.alt = Str::EMPTY;
    } else if name.eq_ignore_ascii_case(b"name") {
        nd.name = Str::EMPTY;
    } else if name.eq_ignore_ascii_case(b"value") {
        nd.value = Str::EMPTY;
    } else {
        extra_attr_remove(dom, node, name);
    }
}

/// `element.hasAttribute(name)`: present-and-empty is still present, so this
/// checks the fields directly instead of testing the value for emptiness of
/// the attribute *name*.
pub fn has_attr(dom: &Dom, node: u16, name: &[u8]) -> bool {
    if !valid(dom, node) {
        return false;
    }
    let nd = dom.node(node);
    if name.eq_ignore_ascii_case(b"id") {
        !nd.id.is_empty()
    } else if name.eq_ignore_ascii_case(b"class") {
        !nd.class.is_empty()
    } else if name.eq_ignore_ascii_case(b"style") {
        !nd.style.is_empty()
    } else if name.eq_ignore_ascii_case(b"href") {
        !nd.href.is_empty()
    } else if name.eq_ignore_ascii_case(b"src") {
        !nd.src.is_empty()
    } else if name.eq_ignore_ascii_case(b"alt") {
        !nd.alt.is_empty()
    } else if name.eq_ignore_ascii_case(b"name") {
        !nd.name.is_empty()
    } else if name.eq_ignore_ascii_case(b"value") {
        !nd.value.is_empty()
    } else if name.eq_ignore_ascii_case(b"type") {
        !nd.kind.is_empty()
    } else if name.eq_ignore_ascii_case(b"width") {
        nd.width > 0
    } else if name.eq_ignore_ascii_case(b"height") {
        nd.height > 0
    } else if name.eq_ignore_ascii_case(b"checked") {
        nd.checked
    } else {
        extra_attr_get(dom, node, name).is_some()
    }
}

/// `element.getAttributeNames()`: fixed fields that are present, then the
/// retained markup/JS attributes. Returns the full count; `out` may be short.
pub fn attr_names(dom: &mut Dom, node: u16, out: &mut [Str]) -> usize {
    if !valid(dom, node) {
        return 0;
    }
    let mut n = 0usize;
    // Snapshot the values first so the borrow of `dom` can end before the
    // names are interned below.
    let fixed: [(&[u8], Str); 9] = [
        (b"id", dom.node(node).id),
        (b"class", dom.node(node).class),
        (b"style", dom.node(node).style),
        (b"href", dom.node(node).href),
        (b"src", dom.node(node).src),
        (b"alt", dom.node(node).alt),
        (b"name", dom.node(node).name),
        (b"value", dom.node(node).value),
        (b"type", dom.node(node).kind),
    ];
    let mut i = 0usize;
    while i < fixed.len() {
        let (name, val) = fixed[i];
        if !dom.bytes(val).is_empty() {
            if n < out.len() {
                out[n] = dom.intern(name);
            }
            n += 1;
        }
        i += 1;
    }
    // Retained attributes: their names are already interned.
    n += html::markup_attr_names(dom, node, if n < out.len() { &mut out[n..] } else { &mut [] });
    n
}

/// Object kind for `element.dataset` wrappers. Values above the kinds the
/// interpreter knows are safe here: every consumer matches on specific ids.
pub const OBJ_DATASET: u8 = 16;

/// `element.dataset` wrapper object for `node`.
pub fn wrap_dataset(node: u16) -> Value {
    wrap_cached(node, OBJ_DATASET)
}

/// Map a `dataset` property name to its `data-*` attribute name:
/// `tallValue` -> `data-tall-value`. Written into the module scratch buffer
/// (48 bytes is enough for the attribute names real pages use).
fn dataset_name(prop: &[u8]) -> Option<&'static [u8]> {
    if prop.is_empty() || prop.len() > 40 {
        return None;
    }
    // SAFETY: single-threaded interpreter; the buffer is scratch, not shared.
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(SCRATCH) };
    let mut n = 0usize;
    for b in b"data-" {
        buf[n] = *b;
        n += 1;
    }
    let mut i = 0usize;
    while i < prop.len() {
        let c = prop[i];
        if c.is_ascii_uppercase() {
            if n + 2 <= buf.len() {
                buf[n] = b'-';
                buf[n + 1] = c.to_ascii_lowercase();
                n += 2;
            }
        } else if (c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
            && n < buf.len()
        {
            buf[n] = c;
            n += 1;
        } else {
            return None;
        }
        i += 1;
    }
    Some(&buf[..n])
}

/// `element.dataset.x` read.
pub fn dataset_get(dom: &Dom, node: u16, prop: &[u8]) -> Option<Str> {
    if !valid(dom, node) {
        return None;
    }
    match dataset_name(prop) {
        Some(name) => extra_attr_get(dom, node, name),
        None => None,
    }
}

/// `element.dataset.x = v` write.
pub fn dataset_set(dom: &mut Dom, node: u16, prop: &[u8], val: &[u8]) {
    if !valid(dom, node) {
        return;
    }
    if let Some(name) = dataset_name(prop) {
        extra_attr_set(dom, node, name, val);
    }
}

/// Number of class tokens in `class="..."`.
pub fn class_count(dom: &Dom, node: u16) -> usize {
    if !valid(dom, node) {
        return 0;
    }
    let b = dom.bytes(dom.node(node).class);
    let mut i = 0usize;
    let mut n = 0usize;
    while i < b.len() {
        while i < b.len() && is_space(b[i]) {
            i += 1;
        }
        let s = i;
        while i < b.len() && !is_space(b[i]) {
            i += 1;
        }
        if i > s {
            n += 1;
        }
    }
    n
}

// ---------------------------------------------------------------------------
// classList
// ---------------------------------------------------------------------------

fn class_has(dom: &Dom, node: u16, tok: &[u8]) -> bool {
    if !valid(dom, node) || tok.is_empty() {
        return false;
    }
    let b = dom.bytes(dom.node(node).class);
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && is_space(b[i]) {
            i += 1;
        }
        let s = i;
        while i < b.len() && !is_space(b[i]) {
            i += 1;
        }
        if i > s && b[s..i].eq_ignore_ascii_case(tok) {
            return true;
        }
    }
    false
}

/// Rewrite the class attribute, dropping `drop_tok` and ensuring `add_tok`.
fn class_rebuild(dom: &mut Dom, node: u16, drop_tok: &[u8], add_tok: &[u8]) -> bool {
    if !valid(dom, node) {
        return false;
    }
    let cap = unsafe { SCRATCH.len() };
    let mut n = 0usize;
    let mut i = 0usize;
    let b = dom.bytes(dom.node(node).class);
    while i < b.len() {
        while i < b.len() && is_space(b[i]) {
            i += 1;
        }
        let s = i;
        while i < b.len() && !is_space(b[i]) {
            i += 1;
        }
        if i <= s {
            continue;
        }
        let tok = &b[s..i];
        if !drop_tok.is_empty() && tok.eq_ignore_ascii_case(drop_tok) {
            continue;
        }
        let sep = if n > 0 { 1 } else { 0 };
        if n + sep + tok.len() > cap {
            break;
        }
        // SAFETY: bounds checked against SCRATCH.len().
        unsafe {
            if sep == 1 {
                SCRATCH[n] = b' ';
            }
            let p = SCRATCH.as_mut_ptr().add(n + sep);
            core::ptr::copy_nonoverlapping(tok.as_ptr(), p, tok.len());
        }
        n += sep + tok.len();
    }
    if !add_tok.is_empty() && !class_has(dom, node, add_tok) {
        let sep = if n > 0 { 1 } else { 0 };
        if n + sep + add_tok.len() <= cap {
            // SAFETY: bounds checked against SCRATCH.len().
            unsafe {
                if sep == 1 {
                    SCRATCH[n] = b' ';
                }
                let p = SCRATCH.as_mut_ptr().add(n + sep);
                core::ptr::copy_nonoverlapping(add_tok.as_ptr(), p, add_tok.len());
            }
            n += sep + add_tok.len();
        }
    }
    // SAFETY: `n <= SCRATCH.len()`.
    let text = unsafe { core::slice::from_raw_parts(SCRATCH.as_ptr(), n) };
    let s = dom.intern(text);
    dom.node_mut(node).class = s;
    true
}

pub fn class_add(dom: &mut Dom, node: u16, tok: &[u8]) -> bool {
    if tok.is_empty() || class_has(dom, node, tok) {
        return true;
    }
    class_rebuild(dom, node, b"", tok)
}

pub fn class_remove(dom: &mut Dom, node: u16, tok: &[u8]) -> bool {
    class_rebuild(dom, node, tok, b"")
}

pub fn class_toggle(dom: &mut Dom, node: u16, tok: &[u8]) -> bool {
    if class_has(dom, node, tok) {
        class_rebuild(dom, node, tok, b"");
        false
    } else {
        class_rebuild(dom, node, b"", tok);
        true
    }
}

pub fn class_contains(dom: &Dom, node: u16, tok: &[u8]) -> bool {
    class_has(dom, node, tok)
}

// ---------------------------------------------------------------------------
// Inline style
// ---------------------------------------------------------------------------

/// `element.style.<prop>`: the inline declaration, or an empty string.
pub fn style_get(dom: &Dom, node: u16, prop: &[u8]) -> Value {
    if !valid(dom, node) {
        return Value::Str(JStr::EMPTY);
    }
    let b = dom.bytes(dom.node(node).style);
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && (is_space(b[i]) || b[i] == b';') {
            i += 1;
        }
        let ks = i;
        while i < b.len() && b[i] != b':' && b[i] != b';' {
            i += 1;
        }
        let ke = i;
        if i < b.len() && b[i] == b':' {
            i += 1;
            while i < b.len() && is_space(b[i]) {
                i += 1;
            }
            let vs = i;
            while i < b.len() && b[i] != b';' {
                i += 1;
            }
            let mut ve = i;
            while ve > vs && is_space(b[ve - 1]) {
                ve -= 1;
            }
            if ke > ks && b[ks..ke].eq_ignore_ascii_case(prop) {
                return Value::Str(value::arena_alloc(&b[vs..ve]));
            }
        } else {
            while i < b.len() && b[i] != b';' {
                i += 1;
            }
        }
    }
    Value::Str(JStr::EMPTY)
}

/// `element.style.<prop> = value`: replace or append one inline declaration.
pub fn style_set(dom: &mut Dom, node: u16, prop: &[u8], val: &[u8]) {
    if !valid(dom, node) || prop.is_empty() {
        return;
    }
    let cap = unsafe { SCRATCH.len() };
    let mut n = 0usize;
    let mut i = 0usize;
    let b = dom.bytes(dom.node(node).style);
    while i < b.len() {
        while i < b.len() && (is_space(b[i]) || b[i] == b';') {
            i += 1;
        }
        let ds = i;
        while i < b.len() && b[i] != b':' && b[i] != b';' {
            i += 1;
        }
        let de = i;
        if i < b.len() && b[i] == b':' {
            i += 1;
            while i < b.len() && b[i] != b';' {
                i += 1;
            }
        }
        if i < b.len() && b[i] == b';' {
            i += 1;
        }
        if de > ds && b[ds..de].eq_ignore_ascii_case(prop) {
            continue;
        }
        let decl = &b[ds..i];
        let sep = if n > 0 { 1 } else { 0 };
        if n + sep + decl.len() > cap {
            break;
        }
        // SAFETY: bounds checked against SCRATCH.len().
        unsafe {
            if sep == 1 {
                SCRATCH[n] = b' ';
            }
            core::ptr::copy_nonoverlapping(decl.as_ptr(), SCRATCH.as_mut_ptr().add(n + sep), decl.len());
        }
        n += sep + decl.len();
    }
    let sep = if n > 0 { 1 } else { 0 };
    let need = sep + prop.len() + 2 + val.len() + 1;
    if n + need <= cap {
        // SAFETY: `n + need <= SCRATCH.len()`.
        unsafe {
            let mut p = SCRATCH.as_mut_ptr().add(n);
            if sep == 1 {
                *p = b' ';
                p = p.add(1);
            }
            core::ptr::copy_nonoverlapping(prop.as_ptr(), p, prop.len());
            p = p.add(prop.len());
            *p = b':';
            p = p.add(1);
            *p = b' ';
            p = p.add(1);
            core::ptr::copy_nonoverlapping(val.as_ptr(), p, val.len());
            p = p.add(val.len());
            *p = b';';
        }
        n += need;
    }
    // SAFETY: `n <= SCRATCH.len()`.
    let text = unsafe { core::slice::from_raw_parts(SCRATCH.as_ptr(), n) };
    let s = dom.intern(text);
    dom.node_mut(node).style = s;
}

// ---------------------------------------------------------------------------
// Selectors
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Compound<'a> {
    tag: &'a [u8],
    id: &'a [u8],
    classes: [&'a [u8]; 3],
    nclass: usize,
    /// Attribute selector: `[name]`, `[name=value]`, `[name^=v]`, `[name$=v]`,
    /// `[name*=v]` or `[name~=v]`. Empty when unused.
    attr: [u8; 24],
    alen: usize,
    aval: [u8; 48],
    avlen: usize,
    /// Attribute operator: 0 = presence, `=`/`^`/`$`/`*`/`~` otherwise.
    aop: u8,
    /// Pseudo-class flags: bit 0 `:first-child`, bit 1 `:last-child`.
    pflags: u8,
    /// `:nth-child(An+B)` coefficients; `has_nth` marks the pseudo present.
    nth_a: i32,
    nth_b: i32,
    has_nth: bool,
    /// `:not(...)`: inner selector list text, matched at evaluation time.
    not_text: [u8; 48],
    not_len: usize,
}

const PF_FIRST: u8 = 1;
const PF_LAST: u8 = 2;

fn parse_compound(text: &[u8]) -> Compound<'_> {
    let mut c = Compound {
        tag: b"",
        id: b"",
        classes: [b""; 3],
        nclass: 0,
        attr: [0; 24],
        alen: 0,
        aval: [0; 48],
        avlen: 0,
        aop: 0,
        pflags: 0,
        nth_a: 0,
        nth_b: 0,
        has_nth: false,
        not_text: [0; 48],
        not_len: 0,
    };
    let mut i = 0usize;
    let ts = i;
    while i < text.len()
        && text[i] != b'#'
        && text[i] != b'.'
        && text[i] != b'['
        && text[i] != b':'
        && !is_space(text[i])
    {
        i += 1;
    }
    c.tag = &text[ts..i];
    while i < text.len() {
        let ch = text[i];
        if is_space(ch) {
            i += 1;
            continue;
        }
        if ch == b'#' || ch == b'.' {
            i += 1;
            let s = i;
            while i < text.len()
                && text[i] != b'#'
                && text[i] != b'.'
                && text[i] != b'['
                && text[i] != b':'
                && !is_space(text[i])
            {
                i += 1;
            }
            if i > s {
                if ch == b'#' {
                    c.id = &text[s..i];
                } else if c.nclass < c.classes.len() {
                    c.classes[c.nclass] = &text[s..i];
                    c.nclass += 1;
                }
            }
        } else if ch == b'[' {
            // Attribute selector: `[name]`, `[name=value]`, `[name^="v"]`,
            // `[name$="v"]`, `[name*="v"]`, `[name~="v"]`.
            i += 1;
            while i < text.len() && is_space(text[i]) {
                i += 1;
            }
            let ns = i;
            while i < text.len()
                && text[i] != b']'
                && text[i] != b'='
                && text[i] != b'^'
                && text[i] != b'$'
                && text[i] != b'*'
                && text[i] != b'~'
                && !is_space(text[i])
            {
                i += 1;
            }
            let name_len = (i - ns).min(c.attr.len());
            c.attr[..name_len].copy_from_slice(&text[ns..ns + name_len]);
            c.alen = name_len;
            while i < text.len() && is_space(text[i]) {
                i += 1;
            }
            if i < text.len() && text[i] != b']' {
                let op = text[i];
                if op == b'=' {
                    c.aop = b'=';
                    i += 1;
                } else if i + 1 < text.len() && text[i + 1] == b'=' {
                    c.aop = op;
                    i += 2;
                }
                while i < text.len() && is_space(text[i]) {
                    i += 1;
                }
                if i < text.len() && (text[i] == b'"' || text[i] == b'\'') {
                    let q = text[i];
                    i += 1;
                    let vs = i;
                    while i < text.len() && text[i] != q {
                        i += 1;
                    }
                    let vlen = (i - vs).min(c.aval.len());
                    c.aval[..vlen].copy_from_slice(&text[vs..vs + vlen]);
                    c.avlen = vlen;
                } else {
                    let vs = i;
                    while i < text.len() && text[i] != b']' && !is_space(text[i]) {
                        i += 1;
                    }
                    let vlen = (i - vs).min(c.aval.len());
                    c.aval[..vlen].copy_from_slice(&text[vs..vs + vlen]);
                    c.avlen = vlen;
                }
                while i < text.len() && text[i] != b']' {
                    i += 1;
                }
            }
            if i < text.len() {
                i += 1;
            }
        } else if ch == b':' {
            // Pseudo-classes the JS selector engine supports:
            // `:first-child`, `:last-child`, `:nth-child(An+B|odd|even)` and
            // `:not(<simple selector list>)`. Unknown pseudos are ignored.
            i += 1;
            let ns = i;
            while i < text.len()
                && (text[i].is_ascii_alphanumeric() || text[i] == b'-' || text[i] == b'_')
            {
                i += 1;
            }
            let pname = &text[ns..i];
            let mut parg: &[u8] = b"";
            if i < text.len() && text[i] == b'(' {
                let (inner, next) = scan_parens(text, i);
                parg = inner;
                i = next;
            }
            if pname.eq_ignore_ascii_case(b"first-child") {
                c.pflags |= PF_FIRST;
            } else if pname.eq_ignore_ascii_case(b"last-child") {
                c.pflags |= PF_LAST;
            } else if pname.eq_ignore_ascii_case(b"nth-child") {
                if let Some((a, b)) = parse_nth(parg) {
                    c.nth_a = a;
                    c.nth_b = b;
                    c.has_nth = true;
                }
            } else if pname.eq_ignore_ascii_case(b"not") {
                let n = parg.len().min(c.not_text.len());
                c.not_text[..n].copy_from_slice(&parg[..n]);
                c.not_len = n;
            }
        } else {
            i += 1;
        }
    }
    c
}

fn compound_matches(dom: &Dom, node: u16, c: &Compound<'_>) -> bool {
    compound_matches_d(dom, node, c, 0)
}

/// Depth-aware matcher: `:not(...)` re-enters through `not_any`, and nested
/// negations past three levels are treated as non-matching rather than
/// recursing forever on hostile input.
fn compound_matches_d(dom: &Dom, node: u16, c: &Compound<'_>, depth: u8) -> bool {
    if !valid(dom, node) || !dom.node(node).is_element() {
        return false;
    }
    let nd = dom.node(node);
    if !c.tag.is_empty() && c.tag != b"*" {
        match nd.tag.name() {
            Some(name) => {
                if !name.as_bytes().eq_ignore_ascii_case(c.tag) {
                    return false;
                }
            }
            None => return false,
        }
    }
    if !c.id.is_empty() && !dom.bytes(nd.id).eq_ignore_ascii_case(c.id) {
        return false;
    }
    let mut i = 0usize;
    while i < c.nclass {
        if !class_has(dom, node, c.classes[i]) {
            return false;
        }
        i += 1;
    }
    if c.alen > 0 {
        let mut name = [0u8; 24];
        name[..c.alen].copy_from_slice(&c.attr[..c.alen]);
        let val = match attr_str(dom, node, &name[..c.alen]) {
            Some(s) => dom.bytes(s),
            None => return false,
        };
        if c.aop != 0 {
            let want = &c.aval[..c.avlen];
            let ok = match c.aop {
                b'=' => val.len() == want.len() && val.eq_ignore_ascii_case(want),
                b'^' => val.len() >= want.len() && val[..want.len()].eq_ignore_ascii_case(want),
                b'$' => {
                    val.len() >= want.len()
                        && val[val.len() - want.len()..].eq_ignore_ascii_case(want)
                }
                b'*' => contains_ci(val, want),
                b'~' => word_in_list(val, want),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
    }
    if c.pflags != 0 || c.has_nth {
        let (idx, total) = element_siblings(dom, node);
        if c.pflags & PF_FIRST != 0 && idx != 1 {
            return false;
        }
        if c.pflags & PF_LAST != 0 && idx != total {
            return false;
        }
        if c.has_nth && !nth_matches(c.nth_a, c.nth_b, idx) {
            return false;
        }
    }
    if c.not_len > 0 {
        if depth >= 3 || not_any(dom, node, &c.not_text[..c.not_len], depth + 1) {
            return false;
        }
    }
    true
}

/// 1-based element index among the siblings plus the total element count.
fn element_siblings(dom: &Dom, node: u16) -> (i32, i32) {
    let parent = dom.node(node).parent;
    if !valid(dom, parent) {
        return (1, 1);
    }
    let mut idx = 0i32;
    let mut total = 0i32;
    let mut cur = dom.node(parent).first;
    let mut guard = 0usize;
    while valid(dom, cur) && guard < 8192 {
        guard += 1;
        if dom.node(cur).is_element() {
            total += 1;
            if cur == node {
                idx = total;
            }
        }
        cur = dom.node(cur).next;
    }
    if idx == 0 {
        (1, total.max(1))
    } else {
        (idx, total)
    }
}

/// `:nth-child(An+B)`: true when `idx = A*k + B` for some integer `k >= 0`.
fn nth_matches(a: i32, b: i32, idx: i32) -> bool {
    if idx <= 0 {
        return false;
    }
    if a == 0 {
        return idx == b;
    }
    let d = idx - b;
    if a > 0 {
        d >= 0 && d % a == 0
    } else {
        d <= 0 && d % a == 0
    }
}

/// Parse the `An+B` argument of `:nth-child`, including `odd` and `even`.
fn parse_nth(text: &[u8]) -> Option<(i32, i32)> {
    let t = trim_ascii(text);
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case(b"odd") {
        return Some((2, 1));
    }
    if t.eq_ignore_ascii_case(b"even") {
        return Some((2, 0));
    }
    let mut i = 0usize;
    let mut sign = 1i32;
    if t[i] == b'+' {
        i += 1;
    } else if t[i] == b'-' {
        sign = -1;
        i += 1;
    }
    let ds = i;
    let mut n = 0i32;
    while i < t.len() && t[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((t[i] - b'0') as i32);
        i += 1;
    }
    let has_n = i < t.len() && (t[i] == b'n' || t[i] == b'N');
    if !has_n {
        if i == ds {
            return None;
        }
        return Some((0, sign.saturating_mul(n)));
    }
    let a = if i == ds { sign } else { sign.saturating_mul(n) };
    i += 1;
    let mut b = 0i32;
    if i < t.len() {
        let mut bsign = 1i32;
        if t[i] == b'+' {
            i += 1;
        } else if t[i] == b'-' {
            bsign = -1;
            i += 1;
        }
        let bds = i;
        let mut v = 0i32;
        while i < t.len() && t[i].is_ascii_digit() {
            v = v.saturating_mul(10).saturating_add((t[i] - b'0') as i32);
            i += 1;
        }
        if i == bds && t.get(bds) != Some(&b'n') {
            return None;
        }
        b = bsign.saturating_mul(v);
    }
    while i < t.len() && is_space(t[i]) {
        i += 1;
    }
    if i != t.len() {
        return None;
    }
    Some((a, b))
}

/// True when any selector in a `:not(...)` list matches `node`.
fn not_any(dom: &Dom, node: u16, text: &[u8], depth: u8) -> bool {
    let mut start = 0usize;
    let mut i = 0usize;
    let mut d = 0i32;
    while i <= text.len() {
        let at_end = i == text.len();
        let ch = if at_end { 0u8 } else { text[i] };
        if !at_end {
            if ch == b'(' || ch == b'[' {
                d += 1;
            } else if ch == b')' || ch == b']' {
                d = if d > 0 { d - 1 } else { 0 };
            }
        }
        if at_end || (d == 0 && ch == b',') {
            let seg = trim_ascii(&text[start..i]);
            if !seg.is_empty() {
                let c = parse_compound(seg);
                if compound_matches_d(dom, node, &c, depth) {
                    return true;
                }
            }
            start = i + 1;
        }
        i += 1;
    }
    false
}

/// Split a parenthesised argument starting at `open == b'('`; returns the
/// inner text and the index just past the matching `)`.
fn scan_parens(text: &[u8], open: usize) -> (&[u8], usize) {
    let mut i = open + 1;
    let mut depth = 1i32;
    let mut quote = 0u8;
    while i < text.len() {
        let ch = text[i];
        if quote != 0 {
            if ch == quote {
                quote = 0;
            }
        } else if ch == b'"' || ch == b'\'' {
            quote = ch;
        } else if ch == b'(' {
            depth += 1;
        } else if ch == b')' {
            depth -= 1;
            if depth == 0 {
                return (&text[open + 1..i], i + 1);
            }
        }
        i += 1;
    }
    (&text[open + 1..], text.len())
}

fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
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

/// Space separated token list (the `~=` attribute operator).
fn word_in_list(hay: &[u8], needle: &[u8]) -> bool {
    let mut i = 0usize;
    while i < hay.len() {
        while i < hay.len() && is_space(hay[i]) {
            i += 1;
        }
        let s = i;
        while i < hay.len() && !is_space(hay[i]) {
            i += 1;
        }
        if i > s && hay[s..i].eq_ignore_ascii_case(needle) {
            return true;
        }
    }
    false
}

const MAX_CHAIN: usize = 3;

/// True when `node` matches compound `idx` of a complex selector and the
/// compounds left of it match ancestors (descendant) or the direct parent
/// (child combinator, `comb[idx-1] == 1`).
fn chain_matches(
    dom: &Dom,
    node: u16,
    parts: &[&[u8]; MAX_CHAIN],
    comb: &[u8; MAX_CHAIN],
    idx: usize,
) -> bool {
    if !valid(dom, node) || !dom.node(node).is_element() {
        return false;
    }
    let c = parse_compound(parts[idx]);
    if !compound_matches(dom, node, &c) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    if comb[idx - 1] == 1 {
        return chain_matches(dom, dom.node(node).parent, parts, comb, idx - 1);
    }
    let mut cur = dom.node(node).parent;
    let mut guard = 0usize;
    while valid(dom, cur) && guard < 4096 {
        guard += 1;
        if chain_matches(dom, cur, parts, comb, idx - 1) {
            return true;
        }
        cur = dom.node(cur).parent;
    }
    false
}

/// Split a complex selector into at most `MAX_CHAIN` compounds. `comb[k]` is
/// the combinator between compound `k` and `k+1` (0 descendant, 1 child).
fn split_chain<'a>(
    sel: &'a [u8],
    parts: &mut [&'a [u8]; MAX_CHAIN],
    comb: &mut [u8; MAX_CHAIN],
) -> usize {
    let s = trim_ascii(sel);
    let mut n = 0usize;
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    let mut pending_child = false;
    while i <= s.len() {
        let at_end = i == s.len();
        let ch = if at_end { 0u8 } else { s[i] };
        let mut boundary = at_end;
        if !at_end {
            if ch == b'[' || ch == b'(' {
                depth += 1;
            } else if ch == b']' || ch == b')' {
                depth = if depth > 0 { depth - 1 } else { 0 };
            } else if depth == 0 && (ch == b'>' || ch == b' ') {
                boundary = true;
            }
        }
        if boundary {
            let part = trim_ascii(&s[start..i]);
            if !part.is_empty() {
                if n > 0 && n <= MAX_CHAIN {
                    comb[n - 1] = if pending_child { 1 } else { 0 };
                }
                if n < MAX_CHAIN {
                    parts[n] = part;
                }
                n += 1;
            }
            if at_end {
                break;
            }
            if ch == b'>' {
                pending_child = true;
            }
            i += 1;
            while i < s.len() && s[i] == b' ' {
                i += 1;
            }
            start = i;
            continue;
        }
        i += 1;
    }
    n.min(MAX_CHAIN)
}

fn is_descendant(dom: &Dom, node: u16, root: u16) -> bool {
    let mut cur = dom.node(node).parent;
    let mut guard = 0usize;
    while valid(dom, cur) && guard < 4096 {
        guard += 1;
        if cur == root {
            return true;
        }
        cur = dom.node(cur).parent;
    }
    false
}

fn already_listed(out: &[u16], n: usize, node: u16) -> bool {
    let mut i = 0usize;
    while i < n && i < out.len() {
        if out[i] == node {
            return true;
        }
        i += 1;
    }
    false
}

/// Query descendants of `root` (excluding `root` itself). Supports comma
/// separated selector lists and up to `MAX_CHAIN` compounds joined by
/// descendant/child combinators. Results are in document order, deduplicated.
pub fn query(dom: &Dom, root: u16, sel: &[u8], out: &mut [u16], first_only: bool) -> usize {
    if !valid(dom, root) || out.is_empty() {
        return 0;
    }
    let mut total = 0usize;
    let mut best = NIL;
    let mut seg_start = 0usize;
    let mut depth = 0i32;
    let mut i = 0usize;
    while i <= sel.len() {
        let at_end = i == sel.len();
        let ch = if at_end { 0u8 } else { sel[i] };
        if !at_end {
            if ch == b'[' || ch == b'(' {
                depth += 1;
            } else if ch == b']' || ch == b')' {
                depth -= 1;
            }
        }
        let boundary = at_end || (depth == 0 && ch == b',');
        if boundary {
            let sub = trim_ascii(&sel[seg_start..i]);
            seg_start = i + 1;
            if !sub.is_empty() {
                let mut parts: [&[u8]; MAX_CHAIN] = [b"", b"", b""];
                let mut comb = [0u8; MAX_CHAIN];
                let n = split_chain(sub, &mut parts, &mut comb);
                if n > 0 {
                    let mut cur = root.saturating_add(1);
                    while (cur as usize) < dom.count {
                        let node = cur;
                        if dom.node(node).is_element()
                            && is_descendant(dom, node, root)
                            && chain_matches(dom, node, &parts, &comb, n - 1)
                        {
                            if first_only {
                                if best == NIL || node < best {
                                    best = node;
                                }
                                break;
                            }
                            if total < out.len() && !already_listed(out, total, node) {
                                out[total] = node;
                                total += 1;
                            }
                        }
                        cur = match cur.checked_add(1) {
                            Some(c) => c,
                            None => break,
                        };
                    }
                }
            }
        }
        i += 1;
    }
    if first_only {
        if best != NIL {
            out[0] = best;
            return 1;
        }
        return 0;
    }
    total
}

/// Collect elements under `root` whose class list contains `name`.
pub fn by_class(dom: &Dom, root: u16, name: &[u8], out: &mut [u16]) -> usize {
    let mut n = 0usize;
    let mut cur = root.saturating_add(1);
    while (cur as usize) < dom.count {
        let node = cur;
        if dom.node(node).is_element()
            && is_descendant(dom, node, root)
            && class_list_contains(dom, node, name)
        {
            if n < out.len() {
                out[n] = node;
                n += 1;
            }
        }
        cur = match cur.checked_add(1) {
            Some(c) => c,
            None => break,
        };
    }
    n
}

/// Collect elements under `root` with element name `tag` (`*` matches all).
pub fn by_tag(dom: &Dom, root: u16, tag: &[u8], out: &mut [u16]) -> usize {
    let mut n = 0usize;
    let mut cur = root.saturating_add(1);
    while (cur as usize) < dom.count {
        let node = cur;
        if dom.node(node).is_element() && is_descendant(dom, node, root) {
            let matches = match dom.node(node).tag.name() {
                Some(n) => tag == b"*" || n.as_bytes().eq_ignore_ascii_case(tag),
                None => false,
            };
            if matches && n < out.len() {
                out[n] = node;
                n += 1;
            }
        }
        cur = match cur.checked_add(1) {
            Some(c) => c,
            None => break,
        };
    }
    n
}

fn class_list_contains(dom: &Dom, node: u16, name: &[u8]) -> bool {
    let b = dom.bytes(dom.node(node).class);
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && is_space(b[i]) {
            i += 1;
        }
        let s = i;
        while i < b.len() && !is_space(b[i]) {
            i += 1;
        }
        if i > s && b[s..i].eq_ignore_ascii_case(name) {
            return true;
        }
    }
    false
}

/// `document.getElementById`; returns the number of matches written.
pub fn by_id(dom: &Dom, id: &[u8], out: &mut [u16]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i < dom.count && i < 32768 {
        if dom.nodes[i].is_element() && dom.bytes(dom.nodes[i].id).eq_ignore_ascii_case(id) {
            if n < out.len() {
                out[n] = i as u16;
                n += 1;
            }
        }
        i += 1;
    }
    n
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

pub fn add_listener(node: u16, kind: u8, func: u16) -> bool {
    let n = unsafe { LSN_N };
    if n >= MAX_LISTENERS {
        return false;
    }
    // SAFETY: `n < MAX_LISTENERS`.
    unsafe {
        LSN_NODE[n] = node;
        LSN_KIND[n] = kind;
        LSN_FUNC[n] = func;
        LSN_N = n + 1;
    }
    true
}

/// Listeners of `node` for `kind`.
pub fn listeners_for(node: u16, kind: u8, out: &mut [u16]) -> usize {
    let n = unsafe { LSN_N };
    let mut k = 0usize;
    let mut i = 0usize;
    while i < n {
        // SAFETY: `i < LSN_N <= MAX_LISTENERS`.
        let (ln, lk, lf) = unsafe { (LSN_NODE[i], LSN_KIND[i], LSN_FUNC[i]) };
        if ln == node && lk == kind {
            if k < out.len() {
                out[k] = lf;
                k += 1;
            }
        }
        i += 1;
    }
    k
}

/// Event kind from the source spelling.
pub fn kind_from_name(name: &[u8]) -> Option<u8> {
    if name.eq_ignore_ascii_case(b"click") {
        Some(KIND_CLICK)
    } else if name.eq_ignore_ascii_case(b"DOMContentLoaded") {
        Some(KIND_DOMCONTENT)
    } else if name.eq_ignore_ascii_case(b"submit") {
        Some(KIND_SUBMIT)
    } else if name.eq_ignore_ascii_case(b"input") {
        Some(KIND_INPUT)
    } else if name.eq_ignore_ascii_case(b"change") {
        Some(KIND_CHANGE)
    } else if name.eq_ignore_ascii_case(b"keydown") {
        Some(KIND_KEYDOWN)
    } else {
        None
    }
}

/// Build `{ type, target, preventDefault }` for one dispatch.
pub fn event_value(kind: u8, target: u16) -> Value {
    let o = value::obj_new(value::OBJ_PLAIN);
    if o == u16::MAX {
        return Value::Null;
    }
    let ty: &[u8] = match kind {
        KIND_CLICK => b"click",
        KIND_DOMCONTENT => b"DOMContentLoaded",
        KIND_SUBMIT => b"submit",
        KIND_INPUT => b"input",
        KIND_CHANGE => b"change",
        KIND_KEYDOWN => b"keydown",
        _ => b"event",
    };
    value::prop_set(
        o,
        value::arena_alloc(b"type"),
        Value::Str(value::arena_alloc(ty)),
    );
    if target != NIL {
        value::prop_set(
            o,
            value::arena_alloc(b"target"),
            wrap(target),
        );
    }
    value::prop_set(
        o,
        value::arena_alloc(b"preventDefault"),
        Value::Func(value::func_new_native(
            super::eval::N_EVENT_PREVENT,
            0,
            value::arena_alloc(b"preventDefault"),
        )),
    );
    Value::Obj(o)
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C)
}

fn trim_ascii(mut s: &[u8]) -> &[u8] {
    while let Some((first, rest)) = s.split_first() {
        if is_space(*first) {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = s.split_last() {
        if is_space(*last) {
            s = rest;
        } else {
            break;
        }
    }
    s
}

fn parse_px(v: &[u8]) -> i16 {
    let mut n: i32 = 0;
    let mut i = 0usize;
    let mut any = false;
    while i < v.len() && v[i].is_ascii_digit() {
        n = (n.saturating_mul(10)).saturating_add((v[i] - b'0') as i32);
        any = true;
        i += 1;
    }
    if !any {
        return 0;
    }
    n.min(4096) as i16
}

// ---------------------------------------------------------------------------
// matches() / closest()
// ---------------------------------------------------------------------------

/// `element.matches(selector)`: does `node` itself match one selector of a
/// comma-separated list (including `:not`, `:nth-child`, ...)?
pub fn matches_sel(dom: &Dom, node: u16, sel: &[u8]) -> bool {
    if !valid(dom, node) || !dom.node(node).is_element() {
        return false;
    }
    let mut seg_start = 0usize;
    let mut depth = 0i32;
    let mut i = 0usize;
    while i <= sel.len() {
        let at_end = i == sel.len();
        let ch = if at_end { 0u8 } else { sel[i] };
        if !at_end {
            if ch == b'[' || ch == b'(' {
                depth += 1;
            } else if ch == b']' || ch == b')' {
                depth = if depth > 0 { depth - 1 } else { 0 };
            }
        }
        if at_end || (depth == 0 && ch == b',') {
            let sub = trim_ascii(&sel[seg_start..i]);
            seg_start = i + 1;
            if !sub.is_empty() {
                let mut parts: [&[u8]; MAX_CHAIN] = [b"", b"", b""];
                let mut comb = [0u8; MAX_CHAIN];
                let n = split_chain(sub, &mut parts, &mut comb);
                if n > 0 && chain_matches(dom, node, &parts, &comb, n - 1) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// `element.closest(selector)`: nearest ancestor-or-self that matches.
pub fn closest(dom: &Dom, node: u16, sel: &[u8]) -> u16 {
    let mut cur = node;
    let mut guard = 0usize;
    while valid(dom, cur) && guard < 8192 {
        guard += 1;
        if dom.node(cur).is_element() && matches_sel(dom, cur, sel) {
            return cur;
        }
        cur = dom.node(cur).parent;
    }
    NIL
}