//! HTML tokenizer + tree builder.
//!
//! A tolerant subset of HTML5: doctype/comment/PI markup is skipped,
//! raw-text elements (`script`, `style`, `title`, `textarea`) are consumed
//! specially, void elements and the `<tag/>` syntax never open a scope, and a
//! handful of implied end tags (`p`, `li`, `dt`, `dd`, `tr`, `td`, `th`,
//! `option`, table sections) keep real-world markup's tree shape close to what
//! a browser builds.
//!
//! Text is whitespace-collapsed while parsing (CSS `white-space: normal`),
//! except inside `pre`/`textarea`. Character references are decoded straight
//! into the document arena (UTF-8), and adjacent text runs are merged in place
//! whenever the previous run is still the tail of the arena. Every arena
//! overflow drops new nodes instead of failing the parse; malformed input is
//! truncated or ignored, never trusted.
//!
//! Contract: `parse(&mut dom, bytes) -> bool` clears `dom`, builds
//! Document -> Html -> Head/Body, and returns `true` when the document has a
//! body element.

use super::css::FLAG_ATTR_HIDDEN;
use super::{
    Display, Dom, Node, Str, Tag, CTL_BUTTON, CTL_CHECKBOX, CTL_HIDDEN, CTL_PASSWORD, CTL_RADIO,
    CTL_RESET, CTL_SELECT, CTL_SUBMIT, CTL_TEXT, CTL_TEXTAREA, NIL, TEXT_CAP,
};

/// Deepest element nesting the tree builder keeps. Elements deeper than this
/// are dropped and their children attach to the nearest kept ancestor.
const MAX_STACK: usize = 192;
/// Attributes inspected per start tag; the rest are skipped.
const MAX_ATTRS: usize = 32;
/// Attributes retained per document for markup the fixed-size [`Node`] has no
/// field for (`data-*`, `aria-*`, `role`, `title`, ...). First occurrence of a
/// name on a node wins; once the table is full the remaining attributes are
/// dropped rather than failing the parse, so very attribute-heavy pages keep
/// the attributes seen earliest in document order.
pub const MAX_MARKUP_ATTRS: usize = 256;
static mut MARKUP_NODE: [u16; MAX_MARKUP_ATTRS] = [0; MAX_MARKUP_ATTRS];
static mut MARKUP_NAME: [Str; MAX_MARKUP_ATTRS] = [Str::EMPTY; MAX_MARKUP_ATTRS];
static mut MARKUP_VAL: [Str; MAX_MARKUP_ATTRS] = [Str::EMPTY; MAX_MARKUP_ATTRS];
static mut MARKUP_N: usize = 0;

/// Forget every retained attribute; called once per document parse.
pub fn reset_markup_attrs() {
    // SAFETY: parser state is single-threaded.
    unsafe { MARKUP_N = 0; }
}

fn markup_slot(dom: &Dom, node: u16, name: &[u8]) -> Option<usize> {
    // SAFETY: bound below the array length.
    let n = unsafe { MARKUP_N.min(MAX_MARKUP_ATTRS) };
    let mut i = 0usize;
    while i < n {
        // SAFETY: `i < n <= MAX_MARKUP_ATTRS`.
        let (slot_node, slot_name) = unsafe { (MARKUP_NODE[i], MARKUP_NAME[i]) };
        if slot_node == node && dom.bytes(slot_name).eq_ignore_ascii_case(name) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Record a parsed attribute for the DOM. Duplicate names keep the first
/// value (HTML's rule); a full table drops new names.
pub fn note_markup_attr(dom: &mut Dom, node: u16, name: &[u8], val: &[u8]) {
    if node == NIL || name.is_empty() || markup_slot(dom, node, name).is_some() {
        return;
    }
    // SAFETY: bound below the array length.
    let n = unsafe { MARKUP_N.min(MAX_MARKUP_ATTRS) };
    if n >= MAX_MARKUP_ATTRS {
        return;
    }
    let sn = dom.intern(name);
    let sv = dom.intern(val);
    // SAFETY: `n < MAX_MARKUP_ATTRS`, single-threaded writes.
    unsafe {
        MARKUP_NODE[n] = node;
        MARKUP_NAME[n] = sn;
        MARKUP_VAL[n] = sv;
        MARKUP_N = n + 1;
    }
}

/// Create or overwrite an attribute entry (the `setAttribute` path).
pub fn markup_attr_set(dom: &mut Dom, node: u16, name: &[u8], val: &[u8]) {
    if node == NIL || name.is_empty() {
        return;
    }
    if let Some(i) = markup_slot(dom, node, name) {
        let sv = dom.intern(val);
        // SAFETY: `i` came from `markup_slot`, so it is inside the table.
        unsafe { MARKUP_VAL[i] = sv; }
        return;
    }
    note_markup_attr(dom, node, name, val);
}

/// Value of a retained attribute, if present.
pub fn markup_attr_get(dom: &Dom, node: u16, name: &[u8]) -> Option<Str> {
    match markup_slot(dom, node, name) {
        // SAFETY: `i` came from `markup_slot`, so it is inside the table.
        Some(i) => Some(unsafe { MARKUP_VAL[i] }),
        None => None,
    }
}

/// Drop one retained attribute (swap-remove; order is not observable).
pub fn markup_attr_remove(dom: &Dom, node: u16, name: &[u8]) {
    if let Some(i) = markup_slot(dom, node, name) {
        // SAFETY: bounds below the array length.
        let n = unsafe { MARKUP_N.min(MAX_MARKUP_ATTRS) };
        let last = n.saturating_sub(1);
        // SAFETY: `i <= last < MAX_MARKUP_ATTRS`.
        unsafe {
            MARKUP_NODE[i] = MARKUP_NODE[last];
            MARKUP_NAME[i] = MARKUP_NAME[last];
            MARKUP_VAL[i] = MARKUP_VAL[last];
            MARKUP_N = last;
        }
    }
}

/// Copy the retained attribute names of `node` into `out`; returns the full
/// count (which can exceed `out.len()`).
pub fn markup_attr_names(dom: &Dom, node: u16, out: &mut [Str]) -> usize {
    // SAFETY: bound below the array length.
    let n = unsafe { MARKUP_N.min(MAX_MARKUP_ATTRS) };
    let mut count = 0usize;
    let mut i = 0usize;
    while i < n {
        // SAFETY: `i < n <= MAX_MARKUP_ATTRS`.
        let (slot_node, slot_name) = unsafe { (MARKUP_NODE[i], MARKUP_NAME[i]) };
        if slot_node == node && !dom.bytes(slot_name).is_empty() {
            if count < out.len() {
                out[count] = slot_name;
            }
            count += 1;
        }
        i += 1;
    }
    count
}

#[derive(Clone, Copy)]
struct Attr {
    /// Byte range of the attribute name in the source.
    name: (u32, u32),
    /// Byte range of the (undecoded) value in the source.
    val: (u32, u32),
}

impl Attr {
    const EMPTY: Attr = Attr {
        name: (0, 0),
        val: (0, 0),
    };
}

#[derive(Clone, Copy)]
enum RawKind {
    Script,
    Style,
    Title,
    Text,
}

struct Parser<'a> {
    dom: &'a mut Dom,
    src: &'a [u8],
    i: usize,
    stack: [u16; MAX_STACK],
    sp: usize,
    html: u16,
    head: u16,
    body: u16,
    in_body: bool,
    /// Last text byte written anywhere in the document, as a line-start flag:
    /// true when it is whitespace, when nothing was written yet, or when a
    /// block (row/cell) boundary was crossed. Collapsing uses this instead of
    /// the parent's last child, because a space that begins an inline element
    /// (`<span class="sitebit"> (<a...>`) still separates it from the text
    /// before the element.
    doc_space: bool,
}

/// One inline `onclick="..."` attribute captured while parsing.
#[derive(Clone, Copy)]
pub struct ClickHandler {
    /// Node the attribute belongs to.
    pub node: u16,
    /// Raw handler body (not entity-decoded: it is JavaScript source).
    pub src: Str,
}

/// Inline event handlers kept per document; extra ones are dropped.
pub const MAX_HANDLERS: usize = 16;

impl ClickHandler {
    const EMPTY: ClickHandler = ClickHandler {
        node: NIL,
        src: Str::EMPTY,
    };
}

static mut HANDLERS: [ClickHandler; MAX_HANDLERS] = [ClickHandler::EMPTY; MAX_HANDLERS];
static mut HANDLER_N: usize = 0;

/// Forget the handlers of the previous document.
pub fn reset_handlers() {
    // SAFETY: plain single-threaded counter.
    unsafe {
        HANDLER_N = 0;
    }
}

/// Handlers captured by the last `parse` (in document order).
pub fn handlers() -> &'static [ClickHandler] {
    let n = unsafe { HANDLER_N };
    // SAFETY: `HANDLER_N <= MAX_HANDLERS`; the array is static.
    unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(HANDLERS) as *const ClickHandler, n) }
}

/// Register one handler; the node id is only valid for the current document.
fn add_handler(node: u16, src: Str) {
    let n = unsafe { HANDLER_N };
    if n >= MAX_HANDLERS {
        return;
    }
    // SAFETY: `n < MAX_HANDLERS`.
    unsafe {
        HANDLERS[n] = ClickHandler { node, src };
        HANDLER_N = n + 1;
    }
}

/// Parse `src` as an HTML document into `dom`.
pub fn parse(dom: &mut Dom, src: &[u8]) -> bool {
    reset_handlers();
    reset_markup_attrs();
    dom.clear();
    let root = dom.alloc(Tag::Document, false);
    if root == NIL {
        return false;
    }
    dom.root = root;
    let html = dom.alloc(Tag::Html, false);
    let head = dom.alloc(Tag::Head, false);
    let body = dom.alloc(Tag::Body, false);
    if html == NIL || head == NIL || body == NIL {
        return false;
    }
    dom.append(root, html);
    dom.append(html, head);
    dom.append(html, body);
    let mut p = Parser {
        dom,
        src,
        i: 0,
        stack: [NIL; MAX_STACK],
        sp: 0,
        html,
        head,
        body,
        in_body: false,
        doc_space: true,
    };
    p.enter_head();
    p.run();
    // Raw text content is only complete once the tree is built, so the
    // initial values of textarea/select are filled in here.
    p.finish_controls();
    // An img that lives in a <picture> may take its URL from a sibling
    // <source srcset>; that needs the finished tree.
    p.finish_pictures();
    // A document always has at least html/head/body, so an element exists
    // unless the arena refused the very first allocations (handled above).
    true
}

/// Parse `src` as an HTML fragment and append the produced nodes under
/// `parent`. Used by `document.write`: unlike `parse` it never clears the
/// arena, so the document keeps everything it has so far. Returns the number
/// of nodes appended (0 on a malformed or empty fragment).
pub fn parse_fragment(dom: &mut Dom, parent: u16, src: &[u8]) -> usize {
    if src.is_empty() || parent == NIL || parent as usize >= dom.count {
        return 0;
    }
    let before = dom.count;
    let mut p = Parser {
        dom,
        src,
        i: 0,
        stack: [NIL; MAX_STACK],
        sp: 1,
        html: parent,
        head: parent,
        body: parent,
        in_body: true,
        doc_space: true,
    };
    p.stack[0] = parent;
    p.run();
    // The raw-text controls written by the script need the same post-pass the
    // document parser runs, otherwise a written <textarea> keeps its markup.
    p.finish_controls();
    p.finish_pictures();
    p.dom.count.saturating_sub(before)
}

impl<'a> Parser<'a> {
    fn run(&mut self) {
        while self.i < self.src.len() {
            if self.src[self.i] != b'<' {
                self.text_until_lt();
                continue;
            }
            if self.i + 1 >= self.src.len() {
                let at = self.i;
                self.i += 1;
                self.emit_text(at, self.i);
                continue;
            }
            let c = self.src[self.i + 1];
            if c == b'!' {
                self.markup_decl();
            } else if c == b'/' {
                self.end_tag();
            } else if c == b'?' {
                self.skip_tag();
            } else if is_name_start(c) {
                self.start_tag();
            } else {
                // A stray '<' is text.
                let at = self.i;
                self.i += 1;
                self.emit_text(at, self.i);
            }
        }
    }

    fn cur(&self) -> u16 {
        if self.sp == 0 {
            self.body
        } else {
            self.stack[self.sp - 1]
        }
    }

    fn enter_head(&mut self) {
        self.stack[0] = self.html;
        self.stack[1] = self.head;
        self.sp = 2;
        self.in_body = false;
    }

    fn enter_body(&mut self) {
        self.stack[0] = self.html;
        self.stack[1] = self.body;
        self.sp = 2;
        self.in_body = true;
    }

    fn in_pre(&self) -> bool {
        let mut k = 0usize;
        while k < self.sp {
            if self.dom.nodes[self.stack[k] as usize].tag == Tag::Pre {
                return true;
            }
            k += 1;
        }
        false
    }

    // -- text ---------------------------------------------------------------

    fn text_until_lt(&mut self) {
        let src = self.src;
        let start = self.i;
        let mut j = start;
        while j < src.len() && src[j] != b'<' {
            j += 1;
        }
        self.i = j;
        self.emit_text(start, j);
    }

    fn emit_text(&mut self, s: usize, e: usize) {
        let src = self.src;
        if e <= s || s >= src.len() {
            return;
        }
        let e = e.min(src.len());
        let raw = &src[s..e];
        if !self.in_body && !only_space(raw) {
            self.enter_body();
        }
        let parent = self.cur();
        let collapse = !self.in_pre();
        self.insert_text(parent, raw, collapse, true);
    }

    /// Append `raw` (decoded, optionally collapsed) as a text run under
    /// `parent`, merging into the previous run when it is arena-adjacent.
    fn insert_text(&mut self, parent: u16, raw: &[u8], collapse: bool, decode: bool) {
        if parent == NIL || (parent as usize) >= self.dom.count || raw.is_empty() {
            return;
        }
        if collapse && only_space(raw) && !self.keep_space(parent) {
            return;
        }
        let start = self.dom.text.len;
        if start >= TEXT_CAP {
            return;
        }
        let avail = TEXT_CAP - start;
        let raw = if raw.len() > avail { &raw[..avail] } else { raw };
        if raw.is_empty() {
            return;
        }
        let last = self.dom.nodes[parent as usize].last;
        let mut merge = NIL;
        // "Start of a line" is a document-wide notion: the space that begins
        // an inline element separates it from the text before that element.
        let mut at_line_start = self.doc_space;
        if last != NIL && (last as usize) < self.dom.count {
            let nd = self.dom.nodes[last as usize];
            if nd.is_text {
                let off = nd.text.off as usize;
                let len = nd.text.len as usize;
                if off <= start && off + len == start {
                    merge = last;
                }
                if len > 0 && off + len <= self.dom.text.len {
                    at_line_start = is_space_byte(self.dom.text.buf[off + len - 1]);
                }
            } else if block_display(nd.tag) {
                at_line_start = true;
            }
        }
        let mut n = 0usize;
        let mut pending_space = false;
        let mut j = 0usize;
        while j < raw.len() {
            let b = raw[j];
            if decode && b == b'&' {
                let mut tmp = [0u8; 8];
                if let Some((m, used)) = decode_entity(raw, j, &mut tmp) {
                    if pending_space {
                        pending_space = false;
                        // A newline kept from an earlier run already separates
                        // the words: do not leave a second space byte behind
                        // (it would break the text run into extra fragments).
                        if n == 0 || !is_space_byte(self.dom.text.buf[start + n - 1]) {
                            if n > 0 || !at_line_start {
                                n = self.put_byte(start, n, b' ');
                            }
                        }
                    }
                    let mut k = 0usize;
                    while k < m {
                        n = self.put_byte(start, n, tmp[k]);
                        k += 1;
                    }
                    j += used;
                    continue;
                }
            }
            if collapse && is_space_byte(b) {
                if b == b'\n' {
                    // Keep one newline byte: `white-space: pre-line` breaks on
                    // it, and the normal text path collapses it to a space (a
                    // newline at the start of a line collapses away like any
                    // other leading whitespace).
                    pending_space = false;
                    if n > 0 || !at_line_start {
                        n = self.put_byte(start, n, b'\n');
                    }
                    j += 1;
                    continue;
                }
                pending_space = true;
                j += 1;
                continue;
            }
            if pending_space {
                pending_space = false;
                if n == 0 || !is_space_byte(self.dom.text.buf[start + n - 1]) {
                    if n > 0 || !at_line_start {
                        n = self.put_byte(start, n, b' ');
                    }
                }
            }
            if b < 0x80 {
                n = self.put_byte(start, n, b);
                j += 1;
                continue;
            }
            // Raw UTF-8 text takes the same font-coverage policy as character
            // references, so a page's own curly quote or non-breaking space
            // cannot end up drawn from the wrong atlas with a stray gap.
            let (cp, used) = utf8_decode(&raw[j..]);
            let mut tmp = [0u8; 8];
            let m = push_cp(cp, &mut tmp);
            let mut k = 0usize;
            while k < m {
                n = self.put_byte(start, n, tmp[k]);
                k += 1;
            }
            j += used;
        }
        if pending_space && (n > 0 || !at_line_start) {
            n = self.put_byte(start, n, b' ');
        }
        if n == 0 {
            return;
        }
        // Remember how this run ended so the next run's leading space knows
        // whether it is at a line start.
        self.doc_space = is_space_byte(self.dom.text.buf[start + n - 1]);
        if merge != NIL {
            let nd = &mut self.dom.nodes[merge as usize];
            nd.text.len = nd.text.len.saturating_add(n as u32);
            self.dom.text.len = start + n;
            return;
        }
        let id = self.dom.alloc(Tag::Other, true);
        if id == NIL {
            self.dom.text.len = start;
            return;
        }
        self.dom.text.len = start + n;
        self.dom.nodes[id as usize].text = Str {
            off: start as u32,
            len: n as u32,
        };
        self.dom.append(parent, id);
    }

    /// May a whitespace-only run under `parent` be kept?
    fn keep_space(&self, parent: u16) -> bool {
        if (parent as usize) >= self.dom.count {
            return false;
        }
        let p = &self.dom.nodes[parent as usize];
        match p.tag {
            Tag::Document
            | Tag::Html
            | Tag::Head
            | Tag::Title
            | Tag::Meta
            | Tag::Link
            | Tag::Style
            | Tag::Script
            | Tag::None
            | Tag::Table
            | Tag::Thead
            | Tag::Tbody
            | Tag::Tr
            | Tag::Ul
            | Tag::Ol
            | Tag::Dl
            | Tag::Select => return false,
            _ => {}
        }
        let last = p.last;
        if last == NIL || (last as usize) >= self.dom.count {
            return false;
        }
        let l = &self.dom.nodes[last as usize];
        if l.is_text {
            return true;
        }
        !block_display(l.tag)
    }

    fn put_byte(&mut self, start: usize, n: usize, b: u8) -> usize {
        let at = start + n;
        if at < TEXT_CAP {
            self.dom.text.buf[at] = b;
            n + 1
        } else {
            n
        }
    }

    // -- markup -------------------------------------------------------------

    fn markup_decl(&mut self) {
        let src = self.src;
        let i = self.i;
        if i + 4 <= src.len() && &src[i..i + 4] == b"<!--" {
            let mut j = i + 4;
            while j + 3 <= src.len() {
                if &src[j..j + 3] == b"-->" {
                    self.i = j + 3;
                    return;
                }
                j += 1;
            }
            self.i = src.len();
            return;
        }
        if i + 9 <= src.len() && src[i..i + 9].eq_ignore_ascii_case(b"<![cdata[") {
            let mut j = i + 9;
            while j + 3 <= src.len() {
                if &src[j..j + 3] == b"]]>" {
                    self.i = j + 3;
                    return;
                }
                j += 1;
            }
            self.i = src.len();
            return;
        }
        self.skip_tag();
    }

    fn skip_tag(&mut self) {
        let src = self.src;
        let mut j = self.i + 1;
        while j < src.len() && src[j] != b'>' {
            j += 1;
        }
        if j < src.len() {
            j += 1;
        }
        self.i = j;
    }

    fn start_tag(&mut self) {
        let src = self.src;
        let mut j = self.i + 1;
        let ns = j;
        while j < src.len() && !is_space_byte(src[j]) && src[j] != b'>' && src[j] != b'/' {
            j += 1;
        }
        let ne = j;
        let mut attrs = [Attr::EMPTY; MAX_ATTRS];
        let mut na = 0usize;
        let mut self_closing = false;
        loop {
            while j < src.len() && is_space_byte(src[j]) {
                j += 1;
            }
            if j >= src.len() {
                break;
            }
            if src[j] == b'>' {
                j += 1;
                break;
            }
            if src[j] == b'/' {
                if j + 1 < src.len() && src[j + 1] == b'>' {
                    j += 2;
                    self_closing = true;
                    break;
                }
                j += 1;
                continue;
            }
            let ans = j;
            while j < src.len()
                && !is_space_byte(src[j])
                && src[j] != b'='
                && src[j] != b'>'
                && src[j] != b'/'
            {
                j += 1;
            }
            let ane = j;
            if ane == ans {
                j += 1;
                continue;
            }
            while j < src.len() && is_space_byte(src[j]) {
                j += 1;
            }
            let mut vs = 0usize;
            let mut ve = 0usize;
            if j < src.len() && src[j] == b'=' {
                j += 1;
                while j < src.len() && is_space_byte(src[j]) {
                    j += 1;
                }
                if j < src.len() && (src[j] == b'"' || src[j] == b'\'') {
                    let q = src[j];
                    j += 1;
                    vs = j;
                    while j < src.len() && src[j] != q {
                        j += 1;
                    }
                    ve = j;
                    if j < src.len() {
                        j += 1;
                    }
                } else {
                    vs = j;
                    while j < src.len() && !is_space_byte(src[j]) && src[j] != b'>' {
                        j += 1;
                    }
                    ve = j;
                }
            }
            if na < MAX_ATTRS {
                attrs[na] = Attr {
                    name: (ans as u32, ane as u32),
                    val: (vs as u32, ve as u32),
                };
                na += 1;
            }
        }
        self.i = j;
        if ne <= ns {
            return;
        }
        let tag = tag_for_name(&src[ns..ne]);
        self.open_element(ns, ne, tag, &attrs[..na], self_closing);
    }

    fn end_tag(&mut self) {
        let src = self.src;
        let mut j = self.i + 2;
        let ns = j;
        while j < src.len() && !is_space_byte(src[j]) && src[j] != b'>' && src[j] != b'/' {
            j += 1;
        }
        let ne = j;
        while j < src.len() && src[j] != b'>' {
            j += 1;
        }
        if j < src.len() {
            j += 1;
        }
        self.i = j;
        if ne <= ns {
            return;
        }
        let tag = tag_for_name(&src[ns..ne]);
        self.close_element(tag);
    }

    fn open_element(&mut self, ns: usize, ne: usize, tag: Tag, attrs: &[Attr], self_closing: bool) {
        if block_display(tag) || matches!(tag, Tag::Br | Tag::Hr) {
            // A block (or a row/cell) boundary starts a fresh line, so the
            // space at its beginning collapses away.
            self.doc_space = true;
        }
        let src = self.src;
        let name = &src[ns..ne];
        match tag {
            Tag::Html => {
                let h = self.html;
                self.apply_attrs(h, attrs);
                return;
            }
            Tag::Head => {
                if !self.in_body {
                    self.enter_head();
                    let h = self.head;
                    self.apply_attrs(h, attrs);
                }
                return;
            }
            Tag::Body => {
                self.enter_body();
                let b = self.body;
                self.apply_attrs(b, attrs);
                return;
            }
            _ => {}
        }
        if !self.in_body {
            if is_head_tag(tag) || is_head_name(name) {
                self.enter_head();
            } else {
                self.enter_body();
            }
        }
        if tag == Tag::Other && name.eq_ignore_ascii_case(b"colgroup") {
            self.pop_colgroup();
        }
        self.close_for_start(tag);
        if matches!(tag, Tag::Tr | Tag::Td | Tag::Th) {
            // `<table><tr>` -> `table > tbody > tr`; a stray cell gets a row.
            self.ensure_table_context(tag);
        }
        let void = is_void_name(name) || is_void(tag);
        if void && tag == Tag::Other {
            // `<source>` inside `<picture>` still has to be recorded: the img
            // takes its URL from there. Every other unknown void tag has
            // nothing to show.
            if name.eq_ignore_ascii_case(b"source") {
                let parent = self.cur();
                if parent != NIL && kind_is(self.dom, &self.dom.nodes[parent as usize], b"picture") {
                    let sid = self.dom.alloc(tag, false);
                    if sid != NIL {
                        self.dom.append(parent, sid);
                        self.apply_attrs(sid, attrs);
                        self.mark_wrapper(sid, name);
                    }
                }
            }
            return;
        }
        if !self_closing && !void && self.sp >= MAX_STACK {
            // Too deep: drop this element; its content joins the parent.
            return;
        }
        let parent = self.cur();
        let id = self.dom.alloc(tag, false);
        if id == NIL {
            return;
        }
        self.dom.append(parent, id);
        self.apply_attrs(id, attrs);
        self.apply_control(id, tag);
        // `<picture>` / `<source>` are unknown to the Tag enum; a marker in
        // `kind` lets `finish_pictures` resolve an img inside a picture.
        if tag == Tag::Other {
            self.mark_wrapper(id, name);
        }
        if void || self_closing {
            return;
        }
        self.stack[self.sp] = id;
        self.sp += 1;
        match tag {
            Tag::Style => self.consume_raw(id, name, RawKind::Style),
            Tag::Script => self.consume_raw(id, name, RawKind::Script),
            Tag::Title => self.consume_raw(id, name, RawKind::Title),
            Tag::Textarea => self.consume_raw(id, name, RawKind::Text),
            _ => {}
        }
    }

    fn consume_raw(&mut self, id: u16, name: &[u8], kind: RawKind) {
        let src = self.src;
        let from = self.i;
        let (ce, after) = find_raw_end(src, from, name);
        let content = &src[from..ce];
        self.i = after;
        match kind {
            RawKind::Script => {
                // Round 1 of the JS engine: keep the script body so the
                // interpreter can run it, and mark the node so the engine can
                // find it without a tag scan guess (`kind` = "js").
                if !content.is_empty() {
                    self.insert_text(id, content, false, false);
                }
                // Only an untyped script defaults to JavaScript. An explicit
                // `type` (JSON, templates, importmap) must keep its label so
                // the engine can tell code blocks from data blocks.
                if self.dom.nodes[id as usize].kind.is_empty() {
                    let k = self.dom.intern(b"js");
                    self.dom.nodes[id as usize].kind = k;
                }
            }
            RawKind::Style => {
                if !content.is_empty() {
                    self.insert_text(id, content, false, false);
                }
                let k = self.dom.intern(b"css");
                self.dom.nodes[id as usize].kind = k;
            }
            RawKind::Title => {
                if !content.is_empty() {
                    self.insert_text(id, content, true, true);
                }
            }
            RawKind::Text => {
                if !content.is_empty() {
                    self.insert_text(id, content, false, true);
                }
            }
        }
        if self.sp > 0 {
            self.sp -= 1;
        }
    }

    fn close_element(&mut self, tag: Tag) {
        if block_display(tag) {
            self.doc_space = true;
        }
        match tag {
            Tag::Body => {
                self.enter_body();
                return;
            }
            Tag::Html => return,
            Tag::Head => {
                if !self.in_body {
                    self.enter_body();
                }
                return;
            }
            _ => {}
        }
        if is_void(tag) {
            return;
        }
        let mut k = self.sp;
        while k > 2 {
            let t = self.dom.nodes[self.stack[k - 1] as usize].tag;
            if t == tag {
                self.sp = k - 1;
                return;
            }
            k -= 1;
        }
        // Stray end tags are ignored, except `</p>`: browsers insert an empty
        // paragraph so the author's intended spacing survives.
        if tag == Tag::P && self.in_body {
            let parent = self.cur();
            if parent != NIL {
                let id = self.dom.alloc(Tag::P, false);
                if id != NIL {
                    self.dom.append(parent, id);
                }
            }
        }
    }

    fn close_for_start(&mut self, tag: Tag) {
        if is_block_start(tag) {
            self.pop_p();
        }
        match tag {
            Tag::Li => self.pop_scope(&[Tag::Li], &[Tag::Ul, Tag::Ol, Tag::Table, Tag::Select]),
            Tag::Dt | Tag::Dd => self.pop_scope(&[Tag::Dt, Tag::Dd], &[Tag::Dl, Tag::Table]),
            Tag::Tr => {
                // A new row closes an open cell and then the open row.
                self.pop_scope(&[Tag::Td, Tag::Th], &[Tag::Tr, Tag::Table]);
                self.pop_scope(&[Tag::Tr], &[Tag::Table]);
            }
            Tag::Td | Tag::Th => self.pop_scope(&[Tag::Td, Tag::Th], &[Tag::Tr, Tag::Table]),
            Tag::Thead | Tag::Tbody | Tag::Tfoot => {
                // A new section closes an open cell, row and section.
                self.pop_scope(&[Tag::Td, Tag::Th], &[Tag::Tr, Tag::Table]);
                self.pop_scope(&[Tag::Tr], &[Tag::Table]);
                self.pop_scope(
                    &[Tag::Thead, Tag::Tbody, Tag::Tfoot],
                    &[Tag::Table],
                );
            }
            Tag::Caption => {
                self.pop_scope(&[Tag::Td, Tag::Th, Tag::Tr, Tag::Caption], &[Tag::Table])
            }
            Tag::Option => self.pop_scope(&[Tag::Option], &[Tag::Select, Tag::Optgroup]),
            Tag::Optgroup => {
                self.pop_scope(&[Tag::Option], &[Tag::Select, Tag::Optgroup]);
                self.pop_scope(&[Tag::Optgroup], &[Tag::Select]);
            }
            _ => {}
        }
    }

    /// Insert an unspecified element (`tbody` / `tr`) and push it, so the
    /// following start tag lands inside it.
    fn insert_implicit(&mut self, tag: Tag) {
        if self.sp >= MAX_STACK {
            return;
        }
        let parent = self.cur();
        let id = self.dom.alloc(tag, false);
        if id == NIL {
            return;
        }
        self.dom.append(parent, id);
        self.stack[self.sp] = id;
        self.sp += 1;
    }

    /// HTML5 table fix-ups: rows live in a `tbody` and cells live in a `tr`.
    /// Only acts when the current node is exactly the table or a section, so
    /// malformed markup outside a table is left alone.
    fn ensure_table_context(&mut self, tag: Tag) {
        let parent = self.cur();
        if parent == NIL {
            return;
        }
        let pt = self.dom.nodes[parent as usize].tag;
        if tag == Tag::Tr {
            if pt == Tag::Table {
                self.insert_implicit(Tag::Tbody);
            }
            return;
        }
        if pt == Tag::Table {
            self.insert_implicit(Tag::Tbody);
            self.insert_implicit(Tag::Tr);
        } else if pt == Tag::Thead || pt == Tag::Tbody || pt == Tag::Tfoot {
            self.insert_implicit(Tag::Tr);
        }
    }

    /// Close an open `<colgroup>` (unknown to the `Tag` enum, so matched by the
    /// name marker `mark_wrapper` stores in `kind`).
    fn pop_colgroup(&mut self) {
        let mut k = self.sp;
        while k > 2 {
            let n = &self.dom.nodes[self.stack[k - 1] as usize];
            if n.tag == Tag::Other && kind_is(self.dom, n, b"colgroup") {
                self.sp = k - 1;
                return;
            }
            if n.tag == Tag::Table {
                return;
            }
            k -= 1;
        }
    }

    /// Close an open `p` in button scope, if any.
    fn pop_p(&mut self) {
        let mut k = self.sp;
        while k > 2 {
            let t = self.dom.nodes[self.stack[k - 1] as usize].tag;
            if t == Tag::P {
                self.sp = k - 1;
                return;
            }
            if is_block_boundary(t) {
                return;
            }
            k -= 1;
        }
    }

    /// Pop to the nearest `targets` entry unless a `stops` entry comes first.
    fn pop_scope(&mut self, targets: &[Tag], stops: &[Tag]) {
        let mut k = self.sp;
        while k > 2 {
            let t = self.dom.nodes[self.stack[k - 1] as usize].tag;
            if targets.contains(&t) {
                self.sp = k - 1;
                return;
            }
            if stops.contains(&t) {
                return;
            }
            k -= 1;
        }
    }

    // -- attributes ---------------------------------------------------------

    fn apply_attrs(&mut self, id: u16, attrs: &[Attr]) {
        let src = self.src;
        let mut seen: u32 = 0;
        let mut a = 0usize;
        while a < attrs.len() {
            let at = attrs[a];
            a += 1;
            let ns = at.name.0 as usize;
            let ne = at.name.1 as usize;
            if ne <= ns || ne > src.len() {
                continue;
            }
            // Inline event handlers are kept as raw JavaScript source; the
            // engine compiles them into JS functions after the tree is parsed.
            if src[ns..ne].eq_ignore_ascii_case(b"onclick")
                || src[ns..ne].eq_ignore_ascii_case(b"onmousedown")
            {
                let vs0 = (at.val.0 as usize).min(src.len());
                let ve0 = (at.val.1 as usize).min(src.len()).max(vs0);
                let v = self.dom.intern(&src[vs0..ve0]);
                add_handler(id, v);
                continue;
            }
            let bit = attr_bit(&src[ns..ne]);
            if bit == 0 {
                // No dedicated `Node` field: keep it in the markup attribute
                // table so `getAttribute`/attribute selectors can see it.
                let vs0 = (at.val.0 as usize).min(src.len());
                let ve0 = (at.val.1 as usize).min(src.len()).max(vs0);
                note_markup_attr(self.dom, id, &src[ns..ne], &src[vs0..ve0]);
                continue;
            }
            if seen & bit != 0 {
                continue;
            }
            seen |= bit;
            let vs = (at.val.0 as usize).min(src.len());
            let ve = (at.val.1 as usize).min(src.len()).max(vs);
            match bit {
                A_ID => {
                    let v = self.intern_value(vs, ve);
                    self.dom.nodes[id as usize].id = v;
                }
                A_CLASS => {
                    let v = self.intern_value(vs, ve);
                    self.dom.nodes[id as usize].class = v;
                }
                A_STYLE => {
                    let v = self.intern_value(vs, ve);
                    self.dom.nodes[id as usize].style = v;
                }
                A_HREF => {
                    let v = self.intern_value(vs, ve);
                    self.dom.nodes[id as usize].href = v;
                }
                A_SRC => {
                    let v = self.intern_value(vs, ve);
                    self.dom.nodes[id as usize].src = v;
                    // An explicit `src` always beats a `srcset` candidate,
                    // regardless of attribute order.
                    self.dom.nodes[id as usize].flags &= !SRC_SET_FLAG;
                }
                A_SRCSET => {
                    let n = &self.dom.nodes[id as usize];
                    if n.src.is_empty() {
                        if let Some((s, e)) = srcset_pick(&src[vs..ve], SRCSET_VIEWPORT) {
                            let v = self.intern_value(vs + s, vs + e);
                            self.dom.nodes[id as usize].src = v;
                            self.dom.nodes[id as usize].flags |= SRC_SET_FLAG;
                        }
                    }
                }
                A_ALT => {
                    let v = self.intern_value(vs, ve);
                    self.dom.nodes[id as usize].alt = v;
                }
                A_NAME => {
                    let v = self.intern_value(vs, ve);
                    self.dom.nodes[id as usize].name = v;
                }
                A_VALUE => {
                    let v = self.intern_value(vs, ve);
                    self.dom.nodes[id as usize].value = v;
                }
                A_TYPE => {
                    // `<link rel="stylesheet" type="text/css">` is the common
                    // shape, and the MIME type must not clobber the `rel`
                    // tokens kept in `kind` - those decide whether we fetch.
                    if self.dom.nodes[id as usize].tag != Tag::Link {
                        let v = self.intern_value(vs, ve);
                        self.dom.nodes[id as usize].kind = v;
                    }
                }
                A_REL => {
                    // `<link rel>` decides whether a stylesheet is fetched;
                    // `<link type>` is the MIME type, also kept in `kind`.
                    let v = self.intern_value(vs, ve);
                    if self.dom.nodes[id as usize].tag == Tag::Link {
                        self.dom.nodes[id as usize].kind = v;
                    }
                }
                A_WIDTH => {
                    let v = parse_dim(&src[vs..ve]);
                    let n = &mut self.dom.nodes[id as usize];
                    if v > 0 {
                        n.width = v;
                    } else {
                        n.hint_w_pct = parse_pct(&src[vs..ve]);
                    }
                }
                A_HEIGHT => {
                    let v = parse_dim(&src[vs..ve]);
                    let n = &mut self.dom.nodes[id as usize];
                    if v > 0 {
                        n.height = v;
                    } else {
                        n.hint_h_pct = parse_pct(&src[vs..ve]);
                    }
                }
                A_COLSPAN | A_ROWSPAN => {
                    // Table geometry, not style: clamp into 1..=64 and treat
                    // `0` (or a missing value) as one cell. `rowspan="0"` is
                    // the HTML "span to the end of the section" idiom.
                    let mut v = 0u16;
                    let mut k = vs;
                    while k < ve && (src[k] == b' ' || src[k] == b'\t' || src[k] == b'+') {
                        k += 1;
                    }
                    while k < ve && src[k].is_ascii_digit() {
                        v = v.saturating_mul(10).saturating_add((src[k] - b'0') as u16);
                        k += 1;
                    }
                    let n = &mut self.dom.nodes[id as usize];
                    let cell = if v == 0 || v > 64 { 1u8 } else { v as u8 };
                    if bit == A_COLSPAN {
                        n.colspan = cell;
                    } else {
                        n.rowspan = cell;
                    }
                }
                A_CHECKED => {
                    // Presence counts for checkboxes, radios and `option`s;
                    // the attribute value (`checked="false"`) is ignored.
                    self.dom.nodes[id as usize].checked = true;
                }
                A_OPEN => {
                    // `<details open>`: presence only (`open=""`, `open="open"`
                    // or a bare attribute all count). `closed` is the default
                    // and never spells itself out, so absence means closed.
                    // Layout collapses a closed details down to its summary.
                    if self.dom.nodes[id as usize].tag == Tag::Details {
                        self.dom.nodes[id as usize].open = true;
                    }
                }
                A_SELECTED => {
                    if self.dom.nodes[id as usize].tag == Tag::Option {
                        self.dom.nodes[id as usize].checked = true;
                    }
                }
                A_LOCATOR => {
                    // Site-builder grid placement: keep the raw text; the
                    // cascade derives `grid_col_start`/`grid_col_span` from it.
                    let v = self.intern_value(vs, ve);
                    self.dom.nodes[id as usize].locator = v;
                }
                A_HIDDEN => {
                    // `hidden` is presence only: `hidden="false"` still hides.
                    self.dom.nodes[id as usize].flags |= FLAG_ATTR_HIDDEN;
                }
                A_ARIA_HIDDEN => {
                    // Keep the literal value for `getAttribute`/`[aria-hidden]`
                    // selectors; only the literal `true` hides.
                    note_markup_attr(self.dom, id, &src[ns..ne], &src[vs..ve]);
                    let (ta, tb) = trim_range(src, vs, ve);
                    if src[ta..tb].eq_ignore_ascii_case(b"true") {
                        self.dom.nodes[id as usize].flags |= FLAG_ATTR_HIDDEN;
                    }
                }
                A_ACTION => {
                    if self.dom.nodes[id as usize].tag == Tag::Form {
                        let v = self.intern_value(vs, ve);
                        self.dom.nodes[id as usize].href = v;
                    }
                }
                A_METHOD => {
                    if self.dom.nodes[id as usize].tag == Tag::Form {
                        self.dom.nodes[id as usize].method =
                            u8::from(src[vs..ve].eq_ignore_ascii_case(b"post"));
                    }
                }
                A_BGCOLOR => {
                    if let Some(c) = parse_color(&src[vs..ve]) {
                        let n = &mut self.dom.nodes[id as usize];
                        n.hint_bg = c;
                        n.flags |= crate::web::HINT_BG;
                    }
                }
                A_COLOR => {
                    if let Some(c) = parse_color(&src[vs..ve]) {
                        let n = &mut self.dom.nodes[id as usize];
                        n.hint_fg = c;
                        n.flags |= crate::web::HINT_FG;
                    }
                }
                A_ALIGN => {
                    let v = &src[vs..ve];
                    let a = if v.eq_ignore_ascii_case(b"center") {
                        2
                    } else if v.eq_ignore_ascii_case(b"right") {
                        3
                    } else if v.eq_ignore_ascii_case(b"left") {
                        1
                    } else {
                        0
                    };
                    self.dom.nodes[id as usize].hint_align = a;
                }
                A_BORDER => {
                    let v = parse_dim(&src[vs..ve]);
                    let n = &mut self.dom.nodes[id as usize];
                    n.hint_border = v.min(8) as u8;
                    n.flags |= crate::web::HINT_BORDER;
                }
                A_CELLPAD => {
                    let v = parse_dim(&src[vs..ve]);
                    let n = &mut self.dom.nodes[id as usize];
                    n.hint_pad = v.min(32) as u8;
                    n.flags |= crate::web::HINT_PAD;
                }
                A_CELLSPACE => {
                    let v = parse_dim(&src[vs..ve]);
                    let n = &mut self.dom.nodes[id as usize];
                    n.hint_space = v.min(32) as u8;
                    n.flags |= crate::web::HINT_SPACE;
                }
                _ => {}
            }
        }
    }

    /// Give a freshly opened control its kind code so layout/paint can draw it.
    fn apply_control(&mut self, id: u16, tag: Tag) {
        match tag {
            Tag::Input => {
                let kind = self.dom.nodes[id as usize].kind;
                let ctl = {
                    let b = self.dom.bytes(kind);
                    input_ctl(b)
                };
                self.dom.nodes[id as usize].ctl = ctl;
            }
            Tag::Button => {
                let kind = self.dom.nodes[id as usize].kind;
                let ctl = {
                    let b = self.dom.bytes(kind);
                    button_ctl(b)
                };
                self.dom.nodes[id as usize].ctl = ctl;
            }
            Tag::Textarea => self.dom.nodes[id as usize].ctl = CTL_TEXTAREA as u8,
            Tag::Select => self.dom.nodes[id as usize].ctl = CTL_SELECT as u8,
            _ => {}
        }
    }

    /// Post-pass over the finished tree: initial values that depend on child
    /// text or on option order (`textarea`, `select`).
    /// Name marker for wrapper tags that `Tag` does not model (`<picture>`,
    /// `<source>`), stored in `Node.kind`.
    fn mark_wrapper(&mut self, id: u16, name: &[u8]) {
        let marker: &[u8] = if name.eq_ignore_ascii_case(b"picture") {
            b"picture"
        } else if name.eq_ignore_ascii_case(b"source") {
            b"source"
        } else if name.eq_ignore_ascii_case(b"colgroup") {
            b"colgroup"
        } else {
            return;
        };
        let v = self.dom.intern(marker);
        self.dom.nodes[id as usize].kind = v;
    }

    /// `<picture>` support: an img with no `src`/`srcset` of its own takes the
    /// first sibling `<source>` that produced a URL.
    fn finish_pictures(&mut self) {
        let count = self.dom.count;
        let mut i = 0usize;
        while i < count {
            let n = self.dom.nodes[i];
            i += 1;
            if n.tag != Tag::Img || !n.src.is_empty() || n.parent == NIL {
                continue;
            }
            let par = self.dom.nodes[n.parent as usize];
            if !kind_is(self.dom, &par, b"picture") {
                continue;
            }
            let mut c = par.first;
            let mut guard = 0u16;
            let mut picked = Str::EMPTY;
            while c != NIL && guard < 64 {
                guard += 1;
                let cn = self.dom.nodes[c as usize];
                if kind_is(self.dom, &cn, b"source") && !cn.src.is_empty() {
                    picked = cn.src;
                    break;
                }
                c = cn.next;
            }
            if !picked.is_empty() {
                self.dom.nodes[i - 1].src = picked;
                self.dom.nodes[i - 1].flags |= SRC_SET_FLAG;
            }
        }
    }

    fn finish_controls(&mut self) {
        let count = self.dom.count;
        let mut i = 0usize;
        while i < count {
            match self.dom.nodes[i].tag {
                Tag::Textarea => {
                    let v = self.collect_text(i as u16);
                    self.dom.nodes[i].value = v;
                }
                Tag::Select => {
                    let mut first: u16 = NIL;
                    let mut sel: u16 = NIL;
                    let mut j = i + 1;
                    while j < count {
                        if self.dom.nodes[j].tag == Tag::Option
                            && self.descends_from(j as u16, i as u16)
                        {
                            if first == NIL {
                                first = j as u16;
                            }
                            if sel == NIL && self.dom.nodes[j].checked {
                                sel = j as u16;
                            }
                        }
                        j += 1;
                    }
                    let pick = if sel != NIL { sel } else { first };
                    if pick != NIL {
                        // `value` is what a form submits, `text` is the
                        // visible label shown in the closed control. They
                        // differ when the option has a value attribute.
                        let stored = self.dom.nodes[pick as usize].value;
                        let label = self.collect_text(pick);
                        let v = if stored.len > 0 {
                            stored
                        } else {
                            label
                        };
                        let n = &mut self.dom.nodes[i];
                        n.value = v;
                        n.text = label;
                    } else {
                        // Truncated/empty select: clear both so no stale
                        // arena slice is ever handed to layout or submit.
                        let n = &mut self.dom.nodes[i];
                        n.value = Str::EMPTY;
                        n.text = Str::EMPTY;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Intern the concatenated text of the descendants of `id` (the initial
    /// value of a `textarea` or of an `option` without a value attribute).
    /// A single newline directly after the opening tag is dropped, as HTML
    /// does for textarea/listing/pre content.
    fn collect_text(&mut self, id: u16) -> Str {
        let idx = id as usize;
        if idx >= self.dom.count {
            return Str::EMPTY;
        }
        // Fast path: a single text child already lives in the arena.
        let first = self.dom.nodes[idx].first;
        if first != NIL && (first as usize) < self.dom.count {
            let f = &self.dom.nodes[first as usize];
            if f.is_text && f.next == NIL {
                let mut s = f.text;
                let off = s.off as usize;
                if s.len > 0
                    && off < self.dom.text.len
                    && self.dom.text.buf[off] == b'\n'
                {
                    s.off = s.off.saturating_add(1);
                    s.len -= 1;
                }
                return s;
            }
        }
        let start = self.dom.text.len;
        if start >= TEXT_CAP {
            return Str::EMPTY;
        }
        let mut j = idx + 1;
        while j < self.dom.count {
            let (is_text, off, len) = {
                let n = &self.dom.nodes[j];
                (n.is_text, n.text.off as usize, n.text.len as usize)
            };
            if is_text && len > 0 && self.descends_from(j as u16, id) {
                let mut k = 0usize;
                while k < len {
                    let at = self.dom.text.len;
                    if at >= TEXT_CAP {
                        break;
                    }
                    let b = self.dom.text.buf[off + k];
                    self.dom.text.buf[at] = b;
                    self.dom.text.len = at + 1;
                    k += 1;
                }
            }
            j += 1;
        }
        if self.dom.text.len <= start {
            return Str::EMPTY;
        }
        let mut from = start;
        if self.dom.text.buf[from] == b'\n' {
            from += 1;
        }
        Str {
            off: from as u32,
            len: (self.dom.text.len - from) as u32,
        }
    }

    /// True when `node` is a strict descendant of `anc` (parent-chain walk).
    fn descends_from(&self, node: u16, anc: u16) -> bool {
        let mut cur = node;
        let mut guard = 0u32;
        while cur != NIL && guard < 256 {
            guard += 1;
            if (cur as usize) >= self.dom.count {
                return false;
            }
            let p = self.dom.nodes[cur as usize].parent;
            if p == anc {
                return true;
            }
            if p == NIL {
                return false;
            }
            cur = p;
        }
        false
    }

    fn intern_value(&mut self, s: usize, e: usize) -> Str {
        let src = self.src;
        let (s, e) = trim_range(src, s, e);
        if e <= s {
            return Str::EMPTY;
        }
        self.intern_decoded(s, e)
    }

    /// Intern `src[s..e]` with character references decoded.
    fn intern_decoded(&mut self, s: usize, e: usize) -> Str {
        let src = self.src;
        let start = self.dom.text.len;
        if start >= TEXT_CAP || e <= s {
            return Str::EMPTY;
        }
        let avail = TEXT_CAP - start;
        let raw = &src[s..e];
        if raw.len() > avail {
            return Str::EMPTY;
        }
        if !raw.contains(&b'&') && raw.iter().all(|b| *b < 0x80) {
            return self.dom.intern(raw);
        }
        let mut n = 0usize;
        let mut j = 0usize;
        while j < raw.len() {
            let b = raw[j];
            if b == b'&' {
                let mut tmp = [0u8; 8];
                if let Some((m, used)) = decode_entity(raw, j, &mut tmp) {
                    let mut k = 0usize;
                    while k < m {
                        n = self.put_byte(start, n, tmp[k]);
                        k += 1;
                    }
                    j += used;
                    continue;
                }
            }
            if b < 0x80 {
                n = self.put_byte(start, n, b);
                j += 1;
                continue;
            }
            // Raw UTF-8 (a page's own curly quotes, non-breaking spaces, ...)
            // goes through the same policy as character references: keep what
            // the fonts can draw, otherwise approximate in ASCII. Without this
            // a typographic apostrophe is drawn from the CJK fallback and its
            // full-width advance reads as a stray space.
            let (cp, used) = utf8_decode(&raw[j..]);
            let mut tmp = [0u8; 8];
            let m = push_cp(cp, &mut tmp);
            let mut k = 0usize;
            while k < m {
                n = self.put_byte(start, n, tmp[k]);
                k += 1;
            }
            j += used;
        }
        if n == 0 {
            return Str::EMPTY;
        }
        self.dom.text.len = start + n;
        Str {
            off: start as u32,
            len: n as u32,
        }
    }
}

// ---------------------------------------------------------------------------
// Name classification
// ---------------------------------------------------------------------------

fn tag_for_name(name: &[u8]) -> Tag {
    if name.eq_ignore_ascii_case(b"strike") {
        return Tag::S;
    }
    // `<template>` contents are never rendered; share the hidden `None` tag.
    if name.eq_ignore_ascii_case(b"template") {
        return Tag::None;
    }
    Tag::parse(name)
}

fn is_head_tag(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::Title | Tag::Meta | Tag::Link | Tag::Style | Tag::Script | Tag::None
    )
}

fn is_head_name(name: &[u8]) -> bool {
    name.eq_ignore_ascii_case(b"base")
}

fn is_void(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::Br | Tag::Img | Tag::Hr | Tag::Input | Tag::Meta | Tag::Link
    )
}

fn is_void_name(n: &[u8]) -> bool {
    n.eq_ignore_ascii_case(b"area")
        || n.eq_ignore_ascii_case(b"base")
        || n.eq_ignore_ascii_case(b"br")
        || n.eq_ignore_ascii_case(b"col")
        || n.eq_ignore_ascii_case(b"embed")
        || n.eq_ignore_ascii_case(b"hr")
        || n.eq_ignore_ascii_case(b"img")
        || n.eq_ignore_ascii_case(b"input")
        || n.eq_ignore_ascii_case(b"link")
        || n.eq_ignore_ascii_case(b"meta")
        || n.eq_ignore_ascii_case(b"param")
        || n.eq_ignore_ascii_case(b"source")
        || n.eq_ignore_ascii_case(b"track")
        || n.eq_ignore_ascii_case(b"wbr")
}

/// Tags whose start closes an open `<p>`.
fn is_block_start(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::Div
            | Tag::P
            | Tag::H1
            | Tag::H2
            | Tag::H3
            | Tag::H4
            | Tag::H5
            | Tag::H6
            | Tag::Ul
            | Tag::Ol
            | Tag::Li
            | Tag::Dl
            | Tag::Dt
            | Tag::Dd
            | Tag::Pre
            | Tag::Blockquote
            | Tag::Hr
            | Tag::Table
            | Tag::Thead
            | Tag::Tbody
            | Tag::Tfoot
            | Tag::Caption
            | Tag::Tr
            | Tag::Td
            | Tag::Th
            | Tag::Form
            | Tag::Section
            | Tag::Article
            | Tag::Header
            | Tag::Footer
            | Tag::Main
            | Tag::Nav
            | Tag::Aside
            | Tag::Figure
            | Tag::Figcaption
            | Tag::Center
    )
}

/// Elements that stop an implied `</p>` search (a `p` inside them is not the
/// one the new block's start tag should close).
fn is_block_boundary(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::Div
            | Tag::Table
            | Tag::Thead
            | Tag::Tbody
            | Tag::Tfoot
            | Tag::Caption
            | Tag::Tr
            | Tag::Td
            | Tag::Th
            | Tag::Ul
            | Tag::Ol
            | Tag::Li
            | Tag::Dl
            | Tag::Dt
            | Tag::Dd
            | Tag::Pre
            | Tag::Blockquote
            | Tag::H1
            | Tag::H2
            | Tag::H3
            | Tag::H4
            | Tag::H5
            | Tag::H6
            | Tag::Form
            | Tag::Section
            | Tag::Article
            | Tag::Header
            | Tag::Footer
            | Tag::Main
            | Tag::Nav
            | Tag::Aside
            | Tag::Figure
            | Tag::Figcaption
            | Tag::Center
            | Tag::Hr
    )
}

fn block_display(tag: Tag) -> bool {
    matches!(
        tag.default_display(),
        Display::Block | Display::ListItem | Display::TableRow | Display::TableCell | Display::None
    )
}

// ---------------------------------------------------------------------------
// Attribute helpers
// ---------------------------------------------------------------------------

const A_ID: u32 = 1 << 0;
const A_CLASS: u32 = 1 << 1;
const A_STYLE: u32 = 1 << 2;
const A_HREF: u32 = 1 << 3;
const A_SRC: u32 = 1 << 4;
const A_ALT: u32 = 1 << 5;
const A_NAME: u32 = 1 << 6;
const A_VALUE: u32 = 1 << 7;
const A_TYPE: u32 = 1 << 8;
const A_WIDTH: u32 = 1 << 9;
const A_HEIGHT: u32 = 1 << 10;
const A_CHECKED: u32 = 1 << 11;
const A_BGCOLOR: u32 = 1 << 12;
const A_COLOR: u32 = 1 << 13;
const A_ALIGN: u32 = 1 << 14;
const A_BORDER: u32 = 1 << 15;
const A_CELLPAD: u32 = 1 << 16;
const A_CELLSPACE: u32 = 1 << 17;
const A_REL: u32 = 1 << 18;
const A_ACTION: u32 = 1 << 19;
const A_METHOD: u32 = 1 << 20;
const A_SELECTED: u32 = 1 << 21;
/// `hidden` (presence only) and `aria-hidden="true"` (value checked) mark the
/// node as not painted; css::compute turns the flag into `display: none`.
const A_HIDDEN: u32 = 1 << 22;
const A_ARIA_HIDDEN: u32 = 1 << 23;
/// `srcset`: the parser picks a candidate for the 440 px content viewport and
/// stores it in `Node.src`, exactly like a plain `src` attribute.
const A_SRCSET: u32 = 1 << 24;
/// `<td colspan>` / `<td rowspan>`: table geometry only, never a Style value.
const A_COLSPAN: u32 = 1 << 25;
const A_ROWSPAN: u32 = 1 << 26;
/// `<details open>`: presence only, layout collapses closed details.
const A_OPEN: u32 = 1 << 27;
/// `locator="..."`: site-builder grid placement (see `Node.locator`).
const A_LOCATOR: u32 = 1 << 28;

/// Set in `Node.flags` when `Node.src` came from `srcset` rather than `src`,
/// so a later `src` attribute still wins (source order independent).
const SRC_SET_FLAG: u8 = 1 << 6;

/// Logical content width the engine lays out for (see `css::MEDIA_VW`).
const SRCSET_VIEWPORT: i32 = 440;

/// True when `Node.kind` holds `name` (wrapper markers, `css`, ...).
fn kind_is(dom: &Dom, n: &Node, name: &[u8]) -> bool {
    !n.kind.is_empty() && dom.bytes(n.kind) == name
}

// ---------------------------------------------------------------------------
// srcset
// ---------------------------------------------------------------------------

/// Pick a candidate from a `srcset` value for the fixed content viewport.
/// Returns byte offsets of the URL inside `set`. Candidates are comma
/// separated; the URL is the part before the first whitespace and the optional
/// descriptor is `640w` (intrinsic width) or `2x` (density, scaled by the
/// viewport). The smallest candidate wide enough for the viewport wins,
/// otherwise the widest one - the same outcome a desktop browser picks.
fn srcset_pick(set: &[u8], target: i32) -> Option<(usize, usize)> {
    let mut best_ge: i32 = -1;
    let mut best_ge_s = 0usize;
    let mut best_ge_e = 0usize;
    let mut best_any: i32 = -1;
    let mut best_any_s = 0usize;
    let mut best_any_e = 0usize;
    let mut i = 0usize;
    while i < set.len() {
        while i < set.len() && (is_space_byte(set[i]) || set[i] == b',') {
            i += 1;
        }
        if i >= set.len() {
            break;
        }
        let us = i;
        while i < set.len() && !is_space_byte(set[i]) && set[i] != b',' {
            i += 1;
        }
        let ue = i;
        if ue <= us {
            break;
        }
        // Descriptor text up to the next comma (urls with commas are rare and
        // would be mis-split, which only costs fidelity, never correctness).
        let ds = i;
        let mut de = i;
        while de < set.len() && set[de] != b',' {
            de += 1;
        }
        let width = srcset_width(&set[ds..de], target);
        if width >= 0 {
            if width >= target {
                if best_ge < 0 || width < best_ge {
                    best_ge = width;
                    best_ge_s = us;
                    best_ge_e = ue;
                }
            } else if width > best_any {
                best_any = width;
                best_any_s = us;
                best_any_e = ue;
            }
        }
        i = de;
    }
    if best_ge >= 0 {
        Some((best_ge_s, best_ge_e))
    } else if best_any >= 0 {
        Some((best_any_s, best_any_e))
    } else {
        None
    }
}

/// Intrinsic width a srcset descriptor implies, in px; -1 when unusable.
fn srcset_width(desc: &[u8], target: i32) -> i32 {
    let mut i = 0usize;
    while i < desc.len() && is_space_byte(desc[i]) {
        i += 1;
    }
    if i >= desc.len() {
        // No descriptor: the candidate counts as 1x, i.e. the viewport width.
        return target;
    }
    let (h, used) = match parse_hundredths(&desc[i..]) {
        Some(v) => v,
        None => return -1,
    };
    let unit = if used < desc.len() - i {
        desc[i + used]
    } else {
        0
    };
    let w = match unit {
        b'w' => h / 100,
        b'x' => (h.saturating_mul(target)) / 10000,
        0 => h / 100,
        _ => return -1,
    };
    if w < 0 {
        -1
    } else {
        w
    }
}

/// Parse `123`, `12.5` or `.5` into hundredths; returns the value and the
/// number of bytes consumed. No signs, no exponents.
fn parse_hundredths(b: &[u8]) -> Option<(i32, usize)> {
    let mut i = 0usize;
    let mut v: i32 = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        if v < 100_000 {
            v = v * 10 + (b[i] - b'0') as i32;
        }
        i += 1;
    }
    let mut frac: i32 = 0;
    let mut scale: i32 = 1;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() && scale < 1000 {
            frac = frac * 10 + (b[i] - b'0') as i32;
            scale *= 10;
            i += 1;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == 0 || (i == 1 && b[0] == b'.') {
        return None;
    }
    Some(((v * 100).saturating_add(frac * 100 / scale), i))
}

/// Map an `<input type>` token to the `CTL_*` code layout/paint expects.
fn input_ctl(kind: &[u8]) -> u8 {
    if kind.eq_ignore_ascii_case(b"password") {
        CTL_PASSWORD as u8
    } else if kind.eq_ignore_ascii_case(b"submit") {
        CTL_SUBMIT as u8
    } else if kind.eq_ignore_ascii_case(b"button") {
        CTL_BUTTON as u8
    } else if kind.eq_ignore_ascii_case(b"checkbox") {
        CTL_CHECKBOX as u8
    } else if kind.eq_ignore_ascii_case(b"radio") {
        CTL_RADIO as u8
    } else if kind.eq_ignore_ascii_case(b"reset") {
        CTL_RESET as u8
    } else if kind.eq_ignore_ascii_case(b"hidden") {
        CTL_HIDDEN as u8
    } else {
        // file/image/search/tel/url/email/number/date and every unknown type
        // fall back to a plain text field: the engine has no pickers.
        CTL_TEXT as u8
    }
}

/// Map a `<button type>` token to its `CTL_*` code (missing/unknown = submit).
fn button_ctl(kind: &[u8]) -> u8 {
    if kind.eq_ignore_ascii_case(b"button") {
        CTL_BUTTON as u8
    } else if kind.eq_ignore_ascii_case(b"reset") {
        CTL_RESET as u8
    } else {
        CTL_SUBMIT as u8
    }
}

fn attr_bit(name: &[u8]) -> u32 {
    match name.len() {
        2 => {
            if name.eq_ignore_ascii_case(b"id") {
                A_ID
            } else {
                0
            }
        }
        3 => {
            if name.eq_ignore_ascii_case(b"alt") {
                A_ALT
            } else if name.eq_ignore_ascii_case(b"src") {
                A_SRC
            } else if name.eq_ignore_ascii_case(b"rel") {
                A_REL
            } else {
                0
            }
        }
        4 => {
            if name.eq_ignore_ascii_case(b"href") {
                A_HREF
            } else if name.eq_ignore_ascii_case(b"name") {
                A_NAME
            } else if name.eq_ignore_ascii_case(b"type") {
                A_TYPE
            } else if name.eq_ignore_ascii_case(b"open") {
                A_OPEN
            } else {
                0
            }
        }
        5 => {
            if name.eq_ignore_ascii_case(b"class") {
                A_CLASS
            } else if name.eq_ignore_ascii_case(b"style") {
                A_STYLE
            } else if name.eq_ignore_ascii_case(b"value") {
                A_VALUE
            } else if name.eq_ignore_ascii_case(b"width") {
                A_WIDTH
            } else if name.eq_ignore_ascii_case(b"align") {
                A_ALIGN
            } else if name.eq_ignore_ascii_case(b"color") {
                A_COLOR
            } else {
                0
            }
        }
        6 => {
            if name.eq_ignore_ascii_case(b"height") {
                A_HEIGHT
            } else if name.eq_ignore_ascii_case(b"border") {
                A_BORDER
            } else if name.eq_ignore_ascii_case(b"action") {
                A_ACTION
            } else if name.eq_ignore_ascii_case(b"method") {
                A_METHOD
            } else if name.eq_ignore_ascii_case(b"hidden") {
                A_HIDDEN
            } else if name.eq_ignore_ascii_case(b"srcset") {
                A_SRCSET
            } else {
                0
            }
        }
        7 => {
            if name.eq_ignore_ascii_case(b"checked") {
                A_CHECKED
            } else if name.eq_ignore_ascii_case(b"bgcolor") {
                A_BGCOLOR
            } else if name.eq_ignore_ascii_case(b"colspan") {
                A_COLSPAN
            } else if name.eq_ignore_ascii_case(b"rowspan") {
                A_ROWSPAN
            } else if name.eq_ignore_ascii_case(b"locator") {
                A_LOCATOR
            } else {
                0
            }
        }
        8 => {
            if name.eq_ignore_ascii_case(b"selected") {
                A_SELECTED
            } else {
                0
            }
        }
        11 => {
            if name.eq_ignore_ascii_case(b"cellpadding") {
                A_CELLPAD
            } else if name.eq_ignore_ascii_case(b"cellspacing") {
                A_CELLSPACE
            } else if name.eq_ignore_ascii_case(b"aria-hidden") {
                A_ARIA_HIDDEN
            } else {
                0
            }
        }
        _ => 0,
    }
}

fn parse_dim(b: &[u8]) -> i16 {
    let mut v: i32 = 0;
    let mut any = false;
    let mut k = 0usize;
    while k < b.len() {
        let c = b[k];
        if c.is_ascii_digit() {
            any = true;
            v = v.saturating_mul(10).saturating_add((c - b'0') as i32);
            if v > 4096 {
                v = 4096;
            }
        } else if c == b'%' {
            return 0;
        } else if c == b' ' || c == b'\t' {
            // ignore
        } else {
            break;
        }
        k += 1;
    }
    if any {
        v as i16
    } else {
        0
    }
}

/// Parse `"85%"` (or `"85"`) into a percentage; 0 when there is no number.
fn parse_pct(b: &[u8]) -> u8 {
    let mut v: i32 = 0;
    let mut any = false;
    let mut k = 0usize;
    while k < b.len() {
        let c = b[k];
        if c.is_ascii_digit() {
            any = true;
            v = (v * 10 + (c - b'0') as i32).min(1000);
        } else if c == b' ' || c == b'\t' || c == b'%' {
            // ignore
        } else {
            break;
        }
        k += 1;
    }
    if any {
        v.min(255) as u8
    } else {
        0
    }
}

/// Legacy colour attributes: `#rgb`, `#rrggbb`, `rgb(r,g,b)` and the sixteen
/// HTML 4 colour names. Returns `0x00RRGGBB`.
fn parse_color(b: &[u8]) -> Option<u32> {
    let mut t = b;
    while let Some((first, rest)) = t.split_first() {
        if *first == b' ' || *first == b'\t' || *first == b'#' {
            t = rest;
        } else {
            break;
        }
    }
    if t.is_empty() {
        return None;
    }
    let hex = |c: u8| -> Option<u32> {
        match c {
            b'0'..=b'9' => Some((c - b'0') as u32),
            b'a'..=b'f' => Some((c - b'a' + 10) as u32),
            b'A'..=b'F' => Some((c - b'A' + 10) as u32),
            _ => None,
        }
    };
    if t[0].is_ascii_digit() || hex(t[0]).is_some() {
        // Hex triples / sextuples.
        if t.len() >= 6 {
            if let (Some(a), Some(b2), Some(c), Some(d), Some(e), Some(f)) = (
                hex(t[0]),
                hex(t[1]),
                hex(t[2]),
                hex(t[3]),
                hex(t[4]),
                hex(t[5]),
            ) {
                return Some((a << 20) | (b2 << 16) | (c << 12) | (d << 8) | (e << 4) | f);
            }
        }
        if t.len() >= 3 {
            if let (Some(a), Some(b2), Some(c)) = (hex(t[0]), hex(t[1]), hex(t[2])) {
                return Some((a * 17) << 16 | (b2 * 17) << 8 | (c * 17));
            }
        }
        return None;
    }
    const NAMES: [(&[u8], u32); 16] = [
        (b"black", 0x000000),
        (b"silver", 0xc0c0c0),
        (b"gray", 0x808080),
        (b"grey", 0x808080),
        (b"white", 0xffffff),
        (b"maroon", 0x800000),
        (b"red", 0xff0000),
        (b"purple", 0x800080),
        (b"fuchsia", 0xff00ff),
        (b"green", 0x008000),
        (b"lime", 0x00ff00),
        (b"olive", 0x808000),
        (b"yellow", 0xffff00),
        (b"navy", 0x000080),
        (b"blue", 0x0000ff),
        (b"teal", 0x008080),
    ];
    let mut k = 0usize;
    while k < NAMES.len() {
        if t.eq_ignore_ascii_case(NAMES[k].0) {
            return Some(NAMES[k].1);
        }
        k += 1;
    }
    if t.eq_ignore_ascii_case(b"aqua") {
        return Some(0x00ffff);
    }
    if t.eq_ignore_ascii_case(b"orange") {
        return Some(0xffa500);
    }
    None
}

// ---------------------------------------------------------------------------
// Byte helpers
// ---------------------------------------------------------------------------

fn is_name_start(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

fn is_space_byte(b: u8) -> bool {
    b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' || b == 0x0c
}

fn only_space(raw: &[u8]) -> bool {
    let mut k = 0usize;
    while k < raw.len() {
        if !is_space_byte(raw[k]) {
            return false;
        }
        k += 1;
    }
    true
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

/// Find `</name ...>` starting at `from`. Returns `(content_end, resume_at)`;
/// when the end tag is missing the whole remaining input is the content.
fn find_raw_end(src: &[u8], from: usize, name: &[u8]) -> (usize, usize) {
    let nl = name.len();
    let mut i = from;
    while i + 2 + nl <= src.len() {
        if src[i] == b'<' && src[i + 1] == b'/' && src[i + 2..i + 2 + nl].eq_ignore_ascii_case(name) {
            let j = i + 2 + nl;
            if j >= src.len() || is_space_byte(src[j]) || src[j] == b'>' || src[j] == b'/' {
                let mut k = j;
                while k < src.len() && src[k] != b'>' {
                    k += 1;
                }
                let after = if k < src.len() { k + 1 } else { src.len() };
                return (i, after);
            }
        }
        i += 1;
    }
    (src.len(), src.len())
}

/// Decode one UTF-8 sequence at the head of `bytes`.
///
/// Returns `(code point, bytes consumed)`. A malformed lead byte consumes one
/// byte and decodes to U+FFFD, so callers can keep scanning.
fn utf8_decode(bytes: &[u8]) -> (u32, usize) {
    let b0 = bytes[0];
    if b0 < 0x80 {
        return (b0 as u32, 1);
    }
    let (need, mut cp) = if b0 & 0xe0 == 0xc0 {
        (1usize, (b0 & 0x1f) as u32)
    } else if b0 & 0xf0 == 0xe0 {
        (2, (b0 & 0x0f) as u32)
    } else if b0 & 0xf8 == 0xf0 {
        (3, (b0 & 0x07) as u32)
    } else {
        return (0xfffd, 1);
    };
    if bytes.len() < need + 1 {
        return (0xfffd, 1);
    }
    let mut i = 1usize;
    while i <= need {
        let b = bytes[i];
        if b & 0xc0 != 0x80 {
            return (0xfffd, 1);
        }
        cp = (cp << 6) | (b & 0x3f) as u32;
        i += 1;
    }
    (cp, need + 1)
}

fn utf8_encode(cp: u32, out: &mut [u8; 4]) -> usize {
    if cp < 0x80 {
        out[0] = cp as u8;
        1
    } else if cp < 0x800 {
        out[0] = 0xc0 | ((cp >> 6) as u8);
        out[1] = 0x80 | ((cp & 0x3f) as u8);
        2
    } else if cp < 0x10000 {
        out[0] = 0xe0 | ((cp >> 12) as u8);
        out[1] = 0x80 | (((cp >> 6) & 0x3f) as u8);
        out[2] = 0x80 | ((cp & 0x3f) as u8);
        3
    } else {
        out[0] = 0xf0 | ((cp >> 18) as u8);
        out[1] = 0x80 | (((cp >> 12) & 0x3f) as u8);
        out[2] = 0x80 | (((cp >> 6) & 0x3f) as u8);
        out[3] = 0x80 | ((cp & 0x3f) as u8);
        4
    }
}

/// Decode one character reference at `amp` (which must point at `&`).
///
/// Writes the replacement bytes into `out` and returns `(written, consumed)`.
/// Code points the active UI font cannot draw are replaced with a short ASCII
/// approximation: an ugly glyph is far better than text that silently
/// disappears. Unknown *named* references return `None`, so the caller keeps
/// the literal `&name;` source text instead of dropping it.
fn decode_entity(raw: &[u8], amp: usize, out: &mut [u8; 8]) -> Option<(usize, usize)> {
    let mut j = amp + 1;
    if j >= raw.len() {
        return None;
    }
    if raw[j] == b'#' {
        j += 1;
        let hex = j < raw.len() && (raw[j] == b'x' || raw[j] == b'X');
        if hex {
            j += 1;
        }
        let ds = j;
        let max = if hex { 6 } else { 7 };
        while j < raw.len() && j - ds < max {
            let ok = if hex {
                raw[j].is_ascii_hexdigit()
            } else {
                raw[j].is_ascii_digit()
            };
            if !ok {
                break;
            }
            j += 1;
        }
        if j == ds || j >= raw.len() || raw[j] != b';' {
            return None;
        }
        let mut v: u32 = 0;
        let mut k = ds;
        while k < j {
            let d = match raw[k] {
                b'0'..=b'9' => (raw[k] - b'0') as u32,
                b'a'..=b'f' => (raw[k] - b'a' + 10) as u32,
                b'A'..=b'F' => (raw[k] - b'A' + 10) as u32,
                _ => return None,
            };
            let base = if hex { 16 } else { 10 };
            v = v.saturating_mul(base).saturating_add(d);
            if v > 0x10ffff {
                v = 0x10ffff;
            }
            k += 1;
        }
        let cp = if v == 0 || (0xd800..=0xdfff).contains(&v) {
            0xfffd
        } else {
            v
        };
        return Some((push_cp(cp, out), j + 1 - amp));
    }
    let ns = j;
    while j < raw.len() && j - ns < 32 && raw[j].is_ascii_alphanumeric() {
        j += 1;
    }
    if j >= raw.len() || raw[j] != b';' {
        return None;
    }
    let name = &raw[ns..j];
    let cp = match name {
        b"amp" | b"AMP" => 0x26,
        b"lt" | b"LT" => 0x3c,
        b"gt" | b"GT" => 0x3e,
        b"quot" | b"QUOT" => 0x22,
        b"apos" => 0x27,
        // The bitmap fonts have no U+00A0 glyph; a normal space is closer.
        b"nbsp" => 0x20,
        b"ensp" | b"emsp" | b"thinsp" => 0x20,
        b"shy" => 0xad,
        b"zwsp" => 0x200b,
        b"zwnj" => 0x200c,
        b"zwj" => 0x200d,
        b"copy" | b"COPY" => 0xa9,
        b"reg" | b"REG" => 0xae,
        b"trade" => 0x2122,
        b"hellip" => 0x2026,
        b"mdash" => 0x2014,
        b"ndash" => 0x2013,
        b"laquo" => 0xab,
        b"raquo" => 0xbb,
        b"ldquo" => 0x201c,
        b"rdquo" => 0x201d,
        b"lsquo" => 0x2018,
        b"rsquo" => 0x2019,
        b"middot" => 0xb7,
        b"bull" => 0x2022,
        b"dagger" => 0x2020,
        b"Dagger" => 0x2021,
        b"prime" => 0x2032,
        b"Prime" => 0x2033,
        b"deg" => 0xb0,
        b"times" => 0xd7,
        b"divide" => 0xf7,
        b"minus" => 0x2212,
        b"euro" => 0x20ac,
        b"pound" => 0xa3,
        b"yen" => 0xa5,
        b"cent" => 0xa2,
        b"sect" => 0xa7,
        b"para" => 0xb6,
        b"micro" => 0xb5,
        // Latin-1 letters: the ASCII atlas has no accented glyphs, so push_cp
        // strips the accent ("cafe" renders as "cafe").
        b"Agrave" => 0xc0,
        b"Aacute" => 0xc1,
        b"Acirc" => 0xc2,
        b"Atilde" => 0xc3,
        b"Auml" => 0xc4,
        b"Aring" => 0xc5,
        b"AElig" => 0xc6,
        b"Ccedil" => 0xc7,
        b"Egrave" => 0xc8,
        b"Eacute" => 0xc9,
        b"Ecirc" => 0xca,
        b"Euml" => 0xcb,
        b"Igrave" => 0xcc,
        b"Iacute" => 0xcd,
        b"Icirc" => 0xce,
        b"Iuml" => 0xcf,
        b"ETH" => 0xd0,
        b"Ntilde" => 0xd1,
        b"Ograve" => 0xd2,
        b"Oacute" => 0xd3,
        b"Ocirc" => 0xd4,
        b"Otilde" => 0xd5,
        b"Ouml" => 0xd6,
        b"Oslash" => 0xd8,
        b"Ugrave" => 0xd9,
        b"Uacute" => 0xda,
        b"Ucirc" => 0xdb,
        b"Uuml" => 0xdc,
        b"Yacute" => 0xdd,
        b"THORN" => 0xde,
        b"szlig" => 0xdf,
        b"agrave" => 0xe0,
        b"aacute" => 0xe1,
        b"acirc" => 0xe2,
        b"atilde" => 0xe3,
        b"auml" => 0xe4,
        b"aring" => 0xe5,
        b"aelig" => 0xe6,
        b"ccedil" => 0xe7,
        b"egrave" => 0xe8,
        b"eacute" => 0xe9,
        b"ecirc" => 0xea,
        b"euml" => 0xeb,
        b"igrave" => 0xec,
        b"iacute" => 0xed,
        b"icirc" => 0xee,
        b"iuml" => 0xef,
        b"eth" => 0xf0,
        b"ntilde" => 0xf1,
        b"ograve" => 0xf2,
        b"oacute" => 0xf3,
        b"ocirc" => 0xf4,
        b"otilde" => 0xf5,
        b"ouml" => 0xf6,
        b"oslash" => 0xf8,
        b"ugrave" => 0xf9,
        b"uacute" => 0xfa,
        b"ucirc" => 0xfb,
        b"uuml" => 0xfc,
        b"yacute" => 0xfd,
        b"thorn" => 0xfe,
        b"yuml" => 0xff,
        b"OElig" => 0x152,
        b"oelig" => 0x153,
        b"Scaron" => 0x160,
        b"scaron" => 0x161,
        b"Yuml" => 0x178,
        b"fnof" => 0x192,
        b"plusmn" => 0xb1,
        b"frac12" => 0xbd,
        b"frac14" => 0xbc,
        b"frac34" => 0xbe,
        b"sup2" => 0xb2,
        b"sup3" => 0xb3,
        b"larr" => 0x2190,
        b"rarr" => 0x2192,
        b"uarr" => 0x2191,
        b"darr" => 0x2193,
        b"harr" => 0x2194,
        b"infin" => 0x221e,
        b"ne" => 0x2260,
        b"le" => 0x2264,
        b"ge" => 0x2265,
        b"asymp" => 0x2248,
        b"alpha" => 0x3b1,
        b"beta" => 0x3b2,
        b"gamma" => 0x3b3,
        b"delta" => 0x3b4,
        b"mu" => 0x3bc,
        b"pi" => 0x3c0,
        b"sigma" => 0x3c3,
        b"omega" => 0x3c9,
        _ => return None,
    };
    Some((push_cp(cp, out), j + 1 - amp))
}

/// Encode `cp` for the text arena, approximating anything the fonts cannot
/// draw. Returns how many bytes were written to `out`.
/// `true` when any live font can draw `cp` (the UI font or the CJK fallback).
fn has_glyph(cp: u32) -> bool {
    if crate::theme::ui_font().glyph_for(cp).is_some() {
        return true;
    }
    match crate::font_store::cjk() {
        Some(f) => f.glyph_for(cp).is_some(),
        None => false,
    }
}

/// Encode `cp` into `out`, falling back to a visible ASCII approximation only
/// when no live font has a glyph for it. Shared with `css::push_content_text`.
pub(crate) fn push_cp(cp: u32, out: &mut [u8; 8]) -> usize {
    if cp < 0x80 {
        out[0] = cp as u8;
        return 1;
    }
    // Keep anything a live font can draw: the active UI font first, then the
    // bundled CJK fallback atlas (paint already falls back per character).
    // Codepoints in the CJK / typographic ranges are also kept without a glyph
    // probe: the atlas covers ideographs, kana and fullwidth forms, and losing
    // real text is far worse than a missing glyph. Codepoints no font has
    // (emoji, rare symbols) take the visible approximation below instead.
    if has_glyph(cp) || (0x3000..=0xffef).contains(&cp) {
        let mut tmp = [0u8; 4];
        let m = utf8_encode(cp, &mut tmp);
        out[..m].copy_from_slice(&tmp[..m]);
        return m;
    }
    let rep: &[u8] = match cp {
        0xa0 => b" ",
        0xa2 => b"c",
        0xa3 => b"GBP",
        0xa5 => b"JPY",
        0xa9 => b"(c)",
        0xab => b"<<",
        0xad | 0x200b | 0x200c | 0x200d => b"",
        0xae => b"(R)",
        0xb0 => b"o",
        0xb1 => b"+/-",
        0xb2 => b"2",
        0xb3 => b"3",
        0xb6 => b"P",
        0xb5 => b"u",
        0xb7 => b".",
        0xbb => b">>",
        0xbc => b"1/4",
        0xbd => b"1/2",
        0xbe => b"3/4",
        0xd7 => b"x",
        0xf7 => b"/",
        0x2013 => b"-",
        0x2014 => b"--",
        0x2018 | 0x2019 => b"'",
        0x201c | 0x201d => b"\"",
        0x2020 => b"+",
        0x2021 => b"++",
        0x2022 => b"*",
        0x2026 => b"...",
        0x2032 => b"'",
        0x2033 => b"''",
        0x20ac => b"EUR",
        0x2122 => b"(TM)",
        0x2190 => b"<-",
        0x2191 => b"^",
        0x2192 => b"->",
        0x2193 => b"v",
        0x2194 => b"<->",
        0x221e => b"inf",
        0x2248 => b"~",
        0x2260 => b"!=",
        0x2264 => b"<=",
        0x2265 => b">=",
        0x2212 => b"-",
        0x3b1 => b"alpha",
        0x3b2 => b"beta",
        0x3b3 => b"gamma",
        0x3b4 => b"delta",
        0x3bc => b"mu",
        0x3c0 => b"pi",
        0x3c3 => b"sigma",
        0x3c9 => b"omega",
        _ => match fold_latin(cp) {
            Some(r) => r,
            None => b"?",
        },
    };
    let n = rep.len().min(out.len());
    out[..n].copy_from_slice(&rep[..n]);
    n
}

/// Latin-1 / Latin Extended-A fallback: strip the accent instead of printing
/// `?`, so "cafe" stays readable as "cafe" on an ASCII atlas.
fn fold_latin(cp: u32) -> Option<&'static [u8]> {
    let r: &'static [u8] = match cp {
        0xc0..=0xc5 | 0xe0..=0xe5 => b"a",
        0xc6 | 0xe6 => b"ae",
        0xc7 | 0xe7 => b"c",
        0xc8..=0xcb | 0xe8..=0xeb => b"e",
        0xcc..=0xcf | 0xec..=0xef => b"i",
        0xd0 | 0xf0 => b"d",
        0xd1 | 0xf1 => b"n",
        0xd2..=0xd6 | 0xd8 | 0xf2..=0xf6 | 0xf8 => b"o",
        0xd9..=0xdc | 0xf9..=0xfc => b"u",
        0xdd | 0xfd | 0xff => b"y",
        0xde | 0xfe => b"th",
        0xdf => b"ss",
        0x100..=0x105 => b"a",
        0x106..=0x10d => b"c",
        0x10e..=0x111 => b"d",
        0x112..=0x11b => b"e",
        0x11c..=0x123 => b"g",
        0x124..=0x127 => b"h",
        0x128..=0x131 => b"i",
        0x134..=0x135 => b"j",
        0x136..=0x137 => b"k",
        0x139..=0x13a => b"l",
        0x13d..=0x13e => b"l",
        0x141..=0x142 => b"l",
        0x143..=0x148 => b"n",
        0x14c..=0x151 => b"o",
        0x152 | 0x153 => b"oe",
        0x154..=0x159 => b"r",
        0x15a..=0x161 => b"s",
        0x162..=0x167 => b"t",
        0x168..=0x173 => b"u",
        0x174..=0x175 => b"w",
        0x176..=0x178 => b"y",
        0x179..=0x17e => b"z",
        _ => return None,
    };
    Some(r)
}

/// Kept so the unused-import lint stays quiet if `Node` ever stops being used
/// indirectly through `Dom::nodes`.
#[allow(dead_code)]
fn _node_is_used(n: &Node) -> bool {
    n.is_text
}