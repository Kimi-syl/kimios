use crate::draw::Screen;
use crate::AppKind;
use core::sync::atomic::Ordering;
use libkimi as k;
use crate::icons::Icon;
use crate::theme::{BLACK, SURFACE, SURFACE_HI, SURFACE_MAX, OUTLINE, TEXT, MUTED, RED, RED_DIM, GREEN, ACCENT, ACCENT_DIM, ON_ACCENT};


pub struct Music {
    track: usize,
    count: usize,
    names: [[u8; 48]; 16],
    name_len: [u8; 16],
    playing: bool,
    pos_ms: u64,
    dur_ms: u64,
    scroll: usize,
    status: [u8; 48],
    status_len: usize,
}

/// The notes app lives in its own module: one file per note under `/disk/notes`,
/// an on-screen editor and the atomic `.new` + rename save point.
pub type Notes = crate::notes_app::NotesApp;


/// The map is a real slippy map in its own module: it fetches OSM tiles, keeps
/// a small encoded LRU and pans/zooms like a map app instead of opening a page.
pub type Maps = crate::maps::MapApp;

/// The photo gallery lives in its own module: real files from `/disk/Pictures`
/// and `/disk/Camera`, decoded and thumbnailed there.
pub type Photos = crate::photos::Gallery;

/// The file browser lives in its own module: real directories under `/disk`,
/// `/disk/pet` and `/sdcard`, with image and text viewers.
pub type Files = crate::files_app::FilesApp;

/// The weather app lives in its own module: an Open-Meteo forecast with its
/// own gradient per condition and a five-day strip.
pub type Weather = crate::weather_app::WeatherApp;

#[derive(Clone, Copy)]
pub struct Proc {
    pid: u64,
    ppid: u64,
    ram_kb: u64,
    cpu_x10: u64,
    state: u64,
    name: [u8; 24],
    name_len: usize,
}

const EMPTY_PROC: Proc = Proc {
    pid: 0, ppid: 0, ram_kb: 0, cpu_x10: 0, state: 0,
    name: [0; 24], name_len: 0,
};

pub struct Monitor {
    info: [u64; 10],
    has_info: bool,
    procs: [Proc; 40],
    proc_count: usize,
    scroll: usize,
    selected: Option<u64>,
    kill_msg: [u8; 48],
    kill_len: usize,
    fps_x10: u64,
    cpu_hist: [u16; 48],
    hist_len: usize,
    active: [[u8; 16]; 8],
    active_len: [u8; 8],
    active_count: usize,
    last_refresh: u64,
}

impl Monitor {
    fn new() -> Self {
        Self {
            info: [0; 10],
            has_info: false,
            procs: [EMPTY_PROC; 40],
            proc_count: 0,
            scroll: 0,
            selected: None,
            kill_msg: [0; 48],
            kill_len: 0,
            fps_x10: 0,
            cpu_hist: [0; 48],
            hist_len: 0,
            active: [[0; 16]; 8],
            active_len: [0; 8],
            active_count: 0,
            last_refresh: 0,
        }
    }

    fn refresh(&mut self) {
        self.last_refresh = k::uptime_ms();
        if let Some(info) = k::sysinfo() {
            self.info = info;
            self.has_info = true;
            let cpu = (info[0] / 10).min(100) as u16;
            if self.hist_len < self.cpu_hist.len() {
                self.cpu_hist[self.hist_len] = cpu;
                self.hist_len += 1;
            } else {
                for i in 1..self.cpu_hist.len() {
                    self.cpu_hist[i - 1] = self.cpu_hist[i];
                }
                self.cpu_hist[self.cpu_hist.len() - 1] = cpu;
            }
        }
        let mut raw = [0u64; 320];
        let n = k::proclist(&mut raw);
        self.proc_count = 0;
        for rec in raw[..n * 8].chunks_exact(8) {
            if self.proc_count >= self.procs.len() {
                break;
            }
            let mut name = [0u8; 24];
            for j in 0..3 {
                name[j * 8..j * 8 + 8].copy_from_slice(&rec[5 + j].to_le_bytes());
            }
            let name_len = name.iter().position(|&b| b == 0).unwrap_or(24);
            self.procs[self.proc_count] = Proc {
                pid: rec[0],
                ppid: rec[1],
                ram_kb: rec[2],
                cpu_x10: rec[3],
                state: rec[4],
                name,
                name_len,
            };
            self.proc_count += 1;
        }
        if self.scroll + 10 > self.proc_count {
            self.scroll = self.proc_count.saturating_sub(10);
        }
    }

    fn find(&self, pid: u64) -> Option<&Proc> {
        self.procs[..self.proc_count].iter().find(|p| p.pid == pid)
    }

    fn kill_selected(&mut self) {
        let Some(pid) = self.selected else { return };
        let msg = if k::kill(pid) { "Process terminated" } else { "Kill failed (host may restrict it)" };
        let b = msg.as_bytes();
        self.kill_len = b.len().min(48);
        self.kill_msg[..self.kill_len].copy_from_slice(&b[..self.kill_len]);
        self.refresh();
    }
}

pub fn monitor_sync(apps: &mut Apps, recents: &[AppKind], fps_x10: u64) {
    let m = &mut apps.monitor;
    m.fps_x10 = fps_x10;
    m.active_count = 0;
    for &app in recents {
        if m.active_count >= 8 {
            break;
        }
        let label = app.label().as_bytes();
        let len = label.len().min(16);
        let i = m.active_count;
        m.active[i][..len].copy_from_slice(&label[..len]);
        m.active_len[i] = len as u8;
        m.active_count += 1;
    }
}

pub struct Terminal {
    pub vt: crate::vt::Vt,
    slot: Option<u64>,
    started: bool,
    pub exited: bool,
    ctrl_next: bool,
    input: [u8; 200],
    input_len: usize,
    tui: bool,
}

/// Left edge of the page viewport. The page is edge to edge: a phone browser
/// gives the document the full screen width, and the 20 px gutters that used to
/// frame it made the page read as a card sitting on the wallpaper.
const WEB_X0: i64 = 0;
/// Top of the page viewport. The address bar owns 100..148, so the page butts
/// straight against the chrome: a phone browser gives the page everything above
/// the toolbar, and the old 196 left a dead band where the Back/Next/Reload text
/// row used to be.
const WEB_Y0: i64 = 148;
/// Right edge of the page viewport; the scrollbar overlays its last few px.
const WEB_X1: i64 = 480;
/// Bottom of the page viewport: the status row (698) and the toolbar (720) sit
/// below it.
const WEB_Y1: i64 = 694;

/// Host-test hook: the page viewport in logical framebuffer coordinates,
/// `(left, top, right, bottom)`. Harnesses derive their tap points and pixel
/// checks from this, so a chrome change cannot silently move the page under
/// them.
pub fn test_content_rect() -> (i64, i64, i64, i64) {
    (WEB_X0, WEB_Y0, WEB_X1, WEB_Y1)
}
/// Height of one scroll row. The shared drag/keyboard helpers work in rows;
/// the page itself scrolls in pixels and stays in sync with this.
const BROWSER_ROW: usize = 14;
/// Address bar pill.
const URL_X: i64 = 16;
const URL_Y: i64 = 100;
const URL_W: i64 = 448;
const URL_H: i64 = 48;
/// Leading globe, at 22 px.
const URL_ICON: i64 = 22;
const URL_ICON_X: i64 = 32;
const URL_ICON_Y: i64 = 113;
/// Reload glyph, centred in a 30 px hit box at the pill's right end.
const RELOAD_CX: i64 = 428;
const RELOAD_CY: i64 = 124;
const RELOAD_BOX: i64 = 30;
/// The address text starts 10 px after the globe and stops 12 px short of the
/// reload hit box. Both ends are derived from the glyph geometry rather than
/// written down, so moving an icon cannot leave the URL running underneath it
/// again: text is elided to `URL_TEXT_MAX`, and the reload ring draws at
/// `RELOAD_CX - 13`, which is exactly `URL_TEXT_RIGHT + 14`.
const URL_TEXT_X: i64 = URL_ICON_X + URL_ICON + 10;
const URL_TEXT_Y: i64 = 114;
const URL_TEXT_RIGHT: i64 = RELOAD_CX - RELOAD_BOX / 2 - 12;
const URL_TEXT_MAX: i64 = URL_TEXT_RIGHT - URL_TEXT_X;
const _: () = assert!(URL_TEXT_MAX > 0);

/// Bottom toolbar: one pill, five glyph-only buttons, 88 px apart.
const BAR_X: i64 = 16;
const BAR_Y: i64 = 720;
const BAR_W: i64 = 448;
const BAR_H: i64 = 64;
const BAR_CY: i64 = 752;
const BAR_ICON: i64 = 26;
/// Centre of button `i` in the toolbar, left to right.
/// The zoom pills and the status line share the strip between the page and the
/// toolbar; three short buttons fit there without stealing room from the page.
const ZOOM_Y: i64 = 697;
const ZOOM_H: i64 = 20;
const ZOOM_W: i64 = 40;
/// Zoom controls read as one cluster on the right -- `-`, the current scale,
/// `+` -- because a percentage chip that sits far from the buttons reads as a
/// status badge instead of something the buttons own.
const ZOOM_PCT_W: i64 = 56;
const ZOOM_PCT_X: i64 = 360;
const ZOOM_IN_X: i64 = 424;
const ZOOM_OUT_X: i64 = 312;

fn bar_button_x(i: i64) -> i64 {
    BAR_X + 48 + i * 88
}
const BAR_BACK: usize = 0;
const BAR_FWD: usize = 1;
const BAR_HOME: usize = 2;
const BAR_TABS: usize = 3;
const BAR_MENU: usize = 4;

/// Tab sheet geometry: two columns of 200x150 cards, three rows.
const TAB_MAX: usize = 8;
const TAB_GRID: usize = 6;
const TAB_CARD_W: i64 = 200;
const TAB_CARD_H: i64 = 104;
const TAB_CARD_X0: i64 = 24;
const TAB_CARD_X1: i64 = 256;
const TAB_CARD_Y0: i64 = 176;
const TAB_CARD_PITCH: i64 = 120;
/// Navigation row: `Back`/`Next`/`Reload` sized for their scale-2 labels
/// (a 60 px pill could not hold "Reload" without the text spilling out).
const BROWSER_ROWS_VISIBLE: usize = 34;
const BROWSER_HISTORY: usize = 8;
const BROWSER_HOME: &str = "example.com";
/// URL handed to the browser at launch (`kimi <url>`-style deep link).
const WEB_BOOT: &str = "/disk/web_boot.txt";
/// Last successfully loaded URL, offered in the address bar next launch.
const WEB_LAST: &str = "/disk/web_last.txt";
/// Start page targets: (label, url), drawn two per row.
const WEB_START: [(&str, &str); 6] = [
    ("Hacker News", "https://news.ycombinator.com/"),
    ("Wikipedia", "https://en.m.wikipedia.org/"),
    ("MDN", "https://developer.mozilla.org/en-US/docs/Web/HTML"),
    ("CNN Lite", "https://lite.cnn.com/"),
    ("Search", "https://lite.duckduckgo.com/lite/"),
    ("Example", "https://example.com/"),
];
/// Host renders only: the start gallery variant asks preview to leave the
/// browser on its untouched start page instead of loading the sample document.
#[cfg(not(target_os = "none"))]
static HOST_START_SEED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Start-page chip geometry, shared by the painter and the tap handler.
const START_CHIPS: usize = 4;
const START_TOP: i64 = 226;
const START_PITCH: i64 = 68;
const START_H: i64 = 56;

/// One tab's saved identity. There is no engine snapshot to restore -- the
/// page engine holds exactly one document -- so a tab is the URL and title the
/// browser should show when it is next loaded (see [`Browser::tab_select`]).
#[derive(Clone, Copy)]
struct Tab {
    url: [u8; 128],
    url_len: usize,
    title: [u8; 64],
    title_len: usize,
}

impl Tab {
    const EMPTY: Tab = Tab {
        url: [0u8; 128],
        url_len: 0,
        title: [0u8; 64],
        title_len: 0,
    };

    fn url_str(&self) -> &str {
        core::str::from_utf8(&self.url[..self.url_len]).unwrap_or("")
    }

    fn title_str(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }
}

/// Fill `tab` from two string slices, trimming to the fixed arrays.
fn tab_seed(tab: &mut Tab, url: &str, title: &str) {
    let u = url.len().min(tab.url.len());
    tab.url[..u].copy_from_slice(&url.as_bytes()[..u]);
    tab.url_len = u;
    let t = title.len().min(tab.title.len());
    tab.title[..t].copy_from_slice(&title.as_bytes()[..t]);
    tab.title_len = t;
}

pub struct Browser {
    url: [u8; 128],
    url_len: usize,
    editing: bool,
    /// Scroll position in rows of `BROWSER_ROW` px (mirror of `scroll_px`).
    scroll: usize,
    scroll_px: i64,
    status: [u8; 96],
    status_len: usize,
    title: [u8; 64],
    title_len: usize,
    loaded: bool,
    web_ok: bool,
    /// The page on screen was rendered by the guest MiniBrowser and its pixels
    /// live in `crate::mb::frame()`. Our in-process engine stays loaded as the
    /// fallback for pages the guest refuses.
    mb_ok: bool,
    /// Scroll offset the guest frame was rendered at.
    mb_scroll: i64,
    /// Where a drag wants the guest frame to be; the renderer is only re-run
    /// once the finger has been still for a moment, because a guest render
    /// costs tens of milliseconds.
    mb_target: i64,
    mb_render_at: u64,
    can_back: bool,
    can_fwd: bool,
    touch_active: bool,
    line_count: usize,
    hist: [[u8; 128]; BROWSER_HISTORY],
    hist_len: [u8; BROWSER_HISTORY],
    hist_at: usize,
    hist_count: usize,
    drag_y: i64,
    drag_total: i64,
    /// An asynchronous page fetch is in flight.
    pending: bool,
    pending_ms: u64,
    pending_push: bool,
    /// A page form control owns the keyboard instead of the address bar.
    field_focus: bool,
    /// The address bar was just tapped, so the whole URL is "selected" and the
    /// next character typed replaces it. Without this a reader who taps the
    /// bar and types ends up appending to the old address, which is the one
    /// thing every other browser gets right.
    url_sel: bool,
    /// Tabs, and which one is showing. The active tab's URL and title are
    /// mirrored into `url`/`title`, so the address bar always reads from one
    /// place.
    tabs: [Tab; TAB_MAX],
    tab_count: usize,
    tab_at: usize,
    /// The tab switcher sheet is up.
    show_tabs: bool,
    show_menu: bool,
    /// No page has been asked for: draw the start page instead of the engine,
    /// which still holds whatever the previous tab rendered.
    start: bool,
}

impl Browser {
    /// A page fetch is in flight, so the shell should keep painting.
    pub fn busy(&self) -> bool {
        self.pending
    }

    fn new() -> Self {
        let mut browser = Browser {
            url: [0u8; 128],
            url_len: 0,
            editing: true,
            scroll: 0,
            scroll_px: 0,
            status: [0u8; 96],
            status_len: 0,
            title: [0u8; 64],
            title_len: 0,
            loaded: false,
            web_ok: false,
            mb_ok: false,
            mb_scroll: 0,
            mb_target: 0,
            mb_render_at: 0,
            can_back: false,
            can_fwd: false,
            touch_active: false,
            line_count: 0,
            hist: [[0u8; 128]; BROWSER_HISTORY],
            hist_len: [0u8; BROWSER_HISTORY],
            hist_at: 0,
            hist_count: 0,
            drag_y: 0,
            drag_total: 0,
            pending: false,
            pending_ms: 0,
            pending_push: false,
            field_focus: false,
            url_sel: false,
            tabs: [Tab::EMPTY; TAB_MAX],
            tab_count: 1,
            tab_at: 0,
            show_tabs: false,
        show_menu: false,
            start: true,
        };
        browser.set_url(BROWSER_HOME);
        browser.tab_store();
        browser
    }

    fn set_url(&mut self, url: &str) {
        let n = url.len().min(self.url.len());
        self.url[..n].copy_from_slice(&url.as_bytes()[..n]);
        self.url_len = n;
    }

    fn set_status(&mut self, text: &str) {
        let length = text.len().min(self.status.len());
        self.status[..length].copy_from_slice(&text.as_bytes()[..length]);
        self.status_len = length;
    }

    fn open(&mut self) {
        self.editing = false;
        if self.loaded {
            return;
        }
        self.loaded = true;
        // A page handed to the OS at launch: `/disk/web_boot.txt` holds its URL.
        // `k::stat` yields (kind, size): kind 1 = file, 2 = directory.
        if let Some((kind, size)) = k::stat(WEB_BOOT) {
            let size = if kind == 1 { size as usize } else { 0 };
            if size > 0 && size < 512 {
                let mut buf = [0u8; 512];
                if let Some(handle) = k::open(WEB_BOOT) {
                    let got = k::read_file(handle, 0, &mut buf[..size]);
                    k::close(handle);
                    let _ = k::unlink(WEB_BOOT);
                    if let Ok(text) = core::str::from_utf8(&buf[..got]) {
                        let target = text.trim();
                        if !target.is_empty() {
                            let mut copy = [0u8; 512];
                            let n = target.len().min(copy.len());
                            copy[..n].copy_from_slice(&target.as_bytes()[..n]);
                            let again = core::str::from_utf8(&copy[..n]).unwrap_or("");
                            if !again.is_empty() {
                                self.load_url(again, true);
                                return;
                            }
                        }
                    }
                }
            }
        }
        // Nothing to open: offer the last page instead of an empty bar.
        if let Some((kind, size)) = k::stat(WEB_LAST) {
            let size = if kind == 1 { size as usize } else { 0 };
            if size > 0 && size < 128 {
                let mut buf = [0u8; 128];
                if let Some(handle) = k::open(WEB_LAST) {
                    let got = k::read_file(handle, 0, &mut buf[..size]);
                    k::close(handle);
                    if let Ok(text) = core::str::from_utf8(&buf[..got]) {
                        let text = text.trim();
                        if !text.is_empty() {
                            self.set_url(text);
                            self.set_status("Tap GO, or pick a site");
                            return;
                        }
                    }
                }
            }
        }
        self.set_status("Type an address, then GO");
    }

    fn content(&self) -> crate::web::Rect {
        crate::web::Rect {
            x: WEB_X0 as i32,
            y: WEB_Y0 as i32,
            w: (WEB_X1 - WEB_X0) as i32,
            h: (WEB_Y1 - WEB_Y0) as i32,
        }
    }

    /// Fetch and render `url`, then record it in the history.
    ///
    /// Local files render synchronously (a disk read is microseconds); network
    /// pages are fetched asynchronously and rendered by `poll` so a slow site
    /// cannot freeze the UI.
    fn load_url(&mut self, url: &str, push_history: bool) {
        self.set_status("Loading...");
        self.start = false;
        self.scroll = 0;
        self.scroll_px = 0;
        // Drop the guest frame so the loading state is not painted over a page
        // that belongs to the previous navigation.
        self.mb_ok = false;
        self.mb_scroll = 0;
        self.mb_target = 0;
        crate::mb::reset();
        let mut norm = [0u8; 512];
        let n = crate::web::engine::normalize_url(url, &mut norm);
        if n == 0 {
            self.set_status("Enter an address");
            return;
        }
        let Ok(target) = core::str::from_utf8(&norm[..n]) else {
            self.set_status("Enter an address");
            return;
        };
        self.set_url(&target[..target.len().min(self.url.len())]);
        if crate::web::engine::is_local(target) {
            self.load_local(target, push_history);
            return;
        }
        let dest = crate::web::engine::PAGE_TMP;
        // Send the cookie jar's tickets for this host and keep whatever the
        // response sets: without this a login form can never stay logged in.
        let mut jar = [0u8; 512];
        let jn = crate::web::cookies::header(target, &mut jar);
        let cookie = core::str::from_utf8(&jar[..jn]).unwrap_or("");
        if !k::fetch_async_ex(target, dest, cookie, crate::web::engine::HDR_TMP) {
            self.set_status("Could not start the request");
            return;
        }
        self.pending = true;
        self.pending_ms = k::uptime_ms();
        self.pending_push = push_history;
    }

    /// Render a `/disk/...` or `file://` document without a network round trip.
    fn load_local(&mut self, url: &str, push_history: bool) {
        let rect = self.content();
        let t0 = k::uptime_ms();
        let ok = crate::web::engine::engine().load(url, rect.w, rect.h);
        let t1 = k::uptime_ms();
        k::print("web local render ");
        k::print_u64(t1.saturating_sub(t0));
        k::print(" ms\n");
        self.web_ok = ok;
        if !ok {
            let text = crate::web::engine::engine().status_str();
            self.set_status(text);
            return;
        }
        if push_history {
            self.push_history(url);
        }
        self.history_changed();
    }

    /// Advance the asynchronous page fetch. Returns true when the UI needs a
    /// repaint.
    pub fn poll(&mut self) -> bool {
        // A guest frame re-renders only when a drag settles, so the finger can
        // outrun the renderer without the frame lagging behind every move.
        let mut dirty = false;
        if self.mb_ok && self.mb_target != self.mb_scroll && k::uptime_ms() >= self.mb_render_at {
            if crate::mb::render(crate::web::engine::PAGE_TMP, self.mb_target) {
                self.mb_scroll = crate::mb::scroll();
                self.mb_target = self.mb_scroll;
                dirty = true;
            } else {
                self.mb_ok = false;
            }
        }
        // Pictures that arrived after the first layout get one reflow so
        // attribute-less <img> boxes match their real size.
        // Pictures keep arriving after the page is up; each call starts or
        // finishes at most one download so the UI never stalls on an image.
        let eng = crate::web::engine::engine();
        dirty |= eng.step_styles().unwrap_or(false);
        dirty |= eng.step_images();
        // A picture that arrived after layout may have changed the box around
        // it, so the page gets one more layout pass once the queue is quiet.
        dirty |= eng.settle();
        if !self.pending {
            return dirty;
        }
        let mut progress = [0u64; 3];
        if !k::fetch_progress(&mut progress) {
            return dirty;
        }
        match progress[2] {
            2 => {
                self.pending = false;
                let mut buf = crate::web::engine::page_buf();
                let got = crate::web::engine::read_local(crate::web::engine::PAGE_TMP, buf);
                if got == 0 {
                    self.set_status("Could not read the page");
                    return true;
                }
                let rect = self.content();
                let mut url = [0u8; 128];
                let n = self.url_len.min(url.len());
                url[..n].copy_from_slice(&self.url[..n]);
                let target = core::str::from_utf8(&url[..n]).unwrap_or("");
                // Keep the tickets this response set before parsing, so a
                // page that only redirects still updates the jar.
                {
                    let mut hb = [0u8; 4096];
                    let hn = crate::web::engine::read_local(
                        crate::web::engine::HDR_TMP,
                        &mut hb,
                    );
                    if hn > 0 && crate::web::cookies::store_from(target, &hb[..hn]) > 0 {
                        crate::web::cookies::save();
                    }
                }
                let t0 = k::uptime_ms();
                // Prefer the guest renderer when it is installed: it has the
                // real cascade and layout. Our engine renders as the fallback
                // and stays the source of truth for scroll and zoom when it
                // does.
                let guest = crate::mb::render(crate::web::engine::PAGE_TMP, 0);
                let mut ok = true;
                if !guest {
                    ok = crate::web::engine::engine().render_document(
                        &buf[..got],
                        target,
                        rect.w,
                        rect.h,
                    );
                }
                self.mb_ok = guest;
                self.mb_scroll = 0;
                let t1 = k::uptime_ms();
                // One line per navigation: the numbers a browser has to keep
                // small, and the only way to see a layout regression on the
                // device without a profiler.
                let mut line = [0u8; 96];
                let mut used = 0usize;
                let tag: &[u8] = if guest {
                    b"web render [mb] "
                } else {
                    b"web render [own] "
                };
                push_str(&mut line, &mut used, tag);
                push_int(&mut line, &mut used, t1.saturating_sub(t0) as usize);
                push_str(&mut line, &mut used, b" ms, total ");
                push_int(&mut line, &mut used, t1.saturating_sub(self.pending_ms) as usize);
                push_str(&mut line, &mut used, b" ms, ");
                push_int(&mut line, &mut used, got);
                push_str(&mut line, &mut used, b" bytes, layout ");
                push_int(&mut line, &mut used, crate::web::engine::engine().layout_width() as usize);
                push_str(&mut line, &mut used, b" zoom% ");
                push_int(&mut line, &mut used, crate::web::engine::engine().zoom() as usize / 10);
                k::print(slice_str(&line[..used]));
                self.web_ok = ok;
                if !ok {
                    self.set_status("Could not parse the page");
                    return true;
                }
                if self.pending_push {
                    self.push_history(target);
                }
                self.history_changed();
                true
            }
            3 => {
                self.pending = false;
                // A negative "total" carries the failing HTTP status from the host.
                let code = progress[1] as i64;
                if code < 0 {
                    let mut msg = [0u8; 96];
                    let mut n = 0usize;
                    push_str(&mut msg, &mut n, b"HTTP ");
                    push_int(&mut msg, &mut n, (-code) as usize);
                    push_str(&mut msg, &mut n, http_reason((-code) as u64));
                    self.set_status(slice_str(&msg[..n]));
                } else {
                    self.set_status("Could not load the page");
                }
                true
            }
            _ => {
                if k::uptime_ms().saturating_sub(self.pending_ms) > 60_000 {
                    self.pending = false;
                    self.set_status("Timed out - check the connection");
                    return true;
                }
                false
            }
        }
    }

    /// Common post-navigation bookkeeping (history flags, title, scrollbar).
    fn history_changed(&mut self) {
        self.sync_engine();
        let title = crate::web::engine::engine().title_str();
        self.set_status(title);
        self.loaded = true;
        // Offer the page again next launch: rewrite the one-line last-URL file.
        if self.web_ok && self.url_len > 0 {
            let _ = k::unlink(WEB_LAST);
            if let Some(handle) = k::create(WEB_LAST) {
                let _ = k::write_file(handle, 0, &self.url[..self.url_len]);
                k::close(handle);
            }
        }
    }

    /// Render a document that is already in memory. Used by the host render
    /// harness and by the built-in start page, never by ordinary navigation.
    pub fn preview(&mut self, bytes: &[u8], base: &str) {
        #[cfg(not(target_os = "none"))]
        let start_only = HOST_START_SEED.swap(false, core::sync::atomic::Ordering::Relaxed);
        #[cfg(not(target_os = "none"))]
        if start_only {
            return;
        }
        let rect = self.content();
        self.loaded = true;
        self.editing = false;
        self.scroll = 0;
        self.scroll_px = 0;
        let ok = crate::web::engine::engine().render_document(bytes, base, rect.w, rect.h);
        // Offline pages get their stylesheets applied right here: the disc is
        // fast and the caller expects a finished frame.  Remote sheets keep
        // arriving through poll() in the running app.
        let eng = crate::web::engine::engine();
        let mut pumped = 0;
        while pumped < 8 && eng.step_styles() == Some(true) {
            pumped += 1;
        }
        self.web_ok = ok;
        if !ok {
            self.set_status("Could not parse the page");
            return;
        }
        self.set_url(base);
        self.push_history(base);
        self.sync_engine();
        let title = crate::web::engine::engine().title_str();
        let n = title.len().min(self.status.len());
        self.status[..n].copy_from_slice(&title.as_bytes()[..n]);
        self.status_len = n;
    }

    /// Open an address the way the omnibox would. Used by the frontend intent
    /// hook so a real page can be opened without typing it on the on-screen
    /// keyboard (which cannot produce CJK, and is slow for long URLs).
    pub fn open_url(&mut self, url: &str) {
        let url = trim_ascii_space(url);
        if url.is_empty() {
            return;
        }
        self.editing = false;
        self.field_focus = false;
        self.set_url(url);
        self.load_url(url, true);
    }

    fn push_history(&mut self, url: &str) {
        let n = url.len().min(128);
        if self.hist_count < BROWSER_HISTORY {
            self.hist[self.hist_count][..n].copy_from_slice(&url.as_bytes()[..n]);
            self.hist_len[self.hist_count] = n as u8;
            self.hist_count += 1;
            self.hist_at = self.hist_count - 1;
        } else {
            let mut i = 1usize;
            while i < BROWSER_HISTORY {
                self.hist[i - 1] = self.hist[i];
                self.hist_len[i - 1] = self.hist_len[i];
                i += 1;
            }
            self.hist[BROWSER_HISTORY - 1][..n].copy_from_slice(&url.as_bytes()[..n]);
            self.hist_len[BROWSER_HISTORY - 1] = n as u8;
            self.hist_at = BROWSER_HISTORY - 1;
        }
    }

    /// Pull page-derived state (document height, title) out of the engine.
    fn sync_engine(&mut self) {
        let engine = crate::web::engine::engine();
        self.web_ok = engine.ok;
        self.can_back = self.hist_at > 0;
        self.can_fwd = self.hist_at + 1 < self.hist_count;
        let title = engine.title_str();
        let n = title.len().min(self.title.len());
        self.title[..n].copy_from_slice(&title.as_bytes()[..n]);
        self.title_len = n;
        let height = engine.frags.height.max(0) as usize;
        self.line_count = height / BROWSER_ROW + 1;
        let max = engine.max_scroll() as i64;
        if self.scroll_px > max {
            self.scroll_px = max;
        }
        if self.scroll_px < 0 {
            self.scroll_px = 0;
        }
        self.scroll = (self.scroll_px / BROWSER_ROW as i64) as usize;
        engine.vp.scroll_y = self.scroll_px as i32;
        self.tab_store();
    }

    /// Test hook: is a page control currently holding the keyboard focus?
    pub fn field_active(&self) -> bool {
        self.field_focus
    }

    /// Test hook: is the address bar taking keystrokes?
    pub fn editing_active(&self) -> bool {
        self.editing
    }

    /// Test hook: the address currently shown, as text.
    pub fn url_str(&self) -> &str {
        core::str::from_utf8(&self.url[..self.url_len]).unwrap_or("")
    }

    fn set_scroll_px(&mut self, px: i64) {
        let engine = crate::web::engine::engine();
        let max = engine.max_scroll() as i64;
        self.scroll_px = px.clamp(0, max);
        self.scroll = (self.scroll_px / BROWSER_ROW as i64) as usize;
        engine.vp.scroll_y = self.scroll_px as i32;
    }

    /// The engine navigated on its own (form submit, in-page action): adopt the
    /// new URL, title and height, and start at the top of the page.
    fn after_page_change(&mut self) {
        self.field_focus = false;
        self.editing = false;
        self.scroll_px = 0;
        let mut copy = [0u8; 128];
        let mut n = 0usize;
        let ok;
        {
            let engine = crate::web::engine::engine();
            ok = engine.ok;
            engine.vp.scroll_y = 0;
            let len = engine.url_len.min(copy.len());
            copy[..len].copy_from_slice(&engine.url[..len]);
            n = len;
        }
        if n > 0 {
            if let Ok(text) = core::str::from_utf8(&copy[..n]) {
                self.set_url(text);
                self.push_history(text);
            }
        }
        self.web_ok = ok;
        if ok && self.url_len > 0 {
            let _ = k::unlink(WEB_LAST);
            if let Some(handle) = k::create(WEB_LAST) {
                let _ = k::write_file(handle, 0, &self.url[..self.url_len]);
                k::close(handle);
            }
        }
        self.set_status(if ok { "Loaded" } else { "Could not load the page" });
        self.sync_engine();
    }

    fn scroll_rows(&mut self, rows: i64) {
        let delta = rows * BROWSER_ROW as i64;
        self.set_scroll_px(self.scroll_px + delta);
    }

    fn back(&mut self) {
        if self.hist_at == 0 {
            return;
        }
        self.hist_at -= 1;
        self.load_history();
    }

    fn forward(&mut self) {
        if self.hist_at + 1 >= self.hist_count {
            return;
        }
        self.hist_at += 1;
        self.load_history();
    }

    fn load_history(&mut self) {
        let len = self.hist_len[self.hist_at] as usize;
        let mut url = [0u8; 128];
        let n = len.min(url.len());
        url[..n].copy_from_slice(&self.hist[self.hist_at][..n]);
        if let Ok(text) = core::str::from_utf8(&url[..n]) {
            let mut copy = [0u8; 128];
            copy[..n].copy_from_slice(&url[..n]);
            if let Ok(again) = core::str::from_utf8(&copy[..n]) {
                let _ = text;
                self.load_url(again, false);
            }
        }
        self.can_back = self.hist_at > 0;
        self.can_fwd = self.hist_at + 1 < self.hist_count;
    }

    fn reload(&mut self) {
        let mut url = [0u8; 128];
        let n = self.url_len.min(url.len());
        url[..n].copy_from_slice(&self.url[..n]);
        if let Ok(text) = core::str::from_utf8(&url[..n]) {
            self.load_url(text, false);
        }
    }

    /// Copy the live URL and title into the active tab, so the sheet and the
    /// address bar can never disagree about what this tab is showing.
    fn tab_store(&mut self) {
        if self.tab_at >= self.tab_count {
            self.tab_at = self.tab_count.saturating_sub(1);
        }
        let tab = &mut self.tabs[self.tab_at];
        let n = self.url_len.min(tab.url.len());
        tab.url[..n].copy_from_slice(&self.url[..n]);
        tab.url_len = n;
        let m = self.title_len.min(tab.title.len());
        tab.title[..m].copy_from_slice(&self.title[..m]);
        tab.title_len = m;
    }

    /// Open a fresh tab on the start page. Returns false when the tab limit is
    /// reached, so the caller can leave the sheet open instead of pretending.
    fn tab_new(&mut self) -> bool {
        if self.tab_count >= TAB_MAX {
            return false;
        }
        self.tab_store();
        let index = self.tab_count;
        self.tabs[index] = Tab::EMPTY;
        self.tab_count += 1;
        self.tab_at = index;
        self.set_url(BROWSER_HOME);
        self.tab_store();
        self.loaded = false;
        self.web_ok = false;
        self.pending = false;
        self.editing = false;
        self.url_sel = false;
        self.start = true;
        self.show_tabs = false;
        self.scroll = 0;
        self.scroll_px = 0;
        self.set_status("New tab");
        true
    }

    /// Show tab `index`.
    ///
    /// The page engine holds one document and there is no snapshot of it, so a
    /// switch restores what a tab actually owns here -- its URL, its title and
    /// its scroll position -- and does *not* push a history entry. The page is
    /// fetched the next time this tab is loaded (reload, or typing a new
    /// address), which is what `pending_push = false` is for.
    fn tab_select(&mut self, index: usize) {
        if index >= self.tab_count || index == self.tab_at {
            self.show_tabs = false;
            return;
        }
        self.tab_store();
        self.tab_at = index;
        let tab = self.tabs[index];
        let mut copy = [0u8; 128];
        let n = tab.url_len.min(copy.len());
        copy[..n].copy_from_slice(&tab.url[..n]);
        if let Ok(text) = core::str::from_utf8(&copy[..n]) {
            self.set_url(text);
        }
        let mut title = [0u8; 64];
        let m = tab.title_len.min(title.len());
        title[..m].copy_from_slice(&tab.title[..m]);
        self.title[..m].copy_from_slice(&title[..m]);
        self.title_len = m;
        self.editing = false;
        self.url_sel = false;
        self.pending = false;
        self.pending_push = false;
        self.show_tabs = false;
        self.set_status("Switched tab");
    }

    /// Close tab `index`, keeping at least one tab alive.
    fn tab_close(&mut self, index: usize) {
        if index >= self.tab_count {
            return;
        }
        if self.tab_count <= 1 {
            // Never leave the browser tab-less: closing the last one clears it
            // back to the start page instead.
            self.tabs[0] = Tab::EMPTY;
            self.tab_at = 0;
            self.set_url(BROWSER_HOME);
            self.tab_store();
            self.start = true;
            self.loaded = false;
            self.web_ok = false;
            self.show_tabs = false;
            return;
        }
        let mut i = index;
        while i + 1 < self.tab_count {
            self.tabs[i] = self.tabs[i + 1];
            i += 1;
        }
        self.tab_count -= 1;
        self.tabs[self.tab_count] = Tab::EMPTY;
        if self.tab_at > index {
            self.tab_at -= 1;
        } else if self.tab_at == index {
            self.tab_at = if index >= self.tab_count {
                self.tab_count - 1
            } else {
                index
            };
            let tab = self.tabs[self.tab_at];
            let mut copy = [0u8; 128];
            let n = tab.url_len.min(copy.len());
            copy[..n].copy_from_slice(&tab.url[..n]);
            if let Ok(text) = core::str::from_utf8(&copy[..n]) {
                self.set_url(text);
            }
            self.title_len = tab.title_len.min(self.title.len());
            let m = self.title_len;
            self.title[..m].copy_from_slice(&tab.title[..m]);
            self.pending_push = false;
            self.start = true;
        }
    }
}

fn in_web_content(point: (i64, i64)) -> bool {
    point.0 >= WEB_X0 && point.0 < WEB_X1 && point.1 >= WEB_Y0 && point.1 < WEB_Y1
}

/// Bounds-checked blit of an `0xRRGGBBAA` source into the back buffer at
/// (dx,dy); clips to max_w x max_h. Returns the number of rows written.
pub fn blit_rgba_to_xrgb(
    src: *const u8,
    sw: i64,
    sh: i64,
    dst: *mut u32,
    stride: i64,
    dx: i64,
    dy: i64,
    max_w: i64,
    max_h: i64,
) -> i64 {
    if src.is_null() || dst.is_null() || sw <= 0 || sh <= 0 || dx < 0 || dy < 0 || stride <= 0 {
        return 0;
    }
    let w = sw.min(max_w - dx);
    let h = sh.min(max_h - dy);
    if w <= 0 || h <= 0 {
        return 0;
    }
    for y in 0..h {
        let s = unsafe { src.add((y * sw * 4) as usize) };
        let d = unsafe { dst.add(((dy + y) * stride + dx) as usize) };
        for x in 0..w {
            let (r, g, b) = unsafe {
                (
                    *s.add((x * 4) as usize) as u32,
                    *s.add((x * 4 + 1) as usize) as u32,
                    *s.add((x * 4 + 2) as usize) as u32,
                )
            };
            unsafe { *d.add(x as usize) = (r << 16) | (g << 8) | b };
        }
    }
    h
}

pub fn browser_pause(_apps: &mut Apps) {}

pub fn browser_resume(apps: &mut Apps) {
    apps.browser.sync_engine();
}

pub fn browser_can_back(apps: &Apps) -> bool {
    apps.browser.hist_at > 0
}

pub fn browser_web_back(apps: &mut Apps) {
    apps.browser.back();
}

/// The engine paints in-process, so there is no per-frame WebView pull.
pub fn browser_frame(_apps: &mut Apps, _osk: bool) -> bool {
    false
}

/// Index of the start-page chip under `point`, if any.
fn start_chip_at(point: (i64, i64)) -> Option<usize> {
    if point.1 < START_TOP || point.0 < 20 || point.0 >= 460 {
        return None;
    }
    let row = (point.1 - START_TOP) / START_PITCH;
    if row < 0 || row >= 2 {
        return None;
    }
    let within = (point.1 - START_TOP) % START_PITCH;
    if within >= START_H {
        return None;
    }
    let col = if point.0 < 230 { 0 } else { 1 };
    let index = (row * 2 + col) as usize;
    if index < START_CHIPS {
        Some(index)
    } else {
        None
    }
}

pub fn browser_touch_down(apps: &mut Apps, point: (i64, i64)) -> bool {
    // The tab sheet and the overflow menu are modal: while either is up the page
    // under it must not start a scroll drag, and the scrim tap that dismisses it
    // must not also land on a link.
    if apps.browser.show_tabs || apps.browser.show_menu {
        return true;
    }
    if !in_web_content(point) {
        return false;
    }
    let browser = &mut apps.browser;
    browser.touch_active = true;
    browser.drag_y = point.1;
    browser.drag_total = 0;
    true
}

/// Previous touch point forwarded to the map, packed as `x << 16 | y` with
/// `u64::MAX` meaning "no previous point". `MapApp::drag` takes deltas while the
/// shell only sees absolute positions.
static MAP_DRAG_LAST: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(u64::MAX);

/// Start a map pan. The press point is the first reference, so a gesture that
/// the device delivers as a single move (Android batches historical samples
/// into one MotionEvent) still pans by the full travel instead of spending its
/// only move on establishing the origin.
pub fn maps_touch_begin(apps: &mut Apps, point: (i64, i64)) {
    // A finger landing on the map stops any inertia glide immediately, so
    // "catch the map" behaves like a real one.
    apps.maps.stop_motion();
    let packed = ((point.0 as u64 & 0xffff) << 16) | (point.1 as u64 & 0xffff);
    MAP_DRAG_LAST.store(packed, Ordering::Relaxed);
}

/// Forward a touch move inside the Maps app so the map pans with the finger.
pub fn maps_touch_move(apps: &mut Apps, point: (i64, i64)) {
    let packed = ((point.0 as u64 & 0xffff) << 16) | (point.1 as u64 & 0xffff);
    let previous = MAP_DRAG_LAST.swap(packed, Ordering::Relaxed);
    if previous == u64::MAX {
        return;
    }
    let px = ((previous >> 16) & 0xffff) as i64;
    let py = (previous & 0xffff) as i64;
    apps.maps.drag(point.0 - px, point.1 - py);
}

/// Forward a touch move inside the Photos app so a swipe steps through the
/// gallery. The shell only sees absolute points, so the delta is measured here
/// exactly like the Maps pan does.
pub fn photos_touch_begin(apps: &mut Apps, point: (i64, i64)) {
    PHOTO_DRAG_LAST.store(pack_point(point), Ordering::Relaxed);
    apps.photos.touch_begin(point);
}

pub fn photos_touch_move(apps: &mut Apps, point: (i64, i64)) {
    let previous = PHOTO_DRAG_LAST.swap(pack_point(point), Ordering::Relaxed);
    if previous == u64::MAX {
        return;
    }
    let px = ((previous >> 16) & 0xffff) as i64;
    let py = (previous & 0xffff) as i64;
    apps.photos.drag(point.0 - px, point.1 - py);
}

/// A finger lift: the viewer decides whether the accumulated drag closed it or
/// stepped to the next photo.
pub fn photos_touch_end(apps: &mut Apps) {
    if PHOTO_DRAG_LAST.swap(u64::MAX, Ordering::Relaxed) != u64::MAX {
        apps.photos.touch_end();
    }
}

fn pack_point(point: (i64, i64)) -> u64 {
    ((point.0 as u64 & 0xffff) << 16) | (point.1 as u64 & 0xffff)
}

/// Previous touch point forwarded to the photo viewer.
static PHOTO_DRAG_LAST: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(u64::MAX);

/// True while the app still has background work that needs frames even with no
/// input. Without this a map only fetched a tile per touch, and the photo grid
/// filled in one thumbnail at a time only when the user prodded the screen.
pub fn app_busy(apps: &Apps, app: AppKind) -> bool {
    match app {
        AppKind::Maps => apps.maps.busy(),
        AppKind::Photos => apps.photos.busy(),
        AppKind::Files => apps.files.busy(),
        AppKind::Browser => apps.browser.busy(),
        AppKind::Weather => apps.weather.busy(),
        AppKind::Notes => apps.notes.busy(),
        _ => false,
    }
}

pub fn browser_touch_move(apps: &mut Apps, point: (i64, i64)) {
    let browser = &mut apps.browser;
    if !browser.touch_active {
        return;
    }
    let dy = point.1 - browser.drag_y;
    if dy == 0 {
        return;
    }
    browser.drag_y = point.1;
    browser.drag_total += dy.abs();
    if browser.mb_ok {
        // A guest frame cannot be re-rendered per move (tens of milliseconds),
        // so the drag only moves a target; `poll` collapses it into one render
        // once the finger has been still for a moment.
        browser.mb_target = (browser.mb_target - dy).clamp(0, crate::mb::max_scroll());
        browser.mb_render_at = k::uptime_ms() + 140;
        return;
    }
    let target = browser.scroll_px - dy;
    browser.set_scroll_px(target);
}

pub fn browser_touch_up(apps: &mut Apps, point: (i64, i64)) {
    let browser = &mut apps.browser;
    if !browser.touch_active {
        return;
    }
    browser.touch_active = false;
    let dragged = browser.drag_total;
    browser.drag_total = 0;
    if dragged > 12 || !in_web_content(point) {
        return;
    }
    if !browser.web_ok && !browser.pending {
        if let Some(index) = start_chip_at(point) {
            let (_, url) = WEB_START[index];
            let mut copy = [0u8; 256];
            let n = url.len().min(copy.len());
            copy[..n].copy_from_slice(&url.as_bytes()[..n]);
            let again = core::str::from_utf8(&copy[..n]).unwrap_or("");
            if !again.is_empty() {
                browser.load_url(again, true);
            }
            return;
        }
    }
    let rect = browser.content();
    // A guest frame carries its own link rectangles, in viewport coordinates.
    if browser.mb_ok {
        let lx = point.0 - rect.x as i64;
        let ly = point.1 - rect.y as i64;
        if let Some(href) = crate::mb::hit(lx, ly) {
            let mut current = [0u8; 256];
            let n = browser.url_len.min(current.len());
            current[..n].copy_from_slice(&browser.url[..n]);
            let mut url = [0u8; 512];
            let base = core::str::from_utf8(&current[..n]).unwrap_or("");
            let un = crate::mb::resolve(base, href, &mut url);
            if un > 0 {
                if let Ok(next) = core::str::from_utf8(&url[..un]) {
                    browser.load_url(next, true);
                }
            }
            return;
        }
    }
    let mut target = [0u8; 512];
    let mut field = crate::web::NIL;
    let mut len = 0usize;
    {
        let engine = crate::web::engine::engine();
        // A form control wins over a link: tapping inside a button or a text
        // field must not follow the surrounding anchor.
        let dx = point.0 as i32 - rect.x;
        let dy = point.1 as i32 - rect.y + engine.vp.scroll_y;
        field = engine.field_at(dx, dy);
    }
    if field != crate::web::NIL {
        let action = {
            let engine = crate::web::engine::engine();
            engine.activate_field(field, rect.w, rect.h)
        };
        match action {
            1 => {
                // Text field: raise the keyboard and route typing to the page.
                browser.field_focus = true;
                browser.editing = true;
                return;
            }
            2 => {
                browser.field_focus = false;
                browser.after_page_change();
                return;
            }
            _ => {
                browser.field_focus = false;
                return;
            }
        }
    }
    {
        let engine = crate::web::engine::engine();
        if let Some(href) = engine.link_at(rect, point.0 as i32, point.1 as i32) {
            // Copy the fragment out: the string borrows the document, and the
            // scroll below needs the engine mutably.
            let mut frag = [0u8; 64];
            let mut frag_len = 0usize;
            {
                let raw = engine.dom.str(href).as_bytes();
                if raw.len() > 1 && raw[0] == b'#' {
                    frag_len = (raw.len() - 1).min(frag.len());
                    frag[..frag_len].copy_from_slice(&raw[1..1 + frag_len]);
                }
            }
            if frag_len > 0 {
                // A same-page link: jump to the named element. Reloading the
                // page here would throw away the reader's scroll position and
                // cost a needless request.
                if engine.scroll_to_anchor(&frag[..frag_len]) {
                    browser.scroll_px = engine.vp.scroll_y as i64;
                    browser.sync_engine();
                }
                return;
            }
            len = engine.resolve(href, &mut target);
        }
    }
    if len == 0 {
        // Nothing navigable under the finger: hand the tap to the page. A
        // DOM click listener on the element fires at once; the zoom gesture
        // needs a second tap near the same spot, because toggling the scale
        // on every stray touch of an inert area would be unusable.
        let engine = crate::web::engine::engine();
        let now = k::uptime_ms();
        let last = LAST_TAP_MS.load(Ordering::Relaxed);
        let packed = LAST_TAP_XY.load(Ordering::Relaxed);
        let lx = (packed >> 32) as i32;
        let ly = (packed & 0xffff_ffff) as i32;
        let double = now.wrapping_sub(last) < 350
            && (point.0 as i32 - lx).abs() < 40
            && (point.1 as i32 - ly).abs() < 40;
        LAST_TAP_MS.store(now, Ordering::Relaxed);
        LAST_TAP_XY.store(
            ((point.0 as i32 as u32 as u64) << 32) | (point.1 as i32 as u32 as u64),
            Ordering::Relaxed,
        );
        if engine.tap(point.0 as i32 - rect.x, point.1 as i32 - rect.y, double) {
            browser.scroll_px = engine.vp.scroll_y as i64;
            browser.sync_engine();
        }
        return;
    }
    let mut url = [0u8; 512];
    url[..len].copy_from_slice(&target[..len]);
    if let Ok(text) = core::str::from_utf8(&url[..len]) {
        browser.field_focus = false;
        browser.load_url(text, true);
    }
}

pub struct ApkApp {
    names: [[u8; 32]; 8],
    name_lens: [usize; 8],
    count: usize,
    selected: Option<usize>,
    info: k::apk::ApkInfo,
}

impl ApkApp {
    fn refresh(&mut self) {
        self.count = 0;
        self.selected = None;
        let mut buffer = [0u8; 512];
        if let Some(n) = k::listdir("/disk", &mut buffer) {
            for name in buffer[..n].split(|&b| b == 0) {
                if name.len() > 4 && &name[name.len() - 4..] == b".apk" && self.count < 8 {
                    let len = name.len().min(32);
                    self.names[self.count][..len].copy_from_slice(&name[..len]);
                    self.name_lens[self.count] = len;
                    self.count += 1;
                }
            }
        }
    }
}

pub struct DvmApp {
    names: [[u8; 32]; 8],
    name_lens: [usize; 8],
    count: usize,
    selected: Option<usize>,
    output: [u8; 1024],
    out_len: usize,
    ok: bool,
    err: [u8; 48],
    err_len: usize,
}

impl DvmApp {
    fn refresh(&mut self) {
        self.count = 0;
        self.selected = None;
        self.out_len = 0;
        self.ok = false;
        self.err_len = 0;
        let mut buffer = [0u8; 512];
        if let Some(n) = k::listdir("/disk", &mut buffer) {
            for name in buffer[..n].split(|&b| b == 0) {
                if name.len() > 4 && &name[name.len() - 4..] == b".dex" && self.count < 8 {
                    let len = name.len().min(32);
                    self.names[self.count][..len].copy_from_slice(&name[..len]);
                    self.name_lens[self.count] = len;
                    self.count += 1;
                }
            }
        }
    }
}

use libkimi::kplugin::{self, PluginInfo, TYPE_APP, TYPE_SERVICE, TYPE_UI};

const EMPTY_PLUGIN: PluginInfo = PluginInfo {
    id: [0; 48], id_len: 0, name: [0; 48], name_len: 0,
    version: [0; 16], version_len: 0, ptype: TYPE_APP, runtime: 0, enabled: false,
};

const PLUGIN_ROWS: usize = 8;

pub struct Plugins {
    items: [PluginInfo; 32],
    count: usize,
    scroll: usize,
    selected: Option<usize>,
    status: [u8; 64],
    status_len: usize,
    confirm_uninstall: bool,
    view: u8,
    import_paths: [[u8; 96]; 8],
    import_lens: [usize; 8],
    import_count: usize,
    run_show: bool,
    run_out: [u8; 2048],
    run_len: usize,
}

impl Plugins {
    fn new() -> Self {
        Self {
            items: [EMPTY_PLUGIN; 32],
            count: 0,
            scroll: 0,
            selected: None,
            status: [0; 64],
            status_len: 0,
            confirm_uninstall: false,
            view: 0,
            import_paths: [[0; 96]; 8],
            import_lens: [0; 8],
            import_count: 0,
            run_show: false,
            run_out: [0; 2048],
            run_len: 0,
        }
    }

    fn set_status(&mut self, text: &str) {
        self.status_len = text.len().min(64);
        self.status[..self.status_len].copy_from_slice(&text.as_bytes()[..self.status_len]);
    }

    fn refresh(&mut self) {
        self.count = kplugin::list(&mut self.items);
        self.confirm_uninstall = false;
        self.run_show = false;
        if self.scroll + PLUGIN_ROWS > self.count {
            self.scroll = self.count.saturating_sub(PLUGIN_ROWS);
        }
        if let Some(i) = self.selected {
            if i >= self.count {
                self.selected = None;
            }
        }
    }

    fn scan_imports(&mut self) {
        self.import_count = 0;
        k::kpkg::scan_plugin_imports(|path| {
            if self.import_count >= 8 {
                return;
            }
            let slot = self.import_count;
            let b = path.as_bytes();
            let n = b.len().min(96);
            self.import_paths[slot][..n].copy_from_slice(&b[..n]);
            self.import_lens[slot] = n;
            self.import_count += 1;
        });
    }

    fn install_import(&mut self, slot: usize) {
        if slot >= self.import_count {
            return;
        }
        let path = slice_str(&self.import_paths[slot][..self.import_lens[slot]]);
        if kplugin::install(path) {
            self.set_status("Plugin installed");
            self.view = 0;
            self.refresh();
        } else {
            self.set_status("Install failed (bad manifest?)");
        }
    }

    fn toggle_selected(&mut self) {
        let Some(i) = self.selected else { return };
        let info = self.items[i];
        let on = !info.enabled;
        if kplugin::set_enabled(info.id_str(), on) {
            self.items[i].enabled = on;
            self.set_status(if on { "Plugin enabled" } else { "Plugin disabled" });
        } else {
            self.set_status("Toggle failed");
        }
    }

    fn uninstall_selected(&mut self) {
        let Some(i) = self.selected else { return };
        if !self.confirm_uninstall {
            self.confirm_uninstall = true;
            return;
        }
        let id = self.items[i].id_str();
        if kplugin::uninstall(id) {
            self.set_status("Plugin uninstalled");
            self.selected = None;
            self.refresh();
        } else {
            self.set_status("Uninstall failed");
        }
    }

    fn primary_action(&mut self, screen: &Screen) {
        let Some(i) = self.selected else { return };
        let info = self.items[i];
        match info.ptype {
            TYPE_APP => {
                self.set_status("Running...");
                screen.reset_dirty();
                screen.text(170, 156, "Running...", 1, ACCENT());
                if let Some(d) = screen.dirty_rect() {
                    k::fb_present(d[0] as u64, d[1] as u64, d[2] as u64, d[3] as u64);
                }
                let mut rel = [0u8; 160];
                if let Some(rn) = plugin_sysroot_entry(info.id_str(), &mut rel) {
                    if let Some((code, n)) = k::linux_run(slice_str(&rel[..rn]), "", &mut self.run_out) {
                        self.run_len = n;
                        self.run_show = true;
                        let mut line = [0u8; 64];
                        let mut used = 0;
                        let mut num = [0u8; 20];
                        push_str(&mut line, &mut used, b"Exited with code ");
                        push_str(&mut line, &mut used, unsigned(code, &mut num).as_bytes());
                        self.set_status(slice_str(&line[..used]));
                        return;
                    }
                }
                // python / node / npm plugins: capture stdout via the manifest
                // runner (the sysroot linux_run path above only fits Alpine
                // binaries). This is what makes console tools show results.
                if let Some((code, n)) = k::plugin_run_out(info.id_str(), &mut self.run_out) {
                    self.run_len = n;
                    self.run_show = true;
                    let mut line = [0u8; 64];
                    let mut used = 0;
                    let mut num = [0u8; 20];
                    push_str(&mut line, &mut used, b"Exited with code ");
                    push_str(&mut line, &mut used, unsigned(code, &mut num).as_bytes());
                    self.set_status(slice_str(&line[..used]));
                    return;
                }
                match kplugin::run(info.id_str()) {
                    Some(code) => {
                        let mut line = [0u8; 64];
                        let mut used = 0;
                        let mut num = [0u8; 20];
                        push_str(&mut line, &mut used, b"Exited with code ");
                        push_str(&mut line, &mut used, unsigned(code, &mut num).as_bytes());
                        self.set_status(slice_str(&line[..used]));
                    }
                    None => self.set_status("Run unavailable on this host"),
                }
            }
            TYPE_UI => self.apply_ui_plugin(info),
            TYPE_SERVICE => {
                kplugin::start_services();
                self.set_status("Services started");
            }
            _ => {}
        }
    }

    fn apply_ui_plugin(&mut self, info: PluginInfo) {
        let id = info.id_str();
        if !kplugin::apply_ui(id) {
            self.set_status("No bundled theme found");
            return;
        }
        let mut path = [0u8; 160];
        let mut used = 0;
        push_str(&mut path, &mut used, b"/disk/plugins/");
        push_str(&mut path, &mut used, id.as_bytes());
        push_str(&mut path, &mut used, b"/plugin.json");
        let mut buf = [0u8; 2048];
        let n = read_disk_file(slice_str(&path[..used]), &mut buf);
        let data = &buf[..n];
        let mut applied = false;
        let mut asset = [0u8; 48];
        if let Some(an) = json_str(data, b"theme", &mut asset) {
            let mut tp = [0u8; 160];
            let mut tn = 0;
            push_str(&mut tp, &mut tn, b"/disk/plugins/");
            push_str(&mut tp, &mut tn, id.as_bytes());
            push_str(&mut tp, &mut tn, b"/");
            push_str(&mut tp, &mut tn, &asset[..an]);
            if crate::theme::load_theme_file(slice_str(&tp[..tn]), slice_str(&asset[..an])) {
                applied = true;
            }
        }
        if let Some(an) = json_str(data, b"font", &mut asset) {
            let mut fp = [0u8; 160];
            let mut fnn = 0;
            push_str(&mut fp, &mut fnn, b"/disk/plugins/");
            push_str(&mut fp, &mut fnn, id.as_bytes());
            push_str(&mut fp, &mut fnn, b"/");
            push_str(&mut fp, &mut fnn, &asset[..an]);
            if crate::font_store::load(slice_str(&fp[..fnn]), slice_str(&asset[..an])) {
                crate::theme::apply_font(4);
                applied = true;
            }
        }
        if applied {
            save_theme_cfg();
            self.set_status("UI plugin applied");
        } else {
            self.set_status("Theme/font parse failed");
        }
    }
}

pub struct PluginLauncher {
    items: [PluginInfo; 16],
    count: usize,
}

pub fn launcher_refresh(apps: &mut Apps) {
    let mut all = [EMPTY_PLUGIN; 32];
    let n = kplugin::list(&mut all);
    let launcher = &mut apps.plugin_home;
    launcher.count = 0;
    for i in 0..n {
        if all[i].ptype == TYPE_APP && all[i].enabled && launcher.count < launcher.items.len() {
            launcher.items[launcher.count] = all[i];
            launcher.count += 1;
        }
    }
}

pub fn launcher_count(apps: &Apps) -> usize {
    apps.plugin_home.count
}

pub fn launcher_name(apps: &Apps, index: usize) -> &str {
    apps.plugin_home.items[index].name_str()
}

pub fn launcher_run(apps: &mut Apps, index: usize) -> Option<u64> {
    if index >= apps.plugin_home.count {
        return None;
    }
    kplugin::run(apps.plugin_home.items[index].id_str())
}

pub struct Apps {
    pub music: Music,
    pub notes: Notes,
    pub maps: Maps,
    pub photos: Photos,
    pub files: Files,
    pub weather: Weather,
    pub terminal: Terminal,
    pub browser: Browser,
    pub apk: ApkApp,
    pub dvm: DvmApp,
    pub market: Market,
    pub monitor: Monitor,
    pub plugins: Plugins,
    pub plugin_home: PluginLauncher,
    pub ai: crate::ai::Ai,
    pub oc: crate::opencode::Oc,
    pub agents: crate::agents::AgentHub,
}

pub(crate) fn slice_str(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("")
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Percent-decode a URL for display only: `%20` and `+` become spaces so a
/// search query or a deep link reads as the user typed it. Truncated escapes
/// and stray `%` are copied through, so nothing can be misread as a control.
pub(crate) fn display_url(src: &[u8], out: &mut [u8; 512]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i < src.len() && n + 1 < out.len() {
        let c = src[i];
        let decoded = if c == b'%' && i + 2 < src.len() {
            match (hex_digit(src[i + 1]), hex_digit(src[i + 2])) {
                (Some(hi), Some(lo)) => {
                    i += 2;
                    Some((hi << 4) | lo)
                }
                _ => None,
            }
        } else if c == b'+' {
            Some(b' ')
        } else {
            None
        };
        let value = decoded.unwrap_or(c);
        // Control bytes would break the text renderer, and a decoded byte may
        // be an invalid UTF-8 fragment; keep it only when it is printable
        // ASCII or the start of a multi-byte sequence.
        if value >= 0x20 && value != 0x7f {
            out[n] = value;
            n += 1;
        }
        i += 1;
    }
    // Trim any trailing partial UTF-8 sequence so the string stays valid.
    while n > 0 && core::str::from_utf8(&out[..n]).is_err() {
        n -= 1;
    }
    n
}

// theme::save now persists custom palettes (to /disk/theme_custom.cfg with a
// sentinel index), so always save the current theme/font selection.
fn save_theme_cfg() {
    crate::theme::save();
}

fn unsigned(value: u64, buffer: &mut [u8; 20]) -> &str {
    let mut index = buffer.len();
    let mut value = value;
    loop {
        index -= 1;
        buffer[index] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    slice_str(&buffer[index..])
}

fn signed(value: i64, buffer: &mut [u8; 20]) -> &str {
    let negative = value < 0;
    let mut magnitude = value.unsigned_abs();
    let mut index = buffer.len();
    loop {
        index -= 1;
        buffer[index] = b'0' + (magnitude % 10) as u8;
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }
    if negative {
        index -= 1;
        buffer[index] = b'-';
    }
    slice_str(&buffer[index..])
}

fn two(value: u64, buffer: &mut [u8; 2]) {
    buffer[0] = b'0' + (value / 10) as u8 % 10;
    buffer[1] = b'0' + (value % 10) as u8;
}

/// Short reason text for an HTTP failure status, appended after `HTTP <code>`.
fn http_reason(code: u64) -> &'static [u8] {
    match code {
        400 => b" bad request",
        401 => b" unauthorized",
        403 => b" forbidden",
        404 => b" not found",
        405 => b" method not allowed",
        408 => b" timeout",
        410 => b" gone",
        429 => b" too many requests",
        500 => b" server error",
        502 => b" bad gateway",
        503 => b" unavailable",
        504 => b" gateway timeout",
        _ => b"",
    }
}

fn push_str(dst: &mut [u8], used: &mut usize, src: &[u8]) {
    let take = src.len().min(dst.len() - *used);
    dst[*used..*used + take].copy_from_slice(&src[..take]);
    *used += take;
}

fn push_int(dst: &mut [u8], used: &mut usize, mut v: usize) {
    let mut digits = [0u8; 8];
    let mut n = 0usize;
    if v == 0 {
        push_str(dst, used, b"0");
        return;
    }
    while v > 0 && n < digits.len() {
        digits[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    while n > 0 {
        n -= 1;
        push_str(dst, used, &digits[n..n + 1]);
    }
}

/// One-shot guard: parse the Hub disk cache the first time the Avatars tab is
/// drawn, so a relaunch shows the list instantly instead of an empty page.
static HUB_CACHE_TRIED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Last page tap, for the double-tap zoom gesture: the uptime in ms and the
/// packed `(x << 32) | y` app point of that tap.
static LAST_TAP_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static LAST_TAP_XY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// One-shot guard: fetch the remote avatar catalog the first time the Avatars
/// tab is opened in a session.
static CATALOG_TRIED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Rows visible at once in the Avatars list.
const AV_ROWS: i64 = 6;
/// Vertical pitch of one Avatars row and the height of its rounded box. These
/// follow the same two-line rhythm as the Store tab so the two tabs read alike.
const AV_PITCH: i64 = 72;
const AV_ROW_H: i64 = 64;
/// y of the first Avatars row, directly under the Hub session bar.
const AV_TOP: i64 = 244;
/// y of the paging row under the list (Up / More / Down + count). It follows the
/// number of rows that actually fit, so the controls stay above the keyboard.
fn av_ctrl_y(osk: bool) -> i64 {
    AV_TOP + av_rows(osk) * AV_PITCH + 6
}

/// Rows that fit above the on-screen keyboard, if it is open.
fn av_rows(osk: bool) -> i64 {
    if osk {
        2
    } else {
        AV_ROWS
    }
}

/// One Avatars row: rounded box, a 56x56 thumbnail (or a monogram when the
/// picture has not arrived), a scale-2 name and a scale-1 subtitle. The whole
/// row is the tap target, so no per-row button is needed.
///
/// `thumb` is the Hub entry index, which is all `hub::thumbs` needs to look up
/// pixels; installed models have no Hub entry and pass `None`.
fn av_row(screen: &Screen, y: i64, name: &str, sub: &str, sub_color: u32, thumb: Option<usize>) {
    screen.round_rect(20, y, 440, AV_ROW_H, 16, SURFACE());
    // Thumbnail well: the 1 px outline is the well showing through a square
    // that is drawn one pixel inside it.
    let (tx, ty, ts) = (32, y + 4, 56);
    screen.round_rect(tx - 1, ty - 1, ts + 2, ts + 2, 15, OUTLINE());
    screen.round_rect(tx, ty, ts, ts, 14, SURFACE_HI());
    let shown = if name.is_empty() { "(untitled)" } else { name };
    match thumb.and_then(crate::hub::thumbs::get) {
        Some(px) => {
            screen.image_rounded(
                tx,
                ty,
                ts,
                ts,
                px,
                crate::hub::thumbs::TW as i64,
                crate::hub::thumbs::TH as i64,
                14,
                [0, 0, 480, 720],
            );
        }
        None => {
            // Monogram: the first glyph on a per-model accent, so a row without
            // a picture still reads as a specific avatar instead of a hole.
            // Exactly one glyph: two scale-2 characters already overflow the
            // 56 px square, and "Model 906817" rendered as "Mode" ran into the
            // name column.
            let end = shown
                .char_indices()
                .nth(1)
                .map_or(shown.len(), |(i, _)| i);
            let tint = match thumb {
                Some(i) => crate::hub::thumbs::tint(i),
                None => SURFACE_MAX(),
            };
            screen.round_rect(tx, ty, ts, ts, 14, tint);
            screen.text_centered(tx + ts / 2, ty + 22, &shown[..end], 2, TEXT());
        }
    }
    // Truncate on a UTF-8 boundary: Hub names are mostly Japanese, and slicing
    // mid-sequence would drop the whole label. The text column starts at 100
    // now, so the clamp is measured against the available width rather than a
    // fixed character count -- CJK glyphs are wider than the Latin ones the old
    // 26-character limit was tuned for. One width probe plus a ratio estimate
    // keeps this O(1) per row instead of re-measuring for every candidate cut.
    const NAME_COL: i64 = 348;
    let full = Screen::text_width(shown, 2);
    let mut cut = shown.len();
    if full > NAME_COL {
        cut = ((shown.len() as i64 * NAME_COL / full.max(1)) as usize).max(1);
        while cut > 0 && !shown.is_char_boundary(cut) {
            cut -= 1;
        }
        while cut > 0 && Screen::text_width(&shown[..cut], 2) > NAME_COL {
            cut -= 1;
            while cut > 0 && !shown.is_char_boundary(cut) {
                cut -= 1;
            }
        }
    }
    screen.text(100, y + 10, &shown[..cut], 2, TEXT());
    if !sub.is_empty() {
        screen.text(100, y + 38, sub, 1, sub_color);
    }
}

fn av_controls(screen: &Screen, y: i64, more: bool, count_text: &str) {
    screen.round_rect(20, y, 76, 36, 18, SURFACE_HI());
    screen.centered(58, y + 18, "← Prev", 14, TEXT());
    if more {
        screen.round_rect(104, y, 108, 36, 18, ACCENT_DIM());
        screen.centered(158, y + 18, "Load more", 14, ACCENT());
    }
    screen.round_rect(220, y, 76, 36, 18, SURFACE_HI());
    screen.centered(258, y + 18, "Next →", 14, TEXT());
    let w = Screen::measure(count_text, 14);
    screen.label(452 - w, y + 10, count_text, 14, MUTED());
}

/// Case-insensitive substring match, used by the Avatars search field.
fn av_matches(name: &str, query: &[u8]) -> bool {
    if query.is_empty() {
        return true;
    }
    let hay = name.as_bytes();
    if query.len() > hay.len() {
        return false;
    }
    let lower = |b: u8| -> u8 {
        if b.is_ascii_uppercase() {
            b + 32
        } else {
            b
        }
    };
    for start in 0..=(hay.len() - query.len()) {
        let mut ok = true;
        for k in 0..query.len() {
            if lower(hay[start + k]) != lower(query[k]) {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
    }
    false
}

/// How many catalog entries match the current query.
fn av_match_count(query: &[u8]) -> usize {
    let n = crate::pet3d::remote_count();
    let mut c = 0usize;
    for i in 0..n {
        if let Some((name, _)) = crate::pet3d::remote_entry(i) {
            if av_matches(name, query) {
                c += 1;
            }
        }
    }
    c
}

/// Catalog index of the `row`-th entry matching `query`, skipping `scroll`.
fn av_entry_at(query: &[u8], scroll: usize, row: i64) -> Option<usize> {
    let n = crate::pet3d::remote_count();
    let mut matched = 0usize;
    let mut shown = 0i64;
    for i in 0..n {
        let (name, _) = crate::pet3d::remote_entry(i)?;
        if !av_matches(name, query) {
            continue;
        }
        if matched < scroll {
            matched += 1;
            continue;
        }
        if shown == row {
            return Some(i);
        }
        matched += 1;
        shown += 1;
    }
    None
}

fn coord_x10k(value: f64) -> i64 {
    (value * 10_000.0 + if value < 0.0 { -0.5 } else { 0.5 }) as i64
}

fn location_fix() -> Option<(i64, i64, u64)> {
    let fields = k::location()?;
    if fields[3] == 0 {
        return None;
    }
    let lat = f64::from_bits(fields[0]);
    let lon = f64::from_bits(fields[1]);
    Some((coord_x10k(lat), coord_x10k(lon), fields[2]))
}

/// The last location fix in 1e-7 degrees, the unit `maps.rs` works in.
/// `location_fix` keeps 1e-4 degrees because that is what the settings screen
/// prints, so convert here rather than widening the shared helper.
pub fn map_location_x7() -> Option<(i64, i64)> {
    location_fix().map(|(lat_x4, lon_x4, _)| (lat_x4 * 1000, lon_x4 * 1000))
}

fn format_coord(x10k: i64, buffer: &mut [u8; 24]) -> &str {
    let negative = x10k < 0;
    let magnitude = x10k.unsigned_abs();
    let mut whole = magnitude / 10_000;
    let mut fraction = magnitude % 10_000;
    let mut index = buffer.len();
    for _ in 0..4 {
        index -= 1;
        buffer[index] = b'0' + (fraction % 10) as u8;
        fraction /= 10;
    }
    index -= 1;
    buffer[index] = b'.';
    loop {
        index -= 1;
        buffer[index] = b'0' + (whole % 10) as u8;
        whole /= 10;
        if whole == 0 {
            break;
        }
    }
    if negative {
        index -= 1;
        buffer[index] = b'-';
    }
    slice_str(&buffer[index..])
}

fn format_tenths(value: i64, buffer: &mut [u8; 20]) -> &str {
    let negative = value < 0;
    let magnitude = value.unsigned_abs();
    let mut whole = magnitude / 10;
    let mut index = buffer.len();
    index -= 1;
    buffer[index] = b'0' + (magnitude % 10) as u8;
    index -= 1;
    buffer[index] = b'.';
    loop {
        index -= 1;
        buffer[index] = b'0' + (whole % 10) as u8;
        whole /= 10;
        if whole == 0 {
            break;
        }
    }
    if negative {
        index -= 1;
        buffer[index] = b'-';
    }
    slice_str(&buffer[index..])
}

fn round_tenths(value: i64) -> i64 {
    if value >= 0 {
        (value + 5) / 10
    } else {
        -((-value + 5) / 10)
    }
}

fn format_ms(ms: u64, buffer: &mut [u8; 12]) -> &str {
    let total = ms / 1000;
    let minutes = total / 60;
    let seconds = total % 60;
    let mut used = 0;
    let mut num = [0u8; 20];
    push_str(buffer, &mut used, unsigned(minutes, &mut num).as_bytes());
    push_str(buffer, &mut used, b":");
    if seconds < 10 {
        push_str(buffer, &mut used, b"0");
    }
    push_str(buffer, &mut used, unsigned(seconds, &mut num).as_bytes());
    slice_str(&buffer[..used])
}

fn json_find(data: &[u8], key: &[u8]) -> Option<usize> {
    if key.len() + 2 > data.len() {
        return None;
    }
    let mut i = 0;
    while i + key.len() + 2 <= data.len() {
        if data[i] == b'"'
            && &data[i + 1..i + 1 + key.len()] == key
            && data[i + 1 + key.len()] == b'"'
        {
            return Some(i + key.len() + 2);
        }
        i += 1;
    }
    None
}

fn json_num_x10(data: &[u8], key: &[u8]) -> Option<i64> {
    let mut i = json_find(data, key)?;
    while i < data.len() && (data[i] == b' ' || data[i] == b':') {
        i += 1;
    }
    let negative = i < data.len() && data[i] == b'-';
    if negative {
        i += 1;
    }
    let mut whole = 0i64;
    let mut digits = 0;
    while i < data.len() && data[i].is_ascii_digit() {
        whole = whole.saturating_mul(10).saturating_add((data[i] - b'0') as i64);
        digits += 1;
        i += 1;
    }
    if digits == 0 {
        return None;
    }
    let mut tenth = 0i64;
    if i < data.len() && data[i] == b'.' {
        i += 1;
        if i < data.len() && data[i].is_ascii_digit() {
            tenth = (data[i] - b'0') as i64;
        }
    }
    let value = whole.saturating_mul(10).saturating_add(tenth);
    Some(if negative { -value } else { value })
}


impl Music {
    fn set_status(&mut self, text: &str) {
        self.status_len = text.len().min(self.status.len());
        self.status[..self.status_len].copy_from_slice(&text.as_bytes()[..self.status_len]);
    }

    fn refresh(&mut self) {
        let _ = k::mkdir("/disk/music");
        self.count = 0;
        self.scroll = 0;
        let mut buffer = [0u8; 2048];
        if let Some(n) = k::listdir("/disk/music", &mut buffer) {
            for name in buffer[..n].split(|&b| b == 0) {
                if name.is_empty() || name.last() == Some(&b'/') || self.count >= 16 {
                    continue;
                }
                let lower: [u8; 48] = {
                    let mut tmp = [0u8; 48];
                    let len = name.len().min(48);
                    for i in 0..len {
                        tmp[i] = name[i].to_ascii_lowercase();
                    }
                    tmp
                };
                let len = name.len().min(48);
                let audio = lower[..len].ends_with(b".mp3")
                    || lower[..len].ends_with(b".wav")
                    || lower[..len].ends_with(b".ogg")
                    || lower[..len].ends_with(b".m4a")
                    || lower[..len].ends_with(b".flac");
                if !audio || name.len() > 47 {
                    continue;
                }
                let i = self.count;
                self.names[i][..name.len()].copy_from_slice(name);
                self.name_len[i] = name.len() as u8;
                self.count += 1;
            }
        }
        if self.track >= self.count {
            self.track = 0;
        }
        if self.scroll + 4 > self.count {
            self.scroll = self.count.saturating_sub(4);
        }
    }

    fn sync(&mut self) {
        if let Some(q) = k::audio_query() {
            self.pos_ms = q[0];
            self.dur_ms = q[1];
            self.playing = q[2] != 0;
        }
    }

    fn play_track(&mut self, index: usize) {
        if index >= self.count {
            return;
        }
        let mut path = [0u8; 80];
        let mut used = 0;
        push_str(&mut path, &mut used, b"/disk/music/");
        push_str(&mut path, &mut used, &self.names[index][..self.name_len[index] as usize]);
        if k::audio_play(slice_str(&path[..used])) {
            self.track = index;
            self.playing = true;
            self.status_len = 0;
            self.sync();
        } else {
            self.set_status("Playback failed");
        }
    }

    fn toggle(&mut self) {
        if self.playing {
            k::audio_pause();
            self.playing = false;
        } else if self.count > 0 {
            if k::audio_resume() {
                self.playing = true;
            } else {
                self.play_track(self.track);
            }
        }
        self.sync();
    }

    fn next(&mut self) {
        if self.count > 0 {
            self.play_track((self.track + 1) % self.count);
        }
    }

    fn previous(&mut self) {
        if self.count > 0 {
            self.play_track((self.track + self.count - 1) % self.count);
        }
    }
}

pub fn has_music(music: &Music) -> bool { music.count > 0 }

pub fn home_music(music: &Music) -> (&str, &str, bool, i64) {
    if music.count == 0 {
        return ("No tracks", "Import music to begin", false, 0);
    }
    let title = slice_str(&music.names[music.track][..music.name_len[music.track] as usize]);
    let (pos, dur, playing) = match k::audio_query() {
        Some(q) => (q[0], q[1], q[2] != 0),
        None => (music.pos_ms, music.dur_ms, music.playing),
    };
    let progress = if dur > 0 {
        ((pos.min(dur) * 1000 / dur) as i64).clamp(0, 1000)
    } else {
        0
    };
    (title, "/disk/music", playing, progress)
}

pub fn home_music_toggle(apps: &mut Apps) {
    apps.music.toggle();
}

pub fn home_weather(weather: &Weather) -> Option<(i64, &'static str)> {
    if !weather.has_data() {
        return None;
    }
    Some((weather.temp_degrees(), weather.condition_label()))
}

/// Tap in the weather app. Returns true when the tap hit a control; the shell
/// ignores the value, but the Files/Photos handlers report it the same way.
fn weather_tap(apps: &mut Apps, point: (i64, i64)) -> bool {
    apps.weather.tap(point)
}

/// Weather: the module draws the gradient body; this owns the caller-owned
/// header strip above it (title and the time of the last reading).
fn draw_weather(screen: &Screen, weather: &Weather, _clock: [u64; 7]) {
    let width = screen.width();
    let height = screen.height();
    screen.fill(0, 93, width, height - 93, BLACK());
    // No second title row: the shell already draws the large "Weather" header
    // above the app surface, and the app itself carries the freshness line.
    let mut stamp = [0u8; 8];
    let n = weather.updated_label(&mut stamp);
    if n > 0 {
        let mut line = [0u8; 16];
        let mut used = 0;
        push_str(&mut line, &mut used, b"updated ");
        push_str(&mut line, &mut used, &stamp[..n]);
        let label = slice_str(&line[..used]);
        screen.text(width - 16 - Screen::text_width(label, 1), 100, label, 1, MUTED());
    }
    weather.draw(screen, (0, 129, width, height - 129 - 16));
}


impl Terminal {
    fn new() -> Self {
        Self {
            vt: crate::vt::Vt::new(),
            slot: None,
            started: false,
            exited: false,
            ctrl_next: false,
            input: [0; 200],
            input_len: 0,
            tui: false,
        }
    }

    fn note(&mut self, text: &str) {
        self.vt.feed(text.as_bytes());
        self.vt.feed(b"\r\n");
    }
}

// ---- interactive TUI terminal (PTY guest session) -------------------------

const TERM_CELL_W: i64 = 6;
const TERM_CELL_H: i64 = 13;
const TERM_X0: i64 = 12;
const TERM_Y0: i64 = 142;

fn terminal_bar_y(screen: &Screen, osk: bool) -> i64 {
    let limit = if osk { 440 } else { screen.height() - 30 };
    let room = ((limit - TERM_Y0 - 44) / TERM_CELL_H).max(4);
    let visible = room.min(crate::vt::ROWS as i64);
    TERM_Y0 + visible * TERM_CELL_H
}

fn terminal_start(apps: &mut Apps) {
    let t = &mut apps.terminal;
    if t.started {
        return;
    }
    t.started = true;
    t.vt.reset();
    t.note("KimiOS Terminal   /disk/home");
    t.note("  env  env setup  sh  git  node  python3  pip");
    t.note("  opencode  claude  codex  gemini  aider");
    t.note("");
}

/// Command-runner terminal: no child shell (its execve of dynamic musl binaries
/// fails, since the kernel can't find the interpreter). Each line is executed
/// through the guest loader via the libkimi shell, which runs node/python/npm
/// and resolves PATH - and, because the loader maps the interpreter for this
/// exec, dynamic binaries work.
pub fn command_frame(apps: &mut Apps) -> bool {
    let was_setup = apps.agents.setting_up();
    let changed = apps.agents.pump();
    if was_setup && !apps.agents.setting_up() && !apps.terminal.tui && apps.terminal.started {
        apps.terminal.note(k::shell::setup_message(k::guest_tools(0)));
    }
    terminal_frame(apps) || changed
}

fn terminal_frame(apps: &mut Apps) -> bool {
    let t = &mut apps.terminal;
    if !t.tui {
        return false;
    }
    let Some(slot) = t.slot else { t.tui = false; return true };
    let mut buf = [0u8; 4096];
    let mut changed = false;
    for _ in 0..8 {
        match k::proc_read(slot, &mut buf) {
            Some(0) | None => break,
            Some(n) => {
                t.vt.feed(&buf[..n]);
                changed = true;
                if n < buf.len() { break; }
            }
        }
    }
    if t.vt.resp_len > 0 {
        let mut resp = [0u8; 64];
        let n = t.vt.resp_len.min(64);
        resp[..n].copy_from_slice(&t.vt.resp[..n]);
        t.vt.resp_len = 0;
        let _ = k::proc_write(slot, &resp[..n]);
    }
    if let Some(Some(code)) = k::proc_status(slot) {
        let _ = k::proc_close(slot);
        t.slot = None;
        t.tui = false;
        let mut line = [0u8; 48];
        let mut n = 0;
        push_str(&mut line, &mut n, b"\r\n[exited ");
        let mut num = [0u8; 20];
        push_str(&mut line, &mut n, unsigned(code, &mut num).as_bytes());
        push_str(&mut line, &mut n, b"]\r\n");
        t.vt.feed(&line[..n]);
        changed = true;
    }
    t.vt.dirty = false;
    changed
}

/// Submit the current line: echo it, run it via the loader, render its output.
fn is_tui_cmd(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or(name);
    matches!(name,
        "opencode" | "claude" | "codex" | "gemini" | "aider"
        | "sh" | "ash" | "bash"
        | "top" | "htop" | "btop" | "vi" | "vim" | "nvim" | "less" | "more" | "most"
        | "nano" | "watch" | "tmux" | "screen" | "mc" | "man" | "fzf" | "dialog"
        | "ctop" | "ncdu" | "atop")
}

/// Launch a coding agent (from AI Studio's TUI button) directly in a Terminal PTY.
pub fn terminal_launch_agent(apps: &mut Apps, idx: usize) {
    terminal_start(apps);
    if apps.terminal.slot.is_some() {
        apps.agents.status = "Terminal is busy";
        return;
    }
    apps.terminal.input_len = 0;
    apps.terminal.vt.reset();
    if !k::proc_supported() {
        apps.terminal.note("Interactive PTY is unavailable on this host.");
        apps.terminal.note("Tip: run `env` here or configure /disk/remote-tty.cfg.");
        return;
    }
    match apps.agents.spawn(idx, "", crate::vt::ROWS as u64, crate::vt::COLS as u64) {
        Some(slot) => {
            apps.terminal.slot = Some(slot);
            apps.terminal.tui = true;
            apps.terminal.exited = false;
        }
        None => {
            apps.terminal.note("Agent binary not found yet.");
            apps.terminal.note("Install it from AI Studio -> Code, or run `env setup` first.");
        }
    }
}

fn terminal_exec_quick(apps: &mut Apps, cmd: &str) {
    terminal_start(apps);
    let b = cmd.as_bytes();
    let n = b.len().min(apps.terminal.input.len());
    apps.terminal.input[..n].copy_from_slice(&b[..n]);
    apps.terminal.input_len = n;
    terminal_run(apps);
    apps.agents.refresh();
}

fn terminal_tap(screen: &Screen, apps: &mut Apps, point: (i64, i64), osk: bool) {
    // Top quick-action & environment bar (y = 98..134).
    if (96..136).contains(&point.1) {
        if apps.terminal.tui {
            if (312..386).contains(&point.0) {
                if let Some(slot) = apps.terminal.slot {
                    let _ = k::proc_write(slot, b"\x03");
                }
            } else if (392..466).contains(&point.0) {
                if let Some(slot) = apps.terminal.slot.take() {
                    let _ = k::proc_kill(slot);
                    let _ = k::proc_close(slot);
                }
                apps.terminal.tui = false;
                apps.terminal.note("[session closed]");
            }
            return;
        }
        if (14..122).contains(&point.0) {
            terminal_exec_quick(apps, "env");
        } else if (128..226).contains(&point.0) {
            if apps.agents.setting_up() {
                apps.agents.toggle_setup();
                apps.terminal.note("Stopping setup...");
            } else {
                terminal_exec_quick(apps, "env setup");
            }
        } else if (232..302).contains(&point.0) {
            terminal_exec_quick(apps, "sh");
        } else if (308..382).contains(&point.0) {
            terminal_exec_quick(apps, "git --version");
        } else if (388..466).contains(&point.0) {
            apps.terminal.vt.reset();
        }
        return;
    }
    if apps.terminal.tui {
        let iy = terminal_bar_y(screen, osk);
        if point.1 >= iy && point.1 <= iy + 34 && point.0 >= 12 && point.0 < 460 {
            let idx = ((point.0 - 12) / 64).min(6) as usize;
            let seq: &[u8] = match idx {
                0 => b"\x1b", 1 => b"\t", 2 => b"\x03",
                3 => b"\x1b[D", 4 => b"\x1b[A", 5 => b"\x1b[B", _ => b"\x1b[C",
            };
            if let Some(slot) = apps.terminal.slot { let _ = k::proc_write(slot, seq); }
        }
    }
}

fn terminal_run(apps: &mut Apps) {
    let t = &mut apps.terminal;
    if t.slot.is_some() {return;}
    let n = t.input_len.min(t.input.len());
    let mut line = [0u8; 200];
    line[..n].copy_from_slice(&t.input[..n]);
    t.input_len = 0;
    t.vt.feed(b"$ ");
    t.vt.feed(&line[..n]);
    t.vt.feed(b"\r\n");
    let cmd = slice_str(&line[..n]).trim();
    if cmd.is_empty() {
        return;
    }
    if cmd == "clear" {
        t.vt.reset();
        return;
    }
    if cmd == "exit" {
        t.note("Close with the back arrow.");
        return;
    }
    // Split into program + args.
    let mut split = 0usize;
    while split < cmd.len() && !cmd.as_bytes()[split].is_ascii_whitespace() { split += 1; }
    let (prog, rest) = cmd.split_at(split);
    let rest = rest.trim();

    // Full-screen TUI -> run under a REAL PTY so it gets a tty and can draw.
    // The emulator/rendering is shared by Android and iOS; the guest runner is
    // Android-only because iOS forbids fork/exec of downloaded binaries.
    if cmd == "env setup" || cmd == "env install" {
        apps.agents.refresh();
        if !apps.agents.setting_up() { apps.agents.toggle_setup(); }
        t.note("Command tools: run env for status.");
        t.note(if apps.agents.setting_up() {"Installing in background..."} else {"Setup needs the Android host."});
        return;
    }
    if (is_tui_cmd(prog) && (!matches!(prog, "sh" | "ash" | "bash") || rest.is_empty() || rest.starts_with('-')))
        || (rest.is_empty() && matches!(prog, "node" | "python3" | "python")) {
        if !k::proc_supported() {
            if prog == "opencode" {
                t.note("No terminal backend configured.");
                t.note("On iPad, set /disk/remote-tty.cfg to a Kimi PTY bridge.");
            } else {
                t.note("No terminal backend configured.");
            }
            return;
        }
        t.vt.reset();
        match k::proc_spawn(prog, rest, crate::vt::ROWS as u64, crate::vt::COLS as u64) {
            Some(slot) => {
                t.slot = Some(slot);
                t.tui = true;
                t.exited = false;
                return;
            }
            None => {
                t.note("(PTY unavailable; running without a tty)");
            }
        }
    }

    // Normal command: run through the guest loader.
    let mut buf = [0u8; 8192];
    k::capture_begin();
    k::shell::exec(cmd.as_bytes());
    let cnt = k::capture_take(&mut buf);
    k::capture_end();
    if cnt > 0 {
        // Command output is not going through a tty, so plain "\n" has to be
        // turned into "\r\n" the way a cooked-mode terminal would, otherwise
        // every line would start where the previous one ended.
        let mut out = [0u8; 16384];
        let mut n = 0usize;
        let mut prev = 0u8;
        for &b in &buf[..cnt] {
            if b == b'\n' && prev != b'\r' {
                if n + 1 < out.len() {
                    out[n] = b'\r';
                    out[n + 1] = b'\n';
                    n += 2;
                }
            } else if n < out.len() {
                out[n] = b;
                n += 1;
            }
            prev = b;
        }
        t.vt.feed(&out[..n]);
    }
    if cnt == 0 || buf[cnt - 1] != b'\n' {
        t.vt.feed(b"\r\n");
    }
}

/// One-shot boot command: `/disk/term_boot.txt` holds a single command line that
/// runs as soon as the Terminal opens, then the file is deleted.  This is how a
/// script or `adb shell am start --es ...` can drive the shell without typing.
const TERM_BOOT: &str = "/disk/term_boot.txt";

/// Where a Windows program's console output is captured for the Files overlay.
const RUN_CAPTURE: &str = "/disk/tmp/win32_run.txt";

fn terminal_boot(apps: &mut Apps) {
    let Some((kind, size)) = k::stat(TERM_BOOT) else { return };
    if kind != 1 || size == 0 {
        let _ = k::unlink(TERM_BOOT);
        return;
    }
    let Some(handle) = k::open(TERM_BOOT) else { return };
    let mut buf = [0u8; 1024];
    let want = (size as usize).min(buf.len());
    let n = k::read_file(handle, 0, &mut buf[..want]);
    k::close(handle);
    let _ = k::unlink(TERM_BOOT);
    // Run each line as its own command, at most 12 of them.
    let mut at = 0usize;
    let mut ran = 0usize;
    while at < n && ran < 12 {
        let start = at;
        while at < n && buf[at] != b'\n' {
            at += 1;
        }
        let mut end = at;
        at += 1;
        while end > start && (buf[end - 1] == b'\r' || buf[end - 1] == b' ' || buf[end - 1] == b'\t') {
            end -= 1;
        }
        let line = &buf[start..end];
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let take = line.len().min(apps.terminal.input.len());
        apps.terminal.input[..take].copy_from_slice(&line[..take]);
        apps.terminal.input_len = take;
        terminal_run(apps);
        ran += 1;
    }
}

// ---- AI Studio (guest llama-server + streaming chat) ----------------------

fn ai_pick_model(apps: &mut Apps) {
    let ai = &mut apps.ai;
    ai.model_len = 0;
    let mut buf = [0u8; 1024];
    let Some(n) = k::listdir("/disk/models", &mut buf) else {
        ai.chat.set_status("No /disk/models - add a .gguf");
        return;
    };
    let mut best = [0u8; 48];
    let mut best_len = 0usize;
    let mut have_small = false;
    for name in buf[..n].split(|&b| b == 0) {
        if !name.ends_with(b".gguf") || name.len() > 47 {
            continue;
        }
        let small = name.windows(4).any(|w| w == b"230M");
        if best_len == 0 || (small && !have_small) {
            best[..name.len()].copy_from_slice(name);
            best_len = name.len();
            have_small = small;
        }
    }
    if best_len > 0 {
        ai.model[..best_len].copy_from_slice(&best[..best_len]);
        ai.model_len = best_len;
        ai.chat.set_status("Model ready - tap Start");
    } else {
        ai.chat.set_status("No .gguf in /disk/models");
    }
}

fn ai_open(apps: &mut Apps) {
    if apps.ai.chat.msg_count == 0 && apps.ai.model_len == 0 {
        ai_pick_model(apps);
    }
    apps.agents.refresh();
}

fn ai_toggle_server(apps: &mut Apps) {
    let ai = &mut apps.ai;
    if ai.server_slot.is_some() {
        if let Some(s) = ai.server_slot {
            let _ = k::proc_kill(s);
            let _ = k::proc_close(s);
        }
        ai.server_slot = None;
        ai.server_started = false;
        ai.chat.set_status("Server stopped");
        return;
    }
    if ai.model_len == 0 {
        ai_pick_model(apps);
        if apps.ai.model_len == 0 {
            return;
        }
    }
    let mut arg = [0u8; 220];
    let mut an = 0usize;
    push_str(&mut arg, &mut an, b"-m ../../models/");
    push_str(&mut arg, &mut an, &apps.ai.model[..apps.ai.model_len]);
    push_str(&mut arg, &mut an, b" --host 127.0.0.1 --port 8080 -c 2048 -t 4 --mmap -np 1");
    match k::proc_spawn("llama-server", slice_str(&arg[..an]), 0, 0) {
        Some(slot) => {
            apps.ai.server_slot = Some(slot);
            apps.ai.server_started = true;
            apps.ai.server_log_len = 0;
            apps.ai.chat.set_status("Loading model (may take ~20s)...");
        }
        None => apps.ai.chat.set_status("llama-server not installed"),
    }
}

fn ai_send(apps: &mut Apps) {
    let ai = &mut apps.ai;
    if ai.chat.input_len == 0 || ai.chat.streaming {
        return;
    }
    if ai.server_slot.is_none() {
        ai.chat.set_status("Tap Start to load the model first");
        return;
    }
    let mut text = [0u8; 200];
    let n = ai.chat.take_input(&mut text);
    ai.chat.push_msg(crate::chat::ROLE_USER, &text[..n]);
    match crate::ai::begin_chat(ai) {
        Some(slot) => ai.chat.begin(slot),
        None => ai.chat.set_status("Server not ready yet - wait/retry"),
    }
}

/// Per-frame pump: drain server log + stream SSE tokens, plus OpenCode when Code tab is active.
pub fn ai_frame(apps: &mut Apps) -> bool {
    let mut changed = false;
    {
        let ai = &mut apps.ai;
        if let Some(slot) = ai.server_slot {
            let mut buf = [0u8; 1024];
            if let Some(n) = k::proc_read(slot, &mut buf) {
                if n > 0 {
                    let room = ai.server_log.len() - ai.server_log_len;
                    if n > room {
                        let keep = ai.server_log_len.saturating_sub(n);
                        ai.server_log.copy_within(keep..ai.server_log_len, 0);
                        ai.server_log_len = keep;
                    }
                    let take = n.min(ai.server_log.len() - ai.server_log_len);
                    ai.server_log[ai.server_log_len..ai.server_log_len + take].copy_from_slice(&buf[..take]);
                    ai.server_log_len += take;
                    changed = true;
                }
            }
            if let Some(Some(_)) = k::proc_status(slot) {
                ai.server_slot = None;
                ai.server_started = false;
                ai.chat.set_status("Server exited");
                changed = true;
            }
        }
        if ai.chat.pump() {
            changed = true;
        }
    }
    if apps.ai.tab == 1 {
        if oc_frame(apps) {
            changed = true;
        }
    }
    changed
}

fn ai_key(apps: &mut Apps, code: u16, shift: bool) -> bool {
    if apps.ai.tab == 1 {
        return code_key(apps, code, shift);
    }
    if apps.ai.tab == 2 {
        return false;
    }
    let submit = crate::chat::key(&mut apps.ai.chat, code, shift);
    if submit {
        ai_send(apps);
    }
    true
}

fn code_key(apps: &mut Apps, code: u16, shift: bool) -> bool {
    if apps.agents.page == crate::agents::Page::Session && apps.agents.selected == 0 {
        return oc_key(apps, code, shift);
    }
    apps.agents.key(code, shift)
}

fn code_tap(screen: &Screen, apps: &mut Apps, point: (i64, i64), osk: bool) {
    if apps.agents.page == crate::agents::Page::Session && apps.agents.selected == 0 {
        oc_tap(screen, apps, point, osk);
        return;
    }
    apps.agents.tap(point, osk, apps.terminal.slot.is_some());
    if apps.agents.page == crate::agents::Page::Session && apps.agents.selected == 0 {
        oc_open(apps);
    }
}

fn ai_tap(screen: &Screen, apps: &mut Apps, point: (i64, i64), osk: bool) {
    // Top segmented mode bar: Chat | Code | Models (y = 98..142).
    if (98..142).contains(&point.1) && (20..460).contains(&point.0) {
        let tab = ((point.0 - 20) * 3 / 440).clamp(0, 2) as u8;
        if tab == 1 {
            apps.agents.open_list();
        } else if apps.agents.page == crate::agents::Page::Key {
            apps.agents.back();
        }
        apps.ai.tab = tab;
        return;
    }
    if apps.ai.tab == 1 {
        code_tap(screen, apps, point, osk);
        return;
    }
    if apps.ai.tab == 2 {
        // Models & PocketLLM workbench tab.
        // Local engine actions (y = 228..270).
        if (228..272).contains(&point.1) {
            if (36..234).contains(&point.0) {
                ai_pick_model(apps);
            } else if (246..444).contains(&point.0) {
                ai_toggle_server(apps);
            }
            return;
        }
        // 2x2 System Persona grid (y = 342..448).
        if (342..452).contains(&point.1) && (36..444).contains(&point.0) {
            let row = if point.1 >= 400 { 1 } else { 0 };
            let col = if point.0 >= 244 { 1 } else { 0 };
            apps.ai.persona = (row * 2 + col) as u8;
            return;
        }
        // Max tokens segmented selector (y = 516..560).
        if (516..562).contains(&point.1) && (36..444).contains(&point.0) {
            apps.ai.max_tokens_idx = ((point.0 - 36) * 4 / 408).clamp(0, 3) as u8;
            return;
        }
        // Temperature segmented selector (y = 608..652).
        if (608..654).contains(&point.1) && (36..444).contains(&point.0) {
            apps.ai.temp_idx = ((point.0 - 36) * 3 / 408).clamp(0, 2) as u8;
            return;
        }
        return;
    }
    // Chat tab status/action strip (y = 152..196).
    if (152..196).contains(&point.1) {
        if (274..364).contains(&point.0) {
            ai_toggle_server(apps);
        } else if (372..448).contains(&point.0) {
            apps.ai.chat.msg_count = 0;
            apps.ai.chat.partial_len = 0;
            apps.ai.chat.set_status("Cleared");
        } else if (20..268).contains(&point.0) {
            apps.ai.tab = 2;
        }
        return;
    }
    let max_y = if osk { 406 } else { 718 };
    // Send button on composer bar.
    if crate::chat::send_hit(max_y, point) && apps.ai.chat.input_len > 0 && !apps.ai.chat.streaming {
        ai_send(apps);
        return;
    }
    // Quick starter chips when chat is empty.
    if apps.ai.chat.msg_count == 0 && !apps.ai.chat.streaming {
        if let Some(idx) = crate::chat::starter_hit(204, max_y, osk, point) {
            let prompt = crate::chat::STARTERS_CHAT[idx].as_bytes();
            let n = prompt.len().min(apps.ai.chat.input.len());
            apps.ai.chat.input[..n].copy_from_slice(&prompt[..n]);
            apps.ai.chat.input_len = n;
            if apps.ai.server_started {
                ai_send(apps);
            }
        }
    }
}

fn oc_open(apps: &mut Apps) {
    apps.oc.refresh_installed();
    apps.agents.refresh();
    if !apps.oc.installed && apps.oc.status_len == 0 {
        apps.oc.set_status("Tap Install to download OpenCode");
    }
}

/// Per-frame pump for OpenCode + multi-agent CLI processes.
pub fn oc_frame(apps: &mut Apps) -> bool {
    let mut changed = apps.oc.pump_log();
    if apps.oc.pump_install() {
        changed = true;
    }
    if apps.agents.pump() {
        changed = true;
    }
    if apps.oc.ready && !apps.oc.auto_fetched {
        apps.oc.auto_fetched = true;
        apps.oc.fetch_models();
        changed = true;
    }
    apps.oc.last_poll = apps.oc.last_poll.wrapping_add(1);
    if apps.oc.pending && apps.oc.last_poll % 200 == 0 {
        if apps.oc.poll() {
            changed = true;
        }
    }
    changed
}

fn oc_key(apps: &mut Apps, code: u16, shift: bool) -> bool {
    let oc = &mut apps.oc;
    if oc.setup {
        if oc.edit == 0 {
            return false;
        }
        match key_event(code, shift) {
            Some((0, true)) => {
                if oc.edit == 1 && oc.base_len > 0 { oc.base_len -= 1; }
                else if oc.edit == 2 && oc.key_len > 0 { oc.key_len -= 1; }
            }
            Some((b'\n', _)) => {
                oc.fetch_cloud();
            }
            Some((byte, _)) => {
                if oc.edit == 1 && oc.base_len < oc.base.len() {
                    oc.base[oc.base_len] = byte;
                    oc.base_len += 1;
                } else if oc.edit == 2 && oc.key_len < oc.key.len() {
                    oc.key[oc.key_len] = byte;
                    oc.key_len += 1;
                }
            }
            None => return false,
        }
        return true;
    }
    if crate::chat::key(&mut oc.chat, code, shift) {
        oc.send();
    }
    true
}

fn oc_tap(screen: &Screen, apps: &mut Apps, point: (i64, i64), osk: bool) {
    let _ = screen;
    let oc = &mut apps.oc;
    if oc.setup {
        if (150..192).contains(&point.1) && (20..124).contains(&point.0) {
            oc.setup = false;
            oc.edit = 0;
            return;
        }
        if (206..250).contains(&point.1) && (20..460).contains(&point.0) {
            let slot = ((point.0 - 20) * 3 / 440).clamp(0, 2);
            if slot == 0 {
                oc.set_mode(crate::opencode::MODE_FREE);
            } else if slot == 1 {
                oc.set_mode(crate::opencode::MODE_LOCAL);
            } else {
                oc.mode = crate::opencode::MODE_CLOUD;
                oc.edit = 1;
            }
            return;
        }
        if oc.mode == crate::opencode::MODE_CLOUD {
            if (284..332).contains(&point.1) {
                oc.edit = 1;
                return;
            }
            if (362..410).contains(&point.1) {
                oc.edit = 2;
                return;
            }
            if (428..474).contains(&point.1) {
                if point.0 < 240 {
                    oc.fetch_cloud();
                } else {
                    oc.save_cloud();
                    oc.setup = false;
                    oc.edit = 0;
                }
                return;
            }
        }
        return;
    }
    // Action bar row (y = 152..196).
    if (152..196).contains(&point.1) {
        if (20..124).contains(&point.0) {
            if !oc.installed {
                oc.start_install();
            } else if oc.started {
                oc.stop_server();
            } else {
                oc.start_server();
            }
        } else if (132..236).contains(&point.0) {
            if oc.picker {
                oc.picker = false;
            } else {
                oc.fetch_models();
                oc.picker = true;
            }
        } else if (244..348).contains(&point.0) {
            oc.setup = true;
            oc.edit = if oc.mode == crate::opencode::MODE_CLOUD { 1 } else { 0 };
        } else if (356..460).contains(&point.0) {
            if oc.ready && point.0 >= 412 {
                let _ = k::open_url("http://127.0.0.1:4199/");
            } else {
                oc.chat.msg_count = 0;
                oc.chat.partial_len = 0;
                oc.chat.set_status("Cleared");
            }
        }
        return;
    }
    if oc.picker {
        if point.1 >= 210 {
            let idx = ((point.1 - 210) / 52) as usize;
            if idx < oc.model_count.min(8) {
                oc.select_model(idx);
                oc.picker = false;
            }
        }
        return;
    }
    let max_y = if osk { 406 } else { 718 };
    if crate::chat::send_hit(max_y, point) && oc.chat.input_len > 0 && !oc.chat.streaming {
        oc.send();
        return;
    }
    if oc.chat.msg_count == 0 && !oc.chat.streaming {
        if let Some(idx) = crate::chat::starter_hit(208, max_y, osk, point) {
            let prompt = crate::chat::STARTERS_CODE[idx].as_bytes();
            let n = prompt.len().min(oc.chat.input.len());
            oc.chat.input[..n].copy_from_slice(&prompt[..n]);
            oc.chat.input_len = n;
            if oc.ready {
                oc.send();
            }
        }
    }
}

fn draw_oc_body(screen: &Screen, oc: &crate::opencode::Oc, osk: bool) {
    let width = screen.width();
    if oc.setup {
        screen.round_rect(20, 152, 98, 38, 19, SURFACE_HI());
        screen.centered(69, 171, "← Back", 15, TEXT());
        screen.label(134, 160, "Provider setup", 19, TEXT());

        // 3-way provider selector card
        screen.round_rect(20, 206, 440, 46, 20, SURFACE());
        let modes = [("Free", crate::opencode::MODE_FREE), ("Local", crate::opencode::MODE_LOCAL), ("Cloud", crate::opencode::MODE_CLOUD)];
        for (i, (label, m)) in modes.iter().enumerate() {
            let x = 24 + i as i64 * 144;
            let active = oc.mode == *m;
            if active {
                screen.round_rect(x, 210, 140, 38, 16, ACCENT());
            }
            screen.centered(x + 70, 229, label, 16, if active { ON_ACCENT() } else { TEXT() });
        }
        if oc.mode == crate::opencode::MODE_CLOUD {
            screen.round_rect(20, 266, 440, 224, 24, SURFACE());
            screen.label(38, 280, "Base URL (OpenAI-compatible /v1)", 14, MUTED());
            screen.round_rect(36, 302, 408, 40, 14, if oc.edit == 1 { SURFACE_MAX() } else { SURFACE_HI() });
            let b = slice_str(&oc.base[..oc.base_len]);
            screen.label_fit(48, 312, if oc.base_len > 0 { b } else { "https://api.example.com/v1" }, 15, 384, if oc.base_len > 0 { TEXT() } else { MUTED() });

            screen.label(38, 354, "API Key", 14, MUTED());
            screen.round_rect(36, 376, 408, 40, 14, if oc.edit == 2 { SURFACE_MAX() } else { SURFACE_HI() });
            let mut kbuf = [b'*'; 44];
            let kl = oc.key_len.min(44);
            screen.label(48, 386, if oc.key_len > 0 { slice_str(&kbuf[..kl]) } else { "Tap to enter API key" }, 15, if oc.key_len > 0 { TEXT() } else { MUTED() });

            screen.round_rect(36, 432, 196, 42, 21, SURFACE_HI());
            screen.centered(134, 453, "Fetch models", 15, TEXT());
            screen.round_rect(248, 432, 196, 42, 21, ACCENT());
            screen.centered(346, 453, "Save & use", 15, ON_ACCENT());

            let st = slice_str(&oc.status[..oc.status_len]);
            if !st.is_empty() {
                screen.label_fit(26, 506, st, 15, 428, GREEN());
            }
        } else {
            screen.round_rect(20, 268, 440, 108, 24, SURFACE());
            let (title, sub) = if oc.mode == crate::opencode::MODE_FREE {
                ("Built-in Free Provider", "Uses OpenCode's default free tier models.")
            } else {
                ("Local GGUF Server", "Connects to AI Studio's local llama-server on :8080.")
            };
            screen.label(40, 290, title, 18, TEXT());
            screen.label_fit(40, 322, sub, 15, 400, MUTED());
        }
        return;
    }

    let (l0, bg0, fg0) = if !oc.installed {
        ("Install", ACCENT(), ON_ACCENT())
    } else if oc.started {
        ("Stop", RED_DIM(), RED())
    } else {
        ("Start", ACCENT(), ON_ACCENT())
    };
    screen.round_rect(20, 152, 104, 40, 20, bg0);
    screen.centered(72, 172, l0, 15, fg0);
    screen.round_rect(132, 152, 104, 40, 20, if oc.picker { ACCENT_DIM() } else { SURFACE_HI() });
    screen.centered(184, 172, "Model", 15, if oc.picker { ACCENT() } else { TEXT() });
    screen.round_rect(244, 152, 104, 40, 20, SURFACE_HI());
    screen.centered(296, 172, "Setup", 15, TEXT());
    screen.round_rect(356, 152, 104, 40, 20, SURFACE_HI());
    screen.centered(408, 172, if oc.ready { "Clear" } else { "Clear" }, 15, TEXT());

    if oc.installing {
        screen.round_rect(20, 248, 440, 160, 26, SURFACE());
        screen.centered(width / 2, 286, "Installing OpenCode", 20, TEXT());
        let bar_w = 360i64;
        let bx = (width - bar_w) / 2;
        screen.round_rect(bx, 324, bar_w, 16, 8, SURFACE_HI());
        let (fill, label): (i64, &str) = if oc.stage == 1 {
            if oc.dltotal > 0 {
                ((oc.dldone * bar_w as u64 / oc.dltotal) as i64, "Downloading...")
            } else {
                (bar_w / 24, "Connecting...")
            }
        } else {
            (bar_w, "Extracting libraries...")
        };
        screen.round_rect(bx, 324, fill.clamp(0, bar_w), 16, 8, ACCENT());
        let mut line = [0u8; 48];
        let mut ln = 0usize;
        if oc.dltotal > 0 && oc.stage == 1 {
            let pct = oc.dldone * 100 / oc.dltotal;
            let mut num = [0u8; 20];
            push_str(&mut line, &mut ln, unsigned(pct, &mut num).as_bytes());
            push_str(&mut line, &mut ln, b"%  ");
        }
        push_str(&mut line, &mut ln, label.as_bytes());
        screen.centered(width / 2, 366, slice_str(&line[..ln]), 15, MUTED());
        return;
    }

    if oc.picker {
        let n = oc.model_count.min(8);
        if n == 0 {
            screen.round_rect(20, 224, 440, 132, 24, SURFACE());
            screen.centered(width / 2, 272, "No models available", 19, TEXT());
            screen.centered(width / 2, 306, "Start the server or configure a provider in Setup", 15, MUTED());
            return;
        }
        for i in 0..n {
            let y = 210 + i as i64 * 52;
            let active = i == oc.sel_model;
            screen.round_rect(20, y, width - 40, 44, 16, if active { ACCENT_DIM() } else { SURFACE() });
            let e = oc.models[i];
            screen.label_fit(36, y + 12, e.name_str(), 16, 270, if active { ACCENT() } else { TEXT() });
            let pr = e.provider_str();
            let pw = Screen::measure(pr, 14);
            screen.label(width - 36 - pw, y + 14, pr, 14, MUTED());
        }
        return;
    }

    let max_y = if osk { 406 } else { 718 };
    let hint = if !oc.installed {
        "Tap Install to set up OpenCode (~200 MB)"
    } else if oc.model_count == 0 {
        "Start server and choose a coding model"
    } else {
        "Ask about code, files, or debugging"
    };
    crate::chat::draw_body_titled(
        screen,
        &oc.chat,
        204,
        max_y,
        osk,
        "Code Agent",
        hint,
        &crate::chat::STARTERS_CODE,
        "Ask OpenCode anything...",
    );
}

fn draw_oc(screen: &Screen, oc: &crate::opencode::Oc, osk: bool) {
    let width = screen.width();
    screen.fill(0, 93, width, screen.height() - 93, BLACK());
    draw_ai_tabs(screen, 1, false);
    draw_oc_body(screen, oc, osk);
}

/// Modal busy screen shown while a blocking install runs (the guest userland
/// has no threads to animate a live bar, so this presents a clear progress
/// indicator before the blocking work starts).
pub fn busy_overlay(screen: &Screen, label: &str) {
    let width = screen.width();
    let height = screen.height();
    screen.fill(0, 93, width, height - 93, BLACK());
    screen.text_centered(width / 2, 300, label, 2, TEXT());
    screen.text_centered(width / 2, 360, "working... please wait", 1, MUTED());
    if let Some(d) = screen.dirty_rect() {
        k::fb_present(d[0] as u64, d[1] as u64, d[2] as u64, d[3] as u64);
    }
}


fn read_disk_file(path: &str, buf: &mut [u8]) -> usize {
    let Some(handle) = k::open(path) else {
        return 0;
    };
    let n = k::read_file(handle, 0, buf);
    k::close(handle);
    n
}

fn json_str(data: &[u8], key: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut i = json_find(data, key)?;
    while i < data.len() && (data[i] == b' ' || data[i] == b':') {
        i += 1;
    }
    if i >= data.len() || data[i] != b'"' {
        return None;
    }
    i += 1;
    let mut n = 0;
    while i < data.len() && data[i] != b'"' {
        if n < out.len() {
            out[n] = data[i];
            n += 1;
        }
        i += 1;
    }
    Some(n)
}

fn json_str_is(data: &[u8], key: &[u8], want: &[u8]) -> bool {
    let mut buf = [0u8; 48];
    match json_str(data, key, &mut buf) {
        Some(n) => &buf[..n] == want,
        None => false,
    }
}

fn json_int(data: &[u8], key: &[u8]) -> Option<i64> {
    let mut i = json_find(data, key)?;
    while i < data.len() && matches!(data[i], b' ' | b'\t' | b'\r' | b'\n' | b':' | b'[') {
        i += 1;
    }
    let negative = i < data.len() && data[i] == b'-';
    if negative {
        i += 1;
    }
    let mut value = 0i64;
    let mut digits = 0;
    while i < data.len() && data[i].is_ascii_digit() {
        value = value.saturating_mul(10).saturating_add((data[i] - b'0') as i64);
        digits += 1;
        i += 1;
    }
    if digits == 0 {
        return None;
    }
    Some(if negative { -value } else { value })
}


fn json_object_at(data: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < data.len() && data[i] != b'{' {
        if data[i] == b']' {
            return None;
        }
        i += 1;
    }
    if i >= data.len() {
        return None;
    }
    let start = i;
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    while i < data.len() {
        let c = data[i];
        if in_str {
            if escape {
                escape = false;
            } else if c == b'\\' {
                escape = true;
            } else if c == b'"' {
                in_str = false;
            }
        } else if c == b'"' {
            in_str = true;
        } else if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some((start, i + 1));
            }
        }
        i += 1;
    }
    None
}





impl Apps {
    pub fn new() -> Self {
        let terminal = Terminal::new();
        Self {
            music: Music {
                track: 0,
                count: 0,
                names: [[0u8; 48]; 16],
                name_len: [0u8; 16],
                playing: false,
                pos_ms: 0,
                dur_ms: 0,
                scroll: 0,
                status: [0u8; 48],
                status_len: 0,
            },
            notes: Notes::new(),

            maps: Maps::new(),
            photos: Photos::new(),
            files: Files::new(),
            weather: Weather::new(),
            terminal,
            browser: Browser::new(),
            apk: ApkApp {
                names: [[0; 32]; 8],
                name_lens: [0; 8],
                count: 0,
                selected: None,
                info: k::apk::ApkInfo::new(),
            },
            dvm: DvmApp {
                names: [[0; 32]; 8],
                name_lens: [0; 8],
                count: 0,
                selected: None,
                output: [0; 1024],
                out_len: 0,
                ok: false,
                err: [0; 48],
                err_len: 0,
            },
            market: Market::new(),
            monitor: Monitor::new(),
            plugins: Plugins::new(),
            plugin_home: PluginLauncher {
                items: [EMPTY_PLUGIN; 16],
                count: 0,
            },
            ai: crate::ai::Ai::new(),
            oc: crate::opencode::Oc::new(),
            agents: crate::agents::AgentHub::new(),
        }
    }
}

pub fn open(apps: &mut Apps, app: AppKind) {
    match app {
        AppKind::Music => apps.music.refresh(),
        AppKind::Notes => {
            let _ = apps.notes.poll();
        }
        AppKind::Maps => apps.maps.poll(),
        AppKind::Weather => {
            apps.weather.poll();
        }
        AppKind::Files => {
            apps.files.poll();
        }
        AppKind::Browser => apps.browser.open(),
        AppKind::Apk => apps.apk.refresh(),
        AppKind::Dvm => apps.dvm.refresh(),
        AppKind::Market => apps.market.refresh(),
        AppKind::Monitor => apps.monitor.refresh(),
        AppKind::Plugins => apps.plugins.refresh(),
        AppKind::AiStudio => { ai_open(apps); apps.agents.refresh(); },
        AppKind::OpenCode => oc_open(apps),
        AppKind::Terminal => { terminal_start(apps); terminal_boot(apps); apps.agents.refresh(); },
        _ => {}
    }
}

/// Long-press hook (shell detects the hold). Returns true when consumed.
pub fn long_press(apps: &mut Apps, app: AppKind, point: (i64, i64)) -> bool {
    match app {
        _ => false,
    }
}

pub fn back(apps: &mut Apps, app: AppKind) -> bool {
    match app {
        AppKind::Browser => false,
        AppKind::Notes => false,
        AppKind::Apk => {
            if apps.apk.selected.take().is_some() {
                true
            } else {
                false
            }
        }
        AppKind::Dvm => {
            if apps.dvm.selected.take().is_some() {
                true
            } else {
                false
            }
        }
        AppKind::Photos => {
            if apps.photos.viewing().is_some() {
                true
            } else {
                false
            }
        }
        AppKind::Files => apps.files.back(),
        _ => false,
    }
}

/// Back-arrow navigation: step back one screen inside the app. Returns false
/// when there is nothing left to unwind (the shell then closes the app).
pub fn nav_back(apps: &mut Apps, app: AppKind) -> bool {
    match app {
        AppKind::AiStudio if apps.ai.tab == 1 => {
            if apps.agents.page == crate::agents::Page::Session && apps.agents.selected == 0
                && (apps.oc.setup || apps.oc.picker) {
                apps.oc.setup = false;
                apps.oc.picker = false;
                apps.oc.edit = 0;
                true
            } else {
                apps.agents.back()
            }
        }
        AppKind::Notes => apps.notes.back(),

        AppKind::Files => apps.files.back(),

        AppKind::Photos => apps.photos.close(),
        AppKind::Apk => apps.apk.selected.take().is_some(),
        AppKind::Dvm => apps.dvm.selected.take().is_some(),
        AppKind::Monitor => apps.monitor.selected.take().is_some(),
        AppKind::Plugins => {
            let plugins = &mut apps.plugins;
            if plugins.run_show {
                plugins.run_show = false;
                true
            } else if plugins.confirm_uninstall {
                plugins.confirm_uninstall = false;
                true
            } else if plugins.view != 0 {
                plugins.view = 0;
                true
            } else {
                plugins.selected.take().is_some()
            }
        }
        AppKind::Market => {
            let m = &mut apps.market;
            if m.tab == 0 && m.themes.back() {
                true
            } else if m.av_searching {
                m.av_searching=false;
                true
            } else if m.searching {
                m.searching = false;
                true
            } else {
                m.cat_pending.take().is_some()
            }
        }
        _ => false,
    }
}

pub(crate) fn key_event(code: u16, shift: bool) -> Option<(u8, bool)> {
    let value = match code {
        2..=11 => {
            let digit = b"1234567890"[(code - 2) as usize];
            (if shift { b"!@#$%^&*()"[(code - 2) as usize] } else { digit }, false)
        }
        12 => (if shift { b'_' } else { b'-' }, false),
        13 => (if shift { b'+' } else { b'=' }, false),
        14 => (0, true),
        16..=25 => {
            let letter = b"qwertyuiop"[(code - 16) as usize];
            (if shift { letter.to_ascii_uppercase() } else { letter }, false)
        }
        26 => (if shift { b'{' } else { b'[' }, false),
        27 => (if shift { b'}' } else { b']' }, false),
        28 => (b'\n', false),
        30..=38 => {
            let letter = b"asdfghjkl"[(code - 30) as usize];
            (if shift { letter.to_ascii_uppercase() } else { letter }, false)
        }
        39 => (if shift { b':' } else { b';' }, false),
        40 => (if shift { b'"' } else { b'\'' }, false),
        41 => (if shift { b'~' } else { b'`' }, false),
        43 => (if shift { b'|' } else { b'\\' }, false),
        44..=50 => {
            let letter = b"zxcvbnm"[(code - 44) as usize];
            (if shift { letter.to_ascii_uppercase() } else { letter }, false)
        }
        51 => (if shift { b'<' } else { b',' }, false),
        52 => (if shift { b'>' } else { b'.' }, false),
        53 => (if shift { b'?' } else { b'/' }, false),
        57 => (b' ', false),
        _ => return None,
    };
    Some(value)
}

/// Printable byte a keycode produces (None for backspace/unknown). Used by
/// the on-screen keyboard to label its keys from the same mapping.
pub fn key_glyph(code: u16, shift: bool) -> Option<u8> {
    match key_event(code, shift) {
        Some((0, true)) => None,
        Some((byte, _)) => Some(byte),
        None => None,
    }
}

/// Reverse of `key_event`: the (keycode, shift) pair that types `byte`. Hardware
/// keyboards hand the guest characters (the host already applied the layout),
/// so this is how a USB/BT key or `adb shell input text` press re-enters the
/// same keycode path the on-screen keyboard uses.
pub fn keycode_for_char(byte: u8) -> Option<(u16, bool)> {
    let pair = match byte {
        b'1'..=b'9' => (2 + (byte - b'1') as u16, false),
        b'0' => (11, false),
        b'!' => (2, true),
        b'@' => (3, true),
        b'#' => (4, true),
        b'$' => (5, true),
        b'%' => (6, true),
        b'^' => (7, true),
        b'&' => (8, true),
        b'*' => (9, true),
        b'(' => (10, true),
        b')' => (11, true),
        b'-' => (12, false),
        b'_' => (12, true),
        b'=' => (13, false),
        b'+' => (13, true),
        0x08 => (14, false),
        0x09 => (15, false),
        b'q' => (16, false),
        b'w' => (17, false),
        b'e' => (18, false),
        b'r' => (19, false),
        b't' => (20, false),
        b'y' => (21, false),
        b'u' => (22, false),
        b'i' => (23, false),
        b'o' => (24, false),
        b'p' => (25, false),
        b'Q' => (16, true),
        b'W' => (17, true),
        b'E' => (18, true),
        b'R' => (19, true),
        b'T' => (20, true),
        b'Y' => (21, true),
        b'U' => (22, true),
        b'I' => (23, true),
        b'O' => (24, true),
        b'P' => (25, true),
        b'[' => (26, false),
        b'{' => (26, true),
        b']' => (27, false),
        b'}' => (27, true),
        0x0a | 0x0d => (28, false),
        b'a' => (30, false),
        b's' => (31, false),
        b'd' => (32, false),
        b'f' => (33, false),
        b'g' => (34, false),
        b'h' => (35, false),
        b'j' => (36, false),
        b'k' => (37, false),
        b'l' => (38, false),
        b'A' => (30, true),
        b'S' => (31, true),
        b'D' => (32, true),
        b'F' => (33, true),
        b'G' => (34, true),
        b'H' => (35, true),
        b'J' => (36, true),
        b'K' => (37, true),
        b'L' => (38, true),
        b';' => (39, false),
        b':' => (39, true),
        b'\'' => (40, false),
        b'"' => (40, true),
        b'`' => (41, false),
        b'~' => (41, true),
        b'\\' => (43, false),
        b'|' => (43, true),
        b'z' => (44, false),
        b'x' => (45, false),
        b'c' => (46, false),
        b'v' => (47, false),
        b'b' => (48, false),
        b'n' => (49, false),
        b'm' => (50, false),
        b'Z' => (44, true),
        b'X' => (45, true),
        b'C' => (46, true),
        b'V' => (47, true),
        b'B' => (48, true),
        b'N' => (49, true),
        b'M' => (50, true),
        b',' => (51, false),
        b'<' => (51, true),
        b'.' => (52, false),
        b'>' => (52, true),
        b'/' => (53, false),
        b'?' => (53, true),
        b' ' => (57, false),
        _ => return None,
    };
    Some(pair)
}

/// Whether the app currently has a focused text field (OSK visibility gate).
pub fn text_focused(apps: &Apps, app: AppKind) -> bool {
    match app {
        AppKind::Notes => apps.notes.editing() || apps.notes.searching(),
        AppKind::Terminal => true,
        AppKind::AiStudio => apps.ai.tab == 0 || (apps.ai.tab == 1 && apps.agents.input()),
        AppKind::OpenCode => true,
        AppKind::Browser => apps.browser.editing,
        AppKind::Files => false,
        AppKind::Market => apps.market.searching || apps.market.av_searching,
        _ => false,
    }
}

/// Whether an app-space tap lands on the text field itself (reopens the OSK).
pub fn field_hit(apps: &Apps, app: AppKind, point: (i64, i64), _osk: bool) -> bool {
    match app {
        AppKind::Notes => {
            (apps.notes.editing()
                && point.0 >= 20 && point.0 <= 460 && point.1 >= 129 && point.1 <= 720)
                || (apps.notes.searching()
                    && point.0 >= 20 && point.0 <= 460 && point.1 >= 150 && point.1 <= 186)
        }
        AppKind::Terminal => point.1 >= 140 && point.1 < 790,
        AppKind::AiStudio if apps.ai.tab == 1 => {
            if apps.agents.selected == 0 && apps.oc.setup && apps.oc.mode == crate::opencode::MODE_CLOUD {
                (284..416).contains(&point.1)
            } else { apps.agents.input_hit(point, _osk) }
        }
        AppKind::AiStudio => apps.ai.tab == 0 && crate::chat::input_hit(if _osk { 406 } else { 718 }, point),
        AppKind::OpenCode => crate::chat::input_hit(if _osk { 406 } else { 718 }, point),
        AppKind::Browser => {
            (point.0 >= 20 && point.0 < 390 && point.1 >= 104 && point.1 <= 148)
                || (apps.browser.field_focus && in_web_content(point))
        }
        AppKind::Files => false,

        AppKind::Market => match apps.market.tab {
            2 => apps.market.searching && point.0 >= 20 && point.0 < 300 && point.1 >= 150 && point.1 <= 186,
            3 => apps.market.av_searching && point.0 >= 20 && point.0 < 244 && point.1 >= 150 && point.1 <= 186,
            _ => false,
        },
        _ => false,
    }
}

/// Printable byte (or backspace marker) a keycode produces, for the home
/// search field which lives outside the Apps dispatch.
pub fn key_char(code: u16, shift: bool) -> Option<(u8, bool)> {
    key_event(code, shift)
}

pub fn key(apps: &mut Apps, app: AppKind, code: u16, shift: bool) -> bool {
    match app {
        AppKind::Plugins => plugins_key(apps, code),
        AppKind::AiStudio => ai_key(apps, code, shift),
        AppKind::OpenCode => oc_key(apps, code, shift),
        AppKind::Market => market_key(apps, code, shift),
        AppKind::Notes => {
            if !apps.notes.editing() && !apps.notes.searching() {
                return false;
            }
            match key_event(code, shift) {
                Some((0, true)) => apps.notes.backspace(),
                Some((byte, _)) => apps.notes.key(byte),
                None => false,
            }
        }
        AppKind::Terminal => {
            // TUI mode: raw keys go to the PTY (shell/app handles them).
            if apps.terminal.tui {
                let seq: &[u8] = match code {
                    28 => b"\r",
                    14 => b"\x7f",
                    15 => b"\t",
                    1 => b"\x1b",
                    103 => b"\x1b[A",
                    108 => b"\x1b[B",
                    106 => b"\x1b[C",
                    105 => b"\x1b[D",
                    _ => match key_event(code, shift) {
                        Some((0, true)) => b"\x7f",
                        Some((b'\n', _)) => b"\r",
                        Some((byte, _)) => {
                            if let Some(slot) = apps.terminal.slot { let _ = k::proc_write(slot, &[byte]); }
                            return true;
                        }
                        None => return false,
                    },
                };
                if let Some(slot) = apps.terminal.slot { let _ = k::proc_write(slot, seq); }
                return true;
            }
            // Line editor: type a command, Enter executes it via the loader.

            match code {
                28 => { terminal_run(apps); true }
                _ => match key_event(code, shift) {
                    Some((0, true)) => {
                        if apps.terminal.input_len > 0 { apps.terminal.input_len -= 1; }
                        true
                    }
                    Some((b'\n', _)) => { terminal_run(apps); true }
                    Some((byte, _)) => {
                        let t = &mut apps.terminal;
                        if t.input_len < t.input.len() {
                            t.input[t.input_len] = byte;
                            t.input_len += 1;
                        }
                        true
                    }
                    None => false,
                },
            }
        }
        AppKind::Browser => {
            if apps.browser.field_focus {
                // Typing goes into the page's form control, not the address.
                match key_event(code, shift) {
                    Some((0, true)) => {
                        crate::web::engine::engine().backspace();
                        true
                    }
                    Some((b'\n', _)) => {
                        let rect = apps.browser.content();
                        let engine = crate::web::engine::engine();
                        engine.submit_form(engine.focus, rect.w, rect.h);
                        apps.browser.after_page_change();
                        true
                    }
                    Some((byte, _)) => {
                        let mut one = [0u8; 1];
                        one[0] = byte;
                        if let Ok(text) = core::str::from_utf8(&one) {
                            crate::web::engine::engine().type_text(text);
                        }
                        true
                    }
                    None => match code {
                        15 => crate::web::engine::engine().focus_next(shift),
                        103 => crate::web::engine::engine().caret_up(),
                        108 => crate::web::engine::engine().caret_down(),
                        105 => crate::web::engine::engine().caret_left(),
                        106 => crate::web::engine::engine().caret_right(),
                        14 => {
                            crate::web::engine::engine().backspace();
                            true
                        }
                        _ => false,
                    },
                }
            } else if !apps.browser.editing {
                match code {
                    103 => {
                        apps.browser.scroll_rows(-5);
                        true
                    }
                    108 => {
                        apps.browser.scroll_rows(5);
                        true
                    }
                    _ => false,
                }
            } else {
                match key_event(code, shift) {
                    Some((0, true)) => {
                        // Backspace with the whole address selected clears it,
                        // like every other browser.
                        if apps.browser.url_sel {
                            apps.browser.url_len = 0;
                            apps.browser.url_sel = false;
                        } else {
                            apps.browser.url_len = apps.browser.url_len.saturating_sub(1);
                        }
                        true
                    }
                    Some((b'\n', _)) => {
                        browser_go(apps);
                        true
                    }
                    Some((byte, _)) => {
                        let browser = &mut apps.browser;
                        if browser.url_sel {
                            browser.url_len = 0;
                            browser.url_sel = false;
                        }
                        if browser.url_len < browser.url.len() {
                            let index = browser.url_len;
                            browser.url[index] = byte;
                            browser.url_len += 1;
                        }
                        true
                    }
                    None => false,
                }
            }
        }
        _ => false,
    }
}

fn format_date(clock: [u64; 7], buffer: &mut [u8; 20]) -> &str {
    let mut year = [0u8; 20];
    let text = unsigned(clock[1], &mut year);
    let mut used = 0;
    for &byte in text.as_bytes() {
        buffer[used] = byte;
        used += 1;
    }
    buffer[used] = b'-';
    used += 1;
    let mut month = [0u8; 2];
    two(clock[2].clamp(1, 12), &mut month);
    buffer[used] = month[0];
    buffer[used + 1] = month[1];
    used += 2;
    buffer[used] = b'-';
    used += 1;
    let mut day = [0u8; 2];
    two(clock[3].clamp(1, 31), &mut day);
    buffer[used] = day[0];
    buffer[used + 1] = day[1];
    used += 2;
    buffer[used] = b' ';
    used += 1;
    let mut hour = [0u8; 2];
    two(clock[4] % 24, &mut hour);
    buffer[used] = hour[0];
    buffer[used + 1] = hour[1];
    used += 2;
    buffer[used] = b':';
    used += 1;
    let mut minute = [0u8; 2];
    two(clock[5] % 60, &mut minute);
    buffer[used] = minute[0];
    buffer[used + 1] = minute[1];
    used += 2;
    buffer[used] = b':';
    used += 1;
    let mut second = [0u8; 2];
    two(clock[6] % 60, &mut second);
    buffer[used] = second[0];
    buffer[used + 1] = second[1];
    used += 2;
    slice_str(&buffer[..used])
}

fn button(screen: &Screen, x: i64, y: i64, width: i64, height: i64, label: &str, color: u32, text_color: u32) {
    screen.round_rect(x, y, width, height, height / 2, color);
    // Fit the label to the pill instead of letting it spill over the edge: the
    // tighter of the two paddings wins, and a label that still does not fit is
    // drawn one step smaller rather than clipped.
    let room = (width - 14).max(0);
    let mut scale = 2;
    while scale > 1 && Screen::text_width(label, scale) > room {
        scale -= 1;
    }
    // Centre the em box, not the baseline: subtracting a constant from the
    // middle cut the descender of "Sign in"/"Sign out" off at the pill edge.
    let baseline = y + (height - 11 * scale) / 2;
    screen.text_centered(x + width / 2, baseline, label, scale, text_color);
}

pub fn tap(screen: &Screen, apps: &mut Apps, app: AppKind, point: (i64, i64), osk: bool, _clock: [u64; 7]) {
    match app {
        AppKind::Music => music_tap(apps, point),
        AppKind::Notes => notes_tap(apps, point),
        AppKind::Maps => maps_tap(apps, point),
        AppKind::Photos => photos_tap(apps, point),
        AppKind::Files => {
            apps.files.tap(point);
        }
        AppKind::Weather => {
            weather_tap(apps, point);
        }
        AppKind::Browser => browser_tap(apps, point, osk),
        AppKind::Apk => apk_tap(apps, point),
        AppKind::Dvm => dvm_tap(apps, point),
        AppKind::Market => market_tap(screen, apps, point, osk),
        AppKind::Monitor => monitor_tap(apps, point),
        AppKind::Plugins => plugins_tap(screen, apps, point),
        AppKind::AiStudio => ai_tap(screen, apps, point, osk),
        AppKind::OpenCode => oc_tap(screen, apps, point, osk),
        AppKind::Terminal => terminal_tap(screen, apps, point, osk),
        _ => {}
    }
}

/// Touch drag-scroll: accumulates app-space finger movement (positive dy =
/// finger down) and steps the app's scroll one drawn row at a time. Finger up
/// scrolls to later items. Returns true when the scroll position changed.
pub fn drag_scroll(apps: &mut Apps, app: AppKind, dy_app: i64, accum: &mut i64) -> bool {
    let tab = apps.market.tab;
    if app == AppKind::Market && tab == 0 && !apps.market.themes.legacy() {
        return apps.market.themes.scroll(dy_app,accum);
    }
    let market_count = apps.market.tab_count(tab);
    let notes_count = apps.notes.visible_count();
    if app == AppKind::Files {
        return apps.files.drag(-dy_app);
    }
    let (scroll, count, visible, row_h) = match app {
        AppKind::Monitor => (&mut apps.monitor.scroll, apps.monitor.proc_count, 10, 28),
        AppKind::Plugins => (&mut apps.plugins.scroll, apps.plugins.count, PLUGIN_ROWS, PLG_ROW_H),
        AppKind::Market => (&mut apps.market.scroll[tab], market_count, 6, 96),
        AppKind::Music => (&mut apps.music.scroll, apps.music.count, 4, 52),
        AppKind::Notes => (&mut apps.notes.scroll, notes_count, 10, 56),
        AppKind::Browser => (&mut apps.browser.scroll, apps.browser.line_count, 34, 14),
        _ => return false,
    };
    let max = count.saturating_sub(visible);
    if *scroll > max {
        *scroll = max;
    }
    let before = *scroll;
    *accum = accum.saturating_add(-dy_app);
    while *accum >= row_h {
        *scroll += 1;
        *accum -= row_h;
    }
    while *accum <= -row_h {
        *scroll = scroll.saturating_sub(1);
        *accum += row_h;
    }
    if *scroll > max {
        *scroll = max;
    }
    *scroll != before
}

/// Whether an app-space point is inside the app's draggable list region (not
/// chrome, buttons, overlays, OSK or WebView content).
pub fn scroll_drag_hit(apps: &Apps, app: AppKind, point: (i64, i64), osk: bool) -> bool {
    if point.0 < 20 || point.0 >= 460 {
        return false;
    }
    match app {
        AppKind::Files => apps.files.list_hit(point),

        AppKind::Monitor => apps.monitor.selected.is_none() && point.1 >= 476 && point.1 < 756,
        AppKind::Plugins => {
            apps.plugins.view == 0
                && !apps.plugins.run_show
                && point.1 >= PLG_LIST_Y
                && point.1 < PLG_LIST_Y + PLUGIN_ROWS as i64 * PLG_ROW_H
        }
        AppKind::Market => point.1 >= 196 && point.1 < if osk { 452 } else { 760 },
        AppKind::Music => point.1 >= 548 && point.1 < 756,
        AppKind::Notes => !apps.notes.editing() && point.1 >= 160 && point.1 < 720,
        AppKind::Browser => {
            // The page scrolls inside its own engine (see browser_touch_move),
            // so the generic row-drag scroll must not also fire here.
            false
        }
        _ => false,
    }
}

fn music_tap(apps: &mut Apps, point: (i64, i64)) {
    let music = &mut apps.music;
    // Import / Rescan pills inside the Now Playing hero card.
    if (218..258).contains(&point.1) {
        if (178..300).contains(&point.0) {
            if k::import_file("/disk/music") {
                music.set_status("Import started — rescan after");
            } else {
                music.set_status("Import unavailable");
            }
            return;
        }
        if (310..436).contains(&point.0) {
            music.refresh();
            return;
        }
    }
    let dy = point.1 - 404;
    let dx = point.0 - 240;
    if dx * dx + dy * dy <= 40 * 40 {
        music.toggle();
        return;
    }
    let dx = point.0 - 144;
    if dx * dx + dy * dy <= 32 * 32 {
        music.previous();
        return;
    }
    let dx = point.0 - 336;
    if dx * dx + dy * dy <= 32 * 32 {
        music.next();
        return;
    }
    if (462..494).contains(&point.1) {
        if (362..408).contains(&point.0) {
            music.scroll = music.scroll.saturating_sub(1);
            return;
        }
        if (414..460).contains(&point.0) {
            if music.scroll + 5 < music.count {
                music.scroll += 1;
            }
            return;
        }
    }
    if (504..774).contains(&point.1) && (20..460).contains(&point.0) {
        let row = ((point.1 - 504) / 54) as usize;
        if row < 5 {
            let index = music.scroll + row;
            if index < music.count {
                music.play_track(index);
            }
        }
    }
}

fn notes_tap(apps: &mut Apps, point: (i64, i64)) {
    let (x, y) = point;
    if apps.notes.editing() && y >= 93 && y <= 129 {
        // Strip controls drawn by draw_notes while the editor is open.
        if x >= 392 && x <= 464 {
            let _ = apps.notes.back();
            return;
        }
        if x >= 312 && x <= 384 {
            let _ = apps.notes.delete_current();
            return;
        }
    }
    let _ = apps.notes.tap(point);
}

fn maps_tap(apps: &mut Apps, point: (i64, i64)) {
    apps.maps.tap(point);
}

fn photos_tap(apps: &mut Apps, point: (i64, i64)) {
    apps.photos.tap(point);
}


pub fn draw(screen: &Screen, apps: &mut Apps, app: AppKind, clock: [u64; 7], osk: bool) {
    match app {
        AppKind::Music => draw_music(screen, &apps.music),
        AppKind::Notes => draw_notes(screen, &mut apps.notes, osk),
        AppKind::Maps => draw_maps(screen, &mut apps.maps),
        AppKind::Photos => draw_photos(screen, &mut apps.photos),
        AppKind::Files => draw_files(screen, &apps.files, osk),
        AppKind::Weather => draw_weather(screen, &apps.weather, clock),
        AppKind::Terminal => draw_terminal(screen, &apps.terminal, &apps.agents, osk),
        AppKind::Browser => draw_browser(screen, &mut apps.browser, osk),
        AppKind::Apk => draw_apk(screen, &apps.apk),
        AppKind::Dvm => draw_dvm(screen, &apps.dvm),
        AppKind::Market => draw_market(screen, &mut apps.market, osk),
        AppKind::Monitor => draw_monitor(screen, &mut apps.monitor),
        AppKind::Plugins => draw_plugins(screen, &apps.plugins),
        AppKind::AiStudio => draw_ai(screen, &apps.ai, &apps.oc, &apps.agents, osk),
        AppKind::OpenCode => draw_oc(screen, &apps.oc, osk),
        _ => {}
    }
}

fn draw_music(screen: &Screen, music: &Music) {
    let width = screen.width();
    screen.fill(0, 93, width, screen.height() - 93, BLACK());

    let (pos, dur, playing) = match k::audio_query() {
        Some(q) => (q[0], q[1], q[2] != 0),
        None => (music.pos_ms, music.dur_ms, music.playing),
    };

    // 1. Now Playing hero card with anime vinyl artwork + track info + actions.
    screen.round_rect(20, 104, 440, 174, 26, SURFACE());
    screen.square(191, |cy| {
        let ax = 38;
        let ay = cy - 64;
        screen.round_gradient(ax, ay, 128, 128, 22, 0x5c2f59, ACCENT_DIM());
        screen.circle(ax + 64, cy, 46, 0x161428);
        screen.ring(ax + 64, cy, 46, 2, ACCENT());
        screen.ring(ax + 64, cy, 32, 1, OUTLINE());
        screen.circle(ax + 64, cy, 14, RED());
        screen.circle(ax + 64, cy, 5, 0x161428);
    });
    screen.label(182, 122, if playing { "Now playing" } else { "Music library" }, 14, ACCENT());
    if music.count > 0 {
        let name = slice_str(&music.names[music.track][..music.name_len[music.track] as usize]);
        screen.label_fit(182, 146, name, 22, 256, TEXT());
    } else {
        screen.label(182, 146, "No tracks yet", 22, MUTED());
    }
    if music.status_len > 0 {
        screen.label_fit(182, 180, slice_str(&music.status[..music.status_len]), 14, 256, RED());
    } else {
        screen.label(182, 180, "/disk/music", 14, MUTED());
    }
    screen.round_rect(180, 220, 120, 38, 19, ACCENT_DIM());
    screen.centered(240, 239, "Import", 15, ACCENT());
    screen.round_rect(310, 220, 126, 38, 19, SURFACE_HI());
    screen.centered(373, 239, "Rescan", 15, TEXT());

    // 2. Progress + Transport card.
    screen.round_rect(20, 292, 440, 158, 26, SURFACE());
    let bar_x = 40;
    let bar_w = 400;
    let bar_y = 320;
    screen.round_rect(bar_x, bar_y, bar_w, 8, 4, SURFACE_HI());
    let progress = if dur > 0 {
        ((pos.min(dur) * 1000 / dur) as i64).clamp(0, 1000)
    } else {
        0
    };
    let fill_w = bar_w * progress / 1000;
    if fill_w > 0 {
        screen.round_rect(bar_x, bar_y, fill_w.max(8), 8, 4, ACCENT());
    }
    screen.circle(bar_x + fill_w, bar_y + 4, 7, ACCENT());
    let mut time = [0u8; 12];
    let left = format_ms(pos, &mut time);
    screen.label(bar_x, 336, left, 13, MUTED());
    let mut time2 = [0u8; 12];
    let right = format_ms(dur, &mut time2);
    screen.label(bar_x + bar_w - Screen::measure(right, 13), 336, right, 13, MUTED());

    screen.square(404, |cy| {
        screen.circle(144, cy, 26, SURFACE_HI());
        screen.line(151, cy - 10, 151, cy + 10, 3, TEXT());
        screen.line(151, cy - 10, 137, cy, 3, TEXT());
        screen.line(151, cy + 10, 137, cy, 3, TEXT());
        draw_play_button(screen, 240, cy, playing);
        screen.circle(336, cy, 26, SURFACE_HI());
        screen.line(329, cy - 10, 329, cy + 10, 3, TEXT());
        screen.line(329, cy - 10, 343, cy, 3, TEXT());
        screen.line(329, cy + 10, 343, cy, 3, TEXT());
    });

    // 3. Playlist queue section.
    screen.label(26, 470, "Queue", 17, TEXT());
    screen.round_rect(364, 464, 44, 30, 15, SURFACE_HI());
    screen.centered(386, 479, "↑", 15, TEXT());
    screen.round_rect(416, 464, 44, 30, 15, SURFACE_HI());
    screen.centered(438, 479, "↓", 15, TEXT());
    if music.count == 0 {
        screen.round_rect(20, 504, 440, 130, 24, SURFACE());
        screen.centered(width / 2, 556, "Your queue is empty", 18, TEXT());
        screen.centered(width / 2, 586, "Tap Import to add tracks from storage", 14, MUTED());
        return;
    }
    for row in 0..5usize {
        let index = music.scroll + row;
        if index >= music.count {
            break;
        }
        let y = 504 + row as i64 * 54;
        let active = index == music.track;
        screen.round_rect(20, y, width - 40, 48, 18, if active { ACCENT_DIM() } else { SURFACE() });
        let idx_buf = [b'0' + ((index + 1) / 10 % 10) as u8, b'0' + ((index + 1) % 10) as u8];
        screen.centered(44, y + 24, slice_str(&idx_buf), 14, if active { ACCENT() } else { MUTED() });
        let name = slice_str(&music.names[index][..music.name_len[index] as usize]);
        screen.label_fit(68, y + 14, name, 17, 340, if active { TEXT() } else { MUTED() });
        if active {
            screen.circle(width - 42, y + 24, 5, ACCENT());
        }
    }
}

fn draw_play_button(screen: &Screen, cx: i64, cy: i64, playing: bool) {
    screen.circle(cx, cy, 34, ACCENT());
    let ink = ON_ACCENT();
    if playing {
        screen.fill(cx - 9, cy - 12, 6, 24, ink);
        screen.fill(cx + 3, cy - 12, 6, 24, ink);
    } else {
        screen.line(cx - 7, cy - 12, cx - 7, cy + 12, 4, ink);
        screen.line(cx - 7, cy - 12, cx + 12, cy, 4, ink);
        screen.line(cx - 7, cy + 12, cx + 12, cy, 4, ink);
    }
}

fn draw_notes(screen: &Screen, notes: &mut Notes, _osk: bool) {
    let width = screen.width();
    let height = screen.height();
    screen.fill(0, 93, width, height - 93, BLACK());
    // Caller-owned strip. The shell header already names the app, so this row
    // carries only the catalogue count (or the editor's DEL/SAVE buttons).
    if notes.editing() {
        // Only the editor needs a strip plate; in list mode the same fill
        // read as an empty band between the title and the search field.
        screen.fill(0, 93, width, 36, SURFACE());
        // The editor owns the strip while writing: SAVE flushes and returns,
        // DEL removes the note, both reachable above the on-screen keyboard.
        button(screen, width - 88, 97, 72, 30, "SAVE", ACCENT(), ON_ACCENT());
        button(screen, width - 168, 97, 72, 30, "DEL", SURFACE_HI(), RED());
    } else {
        let count = notes.count();
        let mut num = [0u8; 20];
        let mut line = [0u8; 24];
        let mut used = 0;
        push_str(&mut line, &mut used, unsigned(count as u64, &mut num).as_bytes());
        push_str(&mut line, &mut used, if count == 1 { b" note" } else { b" notes" });
        let label = slice_str(&line[..used]);
        screen.text(width - 16 - Screen::text_width(label, 1), 106, label, 1, MUTED());
    }
    notes.draw(screen, (0, 129, width, height - 145));
}
fn draw_maps(screen: &Screen, maps: &mut Maps) {
    maps.poll();
    maps.draw(screen, (0, 96, screen.width(), screen.height() - 96));
}


/// Files: the module draws the body inside `area`; this owns the caller-owned
/// header strip above it (current path, item count), like the photos header.
fn draw_files(screen: &Screen, files: &crate::files_app::FilesApp, _osk: bool) {
    let width = screen.width();
    let height = screen.height();
    screen.fill(0, 93, width, height - 93, BLACK());
    screen.fill(0, 93, width, 36, SURFACE());
    let mut shown = files.path_label();
    while Screen::text_width(shown, 2) > width - 120 && shown.len() > 1 {
        shown = &shown[1..];
    }
    screen.text(16, 101, shown, 2, TEXT());
    let mut num = [0u8; 20];
    let mut line = [0u8; 24];
    let mut used = 0;
    push_str(&mut line, &mut used, unsigned(files.item_count() as u64, &mut num).as_bytes());
    push_str(&mut line, &mut used, b" items");
    let label = slice_str(&line[..used]);
    screen.text(width - 16 - Screen::text_width(label, 1), 106, label, 1, MUTED());
    files.draw(screen, (0, 129, width, height - 129 - 16));
}

fn draw_photos(screen: &Screen, ui_photos: &mut Photos) {
    // The shell paints this app only while it is busy or its input is dirty,
    // so the decode pump rides on the draw pass: one picture per frame, and
    // `busy()` keeps the shell asking for frames until the visible rows are
    // done.
    ui_photos.poll();
    ui_photos.draw(screen, false);
}




fn term_fg(idx: u16, flags: u8) -> u32 {
    let mut i = idx;
    if flags & 1 != 0 && i < 8 {
        i += 8; // bold -> bright
    }
    if i == crate::vt::DEFAULT_FG { TEXT() } else { crate::vt::palette(i) }
}
fn term_bg(idx: u16) -> u32 {
    if idx == crate::vt::DEFAULT_BG { BLACK() } else { crate::vt::palette(idx) }
}

/// Map a Unicode codepoint to an ASCII glyph the mono font has. Box-drawing /
/// blocks get readable approximations so TUI output isn't a wall of '?'.
fn cell_glyph(cp: u32) -> u8 {
    match cp {
        32..=126 => cp as u8,
        0x2500 | 0x2501 | 0x2550 => b'-',
        0x2502 | 0x2503 | 0x2551 => b'|',
        0x250c..=0x254b | 0x2552..=0x256c => b'+',
        0x2580..=0x259f => b'#',
        0x2022 | 0x25cf | 0x25aa => b'*',
        0x2190..=0x2193 => b'-',
        0x2713 | 0x2714 => b'v',
        0x2717 | 0x2718 => b'x',
        _ => b'?',
    }
}

fn draw_terminal(screen: &Screen, terminal: &Terminal, hub: &crate::agents::AgentHub, osk: bool) {
    let width = screen.width();
    screen.fill(0, 93, width, screen.height() - 93, BLACK());
    let pill = |x:i64,w:i64,label:&str,primary:bool| {
        screen.round_rect(x,98,w,36,17,if primary {ACCENT()} else {SURFACE()});
        screen.centered(x+w/2,116,label,15,if primary {ON_ACCENT()} else {TEXT()});
    };
    if terminal.tui {
        screen.label(20,105,"Interactive session",16,TEXT());
        pill(312,74,"Ctrl C",false);
        pill(392,74,"Close",true);
    } else {
        pill(14,108,"Tools",false);
        pill(128,98,if hub.setting_up() {"Cancel"} else {"Setup"},true);
        pill(232,70,"Shell",false);
        pill(308,74,"Git",false);
        pill(388,78,"Clear",false);
        if hub.setting_up() {
            screen.round_rect(14,136,(452 * hub.progress() as i64/100).max(5),4,2,ACCENT());
        }
    }
    let vt = &terminal.vt;
    let cw = TERM_CELL_W;
    let chh = TERM_CELL_H;
    // The grid is taller than the space left above the keyboard, so only the
    // bottom rows are drawn: the cursor row and the input line must stay
    // visible while typing.
    let limit = if osk { 440 } else { screen.height() - 30 };
    let room = ((limit - TERM_Y0 - 44) / chh).max(4);
    let visible = room.min(crate::vt::ROWS as i64);
    // Follow the cursor instead of pinning the window to the bottom: an empty
    // screen has its output at the top, and the input line stays just below.
    let last = ((vt.cy as i64) + 1).max(visible).min(crate::vt::ROWS as i64);
    let first = last - visible;
    for row in first as usize..last as usize {
        if (row as i64) < first {
            continue;
        }
        let y = TERM_Y0 + (row as i64 - first) * chh;
        let mut x = 0usize;
        while x < crate::vt::COLS {
            let c = vt.cells[row][x];
            let mut e = x + 1;
            while e < crate::vt::COLS {
                let n = vt.cells[row][e];
                if n.fg != c.fg || n.bg != c.bg || n.flags != c.flags {
                    break;
                }
                e += 1;
            }
            let (mut fg, mut bg) = (term_fg(c.fg, c.flags), term_bg(c.bg));
            if c.flags & crate::vt::F_REVERSE != 0 {
                core::mem::swap(&mut fg, &mut bg);
            }
            let px = TERM_X0 + x as i64 * cw;
            let pw = (e - x) as i64 * cw;
            if bg != BLACK() {
                screen.fill(px, y, pw, chh, bg);
            }
            let mut txt = [0u8; 80];
            let mut tn = 0usize;
            let mut any = false;
            for i in x..e {
                let g = cell_glyph(vt.cells[row][i].ch);
                txt[tn] = g;
                if g != b' ' {
                    any = true;
                }
                tn += 1;
            }
            if any {
                screen.text_mono(px, y, slice_str(&txt[..tn]), 1, fg);
            }
            x = e;
        }
    }
    // Cursor (underline block).
    if vt.cursor_visible && (vt.cy as i64) >= first && vt.cy < crate::vt::ROWS && vt.cx < crate::vt::COLS {
        let cx = TERM_X0 + vt.cx as i64 * cw;
        let cy = TERM_Y0 + (vt.cy as i64 - first) * chh;
        screen.fill(cx, cy + chh - 2, cw, 2, GREEN());
    }
    let iy = TERM_Y0 + visible * chh;
    if terminal.tui {
        // TUI running under the PTY: control strip instead of an input line.
        let labels = ["ESC", "TAB", "^C", "<", "^", "v", ">"];
        for i in 0..7 {
            let bx = 12 + i as i64 * 64;
            button(screen, bx, iy + 2, 60, 28, labels[i], SURFACE_HI(), TEXT());
        }
        return;
    }
    // Input line inside a sleek rounded command bar.
    let bar_y = iy + 4;
    screen.round_rect(14, bar_y, width - 28, 38, 19, SURFACE());
    let mut line = [0u8; 210];
    let mut ln = 0usize;
    push_str(&mut line, &mut ln, b"$ ");
    let n = terminal.input_len.min(terminal.input.len());
    push_str(&mut line, &mut ln, &terminal.input[..n]);
    if terminal.input_len == 0 {
        screen.text_mono(28, bar_y + 13, "$ ", 1, ACCENT());
        screen.label(48, bar_y + 10, "Type a command (ls, python3, uname)...", 14, MUTED());
    } else {
        screen.text_mono(28, bar_y + 13, slice_str(&line[ln.saturating_sub(70)..ln]), 1, TEXT());
    }
}

fn ai_lines(len: usize, cols: usize) -> usize {
    if len == 0 { 1 } else { (len + cols - 1) / cols }
}

fn ai_emit(screen: &Screen, y: &mut i64, no: &mut usize, skip: usize, max_y: i64, text: &[u8], color: u32) {
    if *no >= skip && *y + 13 <= max_y {
        screen.text_mono(20, *y, slice_str(text), 1, color);
        *y += 13;
    }
    *no += 1;
}

fn draw_ai_tabs(screen: &Screen, active: u8, nested: bool) {
    screen.round_rect(20, 98, 440, 44, 22, SURFACE());
    let tabs = ["Chat", if nested { "Agents" } else { "Code" }, "Models"];
    for (i, &name) in tabs.iter().enumerate() {
        let x = 24 + i as i64 * 144;
        let on = active as usize == i;
        if on {
            screen.round_rect(x, 102, 144, 36, 18, ACCENT());
        }
        screen.centered(x + 72, 120, name, 16, if on { ON_ACCENT() } else { TEXT() });
    }
}

fn draw_ai(screen: &Screen, ai: &crate::ai::Ai, oc: &crate::opencode::Oc, hub: &crate::agents::AgentHub, osk: bool) {
    let width = screen.width();
    screen.fill(0, 93, width, screen.height() - 93, BLACK());
    draw_ai_tabs(screen, ai.tab, ai.tab == 1 && hub.page != crate::agents::Page::List);

    if ai.tab == 1 {
        if hub.page == crate::agents::Page::Session && hub.selected == 0 {
            draw_oc_body(screen, oc, osk);
        } else {
            hub.draw(screen, osk);
        }
        return;
    }

    if ai.tab == 2 {
        // PocketLLM-style Models & Inference Workbench.
        screen.round_rect(20, 152, 440, 132, 24, SURFACE());
        screen.label(38, 168, "Local LLM Engine", 18, TEXT());
        let model_raw = slice_str(&ai.model[..ai.model_len]);
        let model = if model_raw.is_empty() { "No GGUF model selected" } else { model_raw };
        screen.label_fit(38, 196, model, 15, 290, MUTED());
        let (st_lbl, st_bg, st_fg) = if ai.server_started {
            ("Running", ACCENT_DIM(), GREEN())
        } else {
            ("Offline", SURFACE_HI(), MUTED())
        };
        screen.round_rect(356, 168, 88, 28, 14, st_bg);
        screen.centered(400, 182, st_lbl, 13, st_fg);

        screen.round_rect(36, 228, 198, 42, 21, ACCENT());
        screen.centered(135, 249, "Pick GGUF model", 15, ON_ACCENT());
        screen.round_rect(246, 228, 198, 42, 21, if ai.server_started { RED_DIM() } else { SURFACE_HI() });
        screen.centered(345, 249, if ai.server_started { "Stop server" } else { "Start server" }, 15, if ai.server_started { RED() } else { TEXT() });

        // System Persona presets (2x2 cards)
        screen.round_rect(20, 298, 440, 166, 24, SURFACE());
        screen.label(38, 314, "System Persona", 18, TEXT());
        for (i, &(name, desc, _)) in crate::ai::PERSONAS.iter().enumerate() {
            let x = 36 + (i % 2) as i64 * 208;
            let y = 346 + (i / 2) as i64 * 56;
            let active = ai.persona as usize == i;
            screen.round_rect(x, y, 200, 48, 16, if active { ACCENT_DIM() } else { SURFACE_HI() });
            screen.label(x + 14, y + 7, name, 16, if active { ACCENT() } else { TEXT() });
            screen.label_fit(x + 14, y + 27, desc, 13, 174, MUTED());
        }

        // Generation parameters (Max tokens + Temperature)
        screen.round_rect(20, 478, 440, 192, 24, SURFACE());
        screen.label(38, 492, "Max tokens", 16, MUTED());
        screen.round_rect(36, 518, 408, 42, 18, SURFACE_HI());
        let tok_labels = ["128", "256", "512", "1024"];
        for (i, &lbl) in tok_labels.iter().enumerate() {
            let x = 40 + i as i64 * 100;
            let active = ai.max_tokens_idx as usize == i;
            if active { screen.round_rect(x, 522, 98, 34, 14, ACCENT()); }
            screen.centered(x + 49, 539, lbl, 15, if active { ON_ACCENT() } else { TEXT() });
        }

        screen.label(38, 582, "Temperature", 16, MUTED());
        screen.round_rect(36, 608, 408, 42, 18, SURFACE_HI());
        for (i, &(lbl, _)) in crate::ai::TEMP_OPTS.iter().enumerate() {
            let x = 40 + i as i64 * 133;
            let active = ai.temp_idx as usize == i;
            if active { screen.round_rect(x, 612, 132, 34, 14, ACCENT()); }
            screen.centered(x + 66, 629, lbl, 15, if active { ON_ACCENT() } else { TEXT() });
        }
        return;
    }

    // Chat mode: compact status strip + modern bubble chat + composer.
    screen.round_rect(20, 152, 440, 44, 22, SURFACE());
    screen.circle(40, 174, 5, if ai.server_started { GREEN() } else { MUTED() });
    let model_raw = slice_str(&ai.model[..ai.model_len]);
    let persona_name = crate::ai::PERSONAS[(ai.persona as usize).min(3)].0;
    let subtitle = if !model_raw.is_empty() { model_raw } else { persona_name };
    screen.label_fit(54, 164, subtitle, 15, 206, TEXT());
    let (slbl, sbg, sfg) = if ai.server_started {
        ("Stop", RED_DIM(), RED())
    } else {
        ("Start", ACCENT(), ON_ACCENT())
    };
    screen.round_rect(274, 158, 88, 32, 16, sbg);
    screen.centered(318, 174, slbl, 14, sfg);
    screen.round_rect(370, 158, 80, 32, 16, SURFACE_HI());
    screen.centered(410, 174, "Clear", 14, TEXT());

    let max_y = if osk { 406 } else { 718 };
    let hint = if ai.server_started {
        "Local model ready — ask anything"
    } else {
        "Tap Start or configure a model in Models"
    };
    crate::chat::draw_body_titled(
        screen,
        &ai.chat,
        204,
        max_y,
        osk,
        "AI Studio",
        hint,
        &crate::chat::STARTERS_CHAT,
        "Message AI Studio...",
    );
}

// --- browser chrome ------------------------------------------------------

/// `text` cut to `max_px` at `scale`, never splitting a UTF-8 char.
fn fit_text(text: &str, scale: i64, max_px: i64) -> &str {
    if Screen::text_width(text, scale) <= max_px {
        return text;
    }
    let mut n = text.len();
    while n > 0 && Screen::text_width(&text[..n], scale) > max_px {
        n -= 1;
    }
    while n > 0 && !text.is_char_boundary(n) {
        n -= 1;
    }
    &text[..n]
}

/// The longest char-boundary prefix of `text` that fits `max_px` at `scale`.
fn fit_len(text: &str, scale: i64, max_px: i64) -> usize {
    let mut n = text.len();
    while n > 0 {
        if text.is_char_boundary(n) && Screen::text_width(&text[..n], scale) <= max_px {
            return n;
        }
        n -= 1;
    }
    0
}

/// The part of `text` that fits `max_px` at `scale`, and the width of the "..."
/// that has to follow it (0 when nothing was cut). A cut lands on a word
/// boundary when that keeps most of the available room, so "News - Example"
/// elides as "News - Examp..." rather than a mid-word stub.
fn elide(text: &str, scale: i64, max_px: i64) -> (&str, i64) {
    if Screen::text_width(text, scale) <= max_px {
        return (text, 0);
    }
    let dots = Screen::text_width("...", scale);
    if dots >= max_px {
        return (&text[..fit_len(text, scale, max_px)], 0);
    }
    let mut n = fit_len(text, scale, max_px - dots);
    if let Some(sp) = text[..n].rfind(' ') {
        if sp * 10 >= n * 7 {
            n = sp;
            while n > 0 && text.as_bytes()[n - 1] == b' ' {
                n -= 1;
            }
        }
    }
    (&text[..n], dots)
}

/// Draw `text` elided to `max_px`, returning the width actually painted so a
/// caret or selection can be placed after it.
fn text_elided(
    screen: &Screen,
    x: i64,
    y: i64,
    text: &str,
    scale: i64,
    max_px: i64,
    color: u32,
) -> i64 {
    let (head, dots) = elide(text, scale, max_px);
    let head_w = Screen::text_width(head, scale);
    screen.text(x, y, head, scale, color);
    if dots > 0 {
        screen.text(x + head_w, y, "...", scale, color);
    }
    head_w + dots
}
/// One glyph-only toolbar button, dimmed when its action is unavailable.
fn bar_glyph(screen: &Screen, slot: usize, kind: crate::icons::Icon, enabled: bool) {
    let cx = bar_button_x(slot as i64);
    let color = if enabled { TEXT() } else { MUTED() };
    crate::icons::draw(
        screen,
        kind,
        cx - BAR_ICON / 2,
        BAR_CY - BAR_ICON / 2,
        BAR_ICON,
        color,
    );
}

/// Which toolbar slot `point` is over, if any. The whole pill is hit-testable so
/// a thumb that lands between glyphs still gets a button.
fn bar_button_at(point: (i64, i64)) -> Option<usize> {
    if point.1 < BAR_Y || point.1 >= BAR_Y + BAR_H {
        return None;
    }
    let mut i = 0usize;
    while i < 5 {
        let cx = bar_button_x(i as i64);
        if point.0 >= cx - 44 && point.0 < cx + 44 {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn reload_hit(point: (i64, i64)) -> bool {
    (point.0 - RELOAD_CX).abs() <= RELOAD_BOX / 2 && (point.1 - RELOAD_CY).abs() <= RELOAD_BOX / 2
}

/// 0 outside the zoom pills, 1 for A-, 2 for A+.
fn zoom_hit(point: (i64, i64)) -> u8 {
    if point.1 < ZOOM_Y || point.1 >= ZOOM_Y + ZOOM_H {
        return 0;
    }
    if point.0 >= ZOOM_OUT_X && point.0 < ZOOM_OUT_X + ZOOM_W {
        return 1;
    }
    if point.0 >= ZOOM_IN_X && point.0 < ZOOM_IN_X + ZOOM_W {
        return 2;
    }
    0
}

/// Overflow panel rows.
const MENU_ROWS: usize = 3;
const MENU_W: i64 = 208;
const MENU_ROW_H: i64 = 44;
const MENU_X: i64 = 480 - 20 - MENU_W;
const MENU_Y: i64 = 540;

fn menu_row_at(point: (i64, i64)) -> Option<usize> {
    let h = MENU_ROWS as i64 * MENU_ROW_H + 12;
    if point.0 < MENU_X || point.0 >= MENU_X + MENU_W || point.1 < MENU_Y || point.1 >= MENU_Y + h {
        return None;
    }
    let row = (point.1 - MENU_Y - 6) / MENU_ROW_H;
    if row < 0 || row >= MENU_ROWS as i64 {
        return None;
    }
    Some(row as usize)
}

/// The tab card under `point`, and whether the close box was hit. An index equal
/// to `tab_count` is the "New tab" card.
fn tab_card_at(browser: &Browser, point: (i64, i64)) -> Option<(usize, bool)> {
    let mut i = 0usize;
    while i <= browser.tab_count && i < TAB_GRID {
        let col = (i % 2) as i64;
        let row = (i / 2) as i64;
        let x = if col == 0 { TAB_CARD_X0 } else { TAB_CARD_X1 };
        let y = TAB_CARD_Y0 + row * TAB_CARD_PITCH;
        if point.0 >= x && point.0 < x + TAB_CARD_W && point.1 >= y && point.1 < y + TAB_CARD_H {
            // The glyph stays 22 px, but the tap target is a 44 px square
            // centred on it, which is the smallest comfortable thumb target.
            let ccx = x + TAB_CARD_W - 23;
            let ccy = y + 19;
            let close = (point.0 - ccx).abs() <= 22 && (point.1 - ccy).abs() <= 22;
            return Some((i, close));
        }
        i += 1;
    }
    None
}

fn browser_tap(apps: &mut Apps, point: (i64, i64), osk: bool) {
    // The tab sheet is modal: it owns every tap while it is up.
    if apps.browser.show_tabs {
        let hit = tab_card_at(&apps.browser, point);
        match hit {
            Some((index, on_close)) => {
                if index >= apps.browser.tab_count {
                    if !apps.browser.tab_new() {
                        apps.browser.set_status("Tab limit reached");
                    }
                } else if on_close {
                    apps.browser.tab_close(index);
                } else {
                    apps.browser.tab_select(index);
                }
            }
            None => apps.browser.show_tabs = false,
        }
        apps.browser.sync_engine();
        return;
    }

    if apps.browser.show_menu {
        match menu_row_at(point) {
            Some(0) => {
                apps.browser.show_menu = false;
                apps.browser.start = true;
                apps.browser.set_url(BROWSER_HOME);
                apps.browser.tab_store();
                apps.browser.set_status("Home");
            }
            Some(1) => {
                apps.browser.show_menu = false;
                apps.browser.reload();
            }
            Some(2) => {
                apps.browser.show_menu = false;
                if !apps.browser.tab_new() {
                    apps.browser.set_status("Tab limit reached");
                }
            }
            Some(_) => {}
            None => apps.browser.show_menu = false,
        }
        apps.browser.sync_engine();
        return;
    }

    if !osk {
        if let Some(slot) = bar_button_at(point) {
            match slot {
                BAR_BACK => {
                    if apps.browser.can_back {
                        apps.browser.back();
                    }
                }
                BAR_FWD => {
                    if apps.browser.can_fwd {
                        apps.browser.forward();
                    }
                }
                BAR_HOME => {
                    apps.browser.start = true;
                    apps.browser.set_url(BROWSER_HOME);
                    apps.browser.tab_store();
                    apps.browser.set_status("Home");
                }
                BAR_TABS => {
                    apps.browser.tab_store();
                    apps.browser.show_tabs = true;
                }
                _ => apps.browser.show_menu = true,
            }
            apps.browser.sync_engine();
            return;
        }
    }

    match zoom_hit(point) {
        1 => {
            let engine = crate::web::engine::engine();
            engine.set_zoom(engine.zoom() - 100);
            apps.browser.sync_engine();
            apps.browser.set_status("Zoom out");
            return;
        }
        2 => {
            let engine = crate::web::engine::engine();
            engine.set_zoom(engine.zoom() + 100);
            apps.browser.sync_engine();
            apps.browser.set_status("Zoom in");
            return;
        }
        _ => {}
    }

    if point.1 >= URL_Y && point.1 < URL_Y + URL_H {
        if reload_hit(point) {
            apps.browser.reload();
            return;
        }
        if point.0 >= URL_X && point.0 < URL_X + URL_W {
            // Touching the address bar takes the keyboard away from any page
            // control: otherwise every keystroke keeps going into the form field
            // the reader last touched and the URL never changes.
            if apps.browser.field_focus {
                apps.browser.field_focus = false;
                crate::web::engine::engine().clear_focus();
            }
            apps.browser.editing = true;
            apps.browser.url_sel = true;
            return;
        }
    }

    // A page control keeps the keyboard; a tap on the page background
    // clears the address-bar focus only.
    if !apps.browser.field_focus {
        apps.browser.editing = false;
    }
    apps.browser.sync_engine();
}

fn browser_go(apps: &mut Apps) {
    let browser = &mut apps.browser;
    browser.editing = false;
    browser.field_focus = false;
    browser.url_sel = false;
    if browser.url_len == 0 {
        browser.set_status("Enter an address");
        return;
    }
    let mut input = [0u8; 128];
    let n = browser.url_len.min(input.len());
    input[..n].copy_from_slice(&browser.url[..n]);
    if let Ok(text) = core::str::from_utf8(&input[..n]) {
        let text = trim_ascii_space(text);
        if text.is_empty() {
            browser.set_status("Enter an address");
            return;
        }
        if looks_like_address(text) {
            browser.load_url(text, true);
        } else {
            // Not an address: this is a search. Every mainstream browser does
            // the same, and a phone keyboard has no way to type "https://".
            let mut query = [0u8; 320];
            match search_url(text, &mut query) {
                Some(u) => browser.load_url(u, true),
                None => browser.set_status("Search query too long"),
            }
        }
    } else {
        browser.set_status("Bad address");
    }
}

/// Trim leading and trailing ASCII spaces: a paste usually carries some.
fn trim_ascii_space(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && (bytes[start] == b' ' || bytes[start] == b'\t') {
        start += 1;
    }
    while end > start && (bytes[end - 1] == b' ' || bytes[end - 1] == b'\t') {
        end -= 1;
    }
    &text[start..end]
}

/// Is this something the network layer should fetch verbatim?
///
/// Anything with a scheme, a `/disk/` path, or a dotted host qualifies. A bare
/// word, a phrase with a space, or a word with a port-less colon is a query.
pub(crate) fn looks_like_address(text: &str) -> bool {
    if text.starts_with('/') || text.starts_with("file:") {
        return true;
    }
    if text.find("://").is_some() {
        return true;
    }
    if text.find(' ').is_some() {
        return false;
    }
    // `example.com`, `192.168.1.1`, `localhost:8080` style inputs.
    let host_end = text.find('/').unwrap_or(text.len());
    let host = &text[..host_end];
    if host.is_empty() {
        return false;
    }
    if host.find('.').is_some() {
        return true;
    }
    if let Some(colon) = host.find(':') {
        // A scheme-less port (`localhost:8080`) is a host; `foo:bar` is not.
        return host[colon + 1..].chars().all(|c| c.is_ascii_digit())
            && colon > 0
            && host[colon + 1..].len() > 0;
    }
    false
}

/// Host-test aid: decide what `text` should become and, when it is a query,
/// write the search URL into `out`.
///
/// Returns 0 for an address (nothing written), 1 for a search with the URL in
/// `out`, and 2 when the encoded query does not fit.
pub fn test_browser_target(text: &str, out: &mut [u8; 320]) -> u8 {
    if looks_like_address(text) {
        return 0;
    }
    match search_url(text, out) {
        Some(_) => 1,
        None => 2,
    }
}

/// Percent-encode a query and wrap it in the DuckDuckGo Lite endpoint.
pub(crate) fn search_url<'a>(text: &str, out: &'a mut [u8; 320]) -> Option<&'a str> {
    const PREFIX: &[u8] = b"https://lite.duckduckgo.com/lite/?q=";
    let mut n = 0usize;
    for &b in PREFIX {
        if n >= out.len() {
            return None;
        }
        out[n] = b;
        n += 1;
    }
    for &b in text.as_bytes() {
        let piece: [u8; 3];
        let slice: &[u8] = if b == b' ' {
            &[b'+'][..]
        } else if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'~' {
            &[b][..]
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            piece = [b'%', HEX[(b >> 4) as usize], HEX[(b & 0x0f) as usize]];
            &piece[..]
        };
        if n + slice.len() > out.len() {
            return None;
        }
        out[n..n + slice.len()].copy_from_slice(slice);
        n += slice.len();
    }
    core::str::from_utf8(&out[..n]).ok()
}

fn draw_browser(screen: &Screen, browser: &mut Browser, osk: bool) {
    let width = screen.width();
    let height = screen.height();
    screen.fill(0, 93, width, height - 93, BLACK());
    browser.sync_engine();

    // --- address pill -----------------------------------------------------
    screen.round_rect(URL_X, URL_Y, URL_W, URL_H, 24, SURFACE());
    crate::icons::draw(screen, Icon::Globe, URL_ICON_X, URL_ICON_Y, URL_ICON, MUTED());

    // While the field is being edited the raw text is shown, so a decode/encode
    // round trip can never swallow something the user just typed.
    let mut decoded = [0u8; 512];
    let shown_text: &str = if browser.editing {
        slice_str(&browser.url[..browser.url_len])
    } else {
        let n = display_url(&browser.url[..browser.url_len], &mut decoded);
        slice_str(&decoded[..n])
    };
    let url_scale = if Screen::text_width(shown_text, 2) <= URL_TEXT_MAX {
        2
    } else {
        1
    };
    if shown_text.is_empty() {
        screen.text(URL_TEXT_X, URL_TEXT_Y, "search or address", 2, MUTED());
    } else {
        let y = if url_scale == 2 { URL_TEXT_Y } else { URL_TEXT_Y + 6 };
        let ink = if browser.editing { TEXT() } else { MUTED() };
        let (head, dots) = elide(shown_text, url_scale, URL_TEXT_MAX);
        let text_w = Screen::text_width(head, url_scale) + dots;
        // A freshly tapped address bar highlights its text, so a reader can see
        // that the next key replaces the address instead of extending it.
        if browser.editing && browser.url_sel {
            screen.fill(
                URL_TEXT_X - 4,
                y - 4,
                (text_w + 8).min(URL_TEXT_MAX + 8),
                url_scale * 11 + 8,
                SURFACE_HI(),
            );
        }
        text_elided(screen, URL_TEXT_X, y, shown_text, url_scale, URL_TEXT_MAX, ink);
        if browser.editing && (k::uptime_ms() / 500) % 2 == 0 {
            let caret_x = URL_TEXT_X + text_w + 2;
            screen.fill(caret_x, y, 2, url_scale * 10 + 2, TEXT());
        }
    }
    // The reload glyph sits at the pill's right cap; touching it reloads.
    crate::icons::draw(
        screen,
        Icon::Reload,
        RELOAD_CX - 13,
        RELOAD_CY - 13,
        26,
        if browser.pending { MUTED() } else { TEXT() },
    );
    if browser.pending {
        // Indeterminate: a short segment sweeping the pill's lower edge, then
        // bouncing back, so a slow request never looks like a dead button.
        let span = URL_W - 80;
        let seg = 72i64;
        let t = ((k::uptime_ms() / 9) % (span as u64 * 2)) as i64;
        let off = if t > span { span * 2 - t } else { t };
        screen.round_rect(URL_X + 40 + off, URL_Y + URL_H - 4, seg, 3, 2, ACCENT());
    }

    // --- page -------------------------------------------------------------
    let rect = browser.content();
    if browser.mb_ok && crate::mb::ready() {
        // The guest renderer hands back a finished frame for the page area, so
        // there is nothing left to lay out or paint: blit and scroll.
        screen.blit_rgba(
            rect.x as i64,
            rect.y as i64,
            480,
            546,
            crate::mb::frame(),
            480,
            546,
            [WEB_X0, WEB_Y0, WEB_X1, WEB_Y1],
        );
        let max = crate::mb::max_scroll();
        if max > 0 {
            let track = rect.h as i64 - 8;
            let bar = (track * rect.h as i64 / (rect.h as i64 + max)).clamp(18, track);
            let pos = (track - bar) * browser.mb_scroll / max;
            screen.round_rect(WEB_X1 - 6, WEB_Y0 + 4 + pos, 4, bar, 2, 0x0040_4048);
        }
    } else if browser.web_ok && !browser.start {
        crate::web::engine::engine().draw(screen, rect);
        let max = crate::web::engine::engine().max_scroll() as i64;
        if max > 0 {
            let track = rect.h as i64 - 8;
            let bar = (track * rect.h as i64 / (rect.h as i64 + max)).clamp(18, track);
            let pos = (track - bar) * browser.scroll_px / max;
            screen.round_rect(WEB_X1 - 6, WEB_Y0 + 4 + pos, 4, bar, 2, 0x0040_4048);
        }
    } else if browser.pending {
        // First navigation away from the start page: say that something is
        // happening instead of redrawing chips that look tappable while a
        // request is already in flight.
        let st = slice_str(&browser.status[..browser.status_len]);
        let n = st.len().min(44);
        let dots = ["", ".", "..", "..."][((k::uptime_ms() / 350) % 4) as usize];
        screen.text_centered(width / 2, 360, "Loading", 2, TEXT());
        screen.text_centered(width / 2, 396, dots, 2, MUTED());
        screen.text_centered(width / 2, 430, &st[..n], 1, MUTED());
    } else {
        // An empty page is either "you have not typed anything yet" or the
        // report of the last failed navigation; say which.
        let st = slice_str(&browser.status[..browser.status_len]);
        let failed = st.starts_with("HTTP ")
            || st.starts_with("Could not")
            || st.starts_with("Timed out");
        if failed {
            let n = st.len().min(40);
            screen.text_centered(width / 2, 360, &st[..n], 2, 0x00e0_8a8a);
            screen.text_centered(width / 2, 396, "Tap the address bar to try again", 1, MUTED());
        } else {
            screen.label(24, 184, "Favourites", 19, TEXT());
            const FAV_COLORS: [u32; 4] = [0xffb894, 0xc6baff, 0xa5cfff, 0xf8c2d9];
            let mut i = 0;
            while i < START_CHIPS {
                let row = (i / 2) as i64;
                let col = (i % 2) as i64;
                let x = 24 + col * 222;
                let y = START_TOP + row * START_PITCH;
                screen.round_rect(x, y, 210, START_H, 18, SURFACE());
                screen.circle(x + 22, y + START_H / 2, 6, FAV_COLORS[i % 4]);
                screen.label_fit(x + 38, y + START_H / 2 - 10, WEB_START[i].0, 17, 160, TEXT());
                i += 1;
            }
            if browser.start && browser.url_len == 0 {
                screen.centered(
                    width / 2,
                    START_TOP + 2 * START_PITCH + 20,
                    "Enter a URL or search query above",
                    15,
                    MUTED(),
                );
            }
            screen.centered(width / 2, 654, "Pages load over the network", 13, MUTED());
        }
    }

    if !osk {
        // --- status row ---------------------------------------------------
        let status = slice_str(&browser.status[..browser.status_len]);
        let sn = status.len().min(30);
        screen.text(16, ZOOM_Y + 4, &status[..sn], 1, MUTED());

        let zoom = crate::web::engine::engine().zoom();
        let mut pct = [0u8; 20];
        let mut digits = [0u8; 20];
        let mut dn = 0usize;
        let mut left = (zoom / 10).max(0) as u64;
        while left > 0 && dn < digits.len() {
            digits[dn] = b'0' + (left % 10) as u8;
            left /= 10;
            dn += 1;
        }
        if dn == 0 {
            pct[0] = b'0';
        }
        let mut n = 0usize;
        while dn > 0 {
            dn -= 1;
            pct[n] = digits[dn];
            n += 1;
        }
        pct[n] = b'%';
        n += 1;
        let pct_text = slice_str(&pct[..n]);
        // The scale is always visible, in a fixed chip between the two buttons:
        // a percentage that only appears once the page has been zoomed reads as
        // a warning, and a reader cannot tell what 100% would look like.
        let _ = width;
        // 11 px text on a near-black chip: a 2x label inside a 20 px pill runs
        // edge to edge and the digits look clipped, while 1x on SURFACE_HI was
        // the fuzzy grey the round-12 render showed.
        screen.round_rect(ZOOM_PCT_X, ZOOM_Y, ZOOM_PCT_W, ZOOM_H, 10, SURFACE());
        screen.centered(
            ZOOM_PCT_X + ZOOM_PCT_W / 2,
            ZOOM_Y + ZOOM_H / 2,
            pct_text,
            12,
            TEXT(),
        );

        // Signs as geometry, not letters: the atlas has no reliable minus or
        // plus glyph at this size (maps.rs draws its buttons the same way), and
        // an `A` at 11 px next to a two-texel stroke read as a dash floating in
        // the pill. A three-texel arm centred in its own pill reads as a button
        // at 1x and at 2x, and the percentage between the pair carries the
        // meaning that the `A` used to.
        let zoom_out_ink = if zoom > crate::web::engine::MIN_ZOOM {
            TEXT()
        } else {
            MUTED()
        };
        screen.round_rect(ZOOM_OUT_X, ZOOM_Y, ZOOM_W, ZOOM_H, 10, SURFACE_HI());
        screen.fill(ZOOM_OUT_X + 12, ZOOM_Y + 9, 17, 3, zoom_out_ink);
        let zoom_in_ink = if zoom < crate::web::engine::MAX_ZOOM {
            TEXT()
        } else {
            MUTED()
        };
        screen.round_rect(ZOOM_IN_X, ZOOM_Y, ZOOM_W, ZOOM_H, 10, SURFACE_HI());
        screen.fill(ZOOM_IN_X + 12, ZOOM_Y + 9, 17, 3, zoom_in_ink);
        screen.fill(ZOOM_IN_X + 19, ZOOM_Y + 4, 3, 13, zoom_in_ink);

        // --- bottom toolbar ----------------------------------------------
        screen.round_rect(BAR_X, BAR_Y, BAR_W, BAR_H, 20, SURFACE());
        bar_glyph(screen, BAR_BACK, Icon::ArrowLeft, browser.can_back);
        bar_glyph(screen, BAR_FWD, Icon::ArrowRight, browser.can_fwd);
        bar_glyph(screen, BAR_HOME, Icon::Home, true);
        bar_glyph(screen, BAR_TABS, Icon::Tabs, true);
        bar_glyph(screen, BAR_MENU, Icon::More, true);
        if browser.tab_count > 1 {
            let mut buf = [0u8; 20];
            let count = unsigned(browser.tab_count as u64, &mut buf);
            let cx = bar_button_x(BAR_TABS as i64);
            screen.round_rect(cx + 6, BAR_CY - 20, 20, 18, 9, ACCENT());
            screen.centered(cx + 16, BAR_CY - 11, count, 12, ON_ACCENT());
        }
    }

    // --- tab switcher -----------------------------------------------------
    if browser.show_tabs {
        // A solid band across the chrome, so the sheet's heading never sits on
        // top of the dimmed address bar, then a scrim over the page under it.
        screen.fill(0, 93, width, TAB_CARD_Y0 - 93 - 10, BLACK());
        screen.fill_blend(0, TAB_CARD_Y0 - 10, width, height - (TAB_CARD_Y0 - 10), BLACK(), 232);
        screen.text(24, 110, "Tabs", 2, TEXT());
        let mut buf = [0u8; 20];
        let count = unsigned(browser.tab_count as u64, &mut buf);
        screen.text(width - 28 - Screen::text_width(count, 1), 116, count, 1, MUTED());

        let mut i = 0usize;
        while i <= browser.tab_count && i < TAB_GRID {
            let col = (i % 2) as i64;
            let row = (i / 2) as i64;
            let x = if col == 0 { TAB_CARD_X0 } else { TAB_CARD_X1 };
            let y = TAB_CARD_Y0 + row * TAB_CARD_PITCH;
            let is_new = i >= browser.tab_count;
            if is_new {
                screen.round_rect(x, y, TAB_CARD_W, TAB_CARD_H, 14, SURFACE());
                let cx = x + TAB_CARD_W / 2;
                let cy = y + TAB_CARD_H / 2 - 8;
                screen.fill(cx - 12, cy - 1, 24, 3, MUTED());
                screen.fill(cx - 1, cy - 12, 3, 24, MUTED());
                screen.text_centered(cx, y + TAB_CARD_H - 40, "New tab", 1, MUTED());
            } else {
                let active = i == browser.tab_at;
                if active {
                    screen.round_rect(x, y, TAB_CARD_W, TAB_CARD_H, 14, ACCENT_DIM());
                    screen.round_rect(x + 2, y + 2, TAB_CARD_W - 4, TAB_CARD_H - 4, 12, SURFACE_HI());
                } else {
                    screen.round_rect(x, y, TAB_CARD_W, TAB_CARD_H, 14, SURFACE());
                }
                let tab = browser.tabs[i];
                let title = tab.title_str();
                let title = if title.is_empty() { "Untitled" } else { title };
                text_elided(screen, x + 16, y + 16, title, 2, TAB_CARD_W - 56, TEXT());
                text_elided(screen, x + 16, y + 46, tab.url_str(), 1, TAB_CARD_W - 32, MUTED());
                // The close box: a small X in the card's top-right corner.
                crate::icons::draw(screen, Icon::Close, x + TAB_CARD_W - 34, y + 8, 22, MUTED());
            }
            i += 1;
        }
        screen.text_centered(width / 2, TAB_CARD_Y0 + 3 * TAB_CARD_PITCH + 10, "Tap outside to close", 1, MUTED());
    }

    // --- overflow menu ----------------------------------------------------
    if browser.show_menu {
        // Modal like the tab sheet: dim the page, then float a bordered card so
        // the panel reads as a surface instead of glyphs on top of content.
        screen.fill_blend(0, 93, width, height - 93, BLACK(), 200);
        let h = MENU_ROWS as i64 * MENU_ROW_H + 12;
        screen.round_rect(MENU_X - 1, MENU_Y - 1, MENU_W + 2, h + 2, 17, 0x0030_3036);
        screen.round_rect(MENU_X, MENU_Y, MENU_W, h, 16, SURFACE_HI());
        let labels = ["Home", "Reload", "New tab"];
        let mut i = 0usize;
        while i < MENU_ROWS {
            let y = MENU_Y + 6 + i as i64 * MENU_ROW_H;
            screen.text(MENU_X + 20, y + 14, labels[i], 2, TEXT());
            if i + 1 < MENU_ROWS {
                screen.fill(MENU_X + 16, y + MENU_ROW_H - 1, MENU_W - 32, 1, OUTLINE());
            }
            i += 1;
        }
    }
}

fn apk_tap(apps: &mut Apps, point: (i64, i64)) {
    if apps.apk.selected.is_some() {
        apps.apk.selected = None;
        return;
    }
    if point.1 >= 120 {
        let index = ((point.1 - 120) / 56) as usize;
        if index < apps.apk.count && point.0 >= 20 && point.0 < 460 {
            let mut path = [0u8; 48];
            let prefix = b"/disk/";
            path[..prefix.len()].copy_from_slice(prefix);
            let len = apps.apk.name_lens[index];
            path[prefix.len()..prefix.len() + len]
                .copy_from_slice(&apps.apk.names[index][..len]);
            let path_str = slice_str(&path[..prefix.len() + len]);
            apps.apk.info = k::apk::ApkInfo::new();
            k::apk::inspect_apk(path_str, &mut apps.apk.info);
            apps.apk.selected = Some(index);
        }
    }
}

fn draw_apk_field(screen: &Screen, x: i64, y: i64, label: &str, value: &[u8], len: usize) {
    screen.text(x, y, label, 1, MUTED());
    screen.text(x + 90, y, slice_str(&value[..len]), 1, TEXT());
}

fn draw_apk(screen: &Screen, apk: &ApkApp) {
    let width = screen.width();
    screen.fill(0, 93, width, screen.height() - 93, BLACK());

    if let Some(index) = apk.selected {
        let info = &apk.info;
        screen.text(20, 104, slice_str(&apk.names[index][..apk.name_lens[index]]), 2, TEXT());
        if !info.valid {
            screen.text(20, 150, "Could not parse this APK", 1, RED());
            screen.text(20, 700, "tap to go back", 1, MUTED());
            return;
        }
        draw_apk_field(screen, 20, 140, "package", &info.package, info.package_len);
        draw_apk_field(screen, 20, 162, "version", &info.version_name, info.version_name_len);
        draw_apk_field(screen, 20, 184, "label", &info.label, info.label_len);
        screen.text(20, 206, "sdk", 1, MUTED());
        screen.text(110, 206, "min", 1, TEXT());
        screen.text(140, 206, slice_str(&num_buf(info.min_sdk)), 1, TEXT());
        screen.text(180, 206, "target", 1, TEXT());
        screen.text(225, 206, slice_str(&num_buf(info.target_sdk)), 1, TEXT());

        let mut y = 238i64;
        screen.text(20, y, "PERMISSIONS", 1, ACCENT());
        y += 20;
        for i in 0..info.permission_count {
            if y > 560 {
                break;
            }
            let full = &info.permissions[i][..info.permission_lens[i]];
            let short = full.strip_prefix(b"android.permission.").unwrap_or(full);
            screen.text(28, y, slice_str(short), 1, TEXT());
            y += 17;
        }
        y += 8;
        screen.text(20, y, "ACTIVITIES", 1, ACCENT());
        y += 20;
        for i in 0..info.activity_count {
            if y > 640 {
                break;
            }
            screen.text(28, y, slice_str(&info.activities[i][..info.activity_lens[i]]), 1, TEXT());
            y += 17;
        }
        if info.has_dex {
            screen.text(20, 664, "DEX", 1, ACCENT());
            screen.text(60, 664, "classes", 1, MUTED());
            screen.text(115, 664, slice_str(&num_buf(info.dex_classes)), 1, TEXT());
            screen.text(150, 664, "methods", 1, MUTED());
            screen.text(210, 664, slice_str(&num_buf(info.dex_methods)), 1, TEXT());
        }
        screen.text(20, 700, "inspection only ??tap to go back", 1, MUTED());
        return;
    }

    screen.text(20, 104, "APK files on /disk", 2, TEXT());
    if apk.count == 0 {
        screen.text_centered(width / 2, 380, "No .apk files found", 2, MUTED());
        screen.text_centered(width / 2, 416, "Insert one via the Android app", 1, 0x0050_505a);
        return;
    }
    for i in 0..apk.count {
        let y = 120 + i as i64 * 56;
        screen.round_rect(20, y, width - 40, 48, 16, SURFACE());
        screen.text(36, y + 16, slice_str(&apk.names[i][..apk.name_lens[i]]), 2, TEXT());
    }
}

fn dvm_tap(apps: &mut Apps, point: (i64, i64)) {
    if apps.dvm.selected.is_some() {
        apps.dvm.selected = None;
        return;
    }
    if point.1 >= 120 {
        let index = ((point.1 - 120) / 56) as usize;
        if index < apps.dvm.count && point.0 >= 20 && point.0 < 460 {
            let mut path = [0u8; 48];
            let prefix = b"/disk/";
            path[..prefix.len()].copy_from_slice(prefix);
            let len = apps.dvm.name_lens[index];
            path[prefix.len()..prefix.len() + len]
                .copy_from_slice(&apps.dvm.names[index][..len]);
            let path_str = slice_str(&path[..prefix.len() + len]);
            apps.dvm.ok = k::dvm_run_file(path_str);
            apps.dvm.out_len = k::dvm::take_output(&mut apps.dvm.output);
            k::print_bytes(&apps.dvm.output[..apps.dvm.out_len]);
            let e = k::dvm::last_error().as_bytes();
            let el = e.len().min(48);
            apps.dvm.err[..el].copy_from_slice(&e[..el]);
            apps.dvm.err_len = el;
            apps.dvm.selected = Some(index);
        }
    }
}

fn draw_dvm(screen: &Screen, dvm: &DvmApp) {
    let width = screen.width();
    screen.fill(0, 93, width, screen.height() - 93, BLACK());

    if let Some(index) = dvm.selected {
        screen.text(20, 104, slice_str(&dvm.names[index][..dvm.name_lens[index]]), 2, TEXT());
        screen.text(20, 140, "OUTPUT", 1, ACCENT());
        let mut y = 162i64;
        for line in dvm.output[..dvm.out_len].split(|&b| b == b'\n') {
            if y > 660 {
                break;
            }
            if !line.is_empty() {
                screen.text(28, y, slice_str(line), 1, TEXT());
            }
            y += 20;
        }
        if dvm.ok {
            screen.text(20, 684, "executed on mini-Dalvik", 1, MUTED());
        } else {
            screen.text(20, 684, slice_str(&dvm.err[..dvm.err_len]), 1, RED());
        }
        screen.text(20, 704, "tap to go back", 1, MUTED());
        return;
    }

    screen.text(20, 104, "DEX files on /disk", 2, TEXT());
    if dvm.count == 0 {
        screen.text_centered(width / 2, 380, "No .dex files found", 2, MUTED());
        screen.text_centered(width / 2, 416, "Compile Java with javac + d8", 1, 0x0050_505a);
        return;
    }
    for i in 0..dvm.count {
        let y = 120 + i as i64 * 56;
        screen.round_rect(20, y, width - 40, 48, 16, SURFACE());
        screen.text(36, y + 16, slice_str(&dvm.names[i][..dvm.name_lens[i]]), 2, TEXT());
    }
}

fn num_buf(value: u32) -> [u8; 12] {
    let mut buf = [0u8; 12];
    let mut tmp = [0u8; 12];
    let mut n = value;
    let mut len = 0;
    if n == 0 {
        buf[0] = b'0';
        return buf;
    }
    while n > 0 && len < 12 {
        tmp[len] = b'0' + (n % 10) as u8;
        n /= 10;
        len += 1;
    }
    let mut i = 0;
    while len > 0 {
        len -= 1;
        buf[i] = tmp[len];
        i += 1;
    }
    buf
}

// ---- System monitor --------------------------------------------------------

fn monitor_tap(apps: &mut Apps, point: (i64, i64)) {
    let m = &mut apps.monitor;
    if m.selected.is_some() {
        if point.1 >= 560 && point.1 <= 612 && point.0 >= 120 && point.0 <= 360 {
            m.kill_selected();
        } else {
            m.selected = None;
            m.kill_len = 0;
        }
        return;
    }
    if point.1 >= 440 && point.1 <= 472 {
        if point.0 >= 360 && point.0 <= 404 {
            m.scroll = m.scroll.saturating_sub(5);
            return;
        }
        if point.0 >= 412 && point.0 <= 456 {
            if m.scroll + 10 < m.proc_count {
                m.scroll += 5;
            }
            return;
        }
    }
    if point.1 >= 476 && point.1 < 756 && point.0 >= 20 && point.0 < 460 {
        let row = ((point.1 - 476) / 28) as usize;
        if row < 10 {
            let index = m.scroll + row;
            if index < m.proc_count {
                m.selected = Some(m.procs[index].pid);
                m.kill_len = 0;
            }
        }
    }
}

fn monitor_bar(screen: &Screen, x: i64, y: i64, w: i64, h: i64, permille: i64, color: u32) {
    screen.round_rect(x, y, w, h, h / 2, SURFACE_MAX());
    let fill = (w * permille.clamp(0, 1000) / 1000).max(if permille > 0 { h } else { 0 });
    if fill > 0 {
        screen.round_rect(x, y, fill, h, h / 2, color);
    }
}

fn kb_text(kb: u64, buf: &mut [u8; 24]) -> &str {
    let mut used = 0;
    let mut num = [0u8; 20];
    if kb >= 1024 * 1024 {
        push_str(buf, &mut used, format_tenths((kb / 1024) as i64 * 10 / 1024, &mut num).as_bytes());
        push_str(buf, &mut used, b" GB");
    } else if kb >= 1024 {
        push_str(buf, &mut used, unsigned(kb / 1024, &mut num).as_bytes());
        push_str(buf, &mut used, b" MB");
    } else {
        push_str(buf, &mut used, unsigned(kb, &mut num).as_bytes());
        push_str(buf, &mut used, b" KB");
    }
    slice_str(&buf[..used])
}

fn draw_monitor(screen: &Screen, m: &mut Monitor) {
    let width = screen.width();
    screen.fill(0, 93, width, screen.height() - 93, BLACK());
    let now = k::uptime_ms();
    if now.saturating_sub(m.last_refresh) >= 1000 {
        m.refresh();
    }

    if let Some(pid) = m.selected {
        let Some(p) = m.find(pid).copied() else {
            m.selected = None;
            return;
        };
        screen.round_rect(20, 104, width - 40, 440, 26, SURFACE());
        let name = slice_str(&p.name[..p.name_len]);
        screen.text(40, 124, name, 3, TEXT());
        let mut buf = [0u8; 20];
        screen.text(40, 180, "PID", 1, MUTED());
        screen.text(150, 180, unsigned(p.pid, &mut buf), 2, TEXT());
        screen.text(40, 216, "Parent", 1, MUTED());
        screen.text(150, 216, unsigned(p.ppid, &mut buf), 2, TEXT());
        screen.text(40, 252, "Memory", 1, MUTED());
        let mut mem = [0u8; 24];
        screen.text(150, 252, kb_text(p.ram_kb, &mut mem), 2, TEXT());
        monitor_bar(screen, 40, 288, width - 80, 12, (p.ram_kb * 1000 / m.info[1].max(1)) as i64, ACCENT());
        screen.text(40, 316, "CPU", 1, MUTED());
        let mut cpu = [0u8; 24];
        let mut used = 0;
        push_str(&mut cpu, &mut used, format_tenths(p.cpu_x10 as i64, &mut buf).as_bytes());
        push_str(&mut cpu, &mut used, b" %");
        screen.text(150, 316, slice_str(&cpu[..used]), 2, TEXT());
        screen.text(40, 352, "State", 1, MUTED());
        let state = match p.state { 0 => "Running", 1 => "Sleeping", 2 => "Zombie", _ => "Unknown" };
        screen.text(150, 352, state, 2, TEXT());
        screen.text(40, 396, "Cmdline", 1, MUTED());
        screen.text(150, 396, "not exposed by the kernel", 1, MUTED());
        screen.text(40, 430, "Memory breakdown: resident set only", 1, MUTED());
        screen.text(40, 452, "(no per-region map available)", 1, MUTED());
        button(screen, 120, 560, 240, 52, "TERMINATE", RED(), TEXT());
        if m.kill_len > 0 {
            screen.text_centered(width / 2, 636, slice_str(&m.kill_msg[..m.kill_len]), 1, GREEN());
        }
        screen.text(40, 700, "Tap elsewhere to go back", 1, MUTED());
        return;
    }

    let cpu_permille = (m.info[0] as i64 * 100 / 10).min(1000);
    screen.round_rect(20, 102, width - 40, 74, 22, SURFACE());
    screen.label(38, 114, "CPU", 15, MUTED());
    let mut buf = [0u8; 20];
    let mut line = [0u8; 32];
    let mut used = 0;
    push_str(&mut line, &mut used, format_tenths(m.info[0] as i64, &mut buf).as_bytes());
    push_str(&mut line, &mut used, b"%");
    let cpu_txt = slice_str(&line[..used]);
    screen.label(width - 38 - Screen::measure(cpu_txt, 19), 110, cpu_txt, 19, TEXT());
    monitor_bar(screen, 38, 148, width - 76, 10, cpu_permille, ACCENT());

    screen.round_rect(20, 186, width - 40, 66, 20, SURFACE());
    screen.label(38, 198, "Memory", 15, MUTED());
    let mut ram = [0u8; 48];
    let mut rn = 0;
    let mut t1 = [0u8; 24];
    let mut t2 = [0u8; 24];
    push_str(&mut ram, &mut rn, kb_text(m.info[2], &mut t1).as_bytes());
    push_str(&mut ram, &mut rn, b" / ");
    push_str(&mut ram, &mut rn, kb_text(m.info[1], &mut t2).as_bytes());
    let ram_txt = slice_str(&ram[..rn]);
    screen.label(width - 38 - Screen::measure(ram_txt, 15), 198, ram_txt, 15, TEXT());
    let ram_permille = if m.info[1] > 0 { (m.info[2] * 1000 / m.info[1]) as i64 } else { 0 };
    monitor_bar(screen, 38, 228, width - 76, 10, ram_permille, 0x00b8_c4ff);

    screen.round_rect(20, 262, width - 40, 66, 20, SURFACE());
    screen.label(38, 274, "Storage", 15, MUTED());
    let mut sto = [0u8; 48];
    let mut sn = 0;
    push_str(&mut sto, &mut sn, kb_text(m.info[4], &mut t1).as_bytes());
    push_str(&mut sto, &mut sn, b" / ");
    push_str(&mut sto, &mut sn, kb_text(m.info[3], &mut t2).as_bytes());
    let sto_txt = slice_str(&sto[..sn]);
    screen.label(width - 38 - Screen::measure(sto_txt, 15), 274, sto_txt, 15, TEXT());
    let sto_permille = if m.info[3] > 0 { (m.info[4] * 1000 / m.info[3]) as i64 } else { 0 };
    monitor_bar(screen, 38, 304, width - 76, 10, sto_permille, GREEN());

    // Two clean summary cards (zero text collision even when host sysinfo is absent).
    screen.round_rect(20, 338, 214, 86, 20, SURFACE());
    screen.label(36, 350, "Battery & Uptime", 13, MUTED());
    if m.has_info {
        let mut btxt = [0u8; 32];
        let mut bn = 0;
        push_str(&mut btxt, &mut bn, unsigned(m.info[7], &mut buf).as_bytes());
        push_str(&mut btxt, &mut bn, if m.info[8] != 0 { "% · Charging".as_bytes() } else { b"%" });
        screen.label(36, 372, slice_str(&btxt[..bn]), 16, TEXT());
        let mut utxt = [0u8; 32];
        let mut un = 0;
        let up = m.info[5];
        push_str(&mut utxt, &mut un, b"Up ");
        push_str(&mut utxt, &mut un, unsigned(up / 3600, &mut buf).as_bytes());
        push_str(&mut utxt, &mut un, b"h ");
        push_str(&mut utxt, &mut un, unsigned((up / 60) % 60, &mut buf).as_bytes());
        push_str(&mut utxt, &mut un, b"m");
        screen.label(36, 396, slice_str(&utxt[..un]), 13, MUTED());
    } else {
        screen.label(36, 374, "Host stats offline", 15, MUTED());
        screen.label(36, 397, "Preview mode", 13, OUTLINE());
    }

    screen.round_rect(246, 338, 214, 86, 20, SURFACE());
    screen.label(262, 350, "System Activity", 13, MUTED());
    let mut ptxt = [0u8; 32];
    let mut pn = 0;
    push_str(&mut ptxt, &mut pn, unsigned(m.info[6].max(m.proc_count as u64), &mut buf).as_bytes());
    push_str(&mut ptxt, &mut pn, b" processes");
    screen.label(262, 372, slice_str(&ptxt[..pn]), 16, TEXT());
    let mut ftxt = [0u8; 24];
    let mut fn_len = 0;
    push_str(&mut ftxt, &mut fn_len, format_tenths(m.fps_x10 as i64, &mut buf).as_bytes());
    push_str(&mut ftxt, &mut fn_len, b" FPS");
    screen.label(262, 396, slice_str(&ftxt[..fn_len]), 13, MUTED());

    screen.label(26, 444, "Processes", 17, TEXT());
    screen.round_rect(360, 440, 44, 30, 15, SURFACE_HI());
    screen.centered(382, 455, "↑", 15, TEXT());
    screen.round_rect(412, 440, 44, 30, 15, SURFACE_HI());
    screen.centered(434, 455, "↓", 15, TEXT());
    if m.proc_count == 0 {
        screen.round_rect(20, 480, 440, 100, 22, SURFACE());
        screen.centered(width / 2, 530, "No process data on this host", 16, MUTED());
        return;
    }
    for row in 0..10usize {
        let index = m.scroll + row;
        if index >= m.proc_count {
            break;
        }
        let p = &m.procs[index];
        let y = 476 + row as i64 * 28;
        screen.round_rect(20, y, width - 40, 25, 10, if row % 2 == 0 { SURFACE() } else { BLACK() });
        let mut pid = [0u8; 20];
        screen.label(32, y + 5, unsigned(p.pid, &mut pid), 13, MUTED());
        let name = slice_str(&p.name[..p.name_len]);
        screen.label_fit(78, y + 5, name, 14, 164, TEXT());
        let mut mem = [0u8; 24];
        let mem_text = kb_text(p.ram_kb, &mut mem);
        screen.label(252, y + 5, mem_text, 13, MUTED());
        let mut cpu = [0u8; 20];
        let mut cn = 0;
        push_str(&mut cpu, &mut cn, format_tenths(p.cpu_x10 as i64, &mut pid).as_bytes());
        push_str(&mut cpu, &mut cn, b"%");
        screen.label(346, y + 5, slice_str(&cpu[..cn]), 13, MUTED());
        let state = match p.state { 0 => "R", 1 => "S", 2 => "Z", _ => "?" };
        screen.label(432, y + 5, state, 13, if p.state == 0 { GREEN() } else { MUTED() });
    }
}

// ---- Plugin manager -------------------------------------------------------

const PLG_LIST_Y: i64 = 180;
const PLG_ROW_H: i64 = 60;
const PLG_ACTION_Y: i64 = 672;

fn plugin_type_badge(ptype: u8) -> &'static str {
    match ptype {
        TYPE_SERVICE => "SVC",
        TYPE_UI => "UI",
        _ => "APP",
    }
}

/// Manifest entry of a converter-generated Alpine plugin, minus the `sysroot:`
/// prefix (sysroot-relative binary path for linux_run output capture).
fn plugin_sysroot_entry(id: &str, out: &mut [u8; 160]) -> Option<usize> {
    let mut path = [0u8; 160];
    let mut pn = 0;
    push_str(&mut path, &mut pn, b"/disk/plugins/");
    push_str(&mut path, &mut pn, id.as_bytes());
    push_str(&mut path, &mut pn, b"/plugin.json");
    let mut buf = [0u8; 2048];
    let n = read_disk_file(slice_str(&path[..pn]), &mut buf);
    let mut entry = [0u8; 160];
    let en = json_str(&buf[..n], b"entry", &mut entry)?;
    if en <= 8 || &entry[..8] != b"sysroot:" {
        return None;
    }
    let rn = en - 8;
    out[..rn].copy_from_slice(&entry[8..en]);
    Some(rn)
}

fn draw_plugins(screen: &Screen, plugins: &Plugins) {
    let width = screen.width();
    screen.fill(0, 93, width, screen.height() - 93, BLACK());

    if plugins.run_show {
        button(screen, 20, 104, 100, 40, "Back", SURFACE_HI(), TEXT());
        screen.text(140, 116, "Plugin output", 1, MUTED());
        if plugins.status_len > 0 {
            let shown = plugins.status_len.min(30);
            screen.text(270, 116, slice_str(&plugins.status[..shown]), 1, GREEN());
        }
        let mut y = 160i64;
        let data = &plugins.run_out[..plugins.run_len];
        for line in data.split(|&b| b == b'\n') {
            if y > 740 { break; }
            let mut clean = [0u8; 50];
            let mut cn = 0usize;
            for &b in line {
                if cn >= clean.len() { break; }
                clean[cn] = if (32..=126).contains(&b) { b } else { b'.' };
                cn += 1;
            }
            if cn > 0 {
                screen.text(24, y, slice_str(&clean[..cn]), 1, TEXT());
            }
            y += 20;
        }
        if plugins.run_len == 0 {
            screen.text_centered(width / 2, 380, "(no output)", 2, MUTED());
        }
        return;
    }

    if plugins.view == 1 {
        button(screen, 20, 104, 100, 40, "Back", SURFACE_HI(), TEXT());
        button(screen, 128, 104, 120, 40, "Picker", SURFACE_HI(), MUTED());
        button(screen, 356, 104, 100, 40, "Rescan", SURFACE_HI(), MUTED());
        screen.text(24, 156, "Install from /disk/import", 1, MUTED());
        if plugins.status_len > 0 {
            let shown = plugins.status_len.min(40);
            screen.text(24, 712, slice_str(&plugins.status[..shown]), 1, GREEN());
        }
        if plugins.import_count == 0 {
            screen.text_centered(width / 2, 380, "No .kplugin packages found", 2, MUTED());
            screen.text_centered(width / 2, 416, "Drop a plugin dir into /disk/import", 1, MUTED());
            return;
        }
        for row in 0..PLUGIN_ROWS {
            let i = row;
            if i >= plugins.import_count {
                break;
            }
            let y = PLG_LIST_Y + row as i64 * PLG_ROW_H;
            screen.round_rect(20, y, width - 40, 54, 18, SURFACE());
            let path = slice_str(&plugins.import_paths[i][..plugins.import_lens[i]]);
            let base = match path.rfind('/') {
                Some(p) => &path[p + 1..],
                None => path,
            };
            let shown = base.len().min(26);
            screen.text(40, y + 12, &base[..shown], 2, TEXT());
            screen.text(40, y + 38, "plugin package", 1, MUTED());
            button(screen, 330, y + 7, 110, 40, "Install", ACCENT(), ON_ACCENT());
        }
        return;
    }

    screen.round_rect(20, 104, 104, 40, 20, ACCENT());
    screen.centered(72, 124, "Import", 15, ON_ACCENT());
    screen.round_rect(132, 104, 118, 40, 20, SURFACE_HI());
    screen.centered(191, 124, "Services", 15, TEXT());
    screen.round_rect(356, 104, 104, 40, 20, SURFACE_HI());
    screen.centered(408, 124, "Refresh", 15, TEXT());

    let port = kplugin::api_port();
    if plugins.status_len > 0 {
        screen.label_fit(24, 154, slice_str(&plugins.status[..plugins.status_len]), 14, 430, GREEN());
    } else if port > 0 {
        let mut port_buf = [0u8; 20];
        let port_text = unsigned(port as u64, &mut port_buf);
        let mut line = [0u8; 40];
        let mut used = 0;
        push_str(&mut line, &mut used, "Tap a plugin to manage  ·  API :".as_bytes());
        push_str(&mut line, &mut used, port_text.as_bytes());
        screen.label(24, 154, slice_str(&line[..used]), 14, MUTED());
    } else {
        screen.label(24, 154, "Tap a plugin to configure or run", 14, MUTED());
    }

    if plugins.count == 0 {
        screen.round_rect(20, 236, 440, 156, 24, SURFACE());
        screen.centered(width / 2, 294, "No plugins installed", 20, TEXT());
        screen.centered(width / 2, 330, "Import a .kplugin package to extend KimiOS", 15, MUTED());
    }
    for row in 0..PLUGIN_ROWS {
        let i = plugins.scroll + row;
        if i >= plugins.count {
            break;
        }
        let info = &plugins.items[i];
        let y = PLG_LIST_Y + row as i64 * PLG_ROW_H;
        let selected = plugins.selected == Some(i);
        screen.round_rect(20, y, width - 40, 54, 18, if selected { SURFACE_HI() } else { SURFACE() });
        screen.label_fit(38, y + 8, info.name_str(), 17, 300, TEXT());
        let mut sub = [0u8; 48];
        let mut sn = 0;
        let ver = info.version_str();
        if !ver.is_empty() {
            push_str(&mut sub, &mut sn, b"v");
            push_str(&mut sub, &mut sn, ver.as_bytes());
            push_str(&mut sub, &mut sn, "  ·  ".as_bytes());
        }
        push_str(&mut sub, &mut sn, plugin_type_badge(info.ptype).as_bytes());
        screen.label(38, y + 31, slice_str(&sub[..sn]), 13, MUTED());
        let on = info.enabled;
        screen.round_rect(width - 102, y + 14, 64, 26, 13, if on { ACCENT_DIM() } else { SURFACE_MAX() });
        screen.centered(width - 70, y + 27, if on { "On" } else { "Off" }, 13, if on { ACCENT() } else { MUTED() });
    }

    if let Some(i) = plugins.selected {
        let info = &plugins.items[i];
        let toggle_label = if info.enabled { "Disable" } else { "Enable" };
        screen.round_rect(20, PLG_ACTION_Y, 130, 44, 22, SURFACE_HI());
        screen.centered(85, PLG_ACTION_Y + 22, toggle_label, 15, TEXT());
        let (mid_label, mid_bg, mid_fg) = match info.ptype {
            TYPE_APP => ("Run", ACCENT(), ON_ACCENT()),
            TYPE_UI => ("Apply", ACCENT(), ON_ACCENT()),
            _ => ("Start", SURFACE_HI(), TEXT()),
        };
        screen.round_rect(160, PLG_ACTION_Y, 130, 44, 22, mid_bg);
        screen.centered(225, PLG_ACTION_Y + 22, mid_label, 15, mid_fg);
        let del_label = if plugins.confirm_uninstall { "Confirm?" } else { "Uninstall" };
        let del_bg = if plugins.confirm_uninstall { RED() } else { RED_DIM() };
        screen.round_rect(300, PLG_ACTION_Y, 140, 44, 22, del_bg);
        screen.centered(370, PLG_ACTION_Y + 22, del_label, 15, if plugins.confirm_uninstall { ON_ACCENT() } else { RED() });
    }

    screen.round_rect(20, 728, 112, 36, 18, SURFACE_HI());
    screen.centered(76, 746, "← Prev", 14, TEXT());
    screen.round_rect(348, 728, 112, 36, 18, SURFACE_HI());
    screen.centered(404, 746, "Next →", 14, TEXT());
    let mut buf = [0u8; 20];
    let mut tot = [0u8; 32];
    let mut tn = 0;
    push_str(&mut tot, &mut tn, unsigned(plugins.count as u64, &mut buf).as_bytes());
    push_str(&mut tot, &mut tn, b" plugins");
    screen.centered(width / 2, 746, slice_str(&tot[..tn]), 14, MUTED());
}

fn plugins_tap(screen: &Screen, apps: &mut Apps, point: (i64, i64)) {
    let plugins = &mut apps.plugins;
    if plugins.run_show {
        if point.1 >= 104 && point.1 <= 144 && point.0 >= 20 && point.0 <= 120 {
            plugins.run_show = false;
        }
        return;
    }
    if plugins.view == 1 {
        if point.1 >= 104 && point.1 <= 144 {
            if point.0 >= 20 && point.0 <= 120 {
                plugins.view = 0;
                return;
            }
            if point.0 >= 128 && point.0 <= 248 {
                if k::import_file("/disk/import") {
                    plugins.set_status("Picker opened - Rescan after");
                } else {
                    plugins.set_status("Import unavailable on this host");
                }
                plugins.scan_imports();
                return;
            }
            if point.0 >= 356 && point.0 <= 456 {
                plugins.scan_imports();
                return;
            }
        }
        if point.1 >= PLG_LIST_Y && point.0 >= 20 && point.0 < 460 {
            let row = ((point.1 - PLG_LIST_Y) / PLG_ROW_H) as usize;
            if row < PLUGIN_ROWS && row < plugins.import_count {
                busy_overlay(screen, "Installing plugin...");
                plugins.install_import(row);
            }
        }
        return;
    }

    if point.1 >= 104 && point.1 <= 144 {
        if point.0 >= 20 && point.0 <= 120 {
            plugins.view = 1;
            plugins.scan_imports();
            return;
        }
        if point.0 >= 128 && point.0 <= 248 {
            kplugin::start_services();
            plugins.set_status("Services started");
            return;
        }
        if point.0 >= 356 && point.0 <= 456 {
            plugins.refresh();
            return;
        }
    }

    if plugins.selected.is_some() && point.1 >= PLG_ACTION_Y && point.1 <= PLG_ACTION_Y + 44 {
        if point.0 >= 20 && point.0 <= 150 {
            plugins.toggle_selected();
            return;
        }
        if point.0 >= 160 && point.0 <= 290 {
            plugins.primary_action(screen);
            return;
        }
        if point.0 >= 300 && point.0 <= 440 {
            plugins.uninstall_selected();
            return;
        }
    }

    if point.1 >= 728 && point.1 <= 764 {
        if point.0 >= 20 && point.0 <= 140 {
            plugins.scroll = plugins.scroll.saturating_sub(1);
            return;
        }
        if point.0 >= 340 && point.0 <= 460 {
            if plugins.scroll + PLUGIN_ROWS < plugins.count {
                plugins.scroll += 1;
            }
            return;
        }
    }

    if point.1 >= PLG_LIST_Y && point.1 < PLG_LIST_Y + PLUGIN_ROWS as i64 * PLG_ROW_H
        && point.0 >= 20 && point.0 < 460
    {
        let row = ((point.1 - PLG_LIST_Y) / PLG_ROW_H) as usize;
        let index = plugins.scroll + row;
        if row < PLUGIN_ROWS && index < plugins.count {
            plugins.selected = Some(index);
            plugins.confirm_uninstall = false;
        }
    }
}

fn plugins_key(apps: &mut Apps, code: u16) -> bool {
    let plugins = &mut apps.plugins;
    if plugins.run_show {
        if code == 28 {
            plugins.run_show = false;
            return true;
        }
        return false;
    }
    if plugins.view != 0 || plugins.count == 0 {
        return false;
    }
    match code {
        103 => {
            let cur = plugins.selected.unwrap_or(0);
            let next = cur.saturating_sub(1);
            plugins.selected = Some(next);
            if next < plugins.scroll {
                plugins.scroll = next;
            }
            true
        }
        108 => {
            let cur = plugins.selected.unwrap_or(0);
            let next = (cur + 1).min(plugins.count - 1);
            plugins.selected = Some(next);
            if next >= plugins.scroll + PLUGIN_ROWS {
                plugins.scroll = next + 1 - PLUGIN_ROWS;
            }
            true
        }
        28 => {
            if plugins.selected.is_none() {
                plugins.selected = Some(0);
            } else {
                plugins.toggle_selected();
            }
            true
        }
        _ => false,
    }
}

// ---- Marketplace (powered by kpkg) ----------------------------------------

#[derive(Clone, Copy)]
struct MarketItem {
    name: [u8; 32],
    name_len: usize,
    desc: [u8; 64],
    desc_len: usize,
    kind: u8,    // 0 theme, 1 font, 3 plugin (4 = Alpine catalog, separate buffer)
    source: u8,  // 0 built-in, 1 repo, 2 local import, 3 installed plugin
    index: usize,
    installed: bool,
}

impl MarketItem {
    fn name_str(&self) -> &str { slice_str(&self.name[..self.name_len]) }
    fn desc_str(&self) -> &str { slice_str(&self.desc[..self.desc_len]) }
}

// One row in the unified "Store" (installed plugins + Alpine catalog + npm
// catalog), tagged by source so the dropdown can filter it.
#[derive(Clone, Copy)]
struct StoreRow {
    name: [u8; 40], name_len: usize,
    desc: [u8; 72], desc_len: usize,
    version: [u8; 16], version_len: usize,
    src: u8, // 1 installed plugin, 2 alpine, 3 npm
    idx: usize,
    installed: bool,
}
impl StoreRow {
    fn name_str(&self) -> &str { slice_str(&self.name[..self.name_len]) }
    fn desc_str(&self) -> &str { slice_str(&self.desc[..self.desc_len]) }
    fn version_str(&self) -> &str { slice_str(&self.version[..self.version_len]) }
}
const EMPTY_STORE: StoreRow = StoreRow {
    name: [0; 40], name_len: 0, desc: [0; 72], desc_len: 0,
    version: [0; 16], version_len: 0, src: 0, idx: 0, installed: false,
};

// Curated npm CLI catalog. The full registry is browsable via the
// "Install npm: <name>" row (type any package name in the search box).
const NPM_CATALOG: [(&str, &str); 48] = [
    ("typescript", "TypeScript compiler (tsc)"),
    ("ts-node", "Run TypeScript directly"),
    ("tsx", "Run TS/ESM with zero config"),
    ("eslint", "Pluggable JS/TS linter"),
    ("prettier", "Opinionated code formatter"),
    ("nodemon", "Auto-restart node on change"),
    ("pm2", "Production process manager"),
    ("http-server", "Zero-config static file server"),
    ("serve", "Static file serving CLI"),
    ("webpack", "Module bundler"),
    ("esbuild", "Extremely fast JS bundler"),
    ("rollup", "ES module bundler"),
    ("vite", "Next-gen frontend tooling"),
    ("parcel", "Zero-config bundler"),
    ("create-react-app", "Scaffold React apps"),
    ("@angular/cli", "Angular command line"),
    ("vue", "Vue CLI helper"),
    ("gatsby-cli", "Gatsby site tooling"),
    ("next", "Next.js framework CLI"),
    ("netlify-cli", "Netlify deploy/test CLI"),
    ("vercel", "Vercel deploy CLI"),
    ("firebase-tools", "Firebase command line"),
    ("wrangler", "Cloudflare Workers CLI"),
    ("aws-cdk", "AWS CDK toolkit"),
    ("yarn", "Fast package manager"),
    ("pnpm", "Efficient package manager"),
    ("npm-check-updates", "Upgrade package.json deps"),
    ("degit", "Straight-copy repo scaffolder"),
    ("zx", "Shell scripting in JS"),
    ("cowsay", "Configurable speaking cow"),
    ("figlet", "ASCII art banners"),
    ("qrcode", "Generate QR codes in terminal"),
    ("tldr", "Simplified man pages client"),
    ("csvtojson", "CSV to JSON converter"),
    ("json2csv", "JSON to CSV converter"),
    ("marked", "Markdown to HTML"),
    ("markdown-pdf", "Markdown to PDF"),
    ("js-yaml", "YAML parser CLI"),
    ("yq", "YAML/JSON processor"),
    ("cli-progress", "Terminal progress bars"),
    ("commander", "Node CLI framework"),
    ("yargs", "Node arg parser"),
    ("chalk", "Terminal string styling"),
    ("debug", "Tiny debug logger"),
    ("dotenv-cli", "Load .env into commands"),
    ("npx", "Run npm package binaries"),
    ("localtunnel", "Expose localhost publicly"),
    ("npm", "The npm package manager"),
];

pub struct Market {
    pub(crate) themes: crate::packs::Store,
    tab: usize,
    scroll: [usize; 4],
    items: [MarketItem; 40],
    count: usize,
    status: [u8; 64],
    status_len: usize,
    repo_ok: bool,
    import_paths: [[u8; 96]; 8],
    import_lens: [usize; 8],
    import_count: usize,
    plugins: [PluginInfo; 16],
    plugin_count: usize,
    cat_count: usize,
    cat_loaded: bool,
    cat_pending: Option<usize>,
    search: [u8; 24],
    search_len: usize,
    searching: bool,
    src: u8,      // store source filter: 0 all, 1 installed, 2 alpine, 3 npm
    dd_open: bool,
    run_show: bool,
    run_out: [u8; 4096],
    run_len: usize,
    run_title: [u8; 44],
    run_title_len: usize,
    store: [StoreRow; 320],
    store_count: usize,
    /// Avatars tab: search query, focus, and scroll offset.
    av_search: [u8; 24],
    av_search_len: usize,
    av_searching: bool,
    av_scroll: usize,
    toast: [u8; 72],
    toast_len: usize,
    toast_is_error: bool,
    toast_until_ms: u64,
    seen_dl_error: u32,
    seen_dl_done: bool,
}

const EMPTY_ITEM: MarketItem = MarketItem {
    name: [0; 32], name_len: 0, desc: [0; 64], desc_len: 0,
    kind: 0, source: 0, index: 0, installed: false,
};

const TAB_KIND: [u8; 4] = [0, 1, 3, 4];
const CAT_CAP: usize = 256;
const EMPTY_CMD: k::alpine::CmdPkg = k::alpine::CmdPkg {
    name: [0; 32], name_len: 0, desc: [0; 64], desc_len: 0, version: [0; 16], version_len: 0,
};
static mut CATALOG: [k::alpine::CmdPkg; CAT_CAP] = [EMPTY_CMD; CAT_CAP];

fn cat_row(i: usize) -> &'static k::alpine::CmdPkg {
    unsafe { &(*core::ptr::addr_of!(CATALOG))[i] }
}

fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| {
        w.iter().zip(needle).all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
    })
}

impl Market {
    pub fn new() -> Self {
        let mut m = Self {
            themes: crate::packs::Store::new(),
            tab: 0,
            scroll: [0; 4],
            items: [EMPTY_ITEM; 40],
            count: 0,
            status: [0; 64],
            status_len: 0,
            repo_ok: false,
            import_paths: [[0; 96]; 8],
            import_lens: [0; 8],
            import_count: 0,
            plugins: [EMPTY_PLUGIN; 16],
            plugin_count: 0,
            cat_count: 0,
            cat_loaded: false,
            cat_pending: None,
            search: [0; 24],
            search_len: 0,
            searching: false,
            src: 0,
            dd_open: false,
            run_show: false,
            run_out: [0; 4096],
            run_len: 0,
            run_title: [0; 44],
            run_title_len: 0,
            store: [EMPTY_STORE; 320],
            store_count: 0,
            av_search: [0; 24],
            av_search_len: 0,
            av_searching: false,
            av_scroll: 0,
            toast: [0; 72],
            toast_len: 0,
            toast_is_error: false,
            toast_until_ms: 0,
            seen_dl_error: 0,
            seen_dl_done: false,
        };
        m.set_status("Themes, fonts & the plugin store (Alpine / npm)");
        m
    }

    fn set_status(&mut self, s: &str) {
        let b = s.as_bytes();
        self.status_len = b.len().min(64);
        self.status[..self.status_len].copy_from_slice(&b[..self.status_len]);
    }

    fn set_toast(&mut self, is_error: bool, s: &str) {
        let b = s.as_bytes();
        self.toast_len = b.len().min(self.toast.len());
        self.toast[..self.toast_len].copy_from_slice(&b[..self.toast_len]);
        self.toast_is_error = is_error;
        self.toast_until_ms = k::uptime_ms() + 3500;
    }

    pub fn theme_frame(&mut self) -> bool {
        self.tab == 0 && !self.themes.legacy() && self.themes.pump()
    }

    fn sync_download_status(&mut self) {
        use crate::vroid_dl::Phase;
        match crate::vroid_dl::phase() {
            Phase::Failed => {
                let code = crate::vroid_dl::error_code();
                if code != self.seen_dl_error {
                    self.seen_dl_error = code;
                    let mut text = [0u8; 72];
                    let n = crate::vroid_dl::status_text(&mut text);
                    self.set_toast(true, slice_str(&text[..n]));
                }
            }
            Phase::Done => {
                if !self.seen_dl_done {
                    self.seen_dl_done = true;
                    self.set_toast(false, "Download complete - avatar activated");
                }
            }
            Phase::Idle => {
                self.seen_dl_error = 0;
                self.seen_dl_done = false;
            }
            _ => {}
        }
    }

    fn push(&mut self, name: &str, desc: &str, kind: u8, source: u8, index: usize, installed: bool) {
        if self.count >= self.items.len() { return; }
        let it = &mut self.items[self.count];
        it.name_len = name.len().min(32);
        it.name[..it.name_len].copy_from_slice(&name.as_bytes()[..it.name_len]);
        it.desc_len = desc.len().min(64);
        it.desc[..it.desc_len].copy_from_slice(&desc.as_bytes()[..it.desc_len]);
        it.kind = kind; it.source = source; it.index = index; it.installed = installed;
        self.count += 1;
    }

    fn refresh(&mut self) {
        self.count = 0;
        let _ = k::mkdir("/disk/themes");
        let _ = k::mkdir("/disk/fonts");
        self.themes.refresh();
        for i in 0..crate::theme::theme_count() {
            self.push(crate::theme::theme_name(i), "Built-in theme", 0, 0, i, true);
        }
        for i in 0..crate::theme::font_count() {
            if i == 4 && !crate::font_store::valid() { continue; }
            self.push(crate::theme::font_name(i), "Built-in font", 1, 0, i, true);
        }
        let mut ord = 0usize;
        k::kpkg::each_package(|p| {
            let kind = match p.kind_str() { "theme" => 0, "font" => 1, _ => return };
            let mut buf = [0u8; 96];
            let path = asset_path(kind, p.name_str(), &mut buf);
            let installed = k::stat(path).is_some();
            self.push(p.name_str(), p.desc_str(), kind, 1, ord, installed);
            ord += 1;
        });
        self.plugin_count = kplugin::list(&mut self.plugins);
        for i in 0..self.plugin_count {
            let p = self.plugins[i];
            let mut desc = [0u8; 64];
            let mut dn = 0;
            push_str(&mut desc, &mut dn, b"v");
            push_str(&mut desc, &mut dn, p.version_str().as_bytes());
            push_str(&mut desc, &mut dn, b" ");
            push_str(&mut desc, &mut dn, p.type_str().as_bytes());
            push_str(&mut desc, &mut dn, if p.enabled { b" - enabled" } else { b" - disabled" });
            self.push(p.name_str(), slice_str(&desc[..dn]), 3, 3, i, true);
        }
        self.scan_imports();
        self.repo_ok = k::kpkg::repo_cached();
        if self.tab == 2 {
            self.rebuild_store();
        }
        for t in 0..4 {
            let n = self.tab_count(t);
            if self.scroll[t] + 6 > n { self.scroll[t] = n.saturating_sub(6); }
        }
    }

    fn load_catalog(&mut self) {
        let buf = unsafe { &mut *core::ptr::addr_of_mut!(CATALOG) };
        self.cat_count = k::alpine::list_command_packages(buf);
        self.cat_loaded = true;
        self.cat_pending = None;
        self.scroll[2] = 0;
    }

    fn cat_matches(&self, i: usize) -> bool {
        let p = cat_row(i);
        let fb = &self.search[..self.search_len];
        contains_ci(&p.name[..p.name_len], fb) || contains_ci(&p.desc[..p.desc_len], fb)
    }

    fn cat_installed(&self, name: &str) -> bool {
        let mut id = [0u8; 48];
        let mut n = 0usize;
        push_str(&mut id, &mut n, b"alp.");
        push_str(&mut id, &mut n, name.as_bytes());
        let id = slice_str(&id[..n]);
        self.plugins[..self.plugin_count].iter().any(|p| p.id_str() == id)
    }

    fn tab_count(&self, tab: usize) -> usize {
        if tab == 2 { self.store_count } else { self.kind_count(TAB_KIND[tab]) }
    }

    // ---- unified Store (installed plugins + Alpine + npm) -----------------

    fn plugin_id_exists(&self, id: &str) -> bool {
        self.plugins[..self.plugin_count].iter().any(|p| p.id_str() == id)
    }

    fn npm_installed(&self, pkg: &str) -> bool {
        let mut id = [0u8; 48];
        let mut n = 0usize;
        push_str(&mut id, &mut n, b"npm.");
        push_str(&mut id, &mut n, pkg.as_bytes());
        self.plugin_id_exists(slice_str(&id[..n]))
    }

    fn push_store(&mut self, row: StoreRow) {
        if self.store_count < self.store.len() {
            self.store[self.store_count] = row;
            self.store_count += 1;
        }
    }

    fn rebuild_store(&mut self) {
        self.store_count = 0;
        let qn = self.search_len.min(self.search.len());
        let mut qbuf = [0u8; 24];
        qbuf[..qn].copy_from_slice(&self.search[..qn]);
        let q = &qbuf[..qn];
        let want_inst = self.src == 0 || self.src == 1;
        let want_alp = self.src == 0 || self.src == 2;
        let want_npm = self.src == 0 || self.src == 3;
        if want_alp && !self.cat_loaded {
            self.load_catalog();
        }
        if want_inst {
            for i in 0..self.plugin_count {
                let p = self.plugins[i];
                if !contains_ci(p.name_str().as_bytes(), q) && !contains_ci(p.id_str().as_bytes(), q) {
                    continue;
                }
                let mut desc = [0u8; 72];
                let mut dn = 0usize;
                push_str(&mut desc, &mut dn, b"plugin v");
                push_str(&mut desc, &mut dn, p.version_str().as_bytes());
                push_str(&mut desc, &mut dn, b" ");
                push_str(&mut desc, &mut dn, p.type_str().as_bytes());
                push_str(&mut desc, &mut dn, if p.enabled { b" - enabled" } else { b" - disabled" });
                let mut row = EMPTY_STORE;
                row.src = 1;
                row.idx = i;
                row.installed = true;
                row.name_len = p.name_str().len().min(40);
                row.name[..row.name_len].copy_from_slice(&p.name_str().as_bytes()[..row.name_len]);
                row.desc_len = dn.min(72);
                row.desc[..row.desc_len].copy_from_slice(&desc[..row.desc_len]);
                self.push_store(row);
            }
        }
        if want_alp {
            for i in 0..self.cat_count {
                if !self.cat_matches(i) {
                    continue;
                }
                let p = cat_row(i);
                let mut row = EMPTY_STORE;
                row.src = 2;
                row.idx = i;
                row.name_len = p.name_len.min(40);
                row.name[..row.name_len].copy_from_slice(&p.name[..row.name_len]);
                row.desc_len = p.desc_len.min(72);
                row.desc[..row.desc_len].copy_from_slice(&p.desc[..row.desc_len]);
                row.version_len = p.version_len.min(16);
                row.version[..row.version_len].copy_from_slice(&p.version[..p.version_len]);
                row.installed = self.cat_installed(slice_str(&p.name[..p.name_len]));
                self.push_store(row);
            }
        }
        if want_npm {
            let mut matched = false;
            for (name, desc) in NPM_CATALOG.iter() {
                if !contains_ci(name.as_bytes(), q) && !contains_ci(desc.as_bytes(), q) {
                    continue;
                }
                matched = true;
                let mut row = EMPTY_STORE;
                row.src = 3;
                row.name_len = name.len().min(40);
                row.name[..row.name_len].copy_from_slice(&name.as_bytes()[..row.name_len]);
                row.desc_len = desc.len().min(72);
                row.desc[..row.desc_len].copy_from_slice(&desc.as_bytes()[..row.desc_len]);
                row.installed = self.npm_installed(name);
                self.push_store(row);
            }
            // Allow installing any npm package by typing its name.
            if self.search_len >= 2 && !matched {
                let qs = slice_str(q);
                if !qs.contains('/') && !qs.contains(' ') && !qs.contains('\t') {
                    let mut row = EMPTY_STORE;
                    row.src = 3;
                    row.idx = usize::MAX;
                    row.name_len = qs.len().min(40);
                    row.name[..row.name_len].copy_from_slice(&qs.as_bytes()[..row.name_len]);
                    let d = b"Install this npm package by name";
                    row.desc_len = d.len();
                    row.desc[..d.len()].copy_from_slice(d);
                    self.push_store(row);
                }
            }
        }
        if self.scroll[2] + 6 > self.store_count {
            self.scroll[2] = self.store_count.saturating_sub(6);
        }
        self.cat_pending = None;
    }

    fn append_out(&mut self, bytes: &[u8]) {
        let room = self.run_out.len() - self.run_len;
        let take = bytes.len().min(room);
        self.run_out[self.run_len..self.run_len + take].copy_from_slice(&bytes[..take]);
        self.run_len += take;
    }

    fn append_out_str(&mut self, s: &str) {
        self.append_out(s.as_bytes());
    }

    fn append_exit(&mut self, code: u64) {
        let mut line = [0u8; 40];
        let mut n = 0usize;
        push_str(&mut line, &mut n, b"\n[exit ");
        let mut num = [0u8; 20];
        push_str(&mut line, &mut n, unsigned(code, &mut num).as_bytes());
        push_str(&mut line, &mut n, b"]\n");
        self.append_out(&line[..n]);
    }

    fn begin_panel(&mut self, title: &str) {
        self.run_show = true;
        self.run_len = 0;
        self.run_title_len = title.len().min(44);
        self.run_title[..self.run_title_len].copy_from_slice(&title.as_bytes()[..self.run_title_len]);
    }

    fn run_plugin_panel(&mut self, id: &str) {
        self.append_out_str("> run ");
        self.append_out_str(id);
        self.append_out_str("\n");
        let mut out = [0u8; 3072];
        if let Some((code, n)) = k::plugin_run_out(id, &mut out) {
            self.append_out(&out[..n]);
            if n > 0 && out[n - 1] != b'\n' {
                self.append_out_str("\n");
            }
            self.append_exit(code);
        } else {
            match kplugin::run(id) {
                Some(code) => self.append_exit(code),
                None => self.append_out_str("(run unavailable on this host)\n"),
            }
        }
        self.set_status("Done");
    }

    fn show_progress(screen: &Screen, text: &str) {
        screen.reset_dirty();
        screen.fill(0, 93, screen.width(), screen.height() - 93, BLACK());
        screen.text_centered(screen.width() / 2, 340, text, 2, ACCENT());
        if let Some(d) = screen.dirty_rect() {
            k::fb_present(d[0] as u64, d[1] as u64, d[2] as u64, d[3] as u64);
        }
    }

    fn store_activate(&mut self, screen: &Screen, row: StoreRow) {
        self.dd_open = false;
        match row.src {
            1 => {
                let mut idb = [0u8; 48];
                let src = self.plugins[row.idx].id_str();
                let n = src.len().min(48);
                idb[..n].copy_from_slice(&src.as_bytes()[..n]);
                let id = slice_str(&idb[..n]);
                self.begin_panel("Plugin output");
                self.run_plugin_panel(id);
            }
            2 => {
                let name = row.name_str();
                let mut id = [0u8; 48];
                let mut n = 0usize;
                push_str(&mut id, &mut n, b"alp.");
                push_str(&mut id, &mut n, name.as_bytes());
                let id = slice_str(&id[..n]);
                if row.installed {
                    self.begin_panel("Alpine tool");
                    self.run_plugin_panel(id);
                } else {
                    self.begin_panel("Alpine install");
                    self.append_out_str("> install alpine package: ");
                    self.append_out_str(name);
                    self.append_out_str("\n");
                    busy_overlay(screen, "Installing from Alpine...");
                    let ok = k::kimport::import_alpine(name);
                    if ok {
                        self.append_out_str("imported -> plugin ");
                        self.append_out_str(id);
                        self.append_out_str("\n");
                        self.run_plugin_panel(id);
                    } else {
                        self.append_out_str("import failed (apkg index / network)\n");
                    }
                }
            }
            3 => {
                let pkg = row.name_str();
                let mut id = [0u8; 48];
                let mut n = 0usize;
                push_str(&mut id, &mut n, b"npm.");
                push_str(&mut id, &mut n, pkg.as_bytes());
                let id = slice_str(&id[..n]);
                if row.installed {
                    self.begin_panel("npm tool");
                    self.run_plugin_panel(id);
                } else {
                    self.begin_panel("npm install");
                    self.append_out_str("> npm install ");
                    self.append_out_str(pkg);
                    self.append_out_str("\n");
                    busy_overlay(screen, "npm install (downloading)...");
                    let mut arg = [0u8; 220];
                    let mut an = 0usize;
                    // The guest (node/npm) uses REAL Android paths, not the
                    // virtual /disk prefix; its cwd is the sysroot, so a
                    // relative prefix lands in the same dir import_npm reads
                    // via /disk/import/npm-<pkg>.
                    push_str(&mut arg, &mut an, b"install --no-audit --no-fund --prefix ../../import/npm-");
                    push_str(&mut arg, &mut an, pkg.as_bytes());
                    push_str(&mut arg, &mut an, b" ");
                    push_str(&mut arg, &mut an, pkg.as_bytes());
                    let mut tmp = [0u8; 2048];
                    match k::linux_run("npm", slice_str(&arg[..an]), &mut tmp) {
                        Some((code, tn)) => {
                            self.append_out(&tmp[..tn]);
                            self.append_exit(code);
                        }
                        None => {
                            self.append_out_str("(npm unavailable - sysroot missing?)\n");
                            return;
                        }
                    }
                    if k::kimport::import_npm(pkg) {
                        self.append_out_str("wrapped as plugin ");
                        self.append_out_str(id);
                        self.append_out_str("\n");
                        self.run_plugin_panel(id);
                    } else {
                        self.append_out_str("wrap failed (no bin in package.json?)\n");
                    }
                }
            }
            _ => {}
        }
        // Reflect any newly-installed plugin in the store list / paging.
        self.refresh();
    }

    fn scan_imports(&mut self) {
        let _ = k::mkdir("/disk/import");
        let mut kept = 0usize;
        for i in 0..self.count {
            if self.items[i].source != 2 {
                self.items[kept] = self.items[i];
                kept += 1;
            }
        }
        self.count = kept;
        self.import_count = 0;
        let mut buffer = [0u8; 1024];
        let Some(n) = k::listdir("/disk/import", &mut buffer) else { return };
        for name in buffer[..n].split(|&b| b == 0) {
            if name.is_empty() || name.first() == Some(&b'.') || self.import_count >= 8 {
                continue;
            }
            let is_dir = name.last() == Some(&b'/');
            let base = if is_dir { &name[..name.len() - 1] } else { name };
            if base.is_empty() || base.len() > 40 || self.count >= self.items.len() {
                continue;
            }
            let kind = if is_dir {
                let mut probe = [0u8; 96];
                let mut pn = 0;
                push_str(&mut probe, &mut pn, b"/disk/import/");
                push_str(&mut probe, &mut pn, base);
                push_str(&mut probe, &mut pn, b"/plugin.json");
                if k::stat(slice_str(&probe[..pn])).is_none() {
                    continue;
                }
                3u8
            } else if name.ends_with(b".ktheme") {
                0u8
            } else if name.ends_with(b".kfont") {
                1u8
            } else if name.ends_with(b".kplugin") {
                3u8
            } else {
                continue;
            };
            let slot = self.import_count;
            let mut path = [0u8; 96];
            let mut used = 0;
            push_str(&mut path, &mut used, b"/disk/import/");
            push_str(&mut path, &mut used, base);
            self.import_paths[slot][..used].copy_from_slice(&path[..used]);
            self.import_lens[slot] = used;
            self.import_count += 1;
            let stem = if kind == 3 {
                base
            } else {
                match base.iter().rposition(|&b| b == b'.') {
                    Some(i) if i > 0 => &base[..i],
                    _ => base,
                }
            };
            let stem_str = slice_str(stem);
            let installed = if kind == 3 {
                false
            } else {
                let mut dest = [0u8; 96];
                let dest_path = asset_path(kind, stem_str, &mut dest);
                k::stat(dest_path).is_some()
            };
            let desc = if kind == 3 { "Plugin package - install" } else { "Local file - validate & install" };
            self.push(stem_str, desc, kind, 2, slot, installed);
        }
    }

    fn import_picker(&mut self) {
        if k::import_file("/disk/import") {
            self.set_status("Picker opened - Refresh after importing");
        } else {
            self.set_status("Import unavailable on this host");
        }
        self.scan_imports();
    }

    fn kind_count(&self, kind: u8) -> usize {
        self.items[..self.count].iter().filter(|i| i.kind == kind).count()
    }

    fn filtered(&self, kind: u8, pos: usize) -> Option<MarketItem> {
        let mut j = 0;
        for i in 0..self.count {
            let it = self.items[i];
            if it.kind == kind {
                if j == pos { return Some(it); }
                j += 1;
            }
        }
        None
    }

    fn action(&mut self, it: MarketItem) {
        if it.source == 2 {
            self.action_import(it);
            return;
        }
        if it.source == 3 {
            if it.index < self.plugin_count {
                let p = self.plugins[it.index];
                let on = !p.enabled;
                kplugin::set_enabled(p.id_str(), on);
                self.plugins[it.index].enabled = on;
                self.set_status(if on { "Plugin enabled" } else { "Plugin disabled" });
            }
            self.refresh();
            return;
        }
        let name = it.name_str();
        match it.kind {
            0 => {
                if it.source == 0 {
                    crate::theme::apply_theme(it.index);
                } else {
                    let mut buf = [0u8; 96];
                    let path = asset_path(0, name, &mut buf);
                    if !it.installed { k::kpkg::install_to(name, path); }
                    crate::theme::load_theme_file(path, name);
                }
                save_theme_cfg();
                self.set_status("Theme applied");
            }
            1 => {
                if it.source == 0 {
                    crate::theme::apply_font(it.index);
                } else {
                    let mut buf = [0u8; 96];
                    let path = asset_path(1, name, &mut buf);
                    if !it.installed { k::kpkg::install_to(name, path); }
                    crate::font_store::load(path, name);
                    crate::theme::apply_font(4);
                }
                save_theme_cfg();
                self.set_status("Font applied");
            }
            _ => {}
        }
        self.refresh();
    }
}

impl Market {
    fn action_import(&mut self, it: MarketItem) {
        if it.index >= self.import_count {
            self.set_status("Import slot missing - Refresh");
            return;
        }
        let path = slice_str(&self.import_paths[it.index][..self.import_lens[it.index]]);
        let result = k::kpkg::import_local(path);
        if !result.ok {
            self.set_status(result.msg_str());
            self.refresh();
            return;
        }
        match result.kind {
            0 => {
                if crate::theme::load_theme_file(result.dest_str(), result.name_str()) {
                    save_theme_cfg();
                    self.set_status("Theme imported & applied");
                } else {
                    self.set_status("Installed, but palette parse failed");
                }
            }
            1 => {
                if crate::font_store::load(result.dest_str(), result.name_str()) {
                    crate::theme::apply_font(4);
                    save_theme_cfg();
                    self.set_status("Font imported & applied");
                } else {
                    self.set_status("Installed, but font parse failed");
                }
            }
            3 => {
                self.set_status("Plugin installed - manage it in Plugins");
            }
            _ => {
                self.set_status("App installed - run it in Files/Terminal");
            }
        }
        self.refresh();
    }
}

fn asset_path<'a>(kind: u8, name: &str, buf: &'a mut [u8; 96]) -> &'a str {
    let (dir, ext) = match kind {
        0 => ("/disk/themes/", ".theme"),
        1 => ("/disk/fonts/", ".kfont"),
        _ => ("/disk/bin/", ""),
    };
    let mut n = 0usize;
    for piece in [dir.as_bytes(), name.as_bytes(), ext.as_bytes()] {
        let take = piece.len().min(buf.len() - n);
        buf[n..n + take].copy_from_slice(&piece[..take]);
        n += take;
    }
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

fn item_active(it: &MarketItem) -> bool {
    match (it.kind, it.source) {
        (0, 0) => !crate::theme::is_custom() && crate::theme::active_theme() == it.index,
        (0, _) => crate::theme::is_custom() && crate::theme::custom_name() == it.name_str(),
        (1, 0) => crate::theme::active_font() == it.index,
        (1, _) => crate::theme::active_font() == 4 && crate::font_store::name() == it.name_str(),
        _ => false,
    }
}

fn market_tap(screen: &Screen, apps: &mut Apps, point: (i64, i64), osk: bool) {
    let m = &mut apps.market;
    // Output panel: only "Back" dismisses it.
    if m.run_show {
        if point.1 >= 104 && point.1 <= 144 && point.0 >= 20 && point.0 <= 120 {
            m.run_show = false;
        }
        return;
    }
    // Source-filter dropdown overlay.
    if m.dd_open {
        if point.0 >= 300 && point.1 >= 150 {
            let idx = (point.1 - 150) / 40;
            if idx < 4 {
                m.src = idx as u8;
                m.scroll[2] = 0;
                m.dd_open = false;
                m.rebuild_store();
                return;
            }
        }
        m.dd_open = false;
        return;
    }
    if point.1 >= 100 && point.1 <= 142 {
        let rects = market_tab_rects();
        let mut tab = m.tab;
        for t in 0..4 {
            if point.0 >= rects[t].0 && point.0 < rects[t].0 + rects[t].1 {
                tab = t;
            }
        }
        if tab != m.tab {
            m.tab = tab;
            m.searching = false;
            m.av_searching = false;
            m.dd_open = false;
            m.cat_pending = None;
            if tab == 2 {
                m.rebuild_store();
            }
            // Pull the avatar catalog once, the first time the tab is opened, so
            // the list is not empty on a fresh install.
            if tab == 3
                && crate::pet3d::remote_count() == 0
                && !crate::pet3d::remote_busy()
                && !CATALOG_TRIED.swap(true, core::sync::atomic::Ordering::Relaxed)
            {
                let _ = crate::pet3d::fetch_catalog();
                m.av_scroll = 0;
            }
        }
        return;
    }
    if m.tab == 0 && !m.themes.legacy() {
        m.themes.tap(point);
        return;
    }
    if point.1 >= 150 && point.1 <= 186 {
        if m.tab == 0 && point.0 < 200 {
            m.themes.back();
            return;
        }
        if m.tab == 3 {
            // Search field, or load a catalog source.
            if point.0 < 244 {
                m.av_searching = true;
                return;
            }
            if point.0 >= 252 && point.0 < 348 {
                if crate::hub::load_first_page() {
                    m.set_status("VRoid Hub catalog loaded");
                    m.av_scroll = 0;
                } else {
                    m.set_status("Hub fetch failed");
                }
                return;
            }
            if point.0 >= 356 {
                if crate::pet3d::fetch_catalog() {
                    m.set_status("Avatar catalog updated");
                    m.av_scroll = 0;
                } else {
                    m.set_status("Catalog fetch failed");
                }
            }
            return;
        }
        if m.tab == 2 {
            if point.0 >= 20 && point.0 < 300 {
                m.searching = true;
                return;
            }
            if point.0 >= 300 {
                m.dd_open = true;
                return;
            }
            return;
        }
        if point.0 >= 200 && point.0 < 326 {
            m.import_picker();
            return;
        }
        if point.0 >= 330 {
            if k::kpkg::update_quiet("") {
                m.set_status("Repo updated");
            } else {
                m.set_status("Fetch failed - built-ins still available");
            }
            m.refresh();
            return;
        }
    }
    // Toast strip (all tabs): tapping it acknowledges and clears the notice.
    if point.1 >= 732 && point.1 < 768 && m.toast_len > 0 {
        m.toast_len = 0;
        crate::vroid_dl::acknowledge();
        return;
    }
    if point.1 >= 760 && m.tab != 3 {
        if point.0 < 160 {
            m.scroll[m.tab] = m.scroll[m.tab].saturating_sub(1);
        } else if point.0 > 320 {
            let n = m.tab_count(m.tab);
            if m.scroll[m.tab] + 6 < n { m.scroll[m.tab] += 1; }
        }
        return;
    }
    if point.1 >= 204 && point.0 >= 20 && point.0 < 460 {
        let row = ((point.1 - 196) / 96) as usize;
        if row >= 6 { return; }
        if m.tab == 3 {
            // VRoid Hub session bar sits above the list.
            if point.1 < AV_TOP && point.0 >= 330 {
                if crate::oauthflow::signed_in() {
                    crate::oauthflow::sign_out();
                    m.set_toast(false, "Signed out of VRoid Hub");
                } else if crate::oauthflow::status() == crate::oauthflow::Status::Waiting {
                    crate::oauthflow::sign_out();
                    m.set_toast(false, "Sign-in cancelled");
                } else if crate::oauthflow::begin() {
                    m.set_toast(false, "Approve in the browser, then return");
                } else {
                    m.set_toast(true, "Cannot start sign-in");
                }
                return;
            }
            let hub_n = crate::hub::count();
            let remote_n = crate::pet3d::remote_count();
            // Empty-state quick action buttons inside the Avatars welcome card.
            if hub_n == 0 && remote_n == 0 && (468..516).contains(&point.1) {
                if (44..232).contains(&point.0) {
                    if crate::hub::load_first_page() {
                        m.set_status("VRoid Hub catalog loaded");
                        m.av_scroll = 0;
                    } else {
                        m.set_toast(true, "Could not reach VRoid Hub");
                    }
                    return;
                }
                if (248..436).contains(&point.0) {
                    if crate::pet3d::fetch_catalog() {
                        m.set_status("Avatar catalog updated");
                        m.av_scroll = 0;
                    } else {
                        m.set_toast(true, "Catalog fetch failed");
                    }
                    return;
                }
            }
            let ctrl_y = av_ctrl_y(osk);
            if point.1 >= ctrl_y && point.1 < ctrl_y + 44 {
                let more = hub_n > 0 && point.0 >= 104 && point.0 < 208;
                if more {
                    if crate::hub::load_next_page() {
                        m.set_status("Loaded more");
                    } else {
                        m.set_status("No more pages");
                    }
                    return;
                }
                let total = if hub_n > 0 {
                    hub_n
                } else {
                    av_match_count(&m.av_search[..m.av_search_len])
                };
                if point.0 < 100 {
                    m.av_scroll = m.av_scroll.saturating_sub(AV_ROWS as usize);
                } else if point.0 >= 220 {
                    let max = total.saturating_sub(AV_ROWS as usize);
                    if m.av_scroll < max {
                        m.av_scroll = (m.av_scroll + AV_ROWS as usize).min(max);
                    }
                }
                return;
            }
            if point.1 < AV_TOP {
                return;
            }
            let row3 = (point.1 - AV_TOP) / AV_PITCH;
            if row3 >= av_rows(osk) {
                return;
            }
            if hub_n > 0 {
                if let Some((_name, dl, _)) = crate::hub::entry(m.av_scroll + row3 as usize) {
                    if !dl {
                        m.set_toast(true, "Creator disabled download");
                    } else if crate::vroid_dl::busy() {
                        m.set_toast(true, "A download is already running");
                    } else if !crate::oauthflow::signed_in() {
                        m.set_toast(true, "Downloadable - sign in first");
                    } else {
                        let ix = m.av_scroll + row3 as usize;
                        let id = crate::hub::entry_id(ix).unwrap_or("");
                        let name = crate::hub::entry(ix).map(|e| e.0).unwrap_or("model");
                        if crate::vroid_dl::begin(id, name) {
                            m.set_toast(false, "Requesting download...");
                        } else {
                            m.set_toast(true, "Could not start download");
                        }
                    }
                }
                return;
            }
            if crate::pet3d::remote_count() > 0 {
                let mut query = [0u8; 24];
                let qn = m.av_search_len.min(query.len());
                query[..qn].copy_from_slice(&m.av_search[..qn]);
                let entry = av_entry_at(&query[..qn], m.av_scroll, row3);
                if let Some(i) = entry {
                    if crate::pet3d::remote_installed(i) {
                        m.set_status("Already installed");
                    } else if crate::pet3d::start_remote_install(i) {
                        m.set_status("Downloading...");
                    } else {
                        m.set_status("Download failed");
                    }
                }
                return;
            }
            let mut buf = [0u8; 512];
            let n = crate::pet3d::list_models(crate::pet3d::CATALOG_DIR, &mut buf);
            let mut off = 0usize;
            let mut idx = 0usize;
            while off < n {
                let rest = &buf[off..n];
                let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                if idx as i64 == row3 {
                    if let Ok(name) = core::str::from_utf8(&rest[..len]) {
                        if crate::pet3d::install_catalog_model(name) {
                            m.set_status("Installed - open Pet to use it");
                        } else {
                            m.set_status("Install failed");
                        }
                    }
                    return;
                }
                off += len + 1;
                idx += 1;
            }
            return;
        }
        if m.tab == 2 {
            let pos = m.scroll[2] + row;
            if pos < m.store_count {
                let r = m.store[pos];
                m.store_activate(screen, r);
            }
            return;
        }
        if let Some(it) = m.filtered(TAB_KIND[m.tab], m.scroll[m.tab] + row) {
            m.action(it);
        }
    }
}

fn market_key(apps: &mut Apps, code: u16, shift: bool) -> bool {
    let m = &mut apps.market;
    if m.tab == 3 {
        // Avatars search field.
        if !m.av_searching {
            return false;
        }
        match key_event(code, shift) {
            Some((0, true)) => {
                m.av_search_len = m.av_search_len.saturating_sub(1);
                m.av_scroll = 0;
                true
            }
            Some((b'\n', _)) => {
                m.av_searching = false;
                true
            }
            Some((byte, _)) => {
                if m.av_search_len < m.av_search.len() {
                    m.av_search[m.av_search_len] = byte;
                    m.av_search_len += 1;
                }
                m.av_scroll = 0;
                true
            }
            None => false,
        }
    } else {
        market_key_store(m, code, shift)
    }
}

fn market_key_store(m: &mut Market, code: u16, shift: bool) -> bool {
    if m.tab != 2 || !m.searching {
        return false;
    }
    match key_event(code, shift) {
        Some((0, true)) => {
            m.search_len = m.search_len.saturating_sub(1);
            m.scroll[2] = 0;
            m.rebuild_store();
            true
        }
        Some((b'\n', _)) => {
            m.searching = false;
            true
        }
        Some((byte, _)) => {
            if m.search_len < m.search.len() {
                m.search[m.search_len] = byte;
                m.search_len += 1;
            }
            m.scroll[2] = 0;
            m.rebuild_store();
            true
        }
        None => false,
    }
}

fn draw_toast(screen: &Screen, m: &Market) {
    if m.toast_len == 0
        || k::uptime_ms() >= m.toast_until_ms
    {
        return;
    }
    screen.round_rect(20, 732, 440, 34, 17, if m.toast_is_error { RED_DIM() } else { SURFACE_HI() });
    screen.text(32, 740, slice_str(&m.toast[..m.toast_len]), 1, TEXT());
}

/// Tab pills sized to their own labels. They used to be a fixed 96 px, which
/// clipped the last letters of "Avatars" (the widest label) against the pill
/// edge; the row still has to stay inside the 440 px content width, so the
/// padding shrinks before any label would be cut.
fn market_tab_rects() -> [(i64, i64); 4] {
    [(24, 108), (132, 108), (240, 108), (348, 108)]
}

fn draw_market(screen: &Screen, m: &mut Market, osk: bool) {
    m.sync_download_status();
    let width = screen.width();
    screen.fill(0, 93, width, screen.height() - 93, BLACK());

    // Output panel (process + results) for store actions.
    if m.run_show {
        button(screen, 20, 104, 100, 40, "Back", SURFACE_HI(), TEXT());
        screen.text(140, 116, slice_str(&m.run_title[..m.run_title_len]), 1, MUTED());
        let mut y = 156i64;
        let data = &m.run_out[..m.run_len];
        for line in data.split(|&b| b == b'\n') {
            let mut start = 0usize;
            while start < line.len() {
                if y > 740 { break; }
                let end = (start + 50).min(line.len());
                let mut clean = [0u8; 50];
                let mut cn = 0usize;
                for &b in &line[start..end] {
                    clean[cn] = if (32..=126).contains(&b) { b } else { b'.' };
                    cn += 1;
                }
                if cn > 0 {
                    screen.text(24, y, slice_str(&clean[..cn]), 1, TEXT());
                }
                y += 20;
                start = end;
            }
            if y > 740 { break; }
        }
        if m.run_len == 0 {
            screen.text_centered(width / 2, 380, "Working...", 2, MUTED());
        }
        draw_toast(screen, m);
        return;
    }

    m.sync_download_status();

    // Populate the Hub list from its on-disk cache the first time the tab is
    // drawn, so a relaunch shows models immediately instead of an empty list.
    if m.tab == 3 && crate::hub::count() == 0
        && !HUB_CACHE_TRIED.swap(true, core::sync::atomic::Ordering::Relaxed)
    {
        let _ = crate::hub::load_cached();
    }

    // Clean segmented tab bar matching Settings.
    screen.round_rect(20, 98, 440, 44, 22, SURFACE());
    let tabs = ["Themes", "Fonts", "Store", "Avatars"];
    let rects = market_tab_rects();
    for t in 0..4 {
        let (x, w) = rects[t];
        let active = m.tab == t;
        if active {
            screen.round_rect(x, 102, w, 36, 18, ACCENT());
        }
        screen.centered(x + w / 2, 120, tabs[t], 16, if active { ON_ACCENT() } else { TEXT() });
    }

    if m.tab == 0 && !m.themes.legacy() {
        m.themes.draw(screen);
        return;
    }
    if m.tab == 2 {
        screen.round_rect(20, 150, 290, 38, 19, if m.searching { SURFACE_HI() } else { SURFACE() });
        crate::icons::draw(screen, crate::icons::Icon::Search, 34, 160, 18, MUTED());
        let label = if m.search_len > 0 {
            slice_str(&m.search[..m.search_len])
        } else {
            "Search packages..."
        };
        screen.label_fit(60, 160, label, 15, 236, if m.search_len > 0 { TEXT() } else { MUTED() });
        let src_label = match m.src { 1 => "Installed", 2 => "Alpine", 3 => "npm", _ => "All" };
        let mut pill = [0u8; 16];
        let mut pn = 0usize;
        push_str(&mut pill, &mut pn, src_label.as_bytes());
        push_str(&mut pill, &mut pn, b" v");
        screen.round_rect(318, 150, 142, 38, 19, if m.dd_open { ACCENT_DIM() } else { SURFACE_HI() });
        screen.centered(389, 169, slice_str(&pill[..pn]), 15, if m.dd_open { ACCENT() } else { TEXT() });
    } else if m.tab == 3 {
        screen.round_rect(20, 150, 224, 38, 19, if m.av_searching { SURFACE_HI() } else { SURFACE() });
        crate::icons::draw(screen, crate::icons::Icon::Search, 32, 160, 18, MUTED());
        let label = if m.av_search_len > 0 {
            slice_str(&m.av_search[..m.av_search_len])
        } else {
            "Search avatars..."
        };
        screen.label_fit(56, 160, label, 15, 178, if m.av_search_len > 0 { TEXT() } else { MUTED() });
        screen.round_rect(252, 150, 96, 38, 19, ACCENT_DIM());
        screen.centered(300, 169, "VRoid", 15, ACCENT());
        screen.round_rect(356, 150, 104, 38, 19, SURFACE_HI());
        screen.centered(408, 169, "Catalog", 15, TEXT());
    } else {
        let label = if m.tab == 0 { "←  All themes" } else { "System & custom fonts" };
        screen.label_fit(24, 160, label, 15, 172, MUTED());
        screen.round_rect(200, 150, 122, 38, 19, ACCENT_DIM());
        screen.centered(261, 169, "Import", 15, ACCENT());
        screen.round_rect(330, 150, 130, 38, 19, SURFACE_HI());
        screen.centered(395, 169, "Refresh", 15, TEXT());
    }

    if m.tab == 3 {
        // Avatars: remote catalog (real 3rd-party VRMs) with a bundled fallback.
        let _ = crate::pet3d::poll_remote_install();
        let remote_n = crate::pet3d::remote_count();
        let rows = av_rows(osk);
        let ctrl_y = av_ctrl_y(osk);

        // VRoid Hub session. A download licence needs a signed-in user, not an
        // API key, so this bar gates the whole Hub list below it.
        let session = crate::oauthflow::status();
        let signed = session == crate::oauthflow::Status::SignedIn;
        let action = match session {
            crate::oauthflow::Status::Unconfigured => "",
            crate::oauthflow::Status::SignedOut => "Sign in",
            crate::oauthflow::Status::Waiting => "Cancel",
            crate::oauthflow::Status::SignedIn => "Sign out",
            crate::oauthflow::Status::Failed => "Retry",
        };
        // One status bar: while a download is in flight it replaces the session
        // label, with its progress drawn along the bottom edge of the same pill,
        // so the list below keeps a constant top edge.
        let dl_phase = crate::vroid_dl::phase();
        let dl_active = crate::vroid_dl::busy()
            || dl_phase == crate::vroid_dl::Phase::Done
            || dl_phase == crate::vroid_dl::Phase::Failed;
        let mut head_buf = [0u8; 72];
        let (hn, head_color) = if dl_active {
            let n = crate::vroid_dl::status_text(&mut head_buf);
            let color = if dl_phase == crate::vroid_dl::Phase::Failed {
                RED()
            } else {
                TEXT()
            };
            (n, color)
        } else {
            (
                crate::oauthflow::session_label(&mut head_buf),
                if signed { GREEN() } else { MUTED() },
            )
        };
        screen.round_rect(20, 196, 440, 42, 16, SURFACE());
        screen.label_fit(34, 208, slice_str(&head_buf[..hn]), 14, 290, head_color);
        if !action.is_empty() {
            let (fill, fg) = if signed { (SURFACE_HI(), TEXT()) } else { (ACCENT(), ON_ACCENT()) };
            screen.round_rect(340, 201, 110, 32, 16, fill);
            screen.centered(395, 217, action, 14, fg);
        }
        if dl_active {
            let mut p = [0u64; 2];
            if crate::vroid_dl::progress(&mut p) {
                let pct = if p[1] > 0 { p[0] * 100 / p[1] } else { 0 };
                let w = 440 * pct.min(100) as i64 / 100;
                screen.round_rect(20, 231, 440, 4, 2, SURFACE_HI());
                if w > 0 {
                    screen.round_rect(20, 231, w, 4, 2, ACCENT());
                }
            }
        }

        // When the Hub catalog has been loaded it takes precedence: it is the
        // real VRoid Hub listing, filtered here because the API ignores search.
        // One background thumbnail step per frame: start a download, or finish
        // the one in flight. Never blocks this draw.
        crate::hub::thumbs::poll();
        let hub_n = crate::hub::count();
        if hub_n > 0 {
            let mut shown = 0i64;
            let mut idx = 0usize;
            for i in 0..hub_n {
                let Some((name, downloadable, tris)) = crate::hub::entry(i) else {
                    continue;
                };
                if !av_matches(name, &m.av_search[..m.av_search_len]) {
                    continue;
                }
                if idx < m.av_scroll {
                    idx += 1;
                    continue;
                }
                if shown >= rows {
                    break;
                }
                let y = AV_TOP + shown * AV_PITCH;
                let mut sub = [0u8; 28];
                let mut sn = 0usize;
                push_str(&mut sub, &mut sn, if downloadable { b"Downloadable" } else { b"View only" });
                if tris > 0 {
                    push_str(&mut sub, &mut sn, b"  ");
                    push_int(&mut sub, &mut sn, tris as usize);
                    push_str(&mut sub, &mut sn, b" tris");
                }
                av_row(
                    screen,
                    y,
                    name,
                    slice_str(&sub[..sn]),
                    if downloadable { GREEN() } else { MUTED() },
                    Some(i),
                );
                idx += 1;
                shown += 1;
            }
            if shown == 0 {
                screen.text_centered(width / 2, AV_TOP + 60, "No matches", 2, MUTED());
            }
            let mut cnt = [0u8; 40];
            let mut cn = 0usize;
            push_str(&mut cnt, &mut cn, b"Hub ");
            push_int(&mut cnt, &mut cn, hub_n);
            av_controls(screen, ctrl_y, true, slice_str(&cnt[..cn]));
            draw_toast(screen, m);
            return;
        }

        // Download progress for whichever entry is in flight.
        if crate::pet3d::remote_busy() {
            if let Some((done, total)) = crate::pet3d::remote_progress() {
                let pct = if total > 0 { done * 100 / total } else { 0 };
                let mut txt = [0u8; 40];
                let mut n = 0usize;
                for &b in b"Downloading " {
                    txt[n] = b;
                    n += 1;
                }
                let mut v = pct.min(999);
                let mut digits = [0u8; 4];
                let mut dn = 0usize;
                if v == 0 {
                    digits[0] = b'0';
                    dn = 1;
                }
                while v > 0 {
                    digits[dn] = b'0' + (v % 10) as u8;
                    v /= 10;
                    dn += 1;
                }
                while dn > 0 {
                    dn -= 1;
                    txt[n] = digits[dn];
                    n += 1;
                }
                txt[n] = b'%';
                n += 1;
                screen.text(24, 744, slice_str(&txt[..n]), 1, ACCENT());
            }
        }

        if remote_n > 0 {
            // Filter by the search query (case-insensitive substring), then show
            // a window of the matches so the whole catalog is reachable.
            let mut matched = 0usize;
            let mut shown = 0i64;
            for i in 0..remote_n {
                let Some((name, _url)) = crate::pet3d::remote_entry(i) else {
                    continue;
                };
                if !av_matches(name, &m.av_search[..m.av_search_len]) {
                    continue;
                }
                if matched < m.av_scroll {
                    matched += 1;
                    continue;
                }
                if shown >= rows {
                    break;
                }
                let y = AV_TOP + shown * AV_PITCH;
                let installed = crate::pet3d::remote_installed(i);
                av_row(
                    screen,
                    y,
                    name,
                    if installed { "Installed" } else { "Tap to install" },
                    if installed { GREEN() } else { MUTED() },
                    None,
                );
                matched += 1;
                shown += 1;
            }
            if shown == 0 {
                screen.text_centered(
                    width / 2,
                    AV_TOP + 60,
                    if m.av_search_len > 0 { "No matches" } else { "No avatars" },
                    2,
                    MUTED(),
                );
            }
            // Result count and scroll affordances.
            let total = av_match_count(&m.av_search[..m.av_search_len]);
            let mut cnt = [0u8; 24];
            let mut cn = 0usize;
            push_int(&mut cnt, &mut cn, (m.av_scroll + 1).min(total));
            push_str(&mut cnt, &mut cn, b" / ");
            push_int(&mut cnt, &mut cn, total);
            av_controls(screen, ctrl_y, false, slice_str(&cnt[..cn]));
            draw_toast(screen, m);
            return;
        }

        let mut buf = [0u8; 512];
        let n = crate::pet3d::list_models(crate::pet3d::CATALOG_DIR, &mut buf);
        let mut off = 0usize;
        let mut idx = 0i64;
        while off < n && idx < rows {
            let rest = &buf[off..n];
            let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
            if len > 0 {
                if let Ok(name) = core::str::from_utf8(&rest[..len]) {
                    let y = AV_TOP + idx * AV_PITCH;
                    let installed = crate::pet3d::is_installed(name);
                    av_row(
                        screen,
                        y,
                        name,
                        if installed { "Installed" } else { "Tap to install" },
                        if installed { GREEN() } else { MUTED() },
                        None,
                    );
                }
            }
            off += len + 1;
            idx += 1;
        }
        if n == 0 {
            screen.round_rect(20, 276, 440, 260, 26, SURFACE());
            screen.square(334, |cy| {
                screen.circle(width / 2, cy, 30, ACCENT_DIM());
                crate::icons::draw(screen, crate::icons::Icon::Market, width / 2 - 15, cy - 15, 30, ACCENT());
            });
            screen.centered(width / 2, 388, "Browse 3D Avatars", 21, TEXT());
            screen.centered(width / 2, 418, "Explore VRM companions on VRoid Hub", 15, MUTED());
            screen.centered(width / 2, 440, "or load the curated community catalog.", 15, MUTED());
            screen.round_rect(44, 468, 188, 46, 23, ACCENT());
            screen.centered(138, 491, "Browse VRoid Hub", 15, ON_ACCENT());
            screen.round_rect(248, 468, 188, 46, 23, SURFACE_HI());
            screen.centered(342, 491, "Load Catalog", 15, TEXT());
        }
        draw_toast(screen, m);
        return;
    }

    draw_toast(screen, m);

    let max_y = if osk { 452 } else { 760 };
    let mut row = 0i64;
    if m.tab == 2 {
        let mut skipped = 0usize;
        for pos in 0..m.store_count {
            if skipped < m.scroll[2] { skipped += 1; continue; }
            let y = 196 + row * 96;
            if y + 88 > max_y { break; }
            let r = m.store[pos];
            screen.round_rect(20, y, width - 40, 88, 20, SURFACE());
            let name = r.name_str();
            let nlen = name.len().min(22);
            screen.text(40, y + 14, &name[..nlen], 2, TEXT());
            let desc = r.desc_str();
            let dlen = desc.len().min(44);
            screen.text(40, y + 46, &desc[..dlen], 1, MUTED());
            let tag = match r.src { 1 => "INSTALLED", 2 => "ALPINE", 3 => "NPM", _ => "" };
            let mut tg = [0u8; 40];
            let mut tn = 0usize;
            push_str(&mut tg, &mut tn, tag.as_bytes());
            if r.src == 2 && r.version_len > 0 {
                push_str(&mut tg, &mut tn, b"  v");
                push_str(&mut tg, &mut tn, r.version_str().as_bytes());
            }
            screen.text(40, y + 66, slice_str(&tg[..tn]), 1, OUTLINE());
            let (label, bg, fg) = if r.installed {
                ("Open", ACCENT(), ON_ACCENT())
            } else {
                ("Install", SURFACE_HI(), TEXT())
            };
            button(screen, 330, y + 24, 110, 40, label, bg, fg);
            row += 1;
            if row >= 6 { break; }
        }
        if row == 0 {
            screen.text_centered(width / 2, 300, "No packages here", 2, MUTED());
            screen.text_centered(width / 2, 336, "Try another source filter or search", 1, MUTED());
        }
        if m.dd_open {
            let opts = ["All sources", "Installed", "Alpine", "npm"];
            for i in 0..4 {
                let y = 150 + i as i64 * 40;
                screen.round_rect(300, y, 160, 38, 12,
                    if m.src == i as u8 { ACCENT_DIM() } else { SURFACE_MAX() });
                screen.text(312, y + 11, opts[i], 1, TEXT());
            }
        }
    } else {
        let kind = TAB_KIND[m.tab];
        let mut skipped = 0usize;
        for i in 0..m.count {
            let it = m.items[i];
            if it.kind != kind { continue; }
            if skipped < m.scroll[m.tab] { skipped += 1; continue; }
            let y = 196 + row * 96;
            if y + 88 > max_y { break; }
            screen.round_rect(20, y, width - 40, 88, 22, SURFACE());
            // Visual swatch for themes or typography preview for fonts.
            let text_x = if it.kind == 0 && it.source == 0 && it.index < crate::theme::THEMES.len() {
                let def = &crate::theme::THEMES[it.index];
                screen.square(y + 44, |cy| {
                    screen.circle(54, cy, 22, def.black);
                    screen.circle(59, cy - 5, 11, def.accent);
                    screen.circle(46, cy + 7, 7, def.text);
                });
                90
            } else if it.kind == 1 {
                screen.square(y + 44, |cy| {
                    screen.round_rect(34, cy - 22, 44, 44, 14, SURFACE_HI());
                    screen.centered(56, cy, "Aa", 18, ACCENT());
                });
                90
            } else {
                40
            };
            screen.label_fit(text_x, y + 16, it.name_str(), 18, 320 - text_x, TEXT());
            screen.label_fit(text_x, y + 46, it.desc_str(), 14, 320 - text_x, MUTED());

            let active = item_active(&it);
            let (label, bg, fg) = if it.source == 2 {
                if it.installed { ("Installed", SURFACE_HI(), MUTED()) } else { ("Import", ACCENT_DIM(), ACCENT()) }
            } else if it.source == 3 {
                let on = it.index < m.plugin_count && m.plugins[it.index].enabled;
                if on { ("On", ACCENT_DIM(), GREEN()) } else { ("Off", SURFACE_HI(), MUTED()) }
            } else if active {
                ("Active", ACCENT_DIM(), GREEN())
            } else if it.installed || it.source == 0 {
                ("Apply", ACCENT(), ON_ACCENT())
            } else {
                ("Install", SURFACE_HI(), TEXT())
            };
            screen.round_rect(336, y + 24, 108, 40, 20, bg);
            screen.centered(390, y + 44, label, 15, fg);
            row += 1;
            if row >= 6 { break; }
        }
        if row == 0 {
            screen.round_rect(20, 260, 440, 144, 24, SURFACE());
            screen.centered(width / 2, 314, "Nothing here yet", 19, TEXT());
            screen.centered(width / 2, 348, "Tap Refresh to check the package repository", 15, MUTED());
        }
    }

    if !osk {
        screen.round_rect(20, 756, 108, 34, 17, SURFACE_HI());
        screen.centered(74, 773, "← Prev", 14, TEXT());
        screen.round_rect(352, 756, 108, 34, 17, SURFACE_HI());
        screen.centered(406, 773, "Next →", 14, TEXT());
        let total = m.tab_count(m.tab);
        let mut buf = [0u8; 20];
        let pos = unsigned((m.scroll[m.tab] + 1).min(total.max(1)) as u64, &mut buf);
        let mut buf2 = [0u8; 20];
        let tot = unsigned(total as u64, &mut buf2);
        let mut line = [0u8; 48];
        let mut ln = 0;
        for piece in [pos.as_bytes(), b" / ", tot.as_bytes()] {
            let take = piece.len().min(line.len() - ln);
            line[ln..ln + take].copy_from_slice(&piece[..take]);
            ln += take;
        }
        screen.centered(width / 2, 773, slice_str(&line[..ln]), 14, MUTED());
    }
}

#[cfg(not(target_os = "none"))]
pub fn test_scroll(apps: &Apps, app: AppKind) -> u64 {
    match app {
        AppKind::Files => apps.files.scroll_top() as u64,
        AppKind::Monitor => apps.monitor.scroll as u64,
        AppKind::Plugins => apps.plugins.scroll as u64,
        AppKind::Market => apps.market.scroll[apps.market.tab] as u64,
        AppKind::Music => apps.music.scroll as u64,
        AppKind::Notes => apps.notes.scroll as u64,
        AppKind::Browser => apps.browser.scroll as u64,
        _ => 0,
    }
}

#[cfg(not(target_os = "none"))]
pub fn test_state(apps: &Apps, app: AppKind) -> u64 {
    match app {
        AppKind::Notes => apps.notes.editing() as u64,
        AppKind::Monitor => apps.monitor.selected.unwrap_or(0),
        AppKind::Plugins => apps.plugins.selected.map_or(0, |i| i as u64 + 1),
        AppKind::Market => {
            let m = &apps.market;
            (m.tab as u64)
                | ((m.searching as u64) << 8)
                | ((m.av_searching as u64) << 9)
                | ((m.av_search_len as u64) << 16)
        }
        AppKind::Music => apps.music.track as u64 + 1,
        AppKind::Browser => apps.browser.touch_active as u64,
        _ => 0,
    }
}

/// Host-only test hook: run a plugin through the Plugin Manager primary action
/// and report the captured console output. Returns run_len + 1 when the output
/// view opened, 0 for the plain exit-code path, u64::MAX when id is unknown.
#[cfg(not(target_os = "none"))]
pub fn test_plugin_output(id: &str) -> u64 {
    static mut TEST_FB: [u32; 1080 * 1920] = [0; 1080 * 1920];
    let screen = Screen::new(core::ptr::addr_of_mut!(TEST_FB) as u64, 1080, 1920, 1080 * 4);
    let mut apps = Apps::new();
    apps.plugins.refresh();
    let mut found = None;
    for i in 0..apps.plugins.count {
        if apps.plugins.items[i].id_str() == id {
            found = Some(i);
            break;
        }
    }
    let Some(i) = found else { return u64::MAX };
    apps.plugins.selected = Some(i);
    apps.plugins.primary_action(&screen);
    if apps.plugins.run_show { apps.plugins.run_len as u64 + 1 } else { 0 }
}

fn test_store_prepare(filter: u8, query: &str) -> Apps {
    let mut apps = Apps::new();
    apps.market.refresh();
    apps.market.tab = 2;
    apps.market.src = filter;
    let n = query.len().min(apps.market.search.len());
    apps.market.search[..n].copy_from_slice(&query.as_bytes()[..n]);
    apps.market.search_len = n;
    apps.market.rebuild_store();
    apps
}

#[cfg(not(target_os = "none"))]
pub fn test_store_count(filter: u8, query: &str) -> u64 {
    test_store_prepare(filter, query).market.store_count as u64
}

#[cfg(not(target_os = "none"))]
pub fn test_store_names(filter: u8, query: &str, out: &mut [u8]) -> usize {
    let apps = test_store_prepare(filter, query);
    let mut n = 0usize;
    for i in 0..apps.market.store_count.min(8) {
        let r = apps.market.store[i];
        let name = r.name_str().as_bytes();
        let take = name.len().min(out.len().saturating_sub(n));
        out[n..n + take].copy_from_slice(&name[..take]);
        n += take;
        if i + 1 < apps.market.store_count && n < out.len() {
            out[n] = b'|';
            n += 1;
        }
    }
    n
}

/// Run a store row by (name, src) and copy the captured output into `out`.
/// Returns run_len + 1 when the output view opened, 0 on failure.
#[cfg(not(target_os = "none"))]
pub fn test_store_run(name: &str, src: u8, out: &mut [u8]) -> u64 {
    static mut TEST_FB: [u32; 1080 * 1920] = [0; 1080 * 1920];
    let screen = Screen::new(core::ptr::addr_of_mut!(TEST_FB) as u64, 1080, 1920, 1080 * 4);
    let mut apps = Apps::new();
    apps.market.refresh();
    apps.market.tab = 2;
    apps.market.src = 0;
    apps.market.search_len = 0;
    apps.market.rebuild_store();
    let mut found = None;
    for i in 0..apps.market.store_count {
        let r = apps.market.store[i];
        if r.src == src && r.name_str() == name {
            found = Some(r);
            break;
        }
    }
    let Some(r) = found else { return 0 };
    apps.market.store_activate(&screen, r);
    let n = apps.market.run_len.min(out.len());
    out[..n].copy_from_slice(&apps.market.run_out[..n]);
    apps.market.run_len as u64 + 1
}

/// Host-only VT parser test: feed `script`, render the plain-text grid into
/// `out` (ROWS lines of COLS chars), and return (cy<<8)|cx. Also writes the
/// fg palette index of cell (0,0) into out[ROWS*(COLS+1)] if room.
#[cfg(not(target_os = "none"))]
pub fn test_vt_render(script: &str, out: &mut [u8]) -> u64 {
    let mut vt = crate::vt::Vt::new();
    vt.feed(script.as_bytes());
    let mut n = 0usize;
    for r in 0..crate::vt::ROWS {
        for c in 0..crate::vt::COLS {
            let ch = vt.cells[r][c].ch;
            let b = if (32..=126).contains(&ch) { ch as u8 } else { b' ' };
            if n < out.len() {
                out[n] = b;
                n += 1;
            }
        }
        if n < out.len() {
            out[n] = b'\n';
            n += 1;
        }
    }
    if n < out.len() {
        out[n] = vt.cells[0][0].fg as u8;
    }
    ((vt.cy as u64) << 8) | (vt.cx as u64)
}

/// Device test: spawn an interactive PTY shell, type `echo HELLO_TUI`, capture
/// the echoed command + output, then exit. Copies the raw stream into `out`
/// and returns the byte count (0 = PTY unavailable).
#[cfg(not(target_os = "none"))]
pub fn test_term(out: &mut [u8]) -> u64 {
    let Some(slot) = k::proc_spawn("sh", "", 24, 76) else { return 0 };
    let mut total = 0usize;
    let mut buf = [0u8; 2048];
    for _ in 0..18 {
        k::sleep_ms(40);
        if let Some(n) = k::proc_read(slot, &mut buf) {
            if n > 0 {
                let take = n.min(out.len().saturating_sub(total));
                out[total..total + take].copy_from_slice(&buf[..take]);
                total += take;
            }
        }
    }
    let _ = k::proc_write(slot, b"echo OK999; cat etc/alpine-release; echo $((6*7)); ls bin | head -3 2>/dev/null || ls bin\n");
    for _ in 0..18 {
        k::sleep_ms(40);
        if let Some(n) = k::proc_read(slot, &mut buf) {
            if n > 0 {
                let take = n.min(out.len().saturating_sub(total));
                out[total..total + take].copy_from_slice(&buf[..take]);
                total += take;
            }
        }
    }
    let _ = k::proc_close(slot);
    total as u64
}

#[cfg(not(target_os = "none"))]
fn seed_label(prefix: &[u8], i: usize, buf: &mut [u8; 32]) -> usize {
    let mut n = 0;
    push_str(buf, &mut n, prefix);
    let mut num = [0u8; 20];
    push_str(buf, &mut n, unsigned(i as u64, &mut num).as_bytes());
    n
}

/// Host-only: seed an app with enough synthetic rows to exercise scrolling.
#[cfg(not(target_os = "none"))]
pub fn test_seed(apps: &mut Apps, app: AppKind) {
    let mut buf = [0u8; 32];
    match app {
        AppKind::Weather => {
            #[cfg(not(target_os = "none"))]
            apps.weather.test_seed_fixture();
        }

        AppKind::Notes => {}

        AppKind::Music => {
            let music = &mut apps.music;
            music.count = 16;
            for i in 0..16 {
                let n = seed_label(b"track", i, &mut buf);
                music.names[i][..n].copy_from_slice(&buf[..n]);
                music.name_len[i] = n as u8;
            }
        }
        AppKind::Monitor => {
            let m = &mut apps.monitor;
            m.proc_count = 40;
            m.last_refresh = u64::MAX;
            for i in 0..40 {
                let n = seed_label(b"proc", i, &mut buf);
                let mut name = [0u8; 24];
                name[..n].copy_from_slice(&buf[..n]);
                m.procs[i] = Proc {
                    pid: i as u64 + 1,
                    ppid: 1,
                    ram_kb: 1024,
                    cpu_x10: 0,
                    state: 1,
                    name,
                    name_len: n,
                };
            }
        }
        AppKind::Plugins => {
            let plugins = &mut apps.plugins;
            plugins.count = 24;
            for i in 0..24 {
                let n = seed_label(b"plugin", i, &mut buf);
                let mut info = EMPTY_PLUGIN;
                info.name[..n].copy_from_slice(&buf[..n]);
                info.name_len = n;
                plugins.items[i] = info;
            }
        }
        AppKind::Market => {
            let m = &mut apps.market;
            m.tab = 3;
            m.av_searching = false;
            m.av_search_len = 0;
            m.count = 12;
            for i in 0..12 {
                let n = seed_label(b"theme", i, &mut buf);
                let mut item = EMPTY_ITEM;
                item.name[..n].copy_from_slice(&buf[..n]);
                item.name_len = n;
                item.kind = 0;
                item.source = 0;
                item.index = i;
                item.installed = true;
                m.items[i] = item;
            }
        }
        AppKind::Browser => {
            let browser = &mut apps.browser;
            browser.line_count = 90;
            browser.editing = false;
            // A loaded page with history, and a second tab, so the gallery shows
            // the new chrome over content instead of the start page. The host
            // harness puts a real document into the engine first
            // (`kimi_test_render_page`), and `sync_engine` then reports the page
            // as loaded; the seeded second tab keeps a fixed title either way.
            browser.set_url("news.example.org/2026/12");
            browser.start = false;
            browser.hist_at = 1;
            browser.hist_count = 2;
            browser.tab_count = 2;
            browser.tab_at = 0;
            browser.tab_store();
            tab_seed(&mut browser.tabs[1], "docs.example.org/guide", "Guide - Docs");
            // Two extra states for the harness: the tab sheet and the overflow
            // menu, chosen by a marker file so one gallery run can capture all
            // three from the same render entry point.
            #[cfg(not(target_os = "none"))]
            {
                let mut marker = [0u8; 16];
                let n = read_disk_file("/disk/tmp/browser_variant", &mut marker);
                let mode = &marker[..n];
                if mode.starts_with(b"tabs") {
                    browser.show_tabs = true;
                } else if mode.starts_with(b"menu") {
                    browser.show_menu = true;
                } else if mode.starts_with(b"start") {
                    HOST_START_SEED.store(true, core::sync::atomic::Ordering::Relaxed);
                    // The untouched start page: no address, nothing loaded, one
                    // tab, so the gallery can judge the empty state on its own.
                    browser.set_url("");
                    browser.start = true;
                    browser.web_ok = false;
                    browser.tab_count = 1;
                    browser.tab_at = 0;
                    browser.hist_at = 0;
                    browser.hist_count = 1;
                    browser.set_status("");
                    browser.tab_store();
                }
            }
        }
        _ => {}
    }
}


/// Host-only test hook kept for the C harness: parse a canned Open-Meteo body
/// (mode 2) through the weather app's parser and report the fields.
#[cfg(not(target_os = "none"))]
pub fn weather_parse_test(data: &[u8], mode: u64, out: &mut [i64]) -> bool {
    // The old HKO feed went away with the old app; only the Open-Meteo body is
    // parsed now, which is what the shell actually fetches.
    if mode != 2 {
        return false;
    }
    crate::weather_app::test_parse(data, out)
}