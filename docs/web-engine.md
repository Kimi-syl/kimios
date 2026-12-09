# KimiOS web engine

The KimiOS **Browser** app does not embed Android's WebView. It ships a
self-contained HTML/CSS layout engine written in `no_std` Rust that parses,
styles, lays out, paints and scrolls a page inside the normal KimiOS
framebuffer. Pages are fetched by the ordinary `fetch` syscall layer
(`k::fetch_ex` / `k::fetch_async`), so the engine has no networking code of its
own and works identically on the emulator, a phone and the bare-metal build.

```
bytes ──► html::parse ──► Dom
                │            │
                │            ├──► css::collect  (stylesheet rules from <style>/<link>)
                │            └──► css::compute_ctx (cascade + inheritance + units)
                │                         │
                │                         ▼
                │                    layout::build ──► FragList (boxes + text lines)
                │                         │
                └──► image::decode ──► ImageStore ──► paint::draw ──► Screen
```

## Modules (`user/kimi-gui/src/web/`)

| File | Role |
| --- | --- |
| `mod.rs` | Shared types: `Dom`, `Node`, `Tag`, `Str` interner, `Style`, `Prop`, `Val`, `Selector`, `Frag`/`FragList`, `Rect`, `ImageStore`. All the fixed capacities live here. |
| `html.rs` | Tolerant HTML tokeniser/tree builder (`parse`), entity decoder (`decode_entity`), void/implied-end tags, `<style>`/`<title>`/`<img src>` capture. |
| `css.rs` | Rule collection (`collect`), selector matching (tag/id/class/descendant + inline `style=""`), cascade and inheritance (`compute`, `compute_ctx`), length-unit resolution (px/em/rem/%/pt/pc/in/cm/mm/vw/vh/vmin/vmax), `font:` shorthand, UA defaults. |
| `layout.rs` | Block/inline flow: box model, margins, padding, borders, `max-width`/`min-width` clamping, `margin:auto` centring, wrapping, list markers, table rows, `<pre>`; emits `Frag`s. |
| `paint.rs` | Draws the `FragList`: backgrounds, borders, text runs, image fragments (aspect-fit), `<hr>`, list markers, scroll clipping. |
| `image.rs` | PNG (all colour types, bit depths 1/2/4/8/16, interlaced, `tRNS`), GIF 87a/89a (LZW, transparency, first frame), baseline JPEG (4:4:4, 4:2:2, 4:2:0, restarts, integer IDCT), BMP. |
| `engine.rs` | Glues the pipeline together and owns the page bytes, image cache, viewport/scroll state and status line. |

## Engine API

```rust
// Fetch (http/https, file://, /disk/...) and render.
fn load(&mut self, url: &str, width: i32, height: i32) -> bool
// Render bytes already in memory (host harness, start page).
fn render_document(&mut self, bytes: &[u8], url: &str, width: i32, height: i32) -> bool
fn draw(&self, screen: &Screen, content: Rect)
fn max_scroll(&self) -> i64
fn link_at(&self, content: Rect, x: i32, y: i32) -> Option<Str>
fn resolve(&self, href: Str, out: &mut [u8; 512]) -> usize   // relative -> absolute
fn title_str(&self) -> &str
fn status_str(&self) -> &str

// Forms: hit test, focus, typing and submission.
fn field_at(&self, x: i32, y: i32) -> u16              // NIL when not on a control
fn control_kind(&self, node: u16) -> u16              // CTL_* | CTL_CHECKED
fn activate_field(&mut self, node: u16, w: i32, h: i32) -> u8
                                                      // 1 focus, 2 submitted,
                                                      // 3 toggled/reset
fn type_text(&mut self, text: &str) -> bool
fn backspace(&mut self) -> bool
fn submit_form(&mut self, node: u16, w: i32, h: i32) -> bool
```

`engine()` returns the single global instance; the Browser app is its only
user, so no allocator or locking is needed.

## Browser app integration (`apps.rs`)

* The address bar normalises input through `engine::normalize_url` (adds
  `https://`), keeps 8 history entries and drives Back/Forward/Reload.
* Network pages are fetched **asynchronously** (`k::fetch_async` +
  `k::fetch_progress`), so the 60 s HTTP timeout can never freeze the GUI
  thread; `Browser::poll()` runs on **every frame** (not once a second) so the
  page, its queued stylesheets and its images all make progress independently,
  and it renders the page as soon as the download completes.
* Local pages (`file:///...`, `/disk/...`) are read directly and synchronously.
* Dragging scrolls the page (`browser_touch_move` → `set_scroll_px`), a tap that
  moved less than 12 px is treated as a click and resolved with
  `engine.link_at` + `engine.resolve`.
* `/disk/web_boot.txt` is a one-shot launch URL: the GUI reads it, deletes it
  and loads the address (used by `adb shell am start ... --es openapp 10` in
  testing and by "open link in browser" from other apps).
* A tap on a form control focuses it and raises the on-screen keyboard
  (`Browser::field_focus`); while it is set, typed bytes go to the engine
  instead of the address bar, Backspace deletes and Enter submits the form the
  control belongs to. A tap on a submit button submits directly.

* An empty tab is a start page, not an empty box: it offers six large tap
  targets (`WEB_START` — Hacker News, Wikipedia, MDN, CNN Lite, DuckDuckGo,
  example.com) inside the content rect, and tapping one navigates there.
* The last successfully loaded address is written to `/disk/web_last.txt`
  (`history_changed`) and is filled into the address bar at launch, so the app
  resumes where you left off. It is never fetched automatically: opening the
  Browser starts no network request of its own. A `/disk/web_boot.txt` URL
  still wins over it and is deleted once consumed.
* Page, stylesheet and image requests announce a mobile Chrome `User-Agent`
  (`KimiBridge.BROWSER_UA`), because servers hand a 440 px viewport the desktop
  layout when the client looks unknown — Wikipedia served its Vector skin,
  whose grid page container pushed the article below a 1100 px sidebar. The
  VRoid and geolocation API calls keep the plain app agent.
* URL joining follows the browser rules: absolute URLs pass through, `//host/x`
  becomes `https://host/x`, `/path` joins against `scheme://host` (without
  doubling the slash) or against `/disk` for local documents, and
  `resolve_url`/`local_path` strip `?query`/`#fragment` before touching disk.
* **The address bar takes a URL *or* a search**, because a phone keyboard has no
  way to type `https://`. `apps::looks_like_address` opens a scheme, a
  `/disk/` path, a dotted host or a numeric-port host verbatim; anything else
  (a bare word, a phrase with a space, `foo:bar`) is percent-encoded UTF-8 and
  sent to DuckDuckGo Lite. `apps::search_url`/`test_browser_target` and
  `tools/host/harness_browser_target.c` pin the rule — 15 cases covering
  `localhost:8080` vs `100% sure` vs `café` → `%C3%A9`.

## Forms and cookies

Controls are parsed into `Node.ctl` (`CTL_TEXT`, `CTL_PASSWORD`, `CTL_SUBMIT`,
`CTL_BUTTON`, `CTL_CHECKBOX`, `CTL_RADIO`, `CTL_SELECT`, `CTL_RESET`,
`CTL_TEXTAREA`, `CTL_HIDDEN`), layout emits one `FragKind::Field` fragment per
control (hidden inputs take no room) and `paint.rs` draws the boxes.

* `<form action method>` is stored on the `<form>` node; `method=post` is the
  only thing that becomes POST, everything else is GET.
* A `<select>` keeps the submitted `value` in `Node.value` and the visible
  label in `Node.text`, so the box shows "Medium" while the form sends `m`.
* Submission builds `name=value&…` from the controls of the form
  (`encode_pairs`): text/password/textarea/select values, checked boxes and
  radios, skipping submit/reset/button/hidden. GET appends `?data` to the
  resolved action, POST sends it with
  `Content-Type: application/x-www-form-urlencoded`.
* `local_path` ignores any `?query`/`#fragment`, so a form on a local page can
  submit to another local file (`tools/host/pages/form_submit.html`).
* Tapping a control goes through `browser_touch_up` → `engine.field_at` →
  `activate_field`: a text field keeps `Browser::field_focus` set so the OSK
  stays up (the shell asks `field_hit` before closing it), ENTER submits, and a
  checkbox/radio/select toggles and re-lays out in place.

Cookies live in `web/cookies.rs`: a fixed 24-entry jar persisted to
`/disk/web_cookies.txt`, matched by host (a leading dot matches subdomains),
sent as a `Cookie` header on page/stylesheet/image fetches and updated from
`Set-Cookie` in the response headers. There is no path, expiry or Secure
handling, and the jar is shared by every site.

Page navigation uses the asynchronous fetch (`k::fetch_async_ex`, SYS 65),
which takes the jar's header for the target host and a capture file
(`/disk/tmp/web_hdrs.txt`); `Browser::poll` feeds that file back into the jar as
soon as the transfer finishes. Java follows redirects by hand
(`setInstanceFollowRedirects(false)`, up to 6 hops) so each hop's `Set-Cookie`
is captured and re-sent — with `HttpURLConnection`'s built-in redirect the 302's
cookies are invisible and a login can never survive a redirect.

## Limits (fixed, no allocator)

| Limit | Value | Where |
| --- | --- | --- |
| DOM nodes | 16384 | `mod.rs: MAX_NODES` |
| Text arena | 1 MiB | `mod.rs: TEXT_CAP` |
| CSS rules | 4096 | `mod.rs: MAX_RULES` |
| Fragments | 32768 | `mod.rs: MAX_FRAGS` |
| Images per page | 32 | `MAX_IMAGES` |
| Image pixels | 512K | `MAX_IMG_PX` |
| Page HTML | 1 MiB | `engine::PAGE_BUF_LEN` |
| Stylesheet | 256 KiB | `engine::CSS_BUF_LEN` |
| Image file | 512 KiB | `engine::IMG_BUF_LEN` |
| Out-of-flow children per container | 16 | `layout::MAX_OUT` |
| Document height | `MAX_DOC_HEIGHT` | `mod.rs` |

Pages larger than the buffers are truncated rather than rejected. Images beyond
the budget keep their placeholder box.

## Positioning and off-canvas content

`position: absolute`, `fixed` and `sticky` boxes leave the normal flow: they add
no height, no margins and no sequence slot to their parent, are blockified, and
are laid out after the container's flow so they paint above it. `fixed` and
`sticky` resolve their insets against the initial containing block (the content
rect), `absolute` against the nearest positioned ancestor and otherwise against
the same containing block. `left`/`right`/`top`/`bottom` accept px, `em`/`rem`,
`ex`/`ch`, `vw`/`vh`, `%` and `auto`, and a pair of opposite insets stretches the
box when no width is given.

Because those boxes are already expressed in viewport coordinates, the painter
skips the scroll offset for them *and for everything nested inside them*, so a
site header built as `position: fixed` stays on screen while the page scrolls.
Out-of-flow boxes treat an explicit `height` as the border-box height and their
overflowing content is trimmed at the box edge.

Hidden content is detected rather than guessed: `visibility: hidden`,
`opacity: 0`, a `translate` that moves a box more than half a viewport away,
`left`/`right` offsets of 500 px or more, `clip: rect(...)` / `clip-path:
inset(50%)`, `hidden` and `aria-hidden="true"` all stop a subtree from painting.
`pointer-events: none` additionally removes it from link and control hit
testing.

## Images: `srcset`, `<picture>` and the background queue

`srcset` is parsed into the existing `Node.src` (smallest candidate at least as
wide as the viewport, otherwise the widest one); a `src` attribute always wins.
An `<img>` inside `<picture>` inherits the first `<source srcset>` when it has
neither of its own. `loading`, `decoding`, `sizes` and `fetchpriority` are
ignored.

Remote pictures are not fetched during parsing: `Engine::step_images()` starts
one asynchronous download at a time, decodes it into the image store and
remaps the fragments, so a page with twenty photographs appears immediately and
fills in as the pictures arrive. Stylesheets work the same way through
`Engine::step_styles()`, and the engine recomputes the cascade when one lands.

## Text rendering

The UI fonts are ASCII bitmap atlases, so the engine additionally ships a
JIS X 0208 level-1 + kana + full-width atlas (`assets/cjk.kfont`, generated by
`tools/make_cjk_font.py`) that `draw::font_text` falls back to per glyph. That is
why Japanese VRoid Hub names and Japanese pages render instead of blank boxes.
Named HTML entities outside the CJK range are mapped to ASCII approximations
(`&mdash;` → `--`, `&copy;` → `(c)`) by `html::decode_entity`.

## Colours, the page canvas and legacy attributes

Three pieces work together so that pages which were written for a 1999 browser
still come out readable:

* **Presentational attributes.** `html.rs` parses the legacy presentational
  attributes — `bgcolor`, `color`, `align`, `border`, `cellpadding`,
  `cellspacing`, and percentage `width`/`height` — into `Node::hint_*` fields.
  `css::apply_hints` folds them into the style *before* the author cascade, so any
  real CSS declaration still wins, exactly like a browser.
* **The page canvas.** `engine::draw` fills the content rect with the `<body>`
  (or `<html>`) background when the page paints one, else `css::PAGE_BG`.
* **Adaptive default text colour.** A style whose colour nobody set keeps
  `color_auto = true`; after the cascade, `css::adaptive_text` walks the
  document and picks black or white from the nearest opaque background. Without
  it a page that only says `<table bgcolor="#f6f6ef">` would be white-on-beige.

## External stylesheets

`engine::load_stylesheets` runs between `css::collect` and the cascade: it walks
`<link rel=stylesheet>` nodes (up to six, 128 KiB each), resolves the `href`,
fetches it with `fetch_ex` — or reads it from disk when the page is local, which
is how the offline harness renders a page with its real stylesheet — interns the
bytes into the document text arena (selectors are stored as arena offsets) and
appends the rules with `css::add_external`.

`@media` and `@supports` blocks are parsed as if they matched instead of being
skipped: dropping them loses the whole responsive stylesheet of a modern site.

## Offline render harness

`tools/host/` builds the *same* engine code for an aarch64 Linux host and dumps
a real framebuffer to a PPM, which is far faster and more deterministic than
screenshotting the emulator:

```bash
wsl bash tools/host/build-log.sh                      # build libkimi_gui.a in $HOME (never on /mnt/c)
wsl bash tools/host/run-all.sh /mnt/c/.../pages/page_test.html
python tools/host/ppm2png.py tools/host/out/page_test.ppm out.png
```

`tools/host/pages/` holds the fixtures (`example.html`, `page_test.html`,
`page_test2.html` for tables/`<pre>`/entities, `page_img.html` +
`page_img2.html` for the decoders, `page_css.html` + `kimiroot/style.css` for an
external stylesheet, `hn.html`/`hn.css` for a real-world table layout, and
`forms.html`/`fields.html`/`form_submit.html` for form controls - the last one
is submitted by `harness_forms.c`, which types into the field and asserts the
resulting URL) and
`tools/host/kimiroot/` holds the matching images and stylesheets.
`tools/host/kimi_host_fs.c` is the syscall bridge and must stay byte-compatible
with `android/jni/kimios_jni.c` (notably `stat` returns `(kind, size)`).

## Cascade details that pages depend on

A handful of small contracts carry a disproportionate amount of the web, so they
are worth stating explicitly:

* **`rem` follows the root element.** `css::compute_ctx` records the computed
  `<html>` font size (clamped 8..32 px) and `Val::Rem` resolves against it, so
  `html { font-size: 62.5% }` really does move every `rem` length. `em` is
  always relative to the parent's computed size.
* **`line_height` is a percentage of the element's font size** (0 = `normal`).
  `layout::line_h` and `Style::line_px` both read it that way and floor at 1.4em;
  `css::parse_line_height` converts px/rem/vw/vh into that percentage. Unitless
  `1.6` and `line-height: 48px` therefore produce the same pitch as a browser.
* **`vertical-align`** is `Style.valign`, in hundredths of the element's own font
  size, positive = baseline shifted down; `<sup>`/`<sub>` get ∓35 with an 83 %
  font size, so reference markers stop colliding with the next line.
* **`list-style`** is parsed as the full shorthand (type, position, `url()`), and
  `none` clears the bullet, which is what every navigation menu means by it.
* **`display: inline-block`** is laid out as an atomic inline-level box
  (max-content measurement, `min`/`max-width` clamp, wrap-before when the line is
  full), which is the primitive behind Wikipedia's Article/Talk tabs and most
  button rows — no flexbox required.
* **Box props beyond the basics.** Length units (`px`, `em`, `rem`, `%`, `pt`,
  `pc`, `in`, `cm`, `mm`, `vw`, `vh`, `vmin`, `vmax`, `ch`), `max-width` in px
  and percent (the percent keeps its own `max_width_pct` channel so it can be
  resolved per containing block), `max-height` in px and percent, `float:
  left|right`, and `margin: auto` centring. `white-space: pre` and `pre-wrap`
  work; `pre-line` still collapses newlines.
* **Unknown pseudo-classes never match.** `:hover`, `:focus` and the shadow-DOM
  family (`:host`, `:host-context`, `::part`, `::slotted`, ...) are rejected by
  `css::is_never_pseudo`; letting them match once applied an MDN component's
  `:host { display: inline-flex }` to `<html>` itself.

## In-page anchors

A link whose `href` is just `#name` names a place in the current document.
`Engine::resolve` therefore returns the page URL unchanged for a fragment-only
href (resolving it against the base URL used to produce a second fetch of the
same page), and `Browser::browser_touch_up` asks `Engine::scroll_to_anchor` to
move the viewport instead of navigating. `Engine::anchor_y` finds the element by
`id` (or `<a name>`), then takes the topmost fragment inside that subtree,
because a block element usually owns no fragment of its own. Unknown fragments
report `None` and the tap does nothing, exactly like a browser that cannot find
the anchor.

## Images and the second layout pass

Layout can only size an `<img>` intrinsically once the decoder has seen the
picture, and pictures are decoded after the first layout (remote ones arrive
from the background queue). So `layout::build` takes the `ImageStore` and the
engine re-runs layout once the picture queue is quiet: `Engine::settle` does one
boxes-only pass (`relayout_boxes`, no cascade) and `imap_apply` restores the
image keys that the rebuilt fragments lost. One reflow for the whole page, not
one per picture — a Wikipedia article carries a dozen images and each pass walks
the entire box tree.

`<img>` sizing follows the browser rules: an explicit `width`/`height`
attribute, or a CSS `width`, establishes the box and the other axis keeps the
intrinsic aspect ratio; `max-width`/`max-height` clamp it and an image never
overflows its containing block.

## Known limitations

* No JavaScript and no DOM APIs, so nothing that needs it (menus driven by
  `:checked` siblings, infinite scroll, most single-page apps) behaves.
* Forms: no `enctype`/multipart, no `<input type=file>`, no validation, no
  autocomplete, no `disabled`/`readonly`, no `rows`/`cols`/`size`.
* Cookies: no expiry, path or Secure handling; the jar is global, not per site
  profile.
* Floats are supported in the common direction (`left`/`right` place a box at
  the edge of the current line box and the following inline content wraps beside
  it for its height); there is no float stacking side by side and no
  `clear` interaction across nested blocks. Flexbox and grid degrade to block,
  there are no pseudo-elements, no `calc()` beyond simple `+`/`-`, no
  `position: sticky` stickiness (it is treated as `fixed`), and no `z-index`
  ordering beyond "out-of-flow paints above the flow".
* Selectors: descendant and child combinators, class/id/tag/attribute,
  `:not(simple)`, and `:is()`/`:where()`/`:matches()` argument lists; `:has()` and
  the shadow-DOM pseudo-classes never match; no sibling combinators (`+`, `~`),
  no pseudo-elements, no `:hover`/`:focus` live state.
* Custom properties work only through `var(--token, fallback)` expansion at parse
  time; a variable set by a script can never change. `@media` is evaluated
  against the real viewport for `min-width`/`max-width`; other media features are
  treated as matching.
* No CSS animations/transitions, no web fonts.
* Images: no progressive JPEG, no WebP/AVIF/SVG, no animated GIF (first frame
  only), no HTTP caching.
* TLS, redirects, gzip and connection reuse are handled by the Android host
  (`HttpURLConnection`) on libOS; the bare-metal build only speaks plain HTTP.