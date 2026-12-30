//! Coding workspace in AI Studio. One owner per job, even when the user
//! switches apps. The interactive terminal has its own independent PTY.
use crate::{
    chat::{self, Chat},
    draw::Screen,
    icons::{self, Icon},
    theme::*,
};
use k::shell::AGENT_BINS;
use libkimi as k;

pub struct Agent {
    name: &'static str,
    summary: &'static str,
    install: &'static str,
    prompt: &'static str,
    key: &'static str,
    mark: &'static str,
}

pub const AGENTS: [Agent; 5] = [
    Agent {
        name: "OpenCode",
        summary: "Local models and cloud providers",
        install: "",
        prompt: "",
        key: "",
        mark: "OC",
    },
    Agent {
        name: "Claude Code",
        summary: "Anthropic  /  npm",
        install: if cfg!(target_arch = "aarch64") {
            "install -g --ignore-scripts @anthropic-ai/claude-code-linux-arm64-musl"
        } else {
            "install -g --ignore-scripts @anthropic-ai/claude-code-linux-x64-musl"
        },
        prompt: "-p ",
        key: "ANTHROPIC_API_KEY",
        mark: "Cl",
    },
    Agent {
        name: "Codex CLI",
        summary: "OpenAI  /  npm",
        install: "install -g --ignore-scripts @openai/codex",
        prompt: "exec --sandbox read-only --skip-git-repo-check -- ",
        key: "CODEX_API_KEY",
        mark: "Co",
    },
    Agent {
        name: "Gemini CLI",
        summary: "Google  /  npm",
        install: "install -g --ignore-scripts @google/gemini-cli",
        prompt: "-p ",
        key: "GEMINI_API_KEY",
        mark: "Ge",
    },
    Agent {
        name: "Aider",
        summary: "Git pair programming  /  pip",
        install: "-m pip install --prefix @home aider-chat",
        prompt: "--no-auto-commits --message ",
        key: "OPENAI_API_KEY",
        mark: "Ai",
    },
];

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    List,
    Session,
    Tools,
    Key,
}

#[derive(Clone, Copy)]
struct Secret {
    data: [u8; 256],
    len: usize,
}
const EMPTY: Secret = Secret {
    data: [0; 256],
    len: 0,
};

pub struct AgentHub {
    pub selected: usize,
    pub page: Page,
    installed: [bool; 5],
    tools: [bool; 8],
    setup: Option<u64>,
    last_poll: u64,
    pub chat: Chat,
    slot: Option<u64>,
    owner: usize,
    installing: bool,
    keys: [Secret; 5],
    draft: Secret,
    pub launch_tui: Option<usize>,
    pub status: &'static str,
    ansi: u8,
}

impl AgentHub {
    pub fn new() -> Self {
        Self {
            selected: 0,
            page: Page::List,
            installed: [false; 5],
            tools: [false; 8],
            setup: None,
            last_poll: 0,
            chat: Chat::new(),
            slot: None,
            owner: 0,
            installing: false,
            keys: [EMPTY; 5],
            draft: EMPTY,
            launch_tui: None,
            status: "",
            ansi: 0,
        }
    }

    pub fn refresh(&mut self) {
        self.tools = k::shell::tool_status();
        self.setup = k::guest_tools(0);
        for (idx, bin) in AGENT_BINS.iter().enumerate() {
            self.installed[idx] = k::shell::command_installed(bin);
        }
    }

    fn installed(&self) -> bool {
        self.installed[self.selected]
    }
    fn supported(&self) -> bool {
        self.setup.is_some()
    }
    fn ready(&self) -> bool {
        let (a, b) = if self.selected == 4 { (3, 4) } else { (1, 2) };
        self.tools[0]
            && self.tools[a]
            && self.tools[b]
            && self.tools[5]
            && k::stat("/disk/alpine/root/etc/ssl/certs/ca-certificates.crt").is_some()
    }
    pub fn setting_up(&self) -> bool {
        matches!(self.setup, Some(1..=99))
    }
    pub fn progress(&self) -> u64 {
        self.setup.unwrap_or(0).min(100)
    }

    pub fn back(&mut self) -> bool {
        self.draft = EMPTY;
        self.page = match self.page {
            Page::Key => Page::Session,
            Page::Session | Page::Tools => Page::List,
            Page::List => return false,
        };
        true
    }

    pub fn open_list(&mut self) {
        self.draft = EMPTY;
        self.page = Page::List;
        self.refresh();
    }

    pub fn input(&self) -> bool {
        self.page == Page::Key
            || (self.page == Page::Session
                && (self.selected == 0 || self.installed() || self.chat.msg_count > 0))
    }

    pub fn input_hit(&self, p: (i64, i64), osk: bool) -> bool {
        if self.page == Page::Key {
            return (244..302).contains(&p.1);
        }
        self.input() && chat::input_hit(if osk { 406 } else { 718 }, p)
    }

    pub fn key(&mut self, code: u16, shift: bool) -> bool {
        if self.page == Page::Key {
            match crate::apps::key_event(code, shift) {
                Some((0, true)) => {
                    self.draft.len = self.draft.len.saturating_sub(1);
                    self.draft.data[self.draft.len] = 0;
                }
                Some((b'\n', _)) => self.save_key(),
                Some((byte, _))
                    if byte.is_ascii_graphic() && self.draft.len < self.draft.data.len() =>
                {
                    self.draft.data[self.draft.len] = byte;
                    self.draft.len += 1;
                }
                _ => return false,
            }
            return true;
        }
        if !self.input() {
            return false;
        }
        if chat::key(&mut self.chat, code, shift) {
            self.send();
        }
        true
    }

    fn save_key(&mut self) {
        if self.draft.len == 0 {
            return;
        }
        self.keys[self.selected] = self.draft;
        self.status = "Key set for this session";
        self.back();
    }

    pub fn spawn(&self, idx: usize, arg: &str, rows: u64, cols: u64) -> Option<u64> {
        let key = self.keys.get(idx)?;
        k::proc_spawn_agent(AGENT_BINS[idx], arg, rows, cols, &key.data[..key.len])
    }

    fn start(&mut self, slot: Option<u64>, installing: bool) {
        if slot.is_none() {
            self.status = "Could not start. Check command tools.";
            return;
        }
        self.owner = self.selected;
        self.slot = slot;
        self.installing = installing;
        self.chat.streaming = true;
        self.chat.partial_len = 0;
        self.ansi = 0;
        self.status = if installing {
            "Installing package…"
        } else {
            "Running…"
        };
    }

    fn install(&mut self) {
        if self.slot.is_some() || self.selected == 0 {
            return;
        }
        if !self.supported() || !self.ready() || self.setting_up() {
            self.page = Page::Tools;
            return;
        }
        let cmd = if self.selected == 4 { "python3" } else { "npm" };
        self.start(
            k::proc_spawn(cmd, AGENTS[self.selected].install, 0, 0),
            true,
        );
    }

    fn send(&mut self) {
        if self.slot.is_some() || self.chat.input_len == 0 || self.selected == 0 {
            return;
        }
        if !self.installed() {
            self.status = "Install the agent before sending";
            return;
        }
        // The Android argument parser consumes quotes without invoking a
        // shell. The maximum-size prompt still fits when every byte escapes.
        let mut arg = [0u8; chat::INPUT_CAP * 2 + 96];
        let prefix = AGENTS[self.selected].prompt.as_bytes();
        let mut n = prefix.len();
        arg[..n].copy_from_slice(prefix);
        arg[n] = b'"';
        n += 1;
        for &byte in &self.chat.input[..self.chat.input_len] {
            if matches!(byte, b'"' | b'\\') {
                arg[n] = b'\\';
                n += 1;
            }
            arg[n] = byte;
            n += 1;
        }
        arg[n] = b'"';
        let Some(args) = core::str::from_utf8(&arg[..=n]).ok() else {
            return;
        };
        let slot = self.spawn(self.selected, args, 0, 0);
        if slot.is_some() {
            let mut text = [0; chat::INPUT_CAP];
            let len = self.chat.take_input(&mut text);
            self.chat.push_msg(chat::ROLE_USER, &text[..len]);
        }
        self.start(slot, false);
    }

    fn flush(&mut self) {
        let mut message = [0; chat::MSG_CAP];
        let n = self.chat.partial_len;
        if n == 0 {
            return;
        }
        // Preserve incomplete multibyte characters across output chunks.
        let end = core::str::from_utf8(&self.chat.partial[..n])
            .map(|_| n)
            .unwrap_or_else(|e| e.valid_up_to());
        if end > 0 {
            message[..end].copy_from_slice(&self.chat.partial[..end]);
            self.chat.push_msg(chat::ROLE_AI, &message[..end]);
        }
        self.chat.partial.copy_within(end..n, 0);
        self.chat.partial_len = if end == 0 { 0 } else { n - end };
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            // Escape sequences commonly span nonblocking reads.
            match self.ansi {
                1 => {
                    self.ansi = match b {
                        b'[' => 2,
                        b']' => 3,
                        _ => 0,
                    };
                    continue;
                }
                2 => {
                    if (0x40..=0x7e).contains(&b) {
                        self.ansi = 0;
                    }
                    continue;
                }
                3 => {
                    if b == 7 {
                        self.ansi = 0;
                    } else if b == 27 {
                        self.ansi = 4;
                    }
                    continue;
                }
                4 => {
                    self.ansi = if b == b'\\' { 0 } else { 3 };
                    continue;
                }
                _ => {}
            }
            if b == 27 {
                self.ansi = 1;
                continue;
            }
            if b < 32 && b != b'\n' && b != b'\t' {
                continue;
            }
            if self.chat.partial_len == chat::MSG_CAP {
                self.flush();
            }
            self.chat.partial[self.chat.partial_len] = if b == b'\t' { b' ' } else { b };
            self.chat.partial_len += 1;
        }
    }

    fn finish(&mut self, code: Option<u64>) {
        if let Some(slot) = self.slot.take() {
            if code.is_none() {
                let _ = k::proc_kill(slot);
            }
            let _ = k::proc_close(slot);
        }
        self.flush();
        self.chat.streaming = false;
        self.chat.partial_len = 0;
        if self.installing && self.owner == 1 && code == Some(0) {
            // The official Linux musl package contains just the executable.
            // Register it directly in npm's bin directory (no postinstall).
            let target = if cfg!(target_arch = "aarch64") {
                "../lib/node_modules/@anthropic-ai/claude-code-linux-arm64-musl/claude"
            } else {
                "../lib/node_modules/@anthropic-ai/claude-code-linux-x64-musl/claude"
            };
            let _ = k::symlink(target, "/disk/alpine/root/usr/local/bin/claude");
        }
        self.refresh();
        self.status = match code {
            None => "Stopped",
            Some(0) if !self.installing => "Completed",
            Some(0) if self.installed[self.owner] => "Installed",
            Some(0) => "Package finished, command not found",
            _ if self.installing => "Install failed. See output below.",
            _ => "Agent exited with an error",
        };
        self.installing = false;
    }

    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        if self.setting_up() && k::uptime_ms().saturating_sub(self.last_poll) >= 180 {
            self.last_poll = k::uptime_ms();
            let progress = k::guest_tools(0);
            changed = self.setup != progress;
            self.setup = progress;
            if !self.setting_up() {
                self.refresh();
            }
        }
        let Some(slot) = self.slot else {
            return changed;
        };
        // Query exit before reading. An exited process can still have a full
        // pipe. Limit work per frame and close only after the last drain.
        let exit = k::proc_status(slot);
        let mut chunk = [0; 1024];
        for _ in 0..8 {
            let n = k::proc_read(slot, &mut chunk).unwrap_or(0);
            if n == 0 {
                if exit != Some(None) {
                    self.finish(exit.flatten());
                    return true;
                }
                break;
            }
            self.feed(&chunk[..n]);
            changed = true;
        }
        changed
    }

    pub fn toggle_setup(&mut self) {
        self.setup = k::guest_tools(if self.setting_up() { 2 } else { 1 });
    }

    pub fn tap(&mut self, p: (i64, i64), osk: bool, terminal_busy: bool) {
        let (x, y) = p;
        if !(20..460).contains(&x) {
            return;
        }
        match self.page {
            Page::List => {
                if (206..294).contains(&y) {
                    self.page = Page::Tools;
                    return;
                }
                for i in 0..AGENTS.len() {
                    let top = 314 + i as i64 * 84;
                    if !(top..top + 76).contains(&y) {
                        continue;
                    }
                    if self.slot.is_some() && i != self.owner && i != 0 {
                        self.status = "Finish this job before switching";
                        self.selected = self.owner;
                    } else {
                        if i != 0 && self.owner != i {
                            self.chat.msg_count = 0;
                            self.chat.input_len = 0;
                            self.chat.partial_len = 0;
                            self.status = "";
                            self.owner = i;
                        }
                        self.selected = i;
                    }
                    self.page = Page::Session;
                    return;
                }
            }
            Page::Tools => {
                if (154..199).contains(&y) {
                    self.back();
                }
                if (627..681).contains(&y) && self.supported() {
                    self.toggle_setup();
                }
                if (694..744).contains(&y) {
                    self.refresh();
                }
            }
            Page::Key => {
                if (154..200).contains(&y) {
                    self.back();
                }
                if (318..369).contains(&y) {
                    if x < 228 {
                        self.keys[self.selected] = EMPTY;
                        self.status = "Session key cleared";
                        self.back();
                    } else {
                        self.save_key();
                    }
                }
            }
            Page::Session => {
                if (154..202).contains(&y) {
                    if x < 194 {
                        self.back();
                    } else if x < 307 && self.supported() {
                        self.page = Page::Key;
                    } else if self.slot.is_some() {
                        self.finish(None);
                    } else if !self.installed() {
                        self.install();
                    } else if terminal_busy {
                        self.status = "Close the active terminal session first";
                    } else {
                        self.launch_tui = Some(self.selected);
                    }
                    return;
                }
                if !self.input() {
                    if (471..527).contains(&y) {
                        self.install();
                    }
                    return;
                }
                let bottom = if osk { 406 } else { 718 };
                if chat::send_hit(bottom, p) {
                    self.send();
                } else if self.chat.msg_count == 0 && self.slot.is_none() {
                    if let Some(i) = chat::starter_hit(250, bottom, osk, p) {
                        let text = chat::STARTERS_CODE[i].as_bytes();
                        self.chat.input[..text.len()].copy_from_slice(text);
                        self.chat.input_len = text.len();
                    }
                }
            }
        }
    }

    pub fn draw(&self, s: &Screen, osk: bool) {
        let spec = &AGENTS[self.selected];
        let button = |x: i64, y: i64, w: i64, label: &str, primary: bool| {
            s.round_rect(
                x,
                y,
                w,
                44,
                20,
                if primary { ACCENT() } else { SURFACE_HI() },
            );
            s.centered(
                x + w / 2,
                y + 22,
                label,
                16,
                if primary { ON_ACCENT() } else { TEXT() },
            );
        };
        match self.page {
            Page::List => {
                s.label(24, 160, "Coding agents", 25, TEXT());
                s.round_gradient(20, 206, 440, 88, 24, ACCENT_DIM(), SURFACE());
                s.square(250, |cy| {
                    icons::draw(s, Icon::Terminal, 39, cy - 17, 34, ACCENT())
                });
                s.label(92, 222, "Command tools", 18, TEXT());
                let summary = if self.setting_up() {
                    "Installing in the background"
                } else if !self.supported() {
                    "Local setup unavailable on this host"
                } else if self.tools.iter().all(|&v| v) {
                    "Environment ready"
                } else {
                    "Set up Node, Python and Git"
                };
                s.label_fit(92, 250, summary, 15, 290, MUTED());
                icons::draw(s, Icon::ArrowRight, 415, 238, 23, ACCENT());
                for (i, item) in AGENTS.iter().enumerate() {
                    let y = 314 + i as i64 * 84;
                    s.round_rect(20, y, 440, 76, 21, SURFACE());
                    s.square(y + 38, |cy| {
                        s.round_rect(36, cy - 22, 44, 44, 15, ACCENT_DIM());
                        s.centered(58, cy, item.mark, 16, ACCENT());
                    });
                    s.label(94, y + 13, item.name, 18, TEXT());
                    s.label_fit(94, y + 40, item.summary, 14, 264, MUTED());
                    let busy = self.slot.is_some() && self.owner == i;
                    let (label, fg) = if busy {
                        ("Active", ACCENT())
                    } else if self.installed[i] {
                        ("Installed", GREEN())
                    } else {
                        ("Open", MUTED())
                    };
                    s.centered(391, y + 38, label, 14, fg);
                    icons::draw(s, Icon::ArrowRight, 429, y + 30, 16, MUTED());
                }
            }
            Page::Tools => {
                button(20, 154, 108, "Agents", false);
                s.label(24, 219, "Command tools", 25, TEXT());
                s.label_fit(
                    24,
                    258,
                    "Alpine Linux  /  Project folder  /disk/home",
                    15,
                    432,
                    MUTED(),
                );
                for (i, name) in k::shell::TOOLS.iter().enumerate() {
                    let x = 20 + i as i64 % 2 * 224;
                    let y = 299 + i as i64 / 2 * 64;
                    s.round_rect(x, y, 216, 56, 18, SURFACE());
                    s.label(x + 16, y + 17, name, 16, TEXT());
                    s.centered(
                        x + 157,
                        y + 28,
                        if self.tools[i] {
                            "Installed"
                        } else {
                            "Missing"
                        },
                        14,
                        if self.tools[i] { GREEN() } else { MUTED() },
                    );
                }
                let detail = if matches!(self.setup, Some(0)) {
                    "About 49 MB to download  ·  Wi-Fi recommended"
                } else {
                    k::shell::setup_message(self.setup)
                };
                s.label_fit(24, 565, detail, 15, 430, MUTED());
                if self.setting_up() {
                    s.round_rect(24, 600, 432, 7, 3, SURFACE_HI());
                    s.round_rect(
                        24,
                        600,
                        (432 * self.progress() as i64 / 100).max(7),
                        7,
                        3,
                        ACCENT(),
                    );
                }
                if self.supported() {
                    let action = if self.setting_up() {
                        "Cancel setup"
                    } else if self.tools.iter().all(|&v| v) {
                        "Repair tools"
                    } else {
                        "Install command tools"
                    };
                    button(20, 632, 440, action, true);
                }
                button(20, 696, 440, "Check again", false);
            }
            Page::Key => {
                button(20, 154, 106, "Back", false);
                s.label(24, 211, spec.key, 17, TEXT());
                s.round_rect(20, 244, 440, 56, 18, SURFACE());
                if self.draft.len == 0 {
                    s.label(40, 261, "Enter a session key", 16, MUTED());
                } else {
                    let stars = [b'*'; 39];
                    s.label(
                        40,
                        261,
                        crate::apps::slice_str(&stars[..self.draft.len.min(39)]),
                        17,
                        ACCENT(),
                    );
                }
                button(20, 320, 202, "Forget key", false);
                button(232, 320, 228, "Use key", self.draft.len != 0);
                s.label(24, 383, "Kept in memory for this agent only.", 15, MUTED());
                s.label(
                    24,
                    407,
                    "Sent to the agent when you launch it.",
                    15,
                    MUTED(),
                );
            }
            Page::Session => {
                s.label_fit(24, 164, spec.name, 19, 164, TEXT());
                if self.supported() {
                    button(
                        194,
                        154,
                        104,
                        if self.keys[self.selected].len == 0 {
                            "Key"
                        } else {
                            "Key set"
                        },
                        false,
                    );
                }
                let action = if self.slot.is_some() {
                    "Stop"
                } else if self.installed() {
                    "Terminal"
                } else if self.supported() && self.ready() && !self.setting_up() {
                    "Install"
                } else {
                    "Tools"
                };
                button(308, 154, 152, action, true);
                let note = if self.status.is_empty() {
                    "Project  /disk/home"
                } else {
                    self.status
                };
                s.label_fit(26, 214, note, 15, 428, MUTED());
                if self.installing && self.chat.partial_len == 0 {
                    s.round_rect(20, 312, 440, 166, 24, SURFACE());
                    s.centered(240, 367, "Installing package", 21, TEXT());
                    s.centered(240, 411, "You can leave while this finishes", 15, MUTED());
                } else if self.input() || self.slot.is_some() {
                    chat::draw_body_titled(
                        s,
                        &self.chat,
                        250,
                        if osk { 406 } else { 718 },
                        osk,
                        spec.name,
                        "Run a prompt or start an interactive terminal",
                        &chat::STARTERS_CODE,
                        "Ask about your project…",
                    );
                } else {
                    s.round_rect(20, 285, 440, 266, 26, SURFACE());
                    s.centered(240, 334, spec.name, 24, TEXT());
                    s.centered(240, 372, spec.summary, 15, MUTED());
                    s.centered(
                        240,
                        418,
                        if !self.supported() {
                            "Local CLI tools unavailable on this host"
                        } else if self.ready() {
                            "Installs from the package registry"
                        } else {
                            "Set up command tools first"
                        },
                        16,
                        TEXT(),
                    );
                    button(
                        48,
                        476,
                        384,
                        if self.supported() && self.ready() && !self.setting_up() {
                            "Install package"
                        } else {
                            "View command tools"
                        },
                        true,
                    );
                }
            }
        }
    }
}
