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
    Bluetooth,
    Moon,
    Dnd,
    Lock,
    Globe,
    ArrowLeft,
    ArrowRight,
    Reload,
    Tabs,
}

impl Icon {
    /// Every icon, in the order the contact sheet draws them.
    pub const ALL: [Icon; 32] = [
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
        Icon::Bluetooth,
        Icon::Moon,
        Icon::Dnd,
        Icon::Lock,
        Icon::Globe,
        Icon::ArrowLeft,
        Icon::ArrowRight,
        Icon::Reload,
        Icon::Tabs,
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
            Icon::Bluetooth => "Bluetooth",
            Icon::Moon => "Moon",
            Icon::Dnd => "Dnd",
            Icon::Lock => "Lock",
            Icon::Globe => "Globe",
            Icon::ArrowLeft => "ArrowLeft",
            Icon::ArrowRight => "ArrowRight",
            Icon::Reload => "Reload",
            Icon::Tabs => "Tabs",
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

    /// Stroke width in pixels. Two grid units is right from about 20 px up, but
    /// at the 15-17 px the status bar and the Home weather chip use, two units
    /// is a 1.5 px stroke that the renderer rounds up in places and down in
    /// others -- mush. Below 18 px the pen drops to one unit, which the size
    /// calculation below lands on exactly one physical pixel.
    fn sw(&self) -> i64 {
        if self.size <= 18 {
            (self.size / 24).max(1)
        } else {
            (self.size * 2 / 24).max(1)
        }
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

    /// Solid rectangle in grid units, for filled glyph interiors. Rounding out to
    /// at least one pixel keeps a two-unit bar visible at 16 px.
    fn bar(&self, x0: i64, y0: i64, x1: i64, y1: i64) {
        let ax = self.x(x0);
        let ay = self.y(y0);
        let w = (self.x(x1) - ax).max(1);
        let h = (self.y(y1) - ay).max(1);
        self.screen.fill(ax, ay, w, h, self.color);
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
        Icon::Bluetooth => bluetooth(&p),
        Icon::Moon => moon(&p),
        Icon::Dnd => dnd(&p),
        Icon::Lock => lock(&p),
        Icon::Globe => globe(&p),
        Icon::ArrowLeft => arrow_left(&p),
        Icon::ArrowRight => arrow_right(&p),
        Icon::Reload => reload(&p),
        Icon::Tabs => tabs(&p),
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
fn weather(p: &Pen) {
    // Sun clear of the cloud along the diagonal: at 24 px an overlapping pair
    // merges into one blob, and a straight cloud bottom gives the shape an
    // unmistakable horizon.
    p.ring(72, 74, 30);
    let mut k = 0;
    while k < 8 {
        let a = k * 45;
        let (c, s) = (cos_deg(a), sin_deg(a));
        p.seg(72 + c * 46 / 1000, 74 + s * 46 / 1000, 72 + c * 66 / 1000, 74 + s * 66 / 1000);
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
///
/// At 15-17 px the two arcs are only a few pixels apart, so that version is
/// reduced to one arc and a larger dot: the glyph is on every status bar and has
/// to be recognised from the dot and one curve rather than four hairlines.
fn wifi(p: &Pen) {
    if p.size <= 18 {
        p.arc(120, 192, 100, 96, 214, 326);
        p.dot(120, 184, 20);
        return;
    }
    p.arc(120, 190, 104, 100, 214, 326);
    p.arc(120, 190, 56, 54, 214, 326);
    p.dot(120, 182, 12);
}

/// Battery: shell, terminal nub, and a two-thirds charge.
///
/// Small sizes drop the three charge lines, which at 16 px are 1 px apart, for a
/// solid block two-thirds of the way across the shell -- the outline plus the
/// filled level is what makes a battery read at that size.
fn battery(p: &Pen) {
    if p.size <= 18 {
        p.boxed(24, 84, 182, 164, 20);
        p.bar(196, 106, 218, 142);
        p.bar(42, 104, 118, 144);
        return;
    }
    p.boxed(24, 82, 186, 166, 20);
    p.boxed(196, 104, 220, 144, 8);
    p.line(48, 100, 48, 148);
    p.line(84, 100, 84, 148);
    p.line(120, 100, 120, 148);
}

/// Signal: four bars of increasing height.
///
/// Four bars are 1.5 px apart at 16 px, which reads as a picket fence; the small
/// variant keeps three thicker fill bars so the ascending outline survives.
fn signal(p: &Pen) {
    if p.size <= 18 {
        p.bar(44, 144, 84, 188);
        p.bar(104, 110, 144, 188);
        p.bar(164, 76, 204, 188);
        return;
    }
    p.line(40, 186, 40, 148);
    p.line(88, 186, 88, 118);
    p.line(136, 186, 136, 88);
    p.line(184, 186, 184, 56);
}

/// Bluetooth rune: a stem with the two crossing teeth of the bind rune.
fn bluetooth(p: &Pen) {
    p.line(120, 32, 120, 208);
    p.poly(&[(120, 32), (176, 84), (64, 156)]);
    p.poly(&[(64, 84), (176, 156), (120, 208)]);
}

/// Half moon / contrast: a left half-disc closed by its chord.
fn moon(p: &Pen) {
    p.circle_arc(120, 120, 88, 90, 270);
    p.seg(120, 32, 120, 208);
}

/// Padlock: shackle over a square body with a keyhole.
fn lock(p: &Pen) {
    p.arc(120, 104, 56, 56, 200, 340);
    p.poly(&[(56, 120), (184, 120), (184, 208), (56, 208), (56, 120)]);
    p.dot(120, 152, 12);
    p.seg(120, 160, 120, 184);
}

/// Do Not Disturb: a ring with the bar across it.
fn dnd(p: &Pen) {
    p.ring(120, 120, 84);
    p.line(56, 120, 184, 120);
}

/// Globe, the browser's identity mark and the address bar's leading icon.
///
/// Same geometry as [`browser`], but the set needs a second name for it: the app
/// tile is the browser, this one means "this text is a web address". At 15-17 px
/// the meridian ellipse and the equator merge into a blob, so the small variant
/// is a ring crossed once each way.
fn globe(p: &Pen) {
    if p.size <= 18 {
        p.ring(120, 120, 92);
        p.line(28, 120, 212, 120);
        p.seg(120, 28, 120, 212);
        return;
    }
    p.ring(120, 120, 94);
    p.line(26, 120, 214, 120);
    p.arc(120, 120, 52, 94, 0, 360);
}

/// Left arrow with a shaft: the browser toolbar's back button. The bare chevron
/// (`Back`) sits in list rows; a toolbar wants the arrow, because a chevron next
/// to a forward chevron and a home reads as a carousel.
fn arrow_left(p: &Pen) {
    p.line(210, 120, 62, 120);
    p.poly(&[(106, 62), (48, 120), (106, 178)]);
}

/// Right arrow: mirror of [`arrow_left`].
fn arrow_right(p: &Pen) {
    p.line(30, 120, 178, 120);
    p.poly(&[(134, 62), (192, 120), (134, 178)]);
}

/// Reload: an open circle with an arrowhead in the gap.
/// The gap is at the top right so the head sits where the eye starts reading.
fn reload(p: &Pen) {
    p.arc(120, 126, 82, 82, 20, 320);
    p.poly(&[(200, 96), (164, 72), (206, 62), (200, 96)]);
}

/// Tabs: two stacked frames, the front one offset down and right.
fn tabs(p: &Pen) {
    p.boxed(44, 52, 176, 180, 0);
    p.boxed(76, 88, 208, 216, 0);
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
    let path = match unsafe { c_path(dst) } {
        Some(p) => p,
        None => return 3,
    };
    let screen = Screen::new(core::ptr::addr_of_mut!(SHEET) as u64, 480, 800, 480 * 4);
    draw_sheet(&screen);
    write_ppm(path)
}

/// Same sheet, but every icon at the three sizes the shell actually uses: 16 px
/// (status bar, Home weather chip), 24 px (reference, list rows) and 40 px (big
/// tiles). This is the image to judge legibility in, because a stroke that
/// survives at 24 px still collapses at 16.
#[no_mangle]
pub extern "C" fn kimi_test_icons_sheet(dst: u64) -> u64 {
    let path = match unsafe { c_path(dst) } {
        Some(p) => p,
        None => return 3,
    };
    let screen = Screen::new(core::ptr::addr_of_mut!(SHEET) as u64, 480, 800, 480 * 4);
    draw_sheet_sizes(&screen);
    write_ppm(path)
}

/// Read a NUL-terminated path out of a raw pointer handed in by the harness.
unsafe fn c_path(dst: u64) -> Option<&'static str> {
    let mut n = 0usize;
    while *(dst as *const u8).add(n) != 0 {
        n += 1;
    }
    core::str::from_utf8(core::slice::from_raw_parts(dst as *const u8, n)).ok()
}

/// Write the 480x800 sheet buffer out as `P6` PPM. 0 ok, 1 create, 2 short write.
fn write_ppm(path: &str) -> u64 {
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

/// The size sheet: a status-bar mock at 16 px, then the full set at 16, 24 and
/// 40 px.
fn draw_sheet_sizes(screen: &Screen) {
    screen.fill(0, 0, 480, 800, theme::BLACK());
    screen.text(16, 10, "KIMIOS ICONS BY SIZE", 1, theme::TEXT());

    // Status bar mock -- these three glyphs are on every screen, so the mock is
    // drawn on the surface colour they will actually sit on.
    screen.fill(0, 30, 480, 30, theme::SURFACE());
    screen.text(14, 38, "9:41", 1, theme::TEXT());
    draw(screen, Icon::Signal, 316, 37, 16, theme::TEXT());
    draw(screen, Icon::Wifi, 344, 37, 16, theme::TEXT());
    draw(screen, Icon::Battery, 372, 37, 16, theme::TEXT());

    // 16 px: two rows of twelve.
    screen.text(16, 72, "16 px (status bar, weather chip)", 1, theme::MUTED());
    let mut i = 0usize;
    while i < Icon::ALL.len() {
        let row = (i / 12) as i64;
        let col = (i % 12) as i64;
        draw(screen, Icon::ALL[i], 18 + col * 38, 90 + row * 26, 16, theme::TEXT());
        i += 1;
    }

    // 24 px: two rows of twelve on the surface those rows sit on.
    screen.text(16, 148, "24 px (list rows)", 1, theme::MUTED());
    screen.fill(0, 164, 480, 76, theme::SURFACE());
    let mut k = 0usize;
    while k < Icon::ALL.len() {
        let row = (k / 12) as i64;
        let col = (k % 12) as i64;
        draw(screen, Icon::ALL[k], 14 + col * 39, 170 + row * 36, 24, theme::TEXT());
        k += 1;
    }

    // 40 px: four rows of six, with names.
    screen.text(16, 250, "40 px (tiles)", 1, theme::MUTED());
    let mut m = 0usize;
    while m < Icon::ALL.len() {
        let row = (m / 6) as i64;
        let col = (m % 6) as i64;
        let x = 10 + col * 78;
        let y = 268 + row * 82;
        draw(screen, Icon::ALL[m], x, y, 40, theme::TEXT());
        let name = Icon::ALL[m].name();
        let w = Screen::text_width(name, 1);
        screen.text(x + (40 - w) / 2, y + 44, name, 1, theme::MUTED());
        m += 1;
    }
}