"""docs: describe the start page, resume, mobile UA and URL joining."""
import io
import sys

PATH = "docs/web-engine.md"

with io.open(PATH, "r", encoding="utf-8", newline="") as f:
    src = f.read()

old = """* Network pages are fetched **asynchronously** (`k::fetch_async` +
  `k::fetch_progress`), so the 60 s HTTP timeout can never freeze the GUI
  thread; `Browser::poll()` is called once per second from the main loop and
  renders the page when the download completes."""

new = """* Network pages are fetched **asynchronously** (`k::fetch_async` +
  `k::fetch_progress`), so the 60 s HTTP timeout can never freeze the GUI
  thread; `Browser::poll()` runs on **every frame** (not once a second) so the
  page, its queued stylesheets and its images all make progress independently,
  and it renders the page as soon as the download completes."""

if old not in src:
    sys.exit("poll paragraph not found")
src = src.replace(old, new, 1)

anchor = "## Forms and cookies"
extra = """* An empty tab is a start page, not an empty box: it offers six large tap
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

"""

if anchor not in src:
    sys.exit("anchor not found")
src = src.replace(anchor, extra + anchor, 1)

with io.open(PATH, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("docs/web-engine.md updated")