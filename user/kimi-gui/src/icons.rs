//! Parametric icon set for the KimiOS shell.
//!
//! Every icon is drawn on a 24x24 grid from the renderer's own primitives, so
//! there is no icon font, no SVG runtime and no bitmap atlas: one function per
//! metaphor, all of them scaling from 24 px (app grid) to 64 px (headers and
//! empty states). Nothing here allocates, and the only statics are the 5-degree
//! sine table (152 bytes) and the contact-sheet framebuffer used by
//! [`kimi_test_icons`], which exists only so the sheet can be rendered on the
//! host without a display.
//!
//! Grid convention: coordinates are in **tenths of a grid cell** (0..240), which
//! keeps the 1/2-px placements of a real icon set expressible with integers.
//! Stroke width is 2 cells at 24 px, so every icon keeps the same optical
//! weight at any size.

use crate::draw::Screen;
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Browser,
    Market,
    Photos,
    Files,
    Terminal,
    Pet,
    Chat,
    Maps,
    Clock,
    Settings,
    Notes,
    Calculator,
    Camera,
    Music,
    Weather,
    Search,
    Back,
    Home,
    Close,
    More,
    Wifi,
    Battery,
    Signal,
}

impl Icon {
    /// Every icon, in the order the contact sheet draws them.
    pub const ALL: [Icon; 23] = [
        Icon::Browser,
        Icon::Market,
        Icon::Photos,
        Icon::Files,
        Icon::Terminal,
        Icon::Pet,
        Icon::Chat,
        Icon::Maps,
        Icon::Clock,
        Icon::Settings,
        Icon::Notes,
        Icon::Calculator,
        Icon::Camera,
        Icon::Music,
        Icon::Weather,
        Icon::Search,
        Icon::Back,
        Icon::Home,
        Icon::Close,
        Icon::More,
        Icon::Wifi,
        Icon::Battery,
        Icon::Signal,
    ];

    /// Short name, for legends and accessibility strings.
    pub fn name(self) -> &'static str {
        match self {
            Icon::Browser => "Browser",
            Icon::Market => "Market",
            Icon::Photos => "Photos",
            Icon::Files => "Files",
            Icon::Terminal => "Terminal",
            Icon::Pet => "Pet",
            Icon::Chat => "Chat",
            Icon::Maps => "Maps",
            Icon::Clock => "Clock",
            Icon::Settings => "Settings",
            Icon::Notes => "Notes",
            Icon::Calculator => "Calculator",
            Icon::Camera => "Camera",
            Icon::Music => "Music",
            Icon::Weather => "Weather",
            Icon::Search => "Search",
            Icon::Back => "Back",
            Icon::Home => "Home",
            Icon::Close => "Close",
            Icon::More => "More",
            Icon::Wifi => "Wifi",
            Icon::Battery => "Battery",
            Icon::Signal => "Signal",
        }
    }
}

/// sin(5 deg * k) * 1000 for k in 0..=18. One table drives every arc and
/// ellipse in the set, because the crate is `no_std` and has no libm.
const SIN5: [i64; 19] = [
    0, 87, 174, 259, 342, 423, 500, 574, 643, 707, 766, 819, 866, 906, 940, 966, 985, 996, 1000,
];

/// sine of an angle in whole degrees, in thousandths.
fn sin_deg(deg: i64) -> i64 {
    let d = ((deg % 360) + 360) % 360;
    let (d, sign) = if d <= 90 {
        (d, 1)
    } else if d <= 180 {
        (180 - d, 1)
    } else if d <= 270 {
        (d - 180, -1)
    } else {
        (360 - d, -1)
    };
    // `d` is a multiple of 5 for every caller in this file; the rounding below
    // only matters for the stops between table entries.
    let idx = (d / 5) as usize;
    let lo = SIN5[idx.min(18)];
    let hi = SIN5[(idx + 1).min(18)];
    let frac = d - (idx as i64) * 5;
    let v = lo + (hi - lo) * frac / 5;
    v * sign
}

fn cos_deg(deg: i64) -> i64 {
    sin_deg(deg + 90)
}

/// One icon being drawn. All coordinates are grid tenths; the pen converts them
/// to logical pixels once so the shapes stay crisp at every size.
struct Pen<'a> {
    screen: &'a Screen,
    ox: i64,
    oy: i64,
    size: i64,
    color: u32,
}

impl<'a> Pen<'a> {
    fn new(screen: &'a Screen, x: i64, y: i64, size: i64, color: u32) -> Self {
        Self {
            screen,
            ox: x,
            oy: y,
            size: size.max(1),
            color,
        }
    }

    fn scale(&self, g: i64) -> i64 {
        g * self.size / 240
    }

    fn x(&self, g: i64) -> i64 {
        self.ox + self.scale(g)
    }

    fn y(&self, g: i64) -> i64 {
        self.oy + self.scale(g)
    }

    /// 2 cells at 24 px, never thinner than one pixel.
    fn sw(&self) -> i64 {
        (self.size * 2 / 24).max(1)
    }

    fn line(&self, x0: i64, y0: i64, x1: i64, y1: i64) {
        let t = self.sw();
        let (ax, ay, bx, by) = (self.x(x0), self.y(y0), self.x(x1), self.y(y1));
        self.screen.line(ax, ay, bx, by, t, self.color);
        // Round caps: the renderer's line ends square, which reads as a chip
        // out of a 2 px stroke at 24 px.
        if t >= 2 {
            let r = t / 2;
            self.screen.circle(ax, ay, r, self.color);
            self.screen.circle(bx, by, r, self.color);
        }
    }

    /// A segment with no caps. Polylines and arcs must use this: round caps on
    /// every 5-degree vertex double the stroke width and turn a 24 px arc into
    /// a solid blob.
    fn seg(&self, x0: i64, y0: i64, x1: i64, y1: i64) {
        let t = self.sw();
        self.screen
            .line(self.x(x0), self.y(y0), self.x(x1), self.y(y1), t, self.color);
    }

    fn cap(&self, gx: i64, gy: i64) {
        let t = self.sw();
        if t >= 2 {
            self.screen
                .circle(self.x(gx), self.y(gy), t / 2, self.color);
        }
    }

    fn poly(&self, pts: &[(i64, i64)]) {
        let mut i = 1;
        while i < pts.len() {
            self.seg(pts[i - 1].0, pts[i - 1].1, pts[i].0, pts[i].1);
            i += 1;
        }
        if let Some(first) = pts.first() {
            self.cap(first.0, first.1);
        }
        if let Some(last) = pts.last() {
            self.cap(last.0, last.1);
        }
    }

    fn dot(&self, cx: i64, cy: i64, r: i64) {
        self.screen
            .circle(self.x(cx), self.y(cy), self.scale(r).max(1), self.color);
    }

    fn ring(&self, cx: i64, cy: i64, r: i64) {
        let t = self.sw();
        self.screen
            .ring(self.x(cx), self.y(cy), self.scale(r), t, self.color);
    }

    /// Polyline along an arc of an ellipse, with round joints.
    fn arc(&self, cx: i64, cy: i64, rx: i64, ry: i64, a0: i64, a1: i64) {
        let mut d = a0;
        let mut px = cx + rx * cos_deg(d) / 1000;
        let mut py = cy + ry * sin_deg(d) / 1000;
        let sx = px;
        let sy = py;
        while d < a1 {
            d += 5;
            let nx = cx + rx * cos_deg(d) / 1000;
            let ny = cy + ry * sin_deg(d) / 1000;
            self.seg(px, py, nx, ny);
            px = nx;
            py = ny;
        }
        self.cap(sx, sy);
        self.cap(px, py);
    }

    fn circle_arc(&self, cx: i64, cy: i64, r: i64, a0: i64, a1: i64) {
        self.arc(cx, cy, r, r, a0, a1);
    }

    /// Closed outline of an axis-aligned rounded rectangle, drawn as four
    /// straights and four corner arcs.
    /// Closed rectangle outline. Corners are square on purpose: a 2-3 px corner
/// arc turns into a stair-stepped chip at 24 px, and the square corner is what
/// makes the frame-based icons (Files, Photos, Notes, Calculator, Camera) stay
/// crisp at the small size.
    fn boxed(&self, x0: i64, y0: i64, x1: i64, y1: i64, _radius: i64) {
        self.poly(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)]);
    }
}

/// Draw `kind` in a `size`x`size` logical-pixel box whose top-left corner is
/// `(x, y)`. `size` is clamped to at least 1; a 24 px icon is the reference.
pub fn draw(screen: &Screen, kind: Icon, x: i64, y: i64, size: i64, color: u32) {
    let p = Pen::new(screen, x, y, size, color);
    match kind {
        Icon::Browser => browser(&p),
        Icon::Market => market(&p),
        Icon::Photos => photos(&p),
        Icon::Files => files(&p),
        Icon::Terminal => terminal(&p),
        Icon::Pet => pet(&p),
        Icon::Chat => chat(&p),
        Icon::Maps => maps(&p),
        Icon::Clock => clock(&p),
        Icon::Settings => settings(&p),
        Icon::Notes => notes(&p),
        Icon::Calculator => calculator(&p),
        Icon::Camera => camera(&p),
        Icon::Music => music(&p),
        Icon::Weather => weather(&p),
        Icon::Search => search(&p),
        Icon::Back => back(&p),
        Icon::Home => home(&p),
        Icon::Close => close(&p),
        Icon::More => more(&p),
        Icon::Wifi => wifi(&p),
        Icon::Battery => battery(&p),
        Icon::Signal => signal(&p),
    }
}

// --- app icons -----------------------------------------------------------

/// Globe: the equator plus two meridian ellipses. Extra latitude lines were
/// tried first and turned the whole thing into a shutter at 24 px.
fn browser(p: &Pen) {
    p.ring(120, 120, 94);
    p.line(26, 120, 214, 120);
    p.arc(120, 120, 52, 94, 0, 360);
}

/// Shopping bag: rounded body with the handle sitting exactly on the mouth.
/// A fold line across the middle read as a mouth at 24 px, so there is none.
fn market(p: &Pen) {
    p.boxed(50, 88, 190, 216, 26);
    p.arc(120, 88, 42, 42, 180, 360);
}

/// Two overlapping frames and a sun in the front one.
fn photos(p: &Pen) {
    p.boxed(34, 48, 206, 196, 0);
    p.dot(152, 90, 20);
    p.poly(&[(48, 182), (96, 130), (196, 182)]);
}

/// Folder with a tab.
fn files(p: &Pen) {
    p.poly(&[
        (44, 76),
        (92, 76),
        (108, 100),
        (200, 100),
        (200, 192),
        (44, 192),
        (44, 96),
    ]);
    p.line(44, 122, 200, 122);
}

/// Chevron and a prompt underscore.
fn terminal(p: &Pen) {
    p.poly(&[(66, 62), (114, 120), (66, 178)]);
    p.line(132, 178, 186, 178);
}

/// Isometric cube: reads as "the pet lives in 3D" and is the only app icon with
/// that geometry, so it is unmistakable in the grid.
fn pet(p: &Pen) {
    p.poly(&[(120, 26), (206, 74), (120, 122), (34, 74), (120, 26)]);
    p.poly(&[(34, 74), (34, 166), (120, 214), (120, 122)]);
    p.poly(&[(206, 74), (206, 166), (120, 214)]);
    p.line(120, 122, 120, 214);
}

/// Speech balloon: a ring, a tail and three dots. The circular body replaced a
/// rounded rectangle because the renderer's ring primitive is smooth at 24 px
/// while a rectangle with a corner radius is not.
fn chat(p: &Pen) {
    p.ring(120, 96, 86);
    p.poly(&[(66, 160), (50, 206), (104, 168)]);
    p.dot(86, 96, 17);
    p.dot(120, 96, 17);
    p.dot(154, 96, 17);
}

/// Folded map with a location pin on the middle panel. The folds keep a small
/// amplitude and the pin is deliberately smaller than the panels, otherwise the
/// two together read as crumpled paper.
fn maps(p: &Pen) {
    p.poly(&[
        (36, 96),
        (92, 74),
        (156, 96),
        (204, 74),
        (204, 186),
        (156, 208),
        (92, 186),
        (36, 208),
        (36, 96),
    ]);
    p.line(92, 74, 92, 186);
    p.line(156, 96, 156, 208);
    p.ring(122, 112, 24);
    p.line(122, 136, 122, 162);
}

/// Clock: ring plus an hour and a minute hand at ten past ten.
fn clock(p: &Pen) {
    p.ring(120, 120, 94);
    p.line(120, 120, 120, 66);
    p.line(120, 120, 166, 140);
}

/// Settings: three sliders. A gear drawn from radial teeth read as a sun at
/// 24 px -- it was indistinguishable from Weather -- so this uses the mixer
/// metaphor, which no other icon in the set shares.
fn settings(p: &Pen) {
    p.line(38, 64, 202, 64);
    p.line(38, 120, 202, 120);
    p.line(38, 176, 202, 176);
    p.dot(86, 64, 26);
    p.dot(164, 120, 26);
    p.dot(98, 176, 26);
}

/// Note sheet: page outline, rules, and a shorter last line.
fn notes(p: &Pen) {
    p.boxed(58, 32, 182, 208, 20);
    p.line(84, 80, 156, 80);
    p.line(84, 116, 156, 116);
    p.line(84, 152, 132, 152);
}

/// Calculator: body, display window and a 3x3 keypad of dots.
fn calculator(p: &Pen) {
    p.boxed(54, 28, 186, 212, 22);
    p.line(76, 76, 164, 76);
    let mut row = 0;
    while row < 3 {
        let mut col = 0;
        while col < 3 {
            p.dot(86 + col * 34, 112 + row * 34, 8);
            col += 1;
        }
        row += 1;
    }
}

/// Camera: body, a top bump and a lens ring.
fn camera(p: &Pen) {
    p.boxed(34, 78, 206, 196, 24);
    p.poly(&[(86, 78), (96, 54), (144, 54), (154, 78)]);
    p.ring(120, 136, 30);
}

/// Two beamed eighth notes.
fn music(p: &Pen) {
    p.line(80, 56, 80, 168);
    p.line(168, 36, 168, 148);
    p.line(80, 56, 168, 36);
    p.dot(62, 176, 22);
    p.dot(150, 156, 22);
}

/// Sun behind a cloud.
fn weather(p: &mut Pen) {
    // Sun sits clear of the cloud: at 24 px an overlapping pair merges into a
    // single blob, so the two are separated along the diagonal and the cloud
    // bottom is a straight line the eye can read as the horizon of the shape.
    p.ring(72, 74, 30);
    let mut k = 0;
    while k < 8 {
        let a = k * 45;
        let (sa, ca) = (p.sin(a), p.cos(a));
        p.seg(p.gx(72 + ca * 44 / 100), p.gy(74 + sa * 44 / 100), p.gx(72 + ca * 62 / 100), p.gy(74 + sa * 62 / 100));
        k += 1;
    }
    p.line(84, 184, 200, 184);
    p.arc(110, 158, 26, 54, 180, 360);
    p.arc(148, 150, 34, 60, 200, 340);
    p.arc(184, 162, 16, 30, 230, 360);
}

fn search(p: &Pen) {
    p.ring(104, 104, 62);
    p.line(150, 150, 200, 200);
}

/// Back chevron.
fn back(p: &Pen) {
    p.poly(&[(148, 44), (76, 120), (148, 196)]);
}

/// House: roof, walls, door.
fn home(p: &Pen) {
    p.poly(&[(26, 118), (120, 34), (214, 118)]);
    p.poly(&[(50, 104), (50, 202), (190, 202), (190, 104)]);
    p.poly(&[(100, 202), (100, 152), (140, 152), (140, 202)]);
}

/// Close cross.
fn close(p: &Pen) {
    p.line(62, 62, 178, 178);
    p.line(178, 62, 62, 178);
}

/// Overflow: three dots.
fn more(p: &Pen) {
    p.dot(54, 120, 18);
    p.dot(120, 120, 18);
    p.dot(186, 120, 18);
}

/// Wifi: two arcs opening upwards plus the access-point dot. Three arcs at this
/// stroke weight merge into a solid wedge at 24 px, and a fan that cannot be
/// resolved is worse than one that reads with two lines.
fn wifi(p: &Pen) {
    p.arc(120, 190, 104, 100, 214, 326);
    p.arc(120, 190, 56, 54, 214, 326);
    p.dot(120, 182, 12);
}

/// Battery: shell, terminal nub, and a two-thirds charge.
fn battery(p: &Pen) {
    p.boxed(24, 82, 186, 166, 20);
    p.boxed(196, 104, 220, 144, 8);
    p.line(48, 100, 48, 148);
    p.line(84, 100, 84, 148);
    p.line(120, 100, 120, 148);
}

/// Signal: four bars of increasing height.
fn signal(p: &Pen) {
    p.line(40, 186, 40, 148);
    p.line(88, 186, 88, 118);
    p.line(136, 186, 136, 88);
    p.line(184, 186, 184, 56);
}

// --- host contact sheet --------------------------------------------------

/// 480x800 sheet buffer. Test-only: it is never touched by the shell, and it is
/// BSS so the pages stay uncommitted until the probe runs.
static mut SHEET: [u32; 480 * 800] = [0; 480 * 800];
static mut SHEET_ROW: [u8; 480 * 3] = [0; 480 * 3];

/// Render the icon contact sheet to a binary PPM at `dst` (`/disk/...` path).
///
/// Returns 0 on success, 1 when the file cannot be created, 2 on a short write
/// and 3 on a bad path -- the same codes `kimi_test_render` uses.
#[no_mangle]
pub extern "C" fn kimi_test_icons(dst: u64) -> u64 {
    let mut n = 0usize;
    unsafe {
        while *(dst as *const u8).add(n) != 0 {
            n += 1;
        }
    }
    let Ok(path) = (unsafe { core::str::from_utf8(core::slice::from_raw_parts(dst as *const u8, n)) })
    else {
        return 3;
    };
    let screen = Screen::new(core::ptr::addr_of_mut!(SHEET) as u64, 480, 800, 480 * 4);
    draw_sheet(&screen);

    let Some(handle) = libkimi::create(path) else {
        return 1;
    };
    let header: &[u8] = b"P6\n480 800\n255\n";
    let mut off = libkimi::write_file(handle, 0, header);
    if off != header.len() {
        libkimi::close(handle);
        return 2;
    }
    let row = unsafe { &mut *core::ptr::addr_of_mut!(SHEET_ROW) };
    let mut y = 0usize;
    while y < 800 {
        let base = unsafe { (core::ptr::addr_of!(SHEET) as *const u32).add(y * 480) };
        let mut x = 0usize;
        while x < 480 {
            let v = unsafe { base.add(x).read() };
            row[x * 3] = ((v >> 16) & 0xff) as u8;
            row[x * 3 + 1] = ((v >> 8) & 0xff) as u8;
            row[x * 3 + 2] = (v & 0xff) as u8;
            x += 1;
        }
        let wrote = libkimi::write_file(handle, off, row);
        if wrote != row.len() {
            libkimi::close(handle);
            return 2;
        }
        off += wrote;
        y += 1;
    }
    libkimi::close(handle);
    0
}

/// Layout of the contact sheet: every icon at 24 px on a raised surface (where
/// legibility is actually decided), then at 64 px with names.
fn draw_sheet(screen: &Screen) {
    screen.fill(0, 0, 480, 800, theme::BLACK());
    screen.text(18, 12, "KIMIOS ICONS", 1, theme::TEXT());
    screen.text(18, 28, "24 px on surface / 64 px on black", 1, theme::MUTED());

    screen.fill(0, 44, 480, 66, theme::SURFACE());
    let mut i = 0usize;
    while i < Icon::ALL.len() {
        let row = (i / 12) as i64;
        let col = (i % 12) as i64;
        draw(screen, Icon::ALL[i], 16 + col * 38, 52 + row * 30, 24, theme::TEXT());
        i += 1;
    }

    let mut k = 0usize;
    while k < Icon::ALL.len() {
        let col = (k % 6) as i64;
        let row = (k / 6) as i64;
        let x = 6 + col * 79;
        let y = 124 + row * 96;
        draw(screen, Icon::ALL[k], x, y, 64, theme::TEXT());
        let name = Icon::ALL[k].name();
        let w = Screen::text_width(name, 1);
        screen.text(x + (64 - w) / 2, y + 68, name, 1, theme::MUTED());
        k += 1;
    }
}