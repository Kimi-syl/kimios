//! A small, allocation-free HTML/CSS rendering engine for the KimiOS browser.
//!
//! The engine is split into one-way stages, each in its own module:
//!
//! ```text
//! bytes --html::parse--> Dom --css::collect--> Sheet
//!                         |                     |
//!                         +--css::compute-----> Styles
//!                         |                     |
//!                         +--layout::build----> FragList  (flat display list)
//!                                               |
//!                                               +--paint::draw--> Screen
//! ```
//!
//! Everything lives in fixed-size arenas declared here so the whole engine can
//! run on the `no_std`, allocator-free userland. Stage boundaries are
//! `u16` indices into those arenas, never pointers.
//!
//! This module owns every shared type. `html`, `css`, `layout`, `paint` and
//! `image` implement the stage functions and must not re-declare these types.

pub mod cookies;
pub mod css;
pub mod engine;
pub mod forms;
pub mod html;
pub mod image;
pub mod js;
pub mod layout;
pub mod nav;
pub mod paint;

use crate::draw::Screen;

// ---------------------------------------------------------------------------
// Capacities
// ---------------------------------------------------------------------------

/// DOM nodes (elements + text runs). One big page is ~2?? thousand nodes.
pub const MAX_NODES: usize = 32768;
/// Interned document text (tag text, attribute values, `<style>` bodies).
pub const TEXT_CAP: usize = 1024 * 1024;
/// Stylesheet rules after parsing.
pub const MAX_RULES: usize = 4096;
/// Declarations per rule (anything past this is dropped).
pub const RULE_DECLS: usize = 8;
/// Display-list fragments produced by layout.
pub const MAX_FRAGS: usize = 32768;
/// Decoded images kept per page.
pub const MAX_IMAGES: usize = 32;
/// Shared decoded-pixel arena, in pixels (8 MiB of RGBX). Debian's front
/// page alone carries several 1024x576 photographs; a 512 Ki px arena dropped
/// every one of them and left blank boxes in the article body, so the arena is
/// sized for three or four full-width photos.
pub const MAX_IMG_PX: usize = 4 * 1024 * 1024;

/// "No node" / "no entry" sentinel.
/// Sentinel fragment image key meaning "this image is deliberately not drawn"
/// (an SVG, which this engine cannot decode).  The painter skips it instead of
/// painting the missing-image placeholder.  Image keys are `u16` and the store
/// holds at most `MAX_IMAGES` entries, so `u16::MAX` cannot collide.
pub const IMG_HIDDEN: u16 = 0xFFFF;

pub const NIL: u16 = 0xFFFF;

// ---------------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------------

/// A view into `TextArena::buf`. `off + len` is always inside the buffer.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Str {
    pub off: u32,
    pub len: u32,
}

impl Str {
    pub const EMPTY: Str = Str { off: 0, len: 0 };
    pub fn is_empty(self) -> bool {
        self.len == 0
    }
}

#[derive(Clone, Copy)]
pub struct TextArena {
    pub buf: [u8; TEXT_CAP],
    pub len: usize,
}

impl TextArena {
    pub const fn new() -> Self {
        TextArena {
            buf: [0u8; TEXT_CAP],
            len: 0,
        }
    }

    /// Copy `bytes` into the arena and return a handle. Returns `Str::EMPTY`
    /// when the arena is full.
    pub fn intern(&mut self, bytes: &[u8]) -> Str {
        if bytes.is_empty() {
            return Str::EMPTY;
        }
        if self.len + bytes.len() > TEXT_CAP {
            return Str::EMPTY;
        }
        let off = self.len;
        self.buf[off..off + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Str {
            off: off as u32,
            len: bytes.len() as u32,
        }
    }

    pub fn bytes(&self, s: Str) -> &[u8] {
        let off = s.off as usize;
        let len = s.len as usize;
        if off > TEXT_CAP || off + len > TEXT_CAP || off + len > self.len {
            return &[];
        }
        &self.buf[off..off + len]
    }

    /// Lossy UTF-8 view: invalid sequences become an empty string.
    pub fn str(&self, s: Str) -> &str {
        core::str::from_utf8(self.bytes(s)).unwrap_or("")
    }

    pub fn eq_ignore_case(&self, s: Str, ascii: &[u8]) -> bool {
        let b = self.bytes(s);
        b.len() == ascii.len() && b.eq_ignore_ascii_case(ascii)
    }
}

// ---------------------------------------------------------------------------
// DOM
// ---------------------------------------------------------------------------

/// The tag vocabulary the layout engine understands. Anything else is
/// [`Tag::Other`] and treated as a generic inline element.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    Document,
    Html,
    Head,
    Body,
    Title,
    Meta,
    Link,
    Style,
    Script,
    None,
    Div,
    Span,
    P,
    A,
    H1,
    H2,
    H3,
    H4,
    H5,
    H6,
    Ul,
    Ol,
    Li,
    Dl,
    Dt,
    Dd,
    Pre,
    Code,
    Blockquote,
    Hr,
    Br,
    Img,
    Strong,
    B,
    Em,
    I,
    U,
    S,
    Small,
    Big,
    Mark,
    Sub,
    Sup,
    Nav,
    Header,
    Footer,
    Main,
    Section,
    Article,
    Aside,
    Figure,
    Figcaption,
    Form,
    Input,
    Button,
    Textarea,
    Select,
    Option,
    Optgroup,
    Label,
    Template,
    Table,
    Thead,
    Tbody,
    Tfoot,
    Caption,
    Tr,
    Td,
    Th,
    Center,
    Font,
    Video,
    Audio,
    Iframe,
    Canvas,
    Svg,
    Details,
    Summary,
    Other,
}

impl Tag {
    /// Lower-case tag name; `Other` returns `None`.
    pub fn name(self) -> Option<&'static str> {
        Some(match self {
            Tag::Document => "#document",
            Tag::Html => "html",
            Tag::Head => "head",
            Tag::Body => "body",
            Tag::Title => "title",
            Tag::Meta => "meta",
            Tag::Link => "link",
            Tag::Style => "style",
            Tag::Script => "script",
            Tag::None => "noscript",
            Tag::Div => "div",
            Tag::Span => "span",
            Tag::P => "p",
            Tag::A => "a",
            Tag::H1 => "h1",
            Tag::H2 => "h2",
            Tag::H3 => "h3",
            Tag::H4 => "h4",
            Tag::H5 => "h5",
            Tag::H6 => "h6",
            Tag::Ul => "ul",
            Tag::Ol => "ol",
            Tag::Li => "li",
            Tag::Dl => "dl",
            Tag::Dt => "dt",
            Tag::Dd => "dd",
            Tag::Pre => "pre",
            Tag::Code => "code",
            Tag::Blockquote => "blockquote",
            Tag::Hr => "hr",
            Tag::Br => "br",
            Tag::Img => "img",
            Tag::Strong => "strong",
            Tag::B => "b",
            Tag::Em => "em",
            Tag::I => "i",
            Tag::U => "u",
            Tag::S => "s",
            Tag::Small => "small",
            Tag::Big => "big",
            Tag::Mark => "mark",
            Tag::Sub => "sub",
            Tag::Sup => "sup",
            Tag::Nav => "nav",
            Tag::Header => "header",
            Tag::Footer => "footer",
            Tag::Main => "main",
            Tag::Section => "section",
            Tag::Article => "article",
            Tag::Aside => "aside",
            Tag::Figure => "figure",
            Tag::Figcaption => "figcaption",
            Tag::Form => "form",
            Tag::Input => "input",
            Tag::Button => "button",
            Tag::Textarea => "textarea",
            Tag::Select => "select",
            Tag::Option => "option",
            Tag::Optgroup => "optgroup",
            Tag::Template => "template",
            Tag::Tfoot => "tfoot",
            Tag::Caption => "caption",
            Tag::Label => "label",
            Tag::Table => "table",
            Tag::Thead => "thead",
            Tag::Tbody => "tbody",
            Tag::Tr => "tr",
            Tag::Td => "td",
            Tag::Th => "th",
            Tag::Center => "center",
            Tag::Font => "font",
            Tag::Video => "video",
            Tag::Audio => "audio",
            Tag::Iframe => "iframe",
            Tag::Canvas => "canvas",
            Tag::Svg => "svg",
            Tag::Details => "details",
            Tag::Summary => "summary",
            Tag::Other => return None,
        })
    }

    /// Parse a lower-case tag name.
    pub fn parse(name: &[u8]) -> Tag {
        // Names longer than 10 bytes are never any of ours except `blockquote`
        // and `figcaption`, so compare with a table.
        let n = name.len();
        if n == 0 || n > 10 {
            return Tag::Other;
        }
        // Lower-case ASCII into a fixed buffer for comparison.
        let mut buf = [0u8; 10];
        buf[..n].copy_from_slice(name);
        for b in &mut buf[..n] {
            if b.is_ascii_uppercase() {
                *b += 32;
            }
        }
        let s = &buf[..n];
        match s {
            b"html" => Tag::Html,
            b"head" => Tag::Head,
            b"body" => Tag::Body,
            b"title" => Tag::Title,
            b"meta" => Tag::Meta,
            b"link" => Tag::Link,
            b"style" => Tag::Style,
            b"script" => Tag::Script,
            b"noscript" => Tag::None,
            b"div" => Tag::Div,
            b"span" => Tag::Span,
            b"p" => Tag::P,
            b"a" => Tag::A,
            b"h1" => Tag::H1,
            b"h2" => Tag::H2,
            b"h3" => Tag::H3,
            b"h4" => Tag::H4,
            b"h5" => Tag::H5,
            b"h6" => Tag::H6,
            b"ul" => Tag::Ul,
            b"ol" => Tag::Ol,
            b"li" => Tag::Li,
            b"dl" => Tag::Dl,
            b"dt" => Tag::Dt,
            b"dd" => Tag::Dd,
            b"pre" => Tag::Pre,
            b"code" => Tag::Code,
            b"blockquote" => Tag::Blockquote,
            b"hr" => Tag::Hr,
            b"br" => Tag::Br,
            b"img" => Tag::Img,
            b"strong" => Tag::Strong,
            b"b" => Tag::B,
            b"em" => Tag::Em,
            b"i" => Tag::I,
            b"u" => Tag::U,
            b"s" => Tag::S,
            b"small" => Tag::Small,
            b"big" => Tag::Big,
            b"mark" => Tag::Mark,
            b"sub" => Tag::Sub,
            b"sup" => Tag::Sup,
            b"nav" => Tag::Nav,
            b"header" => Tag::Header,
            b"footer" => Tag::Footer,
            b"main" => Tag::Main,
            b"section" => Tag::Section,
            b"article" => Tag::Article,
            b"aside" => Tag::Aside,
            b"figure" => Tag::Figure,
            b"figcaption" => Tag::Figcaption,
            b"form" => Tag::Form,
            b"input" => Tag::Input,
            b"button" => Tag::Button,
            b"textarea" => Tag::Textarea,
            b"select" => Tag::Select,
            b"option" => Tag::Option,
            b"optgroup" => Tag::Optgroup,
            b"template" => Tag::Template,
            b"tfoot" => Tag::Tfoot,
            b"caption" => Tag::Caption,
            b"label" => Tag::Label,
            b"table" => Tag::Table,
            b"thead" => Tag::Thead,
            b"tbody" => Tag::Tbody,
            b"tr" => Tag::Tr,
            b"td" => Tag::Td,
            b"th" => Tag::Th,
            b"center" => Tag::Center,
            b"font" => Tag::Font,
            b"video" => Tag::Video,
            b"audio" => Tag::Audio,
            b"iframe" => Tag::Iframe,
            b"canvas" => Tag::Canvas,
            b"svg" => Tag::Svg,
            b"details" => Tag::Details,
            b"summary" => Tag::Summary,
            _ => Tag::Other,
        }
    }

    /// Default display for a tag, before any stylesheet is applied.
    pub fn default_display(self) -> Display {
        match self {
            Tag::Document | Tag::Html | Tag::Head | Tag::Title | Tag::Meta | Tag::Link
            | Tag::Style | Tag::Script | Tag::None => Display::None,
            Tag::Span | Tag::A | Tag::Img | Tag::Strong | Tag::B | Tag::Em | Tag::I | Tag::U
            | Tag::S | Tag::Small | Tag::Big | Tag::Mark | Tag::Sub | Tag::Sup | Tag::Code
            | Tag::Font | Tag::Label | Tag::Br | Tag::Input | Tag::Textarea | Tag::Select
            | Tag::Button => Display::Inline,
            Tag::Li => Display::ListItem,
            Tag::Td | Tag::Th => Display::TableCell,
            Tag::Tr => Display::TableRow,
            _ => Display::Block,
        }
    }
}

/// One element or text run.
#[derive(Clone, Copy)]
pub struct Node {
    pub tag: Tag,
    pub is_text: bool,
    pub parent: u16,
    pub first: u16,
    pub last: u16,
    pub next: u16,
    pub depth: u8,
    /// Text content for text nodes.
    pub text: Str,
    /// `id="??`.
    pub id: Str,
    /// `class="??` (raw, space separated).
    pub class: Str,
    /// `style="??` (inline declarations, parsed during the cascade).
    pub style: Str,
    pub href: Str,
    pub src: Str,
    pub alt: Str,
    pub name: Str,
    pub value: Str,
    pub kind: Str,
    /// `width` / `height` attributes in CSS px, 0 when absent.
    pub width: i16,
    pub height: i16,
    pub checked: bool,
    /// `<details open>`: the body is shown.  Set by the parser so layout can
    /// collapse a closed `<details>` down to its `<summary>`.
    pub open: bool,
    /// Presentational hints: legacy attributes such as `bgcolor`, `align`,
    /// `border`, `cellpadding`, `cellspacing` and percentage `width`/`height`.
    /// They enter the cascade below author rules, exactly like a browser.
    pub hint_bg: u32,
    pub hint_fg: u32,
    pub flags: u8,
    pub hint_align: u8,
    pub hint_w_pct: u8,
    pub hint_h_pct: u8,
    pub hint_pad: u8,
    pub hint_space: u8,
    pub hint_border: u8,
    /// Form control kind for `input`/`button`/`select`/`textarea`
    /// (`0` = not a control, otherwise a `CTL_*` value).
    pub ctl: u8,
    /// `<form method>`: 0 = GET, 1 = POST. `href` holds the form action.
    pub method: u8,
    /// `<td colspan>` / `<th colspan>`, already clamped to `1..=64`
    /// (`0` means "absent", treated as `1`).
    pub colspan: u8,
    /// `<td rowspan>` / `<th rowspan>`, already clamped to `1..=64`
    /// (`0` means "absent", treated as `1`; `rowspan=0` is normalised to `1`).
    pub rowspan: u8,
    /// `locator="..."` (site-builder grid placement): the raw attribute text,
    /// decoded and interned. `i` marks an implicit cell, `s` a cell the item
    /// occupies, and any other character skips one cell, so `i<span` makes an
    /// item span `1 + n` columns. The cascade turns it into `grid_col_start` /
    /// `grid_col_span`; empty when the attribute is absent.
    pub locator: Str,
}

/// `Node::flags`: `bgcolor` / `<font color>` / `border` were present.
pub const HINT_BG: u8 = 1 << 0;
pub const HINT_FG: u8 = 1 << 1;
pub const HINT_BORDER: u8 = 1 << 2;
pub const HINT_PAD: u8 = 1 << 3;
pub const HINT_SPACE: u8 = 1 << 4;

impl Node {
    pub const EMPTY: Node = Node {
        tag: Tag::Other,
        is_text: false,
        parent: NIL,
        first: NIL,
        last: NIL,
        next: NIL,
        depth: 0,
        text: Str::EMPTY,
        id: Str::EMPTY,
        class: Str::EMPTY,
        style: Str::EMPTY,
        href: Str::EMPTY,
        src: Str::EMPTY,
        alt: Str::EMPTY,
        name: Str::EMPTY,
        value: Str::EMPTY,
        kind: Str::EMPTY,
        width: 0,
        height: 0,
        checked: false,
        open: false,
        hint_bg: 0,
        hint_fg: 0,
        flags: 0,
        hint_align: 0,
        hint_w_pct: 0,
        hint_h_pct: 0,
        hint_pad: 0,
        hint_space: 0,
        hint_border: 0,
        ctl: 0,
        method: 0,
        colspan: 0,
        rowspan: 0,
        locator: Str::EMPTY,
    };

    pub fn is_element(&self) -> bool {
        !self.is_text
    }
}

pub struct Dom {
    pub nodes: [Node; MAX_NODES],
    pub count: usize,
    pub text: TextArena,
    pub root: u16,
}

impl Dom {
    pub const EMPTY: Dom = Dom {
        nodes: [Node::EMPTY; MAX_NODES],
        count: 0,
        text: TextArena::new(),
        root: NIL,
    };

    pub fn new() -> Self {
        Dom {
            nodes: [Node::EMPTY; MAX_NODES],
            count: 0,
            text: TextArena::new(),
            root: NIL,
        }
    }

    /// Allocate a node. Returns `NIL` when the arena is exhausted.
    pub fn alloc(&mut self, tag: Tag, is_text: bool) -> u16 {
        if self.count >= MAX_NODES {
            return NIL;
        }
        let id = self.count as u16;
        self.count += 1;
        let mut node = Node::EMPTY;
        node.tag = tag;
        node.is_text = is_text;
        self.nodes[id as usize] = node;
        id
    }

    pub fn clear(&mut self) {
        self.count = 0;
        self.text.len = 0;
        self.root = NIL;
    }

    pub fn reset(&mut self) {
        self.clear();
    }

    pub fn node(&self, id: u16) -> &Node {
        if (id as usize) < MAX_NODES {
            &self.nodes[id as usize]
        } else {
            &Node::EMPTY
        }
    }

    pub fn node_mut(&mut self, id: u16) -> &mut Node {
        if (id as usize) < MAX_NODES {
            &mut self.nodes[id as usize]
        } else {
            // Reuse slot 0 as a scratch node for out-of-range ids. Callers never
            // pass NIL after checking, so this only keeps the borrow checker
            // happy on pathological input.
            &mut self.nodes[0]
        }
    }

    pub fn append(&mut self, parent: u16, child: u16) {
        if parent == NIL || child == NIL || (parent as usize) >= MAX_NODES || (child as usize) >= MAX_NODES
        {
            return;
        }
        let depth = self.nodes[parent as usize].depth.saturating_add(1);
        self.nodes[child as usize].parent = parent;
        self.nodes[child as usize].depth = depth;
        let last = self.nodes[parent as usize].last;
        if last == NIL {
            self.nodes[parent as usize].first = child;
        } else {
            self.nodes[last as usize].next = child;
        }
        self.nodes[parent as usize].last = child;
    }

    pub fn intern(&mut self, bytes: &[u8]) -> Str {
        self.text.intern(bytes)
    }

    pub fn str(&self, s: Str) -> &str {
        self.text.str(s)
    }

    pub fn bytes(&self, s: Str) -> &[u8] {
        self.text.bytes(s)
    }

    /// Find `s` inside `hay` (ASCII case-insensitive).
    pub fn attr_contains(&self, hay: Str, needle: &[u8]) -> bool {
        let b = self.text.bytes(hay);
        if needle.is_empty() || b.len() < needle.len() {
            return false;
        }
        b.windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
    }

    /// Next node in document (pre-order) order; `NIL` after the last node.
    pub fn next_in_tree(&self, id: u16) -> u16 {
        if id == NIL || (id as usize) >= self.count {
            return NIL;
        }
        let first = self.nodes[id as usize].first;
        if first != NIL && (first as usize) < self.count {
            return first;
        }
        let mut cur = id;
        let mut steps = 0usize;
        while steps < MAX_NODES {
            steps += 1;
            let node = &self.nodes[cur as usize];
            if node.next != NIL && (node.next as usize) < self.count {
                return node.next;
            }
            if node.parent == NIL || (node.parent as usize) >= self.count {
                return NIL;
            }
            cur = node.parent;
        }
        NIL
    }

    /// First descendant (depth-first) with `tag`, including `from`.
    pub fn find(&self, from: u16, tag: Tag) -> u16 {
        let mut stack = [NIL; 64];
        let mut sp = 0usize;
        if from != NIL {
            stack[0] = from;
            sp = 1;
        }
        let mut steps = 0usize;
        while sp > 0 && steps < MAX_NODES {
            steps += 1;
            sp -= 1;
            let id = stack[sp];
            if id == NIL || (id as usize) >= self.count {
                continue;
            }
            if self.nodes[id as usize].tag == tag {
                return id;
            }
            // Push children (reverse order is unnecessary; any match is fine).
            let mut c = self.nodes[id as usize].first;
            while c != NIL && sp < stack.len() {
                stack[sp] = c;
                sp += 1;
                c = self.nodes[c as usize].next;
            }
        }
        NIL
    }
}

// ---------------------------------------------------------------------------
// Style
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Display {
    #[default]
    None,
    Block,
    Inline,
    InlineBlock,
    ListItem,
    TableRow,
    TableCell,
    /// Grid container. The engine implements a deliberately small subset:
    /// `grid-template-columns` with px/%/auto/fr tracks, in-order placement and
    /// row gaps. Anything else falls back to block flow, which is what the
    /// engine did before grid existed, so an unsupported grid degrades rather
    /// than vanishes.
    Grid,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum WhiteSpace {
    #[default]
    Normal,
    Pre,
    NoWrap,
    /// pre-line: collapse runs of spaces and tabs, but keep \n as a
    /// forced line break.
    PreLine,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Edges {
    pub t: i16,
    pub r: i16,
    pub b: i16,
    pub l: i16,
}

impl Edges {
    pub const ZERO: Edges = Edges {
        t: 0,
        r: 0,
        b: 0,
        l: 0,
    };
    pub fn all(v: i16) -> Edges {
        Edges {
            t: v,
            r: v,
            b: v,
            l: v,
        }
    }
}

/// Computed (and inherited where it matters) style for one node.
#[derive(Clone, Copy)]
pub struct Style {
    pub display: Display,
    pub color: u32,
    /// Background colour, valid when `bg_alpha != 0`.
    pub bg: u32,
    pub bg_alpha: u8,
    pub font_size: i16,
    pub line_height: i16,
    /// Font family classification for the painter: 0 = the default serif UI
    /// atlas, 1 = sans-serif, 2 = monospace. There is one bitmap atlas per
    /// class, so the cascade only records the class of the first usable
    /// `font-family` candidate; a kind with no atlas falls back to 0.
    pub font_kind: u8,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub align: Align,
    pub white: WhiteSpace,
    pub margin: Edges,
    pub padding: Edges,
    /// `padding` declared as percentages: top/right/bottom/left in hundredths
    /// of the containing block WIDTH (CSS 2.1), 0 = not set.  Layout resolves
    /// these against the real width; a css.rs-only fix cannot, because the
    /// percentage is relative to a box it does not know yet.
    pub padding_pct: [i16; 4],
    pub border: Edges,
    pub border_color: u32,
    pub radius: i16,
    /// Enclosing `<a>` node, `NIL` when not a link.
    pub link: u16,
    /// List marker: 0 none, 1 disc, 2 decimal.
    pub list: u8,
    /// Extra left inset used for list item content (px).
    pub indent: i16,
    /// Explicit CSS width/height in px; 0 means auto. Percentages are
    /// resolved against the containing block by the layout pass.
    pub width: i16,
    pub height: i16,
    /// CSS `max-width` in px; 0 = none.
    pub max_width: i16,
    /// CSS `max-width` as a percentage of the containing block (0 = none).
    /// A percentage can never come back once it has been collapsed to px, so
    /// it lives in its own channel; layout resolves it per containing block.
    pub max_width_pct: u8,
    /// CSS `min-width` in px; 0 = none.
    pub min_width: i16,
    /// CSS `max-height` in px (0 = none) or as a percentage (0 = none). The
    /// header icons on paulgraham.com are literally
    /// `max-width:25px;max-height:30px`, so a px height cap matters as much as
    /// the width one.
    pub max_height: i16,
    pub max_height_pct: u8,
    /// CSS `float`: 0 = none, 1 = left, 2 = right. A floated box is placed at
    /// the edge of the line it starts in and the following inline content wraps
    /// beside it for its height.
    pub float: u8,
    /// Box auto margins: bit0 = margin-left auto, bit1 = margin-right auto.
    pub margin_auto: u8,
    /// CSS `position`: 0 = static, 1 = relative, 2 = absolute, 3 = fixed,
    /// 4 = sticky. Out-of-flow positions do not advance the parent's flow.
    pub position: u8,
    /// Offsets: [top, right, bottom, left] in CSS px. A side is auto when its
    /// bit is set in `inset_auto`; a side is a percentage of the containing
    /// block when its bit is set in `inset_pct` (layout resolves those).
    pub inset: [i16; 4],
    pub inset_pct: u8,
    pub inset_auto: u8,
    /// `width` / `height` given as a percentage of the containing block,
    /// 0 when the size is not percentage based.
    pub width_pct: i16,
    pub height_pct: i16,
    /// `true` while the text colour is still the user agent default, i.e. no
    /// rule, inline declaration or presentational attribute picked one. The
    /// cascade turns such a colour into black or white depending on the
    /// background it ends up on.
    pub color_auto: bool,
    /// `true` when real browsers would not paint this node: `visibility:
    /// hidden|collapse`, `opacity: 0`, a large percentage translate, a
    /// far off-screen `left`/`right`/`text-indent`, or the `hidden` /
    /// `aria-hidden="true"` attributes. The cascade also forces `display` to
    /// `Display::None` for such a node, so descendants inherit invisibility.
    pub hidden: bool,
    /// Computed `pointer-events`: 0 = auto, 1 = none, 2 = all. Inherited by
    /// descendants (a `none` ancestor disables the whole subtree); a child
    /// declaring `auto` does not re-enable itself.
    pub pointer: u8,
    /// Inert `cursor` id (0 = auto). Nothing paints a cursor in this engine;
    /// the cascade keeps the value so author declarations stay faithful.
    pub cursor: u8,
    /// Baseline shift for `vertical-align`, in hundredths of the
    /// element's own font size; positive moves the baseline DOWN
    /// (`<sub>` = +35, `<sup>` = -35).
    pub valign: i8,
    /// `display: flex` container: 0 = not a flex container, 1 = row,
    /// 2 = column. Only the row case changes layout (children flow
    /// inline and wrap like inline-block boxes); column is normal flow.
    pub flex: u8,
    /// `justify-content` on a row container: 0 = start, 1 = centre,
    /// 2 = end. Ignored elsewhere.
    pub justify: u8,
    /// `gap` between the children of a row flex container, in px (0 = none).
    /// The shorthand's two values collapse to the larger one.
    pub gap: i16,
    /// `aspect-ratio` as width/height * 100 (0 = none).
    pub aspect: i16,
    /// `text-transform`: 0 none, 1 upper, 2 lower, 3 capitalize.
    pub transform: u8,
    /// `overflow-x` / `overflow-y`: 0 visible, 1 hidden, 2 scroll, 3 auto.
    pub overflow_x: u8,
    pub overflow_y: u8,
    /// `flex-wrap`: 0 nowrap, 1 wrap, 2 wrap-reverse.
    pub flex_wrap: u8,
    /// `order` (advisory; only the row flex path consults it).
    pub order: i16,
    /// `flex-grow` as a factor times 100 (0 = never grows, 100 = grow 1).
    pub flex_grow: u8,
    /// `flex-shrink` as a factor times 100 (default 100 = shrink 1).
    pub flex_shrink: u8,
    /// `flex-basis` in px; 0 means `auto` (use the item's own width).
    pub flex_basis: i16,
    /// `background-image: url(...)` and mask sources, as arena strings.
    /// `mask_flags` bit0 = a mask image is set, bit1 = paint it tinted with
    /// the node's `bg` colour (the `mask-image` + `background-color` icon
    /// idiom), bit2 = the source is a `data:` URI.
    pub bg_img: Str,
    pub mask_img: Str,
    pub mask_flags: u8,
    /// `grid-template-columns`, kept as the raw declared value text so the
    /// layout pass can parse tracks without another cascade slot per track.
    /// Empty means "one column" (the grid falls back to block flow anyway).
    pub grid_cols: Str,
    /// `grid-template-rows` handle and `row-gap` packed into one `u16` so the
    /// per-node Style does not grow: low byte = 1-based index into css.rs'
    /// grid text table (0 = no explicit row template), high byte = row gap
    /// code (0 = unset, n = n-1 px, so 0..254 px; rows then fall back to
    /// `gap`). Layout parses the row tracks; `gap_row_px` decodes the gap.
    pub grid_rows: u16,
    /// Column span for grid items (`grid-column: span N`); 0 = auto (one
    /// track), clamped to 1..=MAX_GRID_TRACKS by the layout pass. Kept as a
    /// plain number rather than the raw declaration so layout never re-parses
    /// text, and read defensively so 0 behaves exactly like today.
    pub grid_col_span: u8,
    /// Zero-based track a grid item starts at when its `locator` skips cells
    /// (`0` = the cursor's current track). Read by the grid layout pass; a
    /// start at or past the track count starts a new row.
    pub grid_col_start: u8,
    /// `grid-area: <name>` on a grid item. The layout pass resolves it against
    /// the container's `grid_areas`, which is how modern pages place their
    /// header/sidebar/article (`grid-template-areas`).
    pub grid_area: Str,
    /// `grid-template-areas` on a grid container, kept as the raw declared
    /// text (quoted rows). Empty means no named areas. The layout pass parses
    /// it so the cascade stays a value copier.
    pub grid_areas: Str,
    /// `grid-row: <start> / <end>` line numbers: 0 = auto, >0 counts from the
    /// start line, <0 from the end line (-1 = last line).
    pub grid_row_line: i16,
    pub grid_row_line_end: i16,
    /// `grid-column: <start> / <end>` line numbers, same encoding. Kept apart
    /// from `grid_col_start`, which is the `locator` skip cursor.
    pub grid_col_line: i16,
    pub grid_col_line_end: i16,
    /// `box-sizing`: 0 content-box, 1 border-box.
    pub box_sizing: u8,
    /// `clear`: 0 none, 1 left, 2 right, 3 both.
    pub clear: u8,
    /// `align-items` on a container: 0 stretch, 1 flex-start, 2 center,
    /// 3 flex-end, 4 baseline.
    pub align_items: u8,
    /// `overflow-wrap`/`word-break`: 0 normal, 1 break-all,
    /// 2 break-word/anywhere.
    pub word_break: u8,
    /// `text-overflow`: 0 clip, 1 ellipsis. Only meaningful together with
    /// `white-space: nowrap` and a clipping `overflow`.
    pub text_overflow: u8,
    /// `box-shadow` declared value text (several comma-separated shadows,
    /// `inset` and colour included), kept as an arena string because the
    /// painter parses it; empty = no shadow.
    pub box_shadow: Str,
    /// `z-index`: 0 for `auto` and `z-index: 0` (the two paint in the same
    /// order), negative paints before the zero level, positive after it.
    pub z_index: i16,
    /// `background-size` / `background-position` / `background-repeat`, joined
    /// as `<size>;<position>;<repeat>` with an empty part meaning "unset".
    /// One string instead of three fields keeps the cascade slot count down;
    /// the painter splits it on `;`.
    pub bg_spec: Str,
    /// `content` for a generated `::before`/`::after` box, resolved as text
    /// by `css::pseudo_style` (never stored on the element itself). Empty
    /// means no generated box.
    pub content: Str,
    /// `border-spacing` in px, collapsed to the larger of the two values
    /// (0 = none); only meaningful for `border-collapse: separate` tables.
    pub border_spacing: i16,
    /// `table-layout`: 0 = auto, 1 = fixed (use the first row's declared
    /// cell widths, then split the remainder equally).
    pub table_layout: u8,
    /// `vertical-align` keyword: 0 = baseline, 1 = top, 2 = middle,
    /// 3 = bottom. Lengths and `sub`/`super` keep using `valign`.
    pub valign_kw: u8,
    /// `object-fit` for replaced content (an `<img>` inside its box):
    /// 0 = fill, 1 = contain, 2 = cover, 3 = none, 4 = scale-down.
    ///
    /// The default is 1 (`contain`) rather than the CSS `fill` on purpose:
    /// every image the browser has ever painted was fitted with the aspect
    /// kept, and switching the default to `fill` would stretch every photo on
    /// the web. An explicit `object-fit: fill` still gets the spec behaviour.
    pub object_fit: u8,
    /// `object-position` as `<x>;<y>`, each part either a percentage
    /// (hundredths, `5000` = 50 %) or `l|r|c|t|b`; empty means center.
    /// Split by the painter, same trick as `bg_spec`.
    pub object_pos: Str,
    /// `opacity` as 0..=255 (255 = fully opaque). Multiplies into the painted
    /// alpha of the whole subtree; `0` is already handled earlier by
    /// `css::parse_hide`.
    pub opacity: u8,
    /// `text-decoration-line` bits for the decorations `underline` cannot
    /// express, packed down from the parser's 1 = underline / 2 = overline /
    /// 4 = line-through mask by `css::parse_text_decoration`: bit 0 = overline
    /// (1), bit 1 = line-through (2). The underline keeps its own
    /// `underline` flag, so it is not repeated here.
    pub deco: u8,
    /// `text-decoration-color`; 0 means "same as the text colour".
    pub deco_color: u32,
    /// CSS transition target properties as bit flags: 1 `opacity`, 2 `color`,
    /// 4 `background-color`, 8 `border-color` (0 = no transition declared).
    pub transition_mask: u8,
    /// `transition-duration` in milliseconds.
    pub transition_ms: u16,
    /// `transition-delay` in milliseconds.
    pub transition_delay: u16,
    /// `transition-timing-function`: 0 linear, 1 ease, 2 ease-in, 3 ease-out,
    /// 4 ease-in-out, 5 `cubic-bezier(...)` (control points looked up through
    /// [`Style::transition_bez`]).
    pub transition_ease: u8,
    /// 1-based index into the stylesheet's `cubic-bezier(...)` table (0 = no
    /// curve). Stored as an index rather than four numbers to keep [`Style`]
    /// one byte larger instead of eight: it costs 32 KiB per 4096 nodes, and
    /// the node table is the largest fixed allocation in the engine. CSS lets
    /// the y coordinates leave 0..1 (an overshooting curve); only x must stay
    /// inside it. Meaningful only when `transition_ease == 5`.
    pub transition_bez: u8,
    /// `transform` raw declaration text (e.g. `translate(4px, 2px) rotate(3deg)`).
    /// The painter parses it into a 2x3 matrix; empty means identity. Only the
    /// `translate`/`scale`/`rotate` families are understood, and anything the
    /// parser cannot read falls back to identity, never to a wrong matrix.
    pub tf: Str,
    /// `transform-origin` raw text, one or two values (keyword, percentage or
    /// px); empty means the CSS default `50% 50%`.
    pub tf_origin: Str,
}

impl Style {
    pub const EMPTY: Style = Style {
        display: Display::None,
        color: 0x00ff_ffff,
        bg: 0,
        bg_alpha: 0,
        font_size: 16,
        line_height: 0,
        font_kind: 0,
        bold: false,
        italic: false,
        underline: false,
        align: Align::Left,
        white: WhiteSpace::Normal,
        margin: Edges::ZERO,
        padding: Edges::ZERO,
        // Percentage padding, in hundredths of the containing block width
        // (0 = not set).  Layout resolves it per box; css.rs only fills it.
        padding_pct: [0; 4],
        border: Edges::ZERO,
        border_color: 0,
        radius: 0,
        link: NIL,
        list: 0,
        indent: 0,
        width: 0,
        height: 0,
        max_width: 0,
        max_width_pct: 0,
        min_width: 0,
        max_height: 0,
        max_height_pct: 0,
        float: 0,
        margin_auto: 0,
        position: 0,
        inset: [0; 4],
        inset_pct: 0,
        inset_auto: 0b1111,
        width_pct: 0,
        height_pct: 0,
        color_auto: true,
        hidden: false,
        pointer: 0,
        cursor: 0,
        valign: 0,
        flex: 0,
        justify: 0,
        gap: 0,
        aspect: 0,
        transform: 0,
        overflow_x: 0,
        overflow_y: 0,
        flex_wrap: 0,
        order: 0,
        flex_grow: 0,
        flex_shrink: 100,
        flex_basis: 0,
        bg_img: Str::EMPTY,
        mask_img: Str::EMPTY,
        mask_flags: 0,
        grid_cols: Str::EMPTY,
        grid_rows: 0,
        grid_col_span: 0,
        grid_col_start: 0,
        grid_area: Str::EMPTY,
        grid_areas: Str::EMPTY,
        grid_row_line: 0,
        grid_row_line_end: 0,
        grid_col_line: 0,
        grid_col_line_end: 0,
        box_sizing: 0,
        clear: 0,
        align_items: 0,
        word_break: 0,
        text_overflow: 0,
        box_shadow: Str::EMPTY,
        z_index: 0,
        bg_spec: Str::EMPTY,
        content: Str::EMPTY,
        border_spacing: 0,
        table_layout: 0,
        valign_kw: 0,
        object_fit: 1,
        object_pos: Str::EMPTY,
        opacity: 255,
        deco: 0,
        deco_color: 0,
        transition_mask: 0,
        transition_ms: 0,
        transition_delay: 0,
        transition_ease: 0,
        transition_bez: 0,
        tf: Str::EMPTY,
        tf_origin: Str::EMPTY,
    };

    /// Line box height in CSS px.
    ///
    /// `line_height` holds a percentage of the element's own font size since
    /// the cascade was fixed (0 = `normal`), so this converts it to pixels and
    /// floors at the same 1.4em that `layout::line_h` uses ??keep the two in
    /// step or text spacing will disagree between measurement and paint.
    pub fn line_px(&self) -> i32 {
        if self.line_height > 0 {
            let px = (self.font_size as i32 * self.line_height as i32) / 100;
            let floor = (self.font_size as i32 * 14) / 10;
            if px > floor {
                px
            } else {
                floor
            }
        } else {
            (self.font_size as i32 * 14) / 10
        }
    }
}

/// CSS pixel width of the engine's content viewport.
///
/// The framebuffer is 480x800 and the browser chrome takes the rest, so the
/// page is laid out at 440x504 CSS px. These are the *defaults* only: the
/// engine reports its real content box through [`Styles::window_w`] and
/// [`Styles::window_h`] when it calls back into the cascade, and every
/// viewport-relative unit (`vw`, `vh`, `vmin`, `vmax`) plus the `@media`
/// width features resolve against those values.
pub const CSS_CONTENT_WIDTH: i32 = 440;

/// CSS pixel height of the engine's content viewport (see
/// [`CSS_CONTENT_WIDTH`]).
pub const CSS_CONTENT_HEIGHT: i32 = 504;

#[derive(Clone, Copy)]
pub struct Styles {
    pub items: [Style; MAX_NODES],
    /// Width of the content viewport in CSS px at the time this style set was
    /// computed. Defaults to [`CSS_CONTENT_WIDTH`]; the engine overwrites it
    /// with its real content box so `vw`/`vh`, `vmin`/`vmax` and `@media`
    /// width features follow the device instead of a magic number.
    pub window_w: i32,
    /// Height of the content viewport in CSS px (see [`Styles::window_w`]).
    pub window_h: i32,
}

impl Styles {
    pub const EMPTY: Styles = Styles {
        items: [Style::EMPTY; MAX_NODES],
        window_w: CSS_CONTENT_WIDTH,
        window_h: CSS_CONTENT_HEIGHT,
    };

    pub fn new() -> Self {
        Styles {
            items: [Style::EMPTY; MAX_NODES],
            window_w: CSS_CONTENT_WIDTH,
            window_h: CSS_CONTENT_HEIGHT,
        }
    }
    pub fn get(&self, node: u16) -> Style {
        if (node as usize) < MAX_NODES {
            self.items[node as usize]
        } else {
            Style::EMPTY
        }
    }
    pub fn set(&mut self, node: u16, s: Style) {
        if (node as usize) < MAX_NODES {
            self.items[node as usize] = s;
        }
    }
}

// ---------------------------------------------------------------------------
// Stylesheet
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Prop {
    Unknown,
    Color,
    BgColor,
    FontSize,
    FontWeight,
    FontStyle,
    TextDecoration,
    TextAlign,
    Display,
    Margin,
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    Padding,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    Border,
    BorderWidth,
    BorderColor,
    BorderRadius,
    LineHeight,
    WhiteSpace,
    ListStyle,
    /// Box sizing hints. `Px` or `Pct`; `Val::None`/keyword `auto` clears.
    Width,
    Height,
    /// `max-width` / `min-width` (px); `0` or `Val::None` clears.
    MaxWidth,
    MinWidth,
    /// `position` and the four inset offsets (out-of-flow layout).
    Position,
    Top,
    Right,
    Bottom,
    Left,
    /// `max-height` (px, or a percentage of the containing block).
    MaxHeight,
    /// `float`: keyword `left` / `right`, anything else clears it.
    Float,
    /// `flex-direction`: `column` / `column-reverse` select the column
    /// mode, everything else the row mode. `display: flex` sets the row
    /// mode by itself; this only refines it.
    FlexDir,
    /// `justify-content`: `center` / `end` / `flex-end` / `right`.
    Justify,
    /// Per-side borders. The value carries the width and, when the shorthand
    /// spells one out, the colour: `border-bottom: 1px solid #ccc` only sets
    /// the bottom edge, leaving the other three alone.
    BorderTop,
    BorderRight,
    BorderBottom,
    BorderLeft,
    /// `background-image: url(...)`: the URL is interned in the text arena and
    /// carried through the cascade as an index into css.rs' image table.
    BgImage,
    /// `mask-image` / `-webkit-mask-image` (same encoding as `BgImage`).
    MaskImage,
    /// `gap` / `row-gap` / `column-gap` in px; a two-value list collapses to
    /// the larger value (the flex row path uses one spacing).
    Gap,
    /// `aspect-ratio` as width/height x 100.
    Aspect,
    /// `text-transform` keyword (0 none, 1 upper, 2 lower, 3 capitalize).
    TextTransform,
    /// `overflow-x` / `overflow-y` keyword (0 visible, 1 hidden, 2 scroll,
    /// 3 auto).
    OverflowX,
    OverflowY,
    /// `flex-wrap` keyword (0 nowrap, 1 wrap, 2 wrap-reverse).
    FlexWrap,
    /// `order`, advisory for the flex row path.
    Order,
    /// Painting-only background props: parsed and accepted so sheets are not
    /// reported as unsupported, handed to web-image through the DOM later.
    BgRepeat,
    BgPos,
    BgSize,
    /// `grid-template-columns`, kept as raw value text (index into css.rs' text
    /// table); layout parses the tracks.
    GridCols,
    /// `grid-column: span N` / `a / span n` span count (`0` = auto/absent).
    /// Explicit track starts go to `GridColStart`; kept as small integers so
    /// layout never re-parses the declaration text.
    GridColSpan,
    /// `grid-column-start` / the first component of `grid-column` (`N`), stored
    /// zero-based (`0` = auto).
    GridColStart,
    /// `box-sizing` keyword (0 content-box, 1 border-box).
    BoxSizing,
    /// `clear` keyword (0 none, 1 left, 2 right, 3 both).
    Clear,
    /// `align-items` keyword (0 stretch, 1 flex-start, 2 center, 3 flex-end,
    /// 4 baseline).
    AlignItems,
    /// `overflow-wrap`/`word-break` keyword (0 normal, 1 break-all,
    /// 2 break-word/anywhere).
    WordBreak,
    /// Accepted by the parser but not consumed by this engine yet (paint-only
    /// or unimplemented properties); keeps them out of the "unknown" audit
    /// bucket without inventing cascade state.
    NoOp,
    /// `z-index` as a signed stacking hint (paint order only).
    ZIndex,
    /// `text-overflow` (1 = ellipsis, 0 = clip/none).
    TextOverflow,
    /// `box-shadow`: raw declared text, index into css.rs' text table.
    BoxShadow,
    /// `flex-grow` as a factor times 100 (1 = grow 1).
    FlexGrow,
    /// `flex-shrink` as a factor times 100 (100 = shrink 1).
    FlexShrink,
    /// `flex-basis` in px for the main-axis base size (0 = auto).
    FlexBasis,
    /// `content` for a `::before`/`::after` box: index into css.rs' text
    /// table holding the literal string (empty for `content: ""`).
    Content,
    /// `border-spacing`: the larger of the two lengths in px (`0` = none).
    /// web-layout adds it between cells of a `separate` table.
    BorderSpacing,
    /// `table-layout: auto|fixed` -> `Style.table_layout`.
    TableLayout,
    /// `vertical-align` keyword -> `Style.valign_kw`; lengths and
    /// `sub`/`super` still use `Style.valign`.
    VAlignKw,
    /// `font-family`: the family class for the painter (`0` serif, `1` sans,
    /// `2` monospace). A value is `Val::Kw(class)`; unknown families resolve
    /// to `0` after walking every comma-separated candidate.
    FontFamily,
    /// `grid-template-areas`: raw quoted-rows text -> `Style.grid_areas`.
    /// A value is `Val::Str(off)`.
    GridAreas,
    /// `grid-area: <name>` -> `Style.grid_area` (`Val::Str`).
    GridArea,
    /// `grid-row: <start> / <end>` line numbers -> `Style.grid_row_line(_end)`,
    /// packed as `Val::Px(start * 256 + end_offset)` by the parser so the
    /// cascade needs one slot; the layout pass unpacks it.
    GridRowLines,
    /// `grid-column: <start> / <end>` line numbers -> `Style.grid_col_line(_end)`,
    /// same packing as `GridRowLines`.
    GridColLines,
    /// `object-fit: fill|contain|cover|none|scale-down` -> `Style.object_fit`
    /// (`Val::Kw`).
    ObjectFit,
    /// `object-position` -> `Style.object_pos` (`Val::Str` holding the raw
    /// declared text, in hundredths, the painter splits it).
    ObjectPos,
    /// `opacity` as `Val::Px(0..=255)` -> `Style.opacity`.
    Opacity,
    /// `text-decoration-color` as `Val::Color` -> `Style.deco_color`.
    DecoColor,
    /// `transition-property` -> `Style.transition_mask` (`Val::Px` bit mask).
    TransitionProperty,
    /// `transition-duration` -> `Style.transition_ms` (`Val::Px`, ms).
    TransitionDuration,
    /// `transition-timing-function` -> `Style.transition_ease` (`Val::Px`,
    /// 0 linear, 1 ease, 2 ease-in, 3 ease-out, 4 ease-in-out).
    TransitionTimingFunction,
    /// `transition-delay` -> `Style.transition_delay` (`Val::Px`, ms).
    TransitionDelay,
    /// `cubic-bezier(a,b,c,d)` control points -> `Style.transition_bez`.
    /// A value is `Val::Px(index)` into the parser's bezier table; it is only
    /// offered together with `Prop::TransitionTimingFunction`.
    TransitionBez,
    /// Static visual transform, parsed by the painter into a 2x3 matrix.
    Transform,
    /// Origin point for [`Prop::Transform`] (`transform-origin`).
    TransformOrigin,
    /// `grid-template-rows`, kept as raw text like [`Prop::GridCols`]
    /// (`Val::Px` = 1-based index into the grid text table, 0 = absent).
    GridRows,
    /// `row-gap` / the row component of `gap` -> the high byte of
    /// `Style.grid_rows` (`Val::Px`; 0 = unset so rows fall back to the
    /// column gap).
    GapRow,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Val {
    /// Absolute length in CSS px.
    Px(i16),
    /// Percentage of the containing block width (0..=10000 = 0..=100.0%).
    Pct(i16),
    /// Length in hundredths of the current element's font size (200 = 2em).
    Em(i16),
    /// Viewport width/height in hundredths (2500 = 25vw / 25vh).
    Vw(i16),
    Vh(i16),
    /// `vmin` / `vmax` in hundredths of the smaller / larger content-window
    /// side (2500 = 25vmin). Kept symbolic so a resize re-resolves them.
    Vmin(i16),
    Vmax(i16),
    /// Length in hundredths of the ROOT element's font size (200 = 2rem),
    /// resolved at cascade time so `html { font-size: 62.5% }` moves it.
    Rem(i16),
    Color(u32),
    /// Keyword, meaning depends on `Prop` (see `css::keyword`).
    Kw(u8),
    None,
}

#[derive(Clone, Copy)]
pub struct Decl {
    pub prop: Prop,
    pub val: Val,
    /// `!important`. The cascade must rank an important declaration above any
    /// normal one regardless of specificity or source order.
    pub important: bool,
}

impl Decl {
    pub const EMPTY: Decl = Decl {
        prop: Prop::Unknown,
        val: Val::None,
        important: false,
    };
}

/// A compound selector plus one optional combinator to its ancestor.
#[derive(Clone, Copy)]
pub struct Selector {
    /// Rightmost (subject) compound.
    pub tag: Tag,
    pub id: Str,
    pub classes: [Str; 6],
    pub nclass: u8,
    /// `true` for `a b` (descendant), `false` with `has_parent` for `a > b`.
    pub descendant: bool,
    pub has_parent: bool,
    /// Left ancestor compound for `a b` / `a > b`. An empty compound
    /// (`anc_tag == Tag::Other && anc_id empty && anc_nclass == 0`) matches
    /// any ancestor.
    pub anc_tag: Tag,
    pub anc_id: Str,
    pub anc_classes: [Str; 6],
    pub anc_nclass: u8,
    pub specificity: u16,
    /// Index+1 into the long-selector side table in `css.rs`; 0 = none.
    ///
    /// The fields above can hold the subject compound plus one adjacent
    /// compound only. Selectors with three or four compounds (common in real
    /// sheets, e.g. `.header .button span + span`) are stored in that side
    /// table so they can be matched exactly instead of being truncated to a
    /// broader selector. Long chains are skipped, never shortened.
    pub chain: u16,
    /// Generated-content selector suffix: 0 = none, 1 = `::before`,
    /// 2 = `::after`. A rule with one of these does not style the element
    /// itself, it styles the box generated before/after its children; the
    /// cascade only records which pseudo elements exist, and `css::pseudo_style`
    /// recomputes the one requested so `Styles` stays one entry per node.
    pub pseudo: u8,
}

impl Selector {
    pub const EMPTY: Selector = Selector {
        tag: Tag::Other,
        id: Str::EMPTY,
        classes: [Str::EMPTY; 6],
        nclass: 0,
        descendant: false,
        has_parent: false,
        anc_tag: Tag::Other,
        anc_id: Str::EMPTY,
        anc_classes: [Str::EMPTY; 6],
        anc_nclass: 0,
        specificity: 0,
        chain: 0,
        pseudo: 0,
    };
}

#[derive(Clone, Copy)]
pub struct Rule {
    pub sel: Selector,
    pub decls: [Decl; RULE_DECLS],
    pub ndecl: u8,
    /// Source order, used to break specificity ties.
    pub order: u16,
    /// `@media` prelude this rule is gated on, as raw text inside the sheet
    /// text arena; empty means the rule applies unconditionally. The cascade
    /// re-evaluates this against the real content window on every compute, so
    /// resizing the browser can flip a rule on or off without reparsing.
    pub media: Str,
}

impl Rule {
    pub const EMPTY: Rule = Rule {
        sel: Selector::EMPTY,
        decls: [Decl::EMPTY; RULE_DECLS],
        ndecl: 0,
        order: 0,
        media: Str::EMPTY,
    };
}

pub struct Sheet {
    pub rules: [Rule; MAX_RULES],
    pub count: usize,
}

impl Sheet {
    pub const EMPTY: Sheet = Sheet {
        rules: [Rule::EMPTY; MAX_RULES],
        count: 0,
    };

    pub fn new() -> Self {
        Sheet {
            rules: [Rule::EMPTY; MAX_RULES],
            count: 0,
        }
    }
    pub fn clear(&mut self) {
        self.count = 0;
    }
}

// ---------------------------------------------------------------------------
// Layout output
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const ZERO: Rect = Rect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FragKind {
    /// Background fill of a box (and its rounded border, if any).
    Bg,
    /// 1 px border ring, drawn on top of the background.
    Border,
    /// A run of text laid out on one line.
    Text,
    /// A decoded image.
    Image,
    /// `<hr>`.
    Hr,
    /// A list bullet or number, drawn just left of the content box.
    Marker,
    /// A form control: text field, button, checkbox, radio or select.
    ///
    /// `Frag.img` carries the control kind in its low byte (see `CTL_*`) plus
    /// `CTL_CHECKED` when a checkbox or radio is on, and `Frag.text` holds the
    /// value to display (or the button label).
    Field,
}

/// `Frag.img` low byte values for `FragKind::Field`.
pub const CTL_TEXT: u16 = 1;
pub const CTL_PASSWORD: u16 = 2;
pub const CTL_SUBMIT: u16 = 3;
pub const CTL_BUTTON: u16 = 4;
pub const CTL_CHECKBOX: u16 = 5;
pub const CTL_RADIO: u16 = 6;
pub const CTL_SELECT: u16 = 7;
pub const CTL_RESET: u16 = 8;
pub const CTL_TEXTAREA: u16 = 9;
pub const CTL_HIDDEN: u16 = 10;
/// Bit set in `Frag.img` when a checkbox or radio is checked.
pub const CTL_CHECKED: u16 = 1 << 8;

#[derive(Clone, Copy)]
pub struct Frag {
    pub rect: Rect,
    pub kind: FragKind,
    /// Node whose computed style applies (`NIL` for anonymous fragments).
    pub node: u16,
    pub text: Str,
    pub img: u16,
    /// 1 = first fragment of its line (used for underline / marker logic).
    pub line_start: bool,
}

impl Frag {
    pub const EMPTY: Frag = Frag {
        rect: Rect::ZERO,
        kind: FragKind::Bg,
        node: NIL,
        text: Str::EMPTY,
        img: NIL,
        line_start: false,
    };
}

pub struct FragList {
    pub items: [Frag; MAX_FRAGS],
    pub count: usize,
    /// Total document height in CSS px (may exceed the viewport).
    pub height: i32,
}

impl FragList {
    pub const EMPTY: FragList = FragList {
        items: [Frag::EMPTY; MAX_FRAGS],
        count: 0,
        height: 0,
    };

    pub fn new() -> Self {
        FragList {
            items: [Frag::EMPTY; MAX_FRAGS],
            count: 0,
            height: 0,
        }
    }
    pub fn clear(&mut self) {
        self.count = 0;
        self.height = 0;
    }
    pub fn push(&mut self, f: Frag) {
        if self.count < MAX_FRAGS {
            self.items[self.count] = f;
            self.count += 1;
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Viewport {
    pub width: i32,
    pub height: i32,
    pub scroll_y: i32,
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

/// One decoded image living in `ImageStore::px`.
#[derive(Clone, Copy)]
pub struct Image {
    /// Source URL as interned in the page arena.
    pub key: Str,
    /// Intrinsic size reported by the file, in CSS pixels. Layout uses this.
    pub w: i32,
    pub h: i32,
    /// Size of the decoded bitmap actually stored below, after any
    /// decode-time reduction. Sampling uses this, never `w`/`h`.
    pub src_w: i32,
    pub src_h: i32,
    /// Offset into `ImageStore::px`.
    pub off: u32,
    /// `0xRRGGBBAA`.
    pub px: u32,
}

impl Image {
    pub const EMPTY: Image = Image {
        key: Str::EMPTY,
        w: 0,
        h: 0,
        src_w: 0,
        src_h: 0,
        off: 0,
        px: 0,
    };
}

pub struct ImageStore {
    pub items: [Image; MAX_IMAGES],
    pub count: usize,
    pub px: [u32; MAX_IMG_PX],
    pub used: usize,
}

impl ImageStore {
    pub const EMPTY: ImageStore = ImageStore {
        items: [Image::EMPTY; MAX_IMAGES],
        count: 0,
        px: [0u32; MAX_IMG_PX],
        used: 0,
    };

    pub fn new() -> Self {
        ImageStore {
            items: [Image::EMPTY; MAX_IMAGES],
            count: 0,
            px: [0u32; MAX_IMG_PX],
            used: 0,
        }
    }
    pub fn clear(&mut self) {
        self.count = 0;
        self.used = 0;
    }
    pub fn get(&self, id: u16) -> Option<&Image> {
        if (id as usize) < self.count {
            Some(&self.items[id as usize])
        } else {
            None
        }
    }
    /// Reserve space for `w*h` pixels; `None` when the arena is full.
    pub fn alloc(&mut self, w: i32, h: i32) -> Option<(u16, u32)> {
        self.alloc_scaled(w, h, w, h)
    }

    /// Reserve `sw*sh` pixels for a bitmap that reports `w`x`h` as its
    /// intrinsic size. Decoders reduce large pictures before they reach the
    /// arena; layout still lays out the original size, sampling reads the
    /// bitmap, so the two pairs must never be conflated.
    pub fn alloc_scaled(&mut self, w: i32, h: i32, sw: i32, sh: i32) -> Option<(u16, u32)> {
        if w <= 0 || h <= 0 || sw <= 0 || sh <= 0 {
            return None;
        }
        let n = (sw as usize).checked_mul(sh as usize)?;
        if self.used + n > MAX_IMG_PX || self.count >= MAX_IMAGES {
            return None;
        }
        let off = self.used as u32;
        self.used += n;
        let id = self.count as u16;
        self.count += 1;
        self.items[id as usize] = Image {
            key: Str::EMPTY,
            w,
            h,
            src_w: sw,
            src_h: sh,
            off,
            px: n as u32,
        };
        Some((id, off))
    }
}

// ---------------------------------------------------------------------------
// Helpers shared by the stages
// ---------------------------------------------------------------------------

/// xterm-ish 16 colour palette indices used by `<font color>` / keywords.
pub fn named_color(name: &str) -> Option<u32> {
    let n = name.trim();
    Some(match n.as_bytes() {
        b"black" => 0x0000_0000,
        b"white" => 0x00ff_ffff,
        b"red" => 0x00cc_3333,
        b"green" => 0x0033_aa33,
        b"blue" => 0x0033_66cc,
        b"gray" | b"grey" => 0x0080_8080,
        b"silver" => 0x00c0_c0c0,
        b"maroon" => 0x0080_0000,
        b"olive" => 0x0080_8000,
        b"lime" => 0x0000_ff00,
        b"yellow" => 0x00ff_ff00,
        b"navy" => 0x0000_0080,
        b"teal" => 0x0000_8080,
        b"aqua" | b"cyan" => 0x0000_ffff,
        b"purple" => 0x0080_0080,
        b"fuchsia" | b"magenta" => 0x00ff_00ff,
        b"orange" => 0x00ff_a500,
        b"pink" => 0x00ff_c0cb,
        b"brown" => 0x00a5_2a2a,
        b"transparent" => return None,
        _ => return None,
    })
}

/// `#rgb`, `#rrggbb`, `rgb(r,g,b)` or a named colour.
pub fn parse_color(text: &str) -> Option<u32> {
    let t = text.trim();
    if let Some(hex) = t.strip_prefix('#') {
        let b = hex.as_bytes();
        match b.len() {
            3 => {
                let r = hex_digit(b[0])?;
                let g = hex_digit(b[1])?;
                let bl = hex_digit(b[2])?;
                let (r, g, bl) = (r * 17, g * 17, bl * 17);
                return Some(((r as u32) << 16) | ((g as u32) << 8) | bl as u32);
            }
            6 => {
                let mut v = 0u32;
                for i in 0..6 {
                    v = (v << 4) | hex_digit(b[i])? as u32;
                }
                return Some(v);
            }
            8 => {
                // Drop the alpha channel: the engine renders opaque.
                let mut v = 0u32;
                for i in 0..6 {
                    v = (v << 4) | hex_digit(b[i])? as u32;
                }
                return Some(v);
            }
            _ => return None,
        }
    }
    if let Some(rest) = t.strip_prefix("rgb(") {
        let inner = rest.strip_suffix(')')?;
        let mut parts = inner.split(',');
        let r = parts.next()?.trim().parse::<u32>().ok()?;
        let g = parts.next()?.trim().parse::<u32>().ok()?;
        let b = parts.next()?.trim().parse::<u32>().ok()?;
        let c = |v: u32| v.min(255);
        return Some((c(r) << 16) | (c(g) << 8) | c(b));
    }
    named_color(t)
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Scale a `Str` value into CSS px, resolving `%` against `base` and `em`
/// against `font_size`.
pub fn length_px(digits: &str, unit_suffix: u8, base: i32, font_size: i32) -> i32 {
    let v: i32 = digits.trim().parse().unwrap_or(0);
    match unit_suffix {
        b'%' => (v * base) / 100,
        b'e' => v * font_size, // "em"
        b'r' => v * font_size, // "rem" ??approximation, root font is 16
        _ => v,
    }
}

/// True when a character is whitespace for layout purposes.
pub fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// Hit-test: which link (if any) is under a content-space point.
pub fn link_at(dom: &Dom, frags: &FragList, styles: &Styles, x: i32, y: i32) -> u16 {
    let mut i = 0;
    while i < frags.count {
        let f = &frags.items[i];
        if f.kind == FragKind::Text
            && x >= f.rect.x
            && x < f.rect.right()
            && y >= f.rect.y
            && y < f.rect.bottom()
        {
            let link = styles.get(f.node).link;
            if link != NIL {
                return link;
            }
        }
        i += 1;
    }
    NIL
}

/// Simple 8-bit vertical gradient sheet used by the engine for `<hr>`.
pub fn hr_color(_style: &Style) -> u32 {
    0x0040_4046
}

// Keep `Screen` referenced so this module's docs and imports stay honest even
// while the stages are being filled in.
pub fn _screen_is_used(_s: &Screen) {}