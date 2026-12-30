//! Marketplace > Themes. The existing color-only catalog is available under
//! Palettes. The native and imported collections share one set of controls.
use super::*;
use crate::icons::{self, Icon};
use crate::theme::*;

const PAGE: usize = 6;
const LIMIT: usize = 36;
type Path = Text<208>;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Shelf {
    Featured,
    Saved,
    Palettes,
}

pub(crate) struct Store {
    pub shelf: Shelf,
    paths: [Path; LIMIT],
    count: usize,
    page: usize,
    cards: [Option<Spec>; PAGE],
    next: usize,
    selected: Option<(usize, Spec)>,
    lock: bool,
    pending: bool,
    last_poll: u64,
    notice: &'static str,
    hide_after: u64,
    applied: bool,
    removing: Option<usize>,
}

impl Store {
    pub fn new() -> Self {
        Self {
            shelf: Shelf::Featured,
            paths: [Path::empty(); LIMIT],
            count: 0,
            page: 0,
            cards: [None; PAGE],
            next: 0,
            selected: None,
            lock: false,
            pending: false,
            last_poll: 0,
            notice: "",
            hide_after: 0,
            applied: false,
            removing: None,
        }
    }
    pub fn legacy(&self) -> bool {
        self.shelf == Shelf::Palettes
    }
    pub fn take_applied(&mut self) -> bool {
        core::mem::take(&mut self.applied)
    }
    fn say(&mut self, msg: &'static str) {
        self.notice = msg;
        self.hide_after = k::uptime_ms() + 3600;
    }
    fn add(&mut self, path: Path) {
        // Newest picker imports first. Keep at most LIMIT display paths.
        let i = self.paths[..self.count]
            .iter()
            .position(|s| s.string() < path.string())
            .unwrap_or(self.count);
        if i >= LIMIT {
            return;
        }
        let end = self.count.min(LIMIT - 1);
        self.paths.copy_within(i..end, i + 1);
        self.paths[i] = path;
        self.count = (self.count + 1).min(LIMIT);
    }
    fn scan(&mut self) {
        self.count = 0;
        ensure_dirs();
        let mut list = [0; 8192];
        for dir in [INBOX, DIRECTORY] {
            if let Some(len) = k::listdir(dir, &mut list) {
                for name in list[..len.min(list.len())].split(|&b| b == 0) {
                    let Ok(file) = core::str::from_utf8(name) else {
                        continue;
                    };
                    if name.len() < 5
                        || file.starts_with('.')
                        || !name[name.len() - 4..].eq_ignore_ascii_case(b".zip")
                        || file.contains(['/', '\\'])
                        || (dir == DIRECTORY && file == "KimiOS.zip")
                    {
                        continue;
                    }
                    let mut path = Path::empty();
                    if write!(path, "{}/{}", dir, file).is_ok() {
                        self.add(path);
                    }
                }
            }
        }
        self.page = self.page.min(self.count.saturating_sub(1) / PAGE);
        self.reload();
    }
    fn reload(&mut self) {
        self.next = 0;
        self.cards = [None; PAGE];
        self.removing = None;
    }
    pub fn refresh(&mut self) {
        if self.shelf == Shelf::Saved && self.selected.is_none() {
            self.scan();
        }
    }
    fn open(&mut self, shelf: Shelf) {
        self.shelf = shelf;
        self.selected = None;
        self.page = 0;
        self.removing = None;
        self.notice = "";
        self.refresh();
    }
    pub fn back(&mut self) -> bool {
        if self.removing.take().is_some() {
            return true;
        }
        if self.selected.take().is_some() {
            self.notice = "";
            return true;
        }
        if self.shelf != Shelf::Featured {
            self.open(Shelf::Featured);
            return true;
        }
        false
    }

    fn read_item(&self, index: usize, mode: Mode) -> Result<Spec> {
        if self.shelf == Shelf::Featured {
            builtin(index, mode)
        } else if index < self.count {
            inspect(self.paths[index].string(), mode)
        } else {
            Err("Theme not found")
        }
    }
    fn choose(&mut self, index: usize, apply: bool) {
        self.removing = None;
        self.notice = "";
        let mode = if apply { Mode::Install } else { Mode::Preview };
        match self.read_item(index, mode) {
            Ok(_) if apply => {
                self.applied = true;
                self.say("Theme applied");
            }
            Ok(spec) => {
                self.lock = false;
                self.selected = Some((index, spec));
            }
            Err(e) => self.say(e),
        }
    }

    pub fn pump(&mut self) -> bool {
        let now = k::uptime_ms();
        if self.pending && now.saturating_sub(self.last_poll) >= 180 {
            self.last_poll = now;
            match k::theme_picker(3) {
                Some(1) => return false,
                result => {
                    self.pending = false;
                    match result {
                        Some(2) => {
                            self.open(Shelf::Saved);
                            if self.count > 0 {
                                self.choose(0, false);
                            } else {
                                self.say("Could not find imported ZIP");
                            }
                        }
                        Some(3) => self.say("Cancelled"),
                        Some(5) => self.say("ZIP saved"),
                        Some(6) => self.say(SIZE),
                        _ => self.say("File transfer failed"),
                    }
                    return true;
                }
            }
        }
        if !self.notice.is_empty() && now >= self.hide_after {
            self.notice = "";
            return true;
        }
        // At most one decode per frame. Hidden pages and previews do not
        // spend CPU on rendering the rest of a saved collection.
        if self.shelf == Shelf::Saved && self.selected.is_none() && self.next < PAGE {
            let idx = self.page * PAGE + self.next;
            if idx < self.count {
                self.cards[self.next] = self.read_item(idx, Mode::Card(self.next)).ok();
                self.next += 1;
                return true;
            }
        }
        false
    }

    pub fn scroll(&mut self, dy: i64, accum: &mut i64) -> bool {
        if self.selected.is_some() || self.shelf != Shelf::Saved {
            return false;
        }
        *accum += dy;
        if accum.abs() < 88 {
            return false;
        }
        let old = self.page;
        if *accum < 0 && (self.page + 1) * PAGE < self.count {
            self.page += 1;
        } else if *accum > 0 {
            self.page = self.page.saturating_sub(1);
        }
        *accum = 0;
        if old != self.page {
            self.reload();
            true
        } else {
            false
        }
    }

    fn is_ours(&self, i: usize) -> bool {
        self.shelf == Shelf::Saved && self.paths[i].string().starts_with("/disk/themes/inbox/")
    }
    fn remove(&mut self, i: usize) {
        if !self.is_ours(i) {
            return;
        }
        if self.removing != Some(i) {
            self.removing = Some(i);
            return;
        }
        self.removing = None;
        if k::unlink(self.paths[i].string()) {
            self.selected = None;
            self.scan();
            self.say("Removed from library");
        } else {
            self.say("Could not remove ZIP");
        }
    }

    pub fn tap(&mut self, (x, y): (i64, i64)) {
        if self.pending {
            return;
        }
        if let Some((index, _)) = self.selected {
            if (150..201).contains(&y) {
                if x < 132 {
                    self.back();
                } else if x >= 242 {
                    self.lock = x >= 350;
                    self.removing = None;
                }
            } else if (717..784).contains(&y) {
                if self.is_ours(index) && x < 180 {
                    self.remove(index);
                } else if (20..460).contains(&x) {
                    self.choose(index, true);
                }
            } else if (208..604).contains(&y) {
                self.lock = !self.lock;
            }
            return;
        }
        if (150..201).contains(&y) && (20..460).contains(&x) {
            self.open(if x < 166 {
                Shelf::Featured
            } else if x < 314 {
                Shelf::Saved
            } else {
                Shelf::Palettes
            });
        } else if (717..784).contains(&y) && (20..460).contains(&x) {
            self.removing = None;
            if x < 240 {
                ensure_dirs();
                if k::theme_picker(1) == Some(1) {
                    self.pending = true;
                } else {
                    self.open(Shelf::Saved);
                    self.say("Add ZIP files to /disk/themes");
                }
            } else {
                match export() {
                    Ok(_) if k::theme_picker(2) == Some(1) => self.pending = true,
                    Ok(_) => self.say("Saved to /disk/themes/KimiOS.zip"),
                    Err(e) => self.say(e),
                }
            }
        } else if (672..716).contains(&y) && self.shelf == Shelf::Saved && self.count > PAGE {
            self.scroll(if x < 240 { 100 } else { -100 }, &mut 0);
        } else {
            for pos in 0..PAGE {
                let (left, top) = cell(pos);
                if !(left..left + 140).contains(&x) || !(top..top + 222).contains(&y) {
                    continue;
                }
                let idx = self.page * PAGE + pos;
                if self.shelf == Shelf::Saved && idx >= self.count {
                    return;
                }
                if self.shelf == Shelf::Saved
                    && self.next > pos
                    && self.cards[pos].is_none()
                    && y >= top + 177
                    && self.is_ours(idx)
                {
                    self.remove(idx);
                } else {
                    self.choose(idx, y >= top + 177);
                }
                return;
            }
        }
    }
}
fn cell(i: usize) -> (i64, i64) {
    (20 + i as i64 % 3 * 150, 209 + i as i64 / 3 * 231)
}

fn pill(s: &Screen, x: i64, y: i64, w: i64, text: &str, primary: bool) {
    s.round_rect(
        x,
        y,
        w,
        48,
        22,
        if primary { ACCENT() } else { SURFACE_HI() },
    );
    s.centered(
        x + w / 2,
        y + 24,
        text,
        16,
        if primary { ON_ACCENT() } else { TEXT() },
    );
}
fn swatches(s: &Screen, x: i64, y: i64, spec: &Spec) {
    for (n, c) in [
        spec.colors[1],
        spec.accent[0],
        spec.colors[7],
        spec.colors[9],
    ]
    .iter()
    .enumerate()
    {
        s.square(y, |cy| {
            let cx = x + 18 * n as i64;
            s.circle(cx, cy, 10, SURFACE_HI());
            s.circle(cx, cy, 8, *c);
        });
    }
}

impl Store {
    pub fn draw(&self, s: &Screen) {
        if let Some((i, spec)) = self.selected {
            self.detail(s, i, spec);
        } else {
            self.grid(s);
        }
        if !self.notice.is_empty() || self.pending {
            let text = if self.pending {
                "Waiting for file picker…"
            } else {
                self.notice
            };
            s.round_rect(24, 668, 432, 46, 20, SURFACE_MAX());
            s.label_fit(44, 681, text, 16, 392, TEXT());
        }
    }

    fn grid(&self, s: &Screen) {
        let saved = self.shelf == Shelf::Saved;
        for (i, label) in ["Featured", "My library", "Palettes"].iter().enumerate() {
            let x = 20 + i as i64 * 148;
            let on = i == saved as usize;
            if on {
                s.round_rect(x, 154, 144, 42, 19, ACCENT_DIM());
            }
            s.centered(x + 72, 175, label, 16, if on { ACCENT() } else { MUTED() });
        }
        if saved && self.count == 0 {
            s.round_rect(20, 222, 440, 423, 28, SURFACE());
            s.square(326, |cy| {
                s.circle(240, cy, 42, ACCENT_DIM());
                icons::draw(s, Icon::Photos, 217, cy - 23, 46, ACCENT());
            });
            s.centered(240, 419, "Your theme library", 23, TEXT());
            s.centered(
                240,
                463,
                "Import a KimiOS theme or a Lively picture ZIP.",
                15,
                MUTED(),
            );
            s.centered(240, 491, "Preview it before applying.", 15, MUTED());
        }
        for pos in 0..PAGE {
            let idx = self.page * PAGE + pos;
            if saved && idx >= self.count {
                break;
            }
            let (x, y) = cell(pos);
            s.round_rect(x, y, 140, 222, 18, SURFACE());
            let spec = if saved {
                self.cards[pos]
            } else {
                Some(Spec::built_in(pos))
            };
            if let Some(t) = spec {
                if saved {
                    let src = unsafe { &(*core::ptr::addr_of!(CARDS))[pos] };
                    s.image_rounded(
                        x,
                        y,
                        140,
                        144,
                        src,
                        TW as i64,
                        TH as i64,
                        15,
                        [x, y, x + 140, y + 144],
                    );
                } else {
                    wallpaper::swatch(s, t.wall, x, y, 140, 144);
                }
                // Show the actual palette, independent of the current theme.
                s.round_rect_blend(x + 7, y + 111, 79, 27, 13, 0x121326, 155);
                swatches(s, x + 19, y + 124, &t);
                s.label_fit(x + 10, y + 151, t.name.string(), 16, 120, TEXT());
                let on = t.matches() && (!saved || active_matches(idx, self, &t));
                s.round_rect(
                    x + 7,
                    y + 178,
                    126,
                    37,
                    17,
                    if on { ACCENT() } else { ACCENT_DIM() },
                );
                s.centered(
                    x + 70,
                    y + 196,
                    if on { "Applied" } else { "Apply" },
                    15,
                    if on { ON_ACCENT() } else { ACCENT() },
                );
            } else if self.next <= pos {
                s.centered(x + 70, y + 100, "Loading…", 14, MUTED());
            } else {
                icons::draw(s, Icon::Files, x + 54, y + 41, 32, MUTED());
                s.centered(x + 70, y + 104, "Invalid ZIP", 16, TEXT());
                s.centered(x + 70, y + 138, "Tap for details", 13, MUTED());
                if self.is_ours(idx) {
                    s.round_rect(x + 7, y + 178, 126, 37, 17, SURFACE_HI());
                    s.centered(
                        x + 70,
                        y + 196,
                        if self.removing == Some(idx) {
                            "Remove?"
                        } else {
                            "Remove"
                        },
                        15,
                        RED(),
                    );
                }
            }
        }
        if saved && self.count > PAGE {
            let mut text = Text::<32>::empty();
            let _ = write!(text, "{} / {}", self.page + 1, self.count.div_ceil(PAGE));
            s.centered(240, 693, text.string(), 15, MUTED());
            s.centered(
                92,
                693,
                "Previous",
                15,
                if self.page > 0 { ACCENT() } else { MUTED() },
            );
            s.centered(
                388,
                693,
                "Next",
                15,
                if (self.page + 1) * PAGE < self.count {
                    ACCENT()
                } else {
                    MUTED()
                },
            );
        } else {
            s.centered(
                240,
                693,
                if saved {
                    "Stored on this device"
                } else {
                    "Free themes  ·  Tap artwork to preview"
                },
                14,
                MUTED(),
            );
        }
        pill(s, 20, 724, 211, "Import ZIP", true);
        pill(s, 242, 724, 218, "Export current", false);
    }

    fn detail(&self, s: &Screen, index: usize, spec: Spec) {
        s.round_rect(20, 154, 110, 42, 20, SURFACE_HI());
        icons::draw(s, Icon::ArrowLeft, 33, 166, 18, TEXT());
        s.centered(88, 175, "Back", 15, TEXT());
        s.round_rect(242, 154, 218, 42, 21, SURFACE());
        for (i, label) in ["Home", "Lock"].iter().enumerate() {
            let x = 246 + i as i64 * 105;
            let on = i == self.lock as usize;
            if on {
                s.round_rect(x, 158, 104, 34, 17, ACCENT_DIM());
            }
            s.centered(x + 52, 175, label, 15, if on { ACCENT() } else { MUTED() });
        }
        let (x, y, w, h) = (122, 211, 236, 385);
        let src = unsafe { &*core::ptr::addr_of!(PREVIEW) };
        s.round_rect(x - 4, y - 4, w + 8, h + 8, 29, SURFACE_MAX());
        s.image_rounded(
            x,
            y,
            w,
            h,
            src,
            W as i64,
            H as i64,
            26,
            [x, y, x + w, y + h],
        );
        let ink = if wallpaper::bright_sky(spec.wall) {
            0x202349
        } else {
            0xffffff
        };
        if spec.wall == theme::IMPORTED {
            s.round_rect_blend(x, y, w, h, 26, 0x0e1023, 63);
        }
        if self.lock {
            s.square(y + 23, |cy| {
                icons::draw(s, Icon::Lock, x + 16, cy - 7, 14, ink)
            });
            let (cx, cy, em) = match spec.lock {
                1 => (240, 292, 40),
                2 => (302, 270, 27),
                _ => (201, 277, 45),
            };
            s.centered(cx, cy, "09:41", em, ink);
            s.centered(cx, cy + em / 2 + 14, "Monday, April 6", 12, ink);
            s.round_rect_blend(x + 32, y + h - 48, w - 64, 29, 14, 0x101328, 139);
            s.centered(240, y + h - 34, "Swipe up to unlock", 12, 0xffffff);
        } else {
            s.centered(240, y + 59, "09:41", 39, ink);
            s.centered(240, y + 99, "Monday, April 6", 13, ink);
            let pixels = unsafe { &*core::ptr::addr_of!(PREVIEW_ATLAS) };
            s.round_rect_blend(x + 13, y + h - 74, w - 26, 55, 23, spec.colors[1], 211);
            for (i, tile) in [3i64, 1, 5, 4, 7, 0, 8, 15, 9, 6, 12, 11]
                .iter()
                .enumerate()
            {
                let px = x + 26 + i as i64 % 4 * 49;
                let py = y + [h - 177, h - 128, h - 47][i / 4];
                s.square(py, |cy| {
                    s.blit_icon_tile(
                        px,
                        cy - 17,
                        35,
                        9,
                        pixels,
                        960,
                        (*tile % 6) * 160,
                        (*tile / 6) * 160,
                        160,
                    )
                });
            }
        }
        s.round_rect(202, y + h - 11, 76, 3, 1, 0xffffff);
        s.label_fit(24, 610, spec.name.string(), 23, 332, TEXT());
        swatches(s, 383, 624, &spec);
        let mut credit = Text::<192>::empty();
        let _ = write!(
            credit,
            "{}  ·  {}{}",
            spec.author.string(),
            if spec.lively { "Lively  ·  " } else { "" },
            spec.version.string()
        );
        s.label_fit(24, 645, credit.string(), 15, 428, MUTED());
        let mut traits = Text::<96>::empty();
        let face = FONTS
            .get(spec.font as usize)
            .copied()
            .unwrap_or("Custom font");
        let _ = write!(
            traits,
            "{}  ·  {} clock  ·  {}",
            face,
            LOCKS[spec.lock as usize],
            if spec.custom_icons {
                "Custom icons"
            } else {
                "KimiOS icons"
            }
        );
        s.label_fit(24, 679, traits.string(), 15, 428, MUTED());
        let ours = self.is_ours(index);
        if ours {
            pill(
                s,
                20,
                724,
                152,
                if self.removing == Some(index) {
                    "Remove?"
                } else {
                    "Remove"
                },
                false,
            );
        }
        let start = if ours { 182 } else { 20 };
        let on =
            spec.matches() && (self.shelf == Shelf::Featured || active_matches(index, self, &spec));
        pill(
            s,
            start,
            724,
            460 - start,
            if on { "Applied" } else { "Apply theme" },
            true,
        );
    }
}

fn active_matches(index: usize, store: &Store, spec: &Spec) -> bool {
    if index >= store.count {
        return false;
    }
    let mut buf = [0; 240];
    active(&CREDIT_PATH)
        .and_then(|path| read(path, &mut buf).ok())
        .and_then(|data| data.split(|b| *b == b'\n').next())
        == Some(spec.name.bytes())
}
