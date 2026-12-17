//! HTML forms: collect a form's successful controls and build the navigation
//! request a submit would produce.
//!
//! This module owns no state and touches no network: a shell turns a tap into a
//! document node (`Engine::node_at`), calls [`submit_from_node`], and then
//! feeds the returned [`FormSubmit`] through its normal navigation path. When
//! [`FormSubmit::is_post`] is true the caller must send `body` with
//! `Content-Type: application/x-www-form-urlencoded`; otherwise the URL
//! already carries the query string and a plain GET is enough.
//!
//! Supported rules (a deliberate subset, documented in `docs/web-engine.md`):
//! - controls: `input` (text/password/hidden/checkbox/radio/submit),
//!   `textarea`, `select`/`option`, `button` (submit);
//! - submission is triggered by a click on a submit button/input or by Enter
//!   in a single-line text input (the caller passes the focused node on Enter;
//!   there is no keyboard model in this module);
//! - the submitter's own name/value pair is included only for the control that
//!   triggered the submit, as in a browser;
//! - values are percent-encoded with everything outside `A-Za-z0-9-._~`
//!   escaped, spaces included (no `+` rewriting);
//! - `enctype` is ignored: everything is `application/x-www-form-urlencoded`.
//! Not supported: file uploads, `image` submits, `formaction`/`formmethod`
//! overrides, `disabled`/`readonly` filtering (those bits are not retained by
//! the parser yet), multiple `select`.

use super::engine::resolve_url;
use super::{Str, Tag, CTL_CHECKBOX, CTL_HIDDEN, CTL_PASSWORD, CTL_RADIO, CTL_SUBMIT, CTL_TEXT,
            CTL_TEXTAREA, NIL};
use super::Dom;

/// Longest navigation URL a submit may produce.
pub const MAX_FORM_URL: usize = 1024;
/// Longest POST body; a form with more fields is truncated, never overflows.
pub const MAX_FORM_BODY: usize = 4096;

/// A ready-to-navigate form submission.
///
/// For a GET the pairs are already appended to `url`; for a POST they are in
/// `body`. The struct is returned by value (a few KiB) and is only built on a
/// click/Enter, never per frame.
pub struct FormSubmit {
    pub url: [u8; MAX_FORM_URL],
    pub url_len: usize,
    pub body: [u8; MAX_FORM_BODY],
    pub body_len: usize,
    /// 0 = GET, 1 = POST (`<form method>`).
    pub method: u8,
}

impl FormSubmit {
    pub fn empty() -> FormSubmit {
        FormSubmit {
            url: [0; MAX_FORM_URL],
            url_len: 0,
            body: [0; MAX_FORM_BODY],
            body_len: 0,
            method: 0,
        }
    }

    pub fn url(&self) -> &[u8] {
        &self.url[..self.url_len.min(MAX_FORM_URL)]
    }

    pub fn body(&self) -> &[u8] {
        &self.body[..self.body_len.min(MAX_FORM_BODY)]
    }

    pub fn is_post(&self) -> bool {
        self.method != 0
    }
}

/// Number of `<form>` elements in the document.
pub fn count(dom: &Dom) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i < dom.count && i < super::MAX_NODES {
        if dom.node(i as u16).tag == Tag::Form && !dom.node(i as u16).is_text {
            n += 1;
        }
        i += 1;
    }
    n
}

/// Node id of the `index`-th `<form>` in document order, `NIL` when absent.
pub fn form_node(dom: &Dom, index: usize) -> u16 {
    let mut seen = 0usize;
    let mut i = 0usize;
    while i < dom.count && i < super::MAX_NODES {
        let n = dom.node(i as u16);
        if n.tag == Tag::Form && !n.is_text {
            if seen == index {
                return i as u16;
            }
            seen += 1;
        }
        i += 1;
    }
    NIL
}

/// Nearest enclosing `<form>` of `node` (including `node` itself is NOT
/// considered: a form is never its own control), `NIL` when none.
fn enclosing_form(dom: &Dom, node: u16) -> u16 {
    let mut cur = node;
    let mut steps = 0u8;
    while cur != NIL && steps < 128 {
        let n = dom.node(cur);
        if n.tag == Tag::Form && !n.is_text {
            return cur;
        }
        cur = n.parent;
        steps += 1;
    }
    NIL
}

fn control_kind(dom: &Dom, node: u16) -> u8 {
    let n = dom.node(node);
    if n.is_text {
        return 0;
    }
    match n.tag {
        Tag::Input | Tag::Button | Tag::Select | Tag::Textarea => n.ctl,
        _ => 0,
    }
}

fn is_submit_control(dom: &Dom, node: u16) -> bool {
    control_kind(dom, node) == CTL_SUBMIT as u8
}

fn is_text_input(dom: &Dom, node: u16) -> bool {
    let k = control_kind(dom, node);
    k == CTL_TEXT as u8 || k == CTL_PASSWORD as u8
}

/// First submit control of the form in tree order, `NIL` when there is none
/// (implicit submission still works: the fields are submitted without a
/// submitter pair).
fn default_submitter(dom: &Dom, form: u16) -> u16 {
    let mut stack = [0u16; 64];
    let mut top = 0usize;
    let mut cur = dom.node(form).first;
    while cur != NIL || top > 0 {
        if cur == NIL {
            top -= 1;
            cur = dom.node(stack[top]).next;
            continue;
        }
        let n = dom.node(cur);
        if n.tag == Tag::Form && cur != form {
            // A nested form is its own scope; skip it.
            cur = n.next;
            continue;
        }
        if is_submit_control(dom, cur) {
            return cur;
        }
        if n.first != NIL {
            if top < stack.len() {
                stack[top] = cur;
                top += 1;
            }
            cur = n.first;
        } else {
            cur = n.next;
        }
    }
    NIL
}

/// Turn a click on `node` into a submission, if the node is a submit control
/// inside a form. A plain text input does not submit on click; use
/// [`enter_from_node`] for the Enter key. Returns `None` for anything else and
/// for a form-less control.
pub fn submit_from_node(dom: &Dom, page_url: &[u8], node: u16) -> Option<FormSubmit> {
    if node == NIL || (node as usize) >= dom.count {
        return None;
    }
    let form = enclosing_form(dom, node);
    if form == NIL {
        return None;
    }
    if is_submit_control(dom, node) {
        return submit_form(dom, page_url, form, node);
    }
    None
}

/// Like [`submit_from_node`] but only for Enter in a single-line text input
/// (a click on a text field alone must not submit).
pub fn enter_from_node(dom: &Dom, page_url: &[u8], node: u16) -> Option<FormSubmit> {
    if node == NIL || (node as usize) >= dom.count || !is_text_input(dom, node) {
        return None;
    }
    let form = enclosing_form(dom, node);
    if form == NIL {
        return None;
    }
    let sub = default_submitter(dom, form);
    submit_form(dom, page_url, form, sub)
}

/// Build the submission for `form`, using `submitter` for the extra pair when
/// it is one of the form's submit controls (`NIL` = no submitter).
pub fn submit_form(dom: &Dom, page_url: &[u8], form: u16, submitter: u16) -> Option<FormSubmit> {
    if form == NIL || (form as usize) >= dom.count {
        return None;
    }
    if dom.node(form).tag != Tag::Form || dom.node(form).is_text {
        return None;
    }
    let mut out = FormSubmit::empty();
    out.method = dom.node(form).method;

    // 1. The encoded pairs, in tree order.
    let pairs = {
        let buf = &mut out.body;
        let mut w = Pairs {
            buf,
            len: 0,
            overflow: false,
        };
        collect_pairs(dom, form, submitter, &mut w);
        w.len
    };
    // GET keeps the body empty; POST keeps the bytes where they are.
    out.body_len = if out.is_post() { pairs } else { 0 };

    // 2. The target URL: resolve the action (or the document URL when empty).
    let action: Str = dom.node(form).href;
    let action_bytes = dom.bytes(action);
    let mut resolved = [0u8; 512];
    let mut n = 0usize;
    if !action_bytes.is_empty() {
        n = resolve_url(page_url, action_bytes, &mut resolved);
    }
    if n == 0 || action_bytes.is_empty() {
        n = page_url.len().min(resolved.len());
        resolved[..n].copy_from_slice(&page_url[..n]);
    }
    // A fragment never reaches the network.
    if let Some(h) = resolved[..n].iter().position(|&b| b == b'#') {
        n = h;
    }
    if out.is_post() {
        let m = n.min(MAX_FORM_URL);
        out.url[..m].copy_from_slice(&resolved[..m]);
        out.url_len = m;
        return Some(out);
    }
    // GET: drop any query the action carried, then append the pairs.
    if let Some(q) = resolved[..n].iter().position(|&b| b == b'?') {
        n = q;
    }
    let mut m = n.min(MAX_FORM_URL);
    out.url[..m].copy_from_slice(&resolved[..m]);
    if pairs > 0 {
        if m < MAX_FORM_URL {
            out.url[m] = b'?';
            m += 1;
        }
        let body = &out.body[..pairs];
        let take = body.len().min(MAX_FORM_URL - m);
        out.url[m..m + take].copy_from_slice(&body[..take]);
        m += take;
    }
    out.url_len = m;
    Some(out)
}

// ---------------------------------------------------------------------------
// Pair collection + percent encoding
// ---------------------------------------------------------------------------

struct Pairs<'a> {
    buf: &'a mut [u8],
    len: usize,
    overflow: bool,
}

impl<'a> Pairs<'a> {
    fn put(&mut self, b: u8) -> bool {
        if self.len >= self.buf.len() {
            self.overflow = true;
            return false;
        }
        self.buf[self.len] = b;
        self.len += 1;
        true
    }

    fn put_encoded(&mut self, bytes: &[u8]) {
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if is_unreserved(b) {
                if !self.put(b) {
                    return;
                }
            } else {
                let hi = hex_digit(b >> 4);
                let lo = hex_digit(b & 0x0F);
                if !self.put(b'%') || !self.put(hi) || !self.put(lo) {
                    return;
                }
            }
            i += 1;
        }
    }

    fn put_pair(&mut self, name: &[u8], value: &[u8]) {
        if name.is_empty() {
            return;
        }
        if self.overflow {
            return;
        }
        if self.len > 0 {
            if !self.put(b'&') {
                return;
            }
        }
        self.put_encoded(name);
        if !self.put(b'=') {
            return;
        }
        self.put_encoded(value);
    }
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_' || b == b'~'
}

fn hex_digit(v: u8) -> u8 {
    if v < 10 {
        b'0' + v
    } else {
        b'A' + (v - 10)
    }
}

/// Depth-first `node` across the form's subtree; `node` is the current node and
/// `w` receives pairs. Nested forms are skipped as a whole.
fn collect_pairs(dom: &Dom, form: u16, submitter: u16, w: &mut Pairs) {
    let mut stack = [0u16; 64];
    let mut top = 0usize;
    let mut cur = dom.node(form).first;
    while cur != NIL || top > 0 {
        if cur == NIL {
            top -= 1;
            cur = dom.node(stack[top]).next;
            continue;
        }
        let n = dom.node(cur);
        if n.tag == Tag::Form {
            cur = n.next;
            continue;
        }
        collect_control(dom, cur, submitter, w);
        if n.first != NIL {
            if top < stack.len() {
                stack[top] = cur;
                top += 1;
            }
            cur = n.first;
        } else {
            cur = n.next;
        }
    }
}

fn collect_control(dom: &Dom, node: u16, submitter: u16, w: &mut Pairs) {
    let n = dom.node(node);
    if n.is_text {
        return;
    }
    let name = dom.bytes(n.name);
    if name.is_empty() {
        return;
    }
    match n.tag {
        Tag::Input => match n.ctl {
            k if k == CTL_TEXT as u8 || k == CTL_PASSWORD as u8 || k == CTL_HIDDEN as u8
                || k == CTL_TEXTAREA as u8 =>
            {
                let value = dom.bytes(n.value);
                w.put_pair(name, value);
            }
            k if k == CTL_CHECKBOX as u8 || k == CTL_RADIO as u8 => {
                if n.checked {
                    let value = dom.bytes(n.value);
                    w.put_pair(name, if value.is_empty() { b"on" } else { value });
                }
            }
            k if k == CTL_SUBMIT as u8 => {
                if node == submitter {
                    let value = dom.bytes(n.value);
                    w.put_pair(name, if value.is_empty() { b"Submit" } else { value });
                }
            }
            _ => {}
        },
        Tag::Textarea => {
            let mut tbuf = [0u8; 256];
            let tl = text_content(dom, node, &mut tbuf);
            w.put_pair(name, &tbuf[..tl]);
        }
        Tag::Select => {
            let opt = selected_option(dom, node);
            if opt != NIL {
                let on = dom.node(opt);
                let value = dom.bytes(on.value);
                if !value.is_empty() {
                    w.put_pair(name, value);
                } else {
                    let mut tbuf = [0u8; 256];
                    let tl = text_content(dom, opt, &mut tbuf);
                    w.put_pair(name, trim_bytes(&tbuf[..tl]));
                }
            }
        }
        Tag::Button => {
            if node == submitter {
                let value = dom.bytes(n.value);
                if !value.is_empty() {
                    w.put_pair(name, value);
                } else {
                    let mut tbuf = [0u8; 256];
                    let tl = text_content(dom, node, &mut tbuf);
                    w.put_pair(name, trim_bytes(&tbuf[..tl]));
                }
            }
        }
        _ => {}
    }
}

fn trim_bytes(mut b: &[u8]) -> &[u8] {
    while let Some((&f, rest)) = b.split_first() {
        if f.is_ascii_whitespace() {
            b = rest;
        } else {
            break;
        }
    }
    while let Some((&l, rest)) = b.split_last() {
        if l.is_ascii_whitespace() {
            b = rest;
        } else {
            break;
        }
    }
    b
}

/// First selected `<option>` inside a `<select>`; the first option when the
/// markup selects none (browser behaviour for a single-select without a
/// `selected` attribute).
fn selected_option(dom: &Dom, select: u16) -> u16 {
    let mut first = NIL;
    let mut stack = [0u16; 32];
    let mut top = 0usize;
    let mut cur = dom.node(select).first;
    while cur != NIL || top > 0 {
        if cur == NIL {
            top -= 1;
            cur = dom.node(stack[top]).next;
            continue;
        }
        let n = dom.node(cur);
        if n.tag == Tag::Option {
            if first == NIL {
                first = cur;
            }
            if n.checked {
                return cur;
            }
            cur = n.next;
            continue;
        }
        if n.first != NIL {
            if top < stack.len() {
                stack[top] = cur;
                top += 1;
            }
            cur = n.first;
        } else {
            cur = n.next;
        }
    }
    first
}

/// Concatenate a subtree's text (used for `<textarea>` values and button
/// labels). Returns the byte count written into `out`.
pub fn text_content(dom: &Dom, node: u16, out: &mut [u8]) -> usize {
    let mut n = 0usize;
    let mut cur = dom.node(node).first;
    let mut steps = 0usize;
    while cur != NIL && steps < 512 {
        let nd = dom.node(cur);
        if nd.is_text {
            let t = dom.bytes(nd.text);
            let m = t.len().min(out.len().saturating_sub(n));
            out[n..n + m].copy_from_slice(&t[..m]);
            n += m;
        } else if nd.tag != Tag::Script && nd.tag != Tag::Style {
            // Depth-first into element children.
            if nd.first != NIL {
                cur = nd.first;
                steps += 1;
                continue;
            }
        }
        // Next sibling, climbing to the next sibling of an ancestor.
        loop {
            let nd2 = dom.node(cur);
            if nd2.next != NIL {
                cur = nd2.next;
                break;
            }
            let p = nd2.parent;
            if p == NIL || p == node {
                return n;
            }
            cur = p;
        }
        steps += 1;
    }
    n
}

/// Convenience for harnesses: parse-and-format a submission as
/// `METHOD url` plus, for POST, a second line with the body.
pub fn describe(f: &FormSubmit, out: &mut [u8]) -> usize {
    let mut n = 0usize;
    let method: &[u8] = if f.is_post() { b"POST " } else { b"GET " };
    for &b in method.iter().chain(f.url().iter()) {
        if n >= out.len() {
            return n;
        }
        out[n] = b;
        n += 1;
    }
    if f.is_post() {
        if n < out.len() {
            out[n] = b'\n';
            n += 1;
        }
        for &b in f.body().iter() {
            if n >= out.len() {
                return n;
            }
            out[n] = b;
            n += 1;
        }
    }
    n
}

