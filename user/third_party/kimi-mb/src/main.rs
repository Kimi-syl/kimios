//! kimi-mb: MiniBrowser guest renderer for KimiOS.
//!
//! Renders one HTML file into a packed RGBA8 buffer (row-major, top-left
//! origin) and, optionally, a JSON array of `<a href>` link regions. It is a
//! self-contained static-pie ELF for `aarch64-unknown-linux-gnu`: no TTY, no
//! HOME, no network, no shared libraries.
//!
//! ```text
//! kimi-mb --html <path> --out <rgba-path> --size WxH [--scroll <px>]
//!         [--tap X,Y] [--links <json-path>] [--hover X,Y]
//! ```
//!
//! Exit codes: 0 ok, 2 wrong argv, 3 read failure, 4 page load failure,
//! 5 write failure.
//!
//! Link regions: `HitRegion` has no href, so the renderer installs a `JsHost`
//! whose `set_dom` returns true. That makes `Page` keep its live DOM and
//! `collect_hit_regions` record a region for *every* element, each carrying the
//! element's DOM `uid`; the uid is then walked back through the DOM to the
//! nearest ancestor `<a href>` (`Node::path_to`). Geometry is the anchor's own
//! region, in page coordinates; subtract the scroll offset for viewport
//! coordinates.

use std::collections::HashMap;
use std::io::Write;

use mb_core::dom::{Document, Node, NodeType};
use mb_core::js_engine::{JsHost, SharedDom};
use mb_core::{LayoutEngine, Page};

/// The script host. There is no JS engine (NoJs path), but unlike `NoJs` this
/// one accepts the live DOM, which is what gives every element a `HitRegion`
/// with a `uid` -- the engine's only route back to `<a href>`.
struct DomShim;

impl JsHost for DomShim {
    fn reset(&mut self) {}
    fn run(&mut self, _code: &str, _now_ms: f64) -> Result<String, String> {
        Ok("[]".into())
    }
    fn tick(&mut self, _now_ms: f64) -> Result<String, String> {
        Ok("[]".into())
    }
    fn next_timer(&self, _now_ms: f64) -> Option<f64> {
        None
    }
    fn set_input_value(&mut self, _id: &str, _value: &str) {}
    fn set_dom(&mut self, _dom: SharedDom) -> bool {
        true
    }
}

struct Args {
    html: String,
    out: String,
    w: u32,
    h: u32,
    scroll: f32,
    tap: Option<(f32, f32)>,
    /// Accepted for CLI compatibility; the engine has no hover state, so it is
    /// parsed and ignored (a wrong value is still a usage error).
    hover: Option<(f32, f32)>,
    links: Option<String>,
}

fn usage() -> ! {
    eprintln!(
        "usage: kimi-mb --html <path> --out <rgba-path> --size WxH [--scroll <px>] \
         [--tap X,Y] [--links <json-path>] [--hover X,Y]"
    );
    std::process::exit(2);
}

fn parse_xy(s: &str) -> Option<(f32, f32)> {
    let (x, y) = s.split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

fn parse_args() -> Args {
    let mut html = None;
    let mut out = None;
    let mut size = None;
    let mut scroll = 0.0f32;
    let mut tap = None;
    let mut hover = None;
    let mut links = None;

    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().unwrap_or_else(|| usage());
        match flag.as_str() {
            "--html" => html = Some(value()),
            "--out" => out = Some(value()),
            "--links" => links = Some(value()),
            "--size" => {
                let v = value();
                let (w, h) = v.split_once('x').or_else(|| v.split_once('X')).unwrap_or_else(|| usage());
                let w: u32 = w.trim().parse().unwrap_or_else(|_| usage());
                let h: u32 = h.trim().parse().unwrap_or_else(|_| usage());
                if w == 0 || h == 0 || (w as u64) * (h as u64) * 4 > 256 * 1024 * 1024 {
                    usage();
                }
                size = Some((w, h));
            }
            "--scroll" => {
                let v = value();
                scroll = v.trim().parse().unwrap_or_else(|_| usage());
                if !scroll.is_finite() {
                    usage();
                }
            }
            "--tap" => tap = Some(parse_xy(&value()).unwrap_or_else(|| usage())),
            "--hover" => hover = Some(parse_xy(&value()).unwrap_or_else(|| usage())),
            _ => usage(),
        }
    }

    let (Some(html), Some(out), Some((w, h))) = (html, out, size) else { usage() };
    Args { html, out, w, h, scroll, tap, hover, links }
}

/// The nearest ancestor (or self) that is an `<a>` carrying an `href`.
fn anchor_for<'a>(root: &'a Node, path: &[usize]) -> Option<(u32, &'a str)> {
    for depth in (0..=path.len()).rev() {
        let node = root.at_path(&path[..depth])?;
        if let NodeType::Element(data) = &node.node_type {
            if data.tag_name.eq_ignore_ascii_case("a") {
                if let Some(href) = data.attributes.get("href") {
                    return Some((node.uid, href.as_str()));
                }
            }
        }
    }
    None
}

/// Every laid-out `<a href>` that intersects the viewport, in viewport coordinates.
fn link_regions(page: &Page) -> Vec<(f32, f32, f32, f32, String)> {
    let Some(doc) = page.document() else { return Vec::new() };
    let (vw, vh) = page.size();
    let (sx, sy) = page.scroll_pos();
    let regions = page.hit_regions();
    let by_uid: HashMap<u32, &mb_core::page::HitRegion> = regions.iter().map(|r| (r.uid, r)).collect();

    // Resolve each region to its nearest ancestor anchor; keep first-seen order.
    let mut order: Vec<u32> = Vec::new();
    let mut href_of: HashMap<u32, String> = HashMap::new();
    for r in regions {
        let Some(path) = doc.root.path_to(r.uid) else { continue };
        let Some((uid, href)) = anchor_for(&doc.root, &path) else { continue };
        if !href_of.contains_key(&uid) {
            href_of.insert(uid, href.to_string());
            order.push(uid);
        }
    }

    let mut out = Vec::new();
    for uid in order {
        let Some(r) = by_uid.get(&uid) else { continue };
        // Degenerate boxes (display: none, empty anchors) are not tappable.
        if !(r.w > 0.0 && r.h > 0.0) {
            continue;
        }
        let Some(href) = href_of.get(&uid) else { continue };
        // The page is scrolled under the viewport; callers tap viewport points.
        let (x, y) = (r.x - sx, r.y - sy);
        if x + r.w <= 0.0 || y + r.h <= 0.0 || x >= vw as f32 || y >= vh as f32 {
            continue;
        }
        out.push((x, y, r.w, r.h, href.clone()));
    }
    out.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
    out
}

fn main() {
    let args = parse_args();

    // Read as UTF-8: the engine parses `&str` only (no charset sniffing).
    let bytes = match std::fs::read(&args.html) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("kimi-mb: read {}: {e}", args.html);
            std::process::exit(3);
        }
    };
    let html = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => {
            eprintln!("kimi-mb: {} is not valid UTF-8", args.html);
            std::process::exit(3);
        }
    };

    let mut page = Page::new(Box::new(DomShim), args.w, args.h);
    page.set_layout_engine(LayoutEngine::Taffy);
    page.load(&html);
    if page.document().is_none() {
        eprintln!("kimi-mb: page load failed");
        std::process::exit(4);
    }

    if args.scroll != 0.0 {
        page.scroll(0.0, args.scroll);
    }
    if let Some((x, y)) = args.tap {
        page.click(x, y);
    }
    // Settle timers the way mb-headless does: at most 250 ms of simulated time.
    let wait = 250.0f64;
    let mut now = 0.0f64;
    while now < wait {
        let step = page.next_timer(now).unwrap_or(wait).max(1.0).min(wait - now);
        now += step;
        page.tick(now);
    }

    let rgba = page.viewport();
    debug_assert_eq!(rgba.len(), (args.w as usize) * (args.h as usize) * 4);
    if let Err(e) = std::fs::write(&args.out, &rgba) {
        eprintln!("kimi-mb: write {}: {e}", args.out);
        std::process::exit(5);
    }

    let links = link_regions(&page);
    if let Some(path) = &args.links {
        let array: Vec<serde_json::Value> = links
            .iter()
            .map(|(x, y, w, h, href)| {
                serde_json::json!({
                    "x": x.round() as i64,
                    "y": y.round() as i64,
                    "w": w.round() as i64,
                    "h": h.round() as i64,
                    "href": href,
                })
            })
            .collect();
        let json = serde_json::Value::Array(array).to_string();
        if let Err(e) = std::fs::write(path, json.as_bytes()) {
            eprintln!("kimi-mb: write {path}: {e}");
            std::process::exit(5);
        }
    }

    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "kimi-mb ok {}x{} links={}", args.w, args.h, links.len());
    let _ = stdout.flush();
    let _ = args.hover; // no hover state in the engine
}

// Silence the unused-import warning for `Document` on toolchains that inline it.
#[allow(dead_code)]
fn _document_type(_: &Document) {}