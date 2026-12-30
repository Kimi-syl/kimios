//! Shared native chat layer: message state, line-edited input, a streaming SSE
//! pump (OpenAI/llama-server style), and a reusable chat view. AI Studio uses
//! it for llama-server; the native OpenCode client will reuse the same state +
//! view with its own request/event format.

use libkimi as k;
use crate::draw::Screen;
use crate::theme::{ACCENT, ACCENT_DIM, MUTED, ON_ACCENT, SURFACE, SURFACE_HI, TEXT};

pub const MAX_MSGS: usize = 24;
pub const MSG_CAP: usize = 512;
pub const INPUT_CAP: usize = 200;

pub const ROLE_USER: u8 = 0;
pub const ROLE_AI: u8 = 1;
pub const ROLE_SYSTEM: u8 = 2;

#[derive(Clone, Copy)]
pub struct Msg {
    pub role: u8,
    pub text: [u8; MSG_CAP],
    pub len: usize,
}
pub const EMPTY_MSG: Msg = Msg { role: 0, text: [0; MSG_CAP], len: 0 };

pub struct Chat {
    pub msgs: [Msg; MAX_MSGS],
    pub msg_count: usize,
    pub input: [u8; INPUT_CAP],
    pub input_len: usize,
    pub partial: [u8; MSG_CAP],
    pub partial_len: usize,
    pub streaming: bool,
    pub net: Option<u64>,
    pub carry: [u8; 512],
    pub carry_len: usize,
    pub status: [u8; 64],
    pub status_len: usize,
}

impl Chat {
    pub fn new() -> Self {
        Self {
            msgs: [EMPTY_MSG; MAX_MSGS],
            msg_count: 0,
            input: [0; INPUT_CAP],
            input_len: 0,
            partial: [0; MSG_CAP],
            partial_len: 0,
            streaming: false,
            net: None,
            carry: [0; 512],
            carry_len: 0,
            status: [0; 64],
            status_len: 0,
        }
    }

    pub fn set_status(&mut self, s: &str) {
        let b = s.as_bytes();
        self.status_len = b.len().min(64);
        self.status[..self.status_len].copy_from_slice(&b[..self.status_len]);
    }

    pub fn push_msg(&mut self, role: u8, text: &[u8]) {
        if self.msg_count >= MAX_MSGS {
            for i in 2..MAX_MSGS {
                self.msgs[i - 2] = self.msgs[i];
            }
            self.msg_count = MAX_MSGS - 2;
        }
        let m = &mut self.msgs[self.msg_count];
        m.role = role;
        m.len = text.len().min(MSG_CAP);
        m.text[..m.len].copy_from_slice(&text[..m.len]);
        self.msg_count += 1;
    }

    /// Start a streaming reply on an already-connected socket.
    pub fn begin(&mut self, slot: u64) {
        self.net = Some(slot);
        self.streaming = true;
        self.partial_len = 0;
        self.carry_len = 0;
        self.set_status("Thinking...");
    }

    /// Drain the socket once (non-blocking-ish) and parse SSE deltas into the
    /// running assistant reply. Returns true when something changed.
    pub fn pump(&mut self) -> bool {
        let Some(slot) = self.net else {
            self.streaming = false;
            return false;
        };
        let mut buf = [0u8; 1024];
        let n = k::net_tcp_recv(slot, &mut buf, 12);
        if n == 0 {
            return false;
        }
        let done = feed_chunk(
            &buf[..n],
            &mut self.carry,
            &mut self.carry_len,
            &mut self.partial,
            &mut self.partial_len,
        );
        if done {
            let mut tmp = [0u8; MSG_CAP];
            let pl = self.partial_len.min(MSG_CAP);
            tmp[..pl].copy_from_slice(&self.partial[..pl]);
            self.push_msg(ROLE_AI, &tmp[..pl]);
            self.partial_len = 0;
            self.streaming = false;
            self.net = None;
            k::net_tcp_close(slot);
            self.set_status("Done");
        }
        true
    }

    /// Copy the current input line out and clear it (call on submit).
    pub fn take_input(&mut self, out: &mut [u8]) -> usize {
        let n = self.input_len.min(self.input.len()).min(out.len());
        out[..n].copy_from_slice(&self.input[..n]);
        self.input_len = 0;
        n
    }

    /// Cancel any in-flight stream.
    pub fn abort(&mut self) {
        if let Some(slot) = self.net {
            k::net_tcp_close(slot);
        }
        self.net = None;
        self.streaming = false;
    }
}

/// Line-edit a keystroke into the input buffer. Returns true on Enter (submit).
pub fn key(chat: &mut Chat, code: u16, shift: bool) -> bool {
    match crate::apps::key_event(code, shift) {
        Some((0, true)) => {
            chat.input_len = chat.input_len.saturating_sub(1);
            false
        }
        Some((b'\n', _)) => true,
        Some((byte, _)) => {
            if chat.input_len < chat.input.len() {
                chat.input[chat.input_len] = byte;
                chat.input_len += 1;
            }
            false
        }
        None => false,
    }
}

// ---- SSE parsing (OpenAI/llama: choices[].delta.content) -------------------

fn append(dst: &mut [u8], n: &mut usize, src: &[u8]) {
    let take = src.len().min(dst.len() - *n);
    dst[*n..*n + take].copy_from_slice(&src[..take]);
    *n += take;
}

pub fn parse_sse_line(line: &[u8], out: &mut [u8], out_len: &mut usize) -> bool {
    let data = if line.starts_with(b"data:") {
        let mut s = 5;
        while s < line.len() && line[s] == b' ' {
            s += 1;
        }
        &line[s..]
    } else {
        return false;
    };
    if data.starts_with(b"[DONE]") {
        return true;
    }
    let key = b"\"content\":\"";
    let mut i = 0;
    while i + key.len() <= data.len() {
        if &data[i..i + key.len()] == key {
            let mut j = i + key.len();
            while j < data.len() {
                let b = data[j];
                if b == b'"' {
                    break;
                }
                if b == b'\\' && j + 1 < data.len() {
                    let c = match data[j + 1] {
                        b'n' => b'\n',
                        b't' => b'\t',
                        b'r' => b'\r',
                        b'"' => b'"',
                        b'\\' => b'\\',
                        b'/' => b'/',
                        e => e,
                    };
                    if *out_len < out.len() {
                        out[*out_len] = c;
                        *out_len += 1;
                    }
                    j += 2;
                } else {
                    if *out_len < out.len() {
                        out[*out_len] = b;
                        *out_len += 1;
                    }
                    j += 1;
                }
            }
            return false;
        }
        i += 1;
    }
    false
}

pub fn feed_chunk(
    chunk: &[u8],
    carry: &mut [u8; 512],
    carry_len: &mut usize,
    out: &mut [u8],
    out_len: &mut usize,
) -> bool {
    let mut done = false;
    let mut start = 0usize;
    for i in 0..chunk.len() {
        if chunk[i] == b'\n' {
            let mut line = [0u8; 512];
            let mut ln = 0usize;
            append(&mut line, &mut ln, &carry[..*carry_len]);
            append(&mut line, &mut ln, &chunk[start..i]);
            *carry_len = 0;
            let end = if ln > 0 && line[ln - 1] == b'\r' { ln - 1 } else { ln };
            if parse_sse_line(&line[..end], out, out_len) {
                done = true;
            }
            start = i + 1;
        }
    }
    let rem = &chunk[start..];
    let take = rem.len().min(carry.len() - *carry_len);
    carry[*carry_len..*carry_len + take].copy_from_slice(&rem[..take]);
    *carry_len += take;
    done
}

// ---- reusable modern bubble view -------------------------------------------

/// Starter prompt chips shown in the empty state of AI Studio / Code mode.
pub const STARTERS_CHAT: [&str; 4] = [
    "Plan my day",
    "Summarize notes",
    "Explain a concept",
    "Write a short story",
];

pub const STARTERS_CODE: [&str; 4] = [
    "Explain this repo",
    "Find bugs in code",
    "Write a quick script",
    "Refactor a function",
];

/// Hit-test the 2x2 starter chips when the chat is empty.
pub fn starter_hit(top: i64, max_y: i64, osk: bool, point: (i64, i64)) -> Option<usize> {
    if osk || max_y - top < 210 {
        return None;
    }
    let cy = top + (max_y - top) / 2 + 24;
    for i in 0..4usize {
        let x = 24 + (i % 2) as i64 * 222;
        let y = cy + (i / 2) as i64 * 52;
        if (x..x + 210).contains(&point.0) && (y..y + 42).contains(&point.1) {
            return Some(i);
        }
    }
    None
}

/// Hit-test the Send button on the right side of the composer bar.
pub fn send_hit(max_y: i64, point: (i64, i64)) -> bool {
    let iy = max_y + 10;
    (404..458).contains(&point.0) && (iy..iy + 50).contains(&point.1)
}

/// Hit-test the composer input bar.
pub fn input_hit(max_y: i64, point: (i64, i64)) -> bool {
    let iy = max_y + 10;
    (20..404).contains(&point.0) && (iy..iy + 50).contains(&point.1)
}

fn wrap_lines(text: &str, max_px: i64, em: i64, out: &mut [(usize, usize); 16]) -> usize {
    let mut count = 0usize;
    let bytes = text.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() && count < out.len() {
        if bytes[start] == b'\n' {
            start += 1;
            continue;
        }
        let mut end = start;
        let mut last_space = 0usize;
        while end < bytes.len() && bytes[end] != b'\n' {
            let mut next = end + 1;
            while next < bytes.len() && !text.is_char_boundary(next) {
                next += 1;
            }
            if Screen::measure(&text[start..next], em) > max_px {
                break;
            }
            if bytes[end] == b' ' {
                last_space = end;
            }
            end = next;
        }
        if end < bytes.len() && bytes[end] != b'\n' && last_space > start {
            out[count] = (start, last_space);
            start = last_space + 1;
        } else {
            if end == start {
                let mut next = start + 1;
                while next < bytes.len() && !text.is_char_boundary(next) {
                    next += 1;
                }
                end = next;
            }
            out[count] = (start, end);
            start = if end < bytes.len() && bytes[end] == b'\n' { end + 1 } else { end };
        }
        count += 1;
    }
    count
}

fn draw_bubble(
    screen: &Screen,
    y: i64,
    role: u8,
    text: &str,
    streaming: bool,
    em: i64,
) -> i64 {
    let pad_x = 16i64;
    let pad_y = 11i64;
    let line_h = em + 6;
    let max_text_w = 326i64;
    let mut spans = [(0usize, 0usize); 16];
    let n = wrap_lines(text, max_text_w, em, &mut spans);
    let rows = n.max(1) as i64;
    let mut max_w = 0i64;
    for i in 0..n {
        let w = Screen::measure(&text[spans[i].0..spans[i].1], em);
        if w > max_w { max_w = w; }
    }
    if n == 0 && streaming {
        max_w = Screen::measure("Thinking...", em);
    }
    let bw = (max_w + pad_x * 2).clamp(64, 360);
    let bh = rows * line_h + pad_y * 2 - 4;
    let (bx, bg, fg) = match role {
        ROLE_USER => (screen.width() - 20 - bw, ACCENT(), ON_ACCENT()),
        ROLE_SYSTEM => ((screen.width() - bw) / 2, SURFACE_HI(), MUTED()),
        _ => (20, SURFACE(), TEXT()),
    };
    screen.round_rect(bx, y, bw, bh, 20, bg);
    if n == 0 && streaming {
        screen.label(bx + pad_x, y + pad_y, "Thinking...", em, MUTED());
    } else {
        for i in 0..n {
            screen.label(bx + pad_x, y + pad_y + i as i64 * line_h, &text[spans[i].0..spans[i].1], em, fg);
        }
    }
    if streaming {
        screen.circle(bx + bw - 14, y + bh - 12, 4, ACCENT());
    }
    bh
}

/// Render the message history as modern bubbles + polished empty state + rounded composer.
pub fn draw_body(screen: &Screen, chat: &Chat, top: i64, max_y: i64, osk: bool, hint: &str) {
    draw_body_titled(screen, chat, top, max_y, osk, "AI Studio", hint, &STARTERS_CHAT, "Message AI Studio...");
}

pub fn draw_body_titled(
    screen: &Screen,
    chat: &Chat,
    top: i64,
    max_y: i64,
    osk: bool,
    title: &str,
    hint: &str,
    starters: &[&str; 4],
    placeholder: &str,
) {
    let width = screen.width();
    let em = 16i64;
    let gap = 10i64;

    if chat.msg_count == 0 && !chat.streaming {
        let mid = top + (max_y - top) / 2;
        if !osk && max_y - top >= 210 {
            let cy = mid - 72;
            screen.square(cy, |sy| {
                screen.circle(width / 2, sy, 32, ACCENT_DIM());
                crate::icons::draw(screen, crate::icons::Icon::Chat, width / 2 - 16, sy - 16, 32, ACCENT());
            });
            screen.centered(width / 2, cy + 52, title, 22, TEXT());
            screen.centered(width / 2, cy + 78, hint, 15, MUTED());
            let chip_top = mid + 24;
            for i in 0..4usize {
                let x = 24 + (i % 2) as i64 * 222;
                let y = chip_top + (i / 2) as i64 * 52;
                screen.round_rect(x, y, 210, 42, 21, SURFACE());
                screen.centered(x + 105, y + 21, starters[i], 15, TEXT());
            }
        } else {
            screen.centered(width / 2, mid - 10, title, 20, TEXT());
            screen.centered(width / 2, mid + 18, hint, 14, MUTED());
        }
    } else {
        // Measure bubbles from bottom up so the newest messages stay anchored above the composer.
        let mut heights = [0i64; MAX_MSGS + 1];
        let mut total_n = chat.msg_count;
        for i in 0..chat.msg_count {
            let txt = crate::apps::slice_str(&chat.msgs[i].text[..chat.msgs[i].len]);
            let mut spans = [(0usize, 0usize); 16];
            let rows = wrap_lines(txt, 326, em, &mut spans).max(1) as i64;
            heights[i] = rows * (em + 6) + 18;
        }
        if chat.streaming {
            let txt = crate::apps::slice_str(&chat.partial[..chat.partial_len]);
            let mut spans = [(0usize, 0usize); 16];
            let rows = wrap_lines(txt, 326, em, &mut spans).max(1) as i64;
            heights[total_n] = rows * (em + 6) + 18;
            total_n += 1;
        }
        let mut start_idx = total_n;
        let mut used = 0i64;
        let avail = (max_y - top - 8).max(40);
        while start_idx > 0 {
            let h = heights[start_idx - 1] + if start_idx < total_n { gap } else { 0 };
            if used + h > avail && start_idx < total_n {
                break;
            }
            used += h;
            start_idx -= 1;
        }
        let mut y = top + 4;
        for i in start_idx..total_n {
            if i < chat.msg_count {
                let m = &chat.msgs[i];
                let txt = crate::apps::slice_str(&m.text[..m.len]);
                y += draw_bubble(screen, y, m.role, txt, false, em) + gap;
            } else {
                let txt = crate::apps::slice_str(&chat.partial[..chat.partial_len]);
                y += draw_bubble(screen, y, ROLE_AI, txt, true, em) + gap;
            }
            if y >= max_y { break; }
        }
    }

    // Modern rounded composer bar with Send button.
    let iy = max_y + 10;
    screen.round_rect(20, iy, width - 40, 50, 25, SURFACE());
    if chat.input_len == 0 {
        screen.label(40, iy + 14, placeholder, 17, MUTED());
    } else {
        let mut shown = crate::apps::slice_str(&chat.input[..chat.input_len]);
        while !shown.is_empty() && Screen::measure(shown, 17) > 346 {
            shown = &shown[shown.chars().next().unwrap().len_utf8()..];
        }
        let end = screen.label(40, iy + 14, shown, 17, TEXT());
        if osk {
            screen.round_rect(end + 2, iy + 14, 2, 22, 1, ACCENT());
        }
    }
    let has_text = chat.input_len > 0 && !chat.streaming;
    screen.square(iy + 25, |cy| {
        screen.circle(width - 45, cy, 19, if has_text { ACCENT() } else { SURFACE_HI() });
        screen.centered(width - 45, cy, "→", 18, if has_text { ON_ACCENT() } else { MUTED() });
    });
}