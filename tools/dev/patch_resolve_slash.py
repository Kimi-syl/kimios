"""Absolute-path hrefs got a double slash: https://host/ + /static/x.css.

The authority copy in resolve_url keeps the "/" that terminates the host, and an
href starting with "/" adds its own, producing "https://host//static/x.css" in
every page/stylesheet/image URL (visible in logcat on MDN). Servers mostly
tolerate it, but signed URLs and some CDNs do not, so drop one slash.
"""
import io
import sys

PATH = "user/kimi-gui/src/web/engine.rs"

with io.open(PATH, "r", encoding="utf-8", newline="") as f:
    src = f.read()

old = """        let m = href.len().min(out.len() - n);
        out[n..n + m].copy_from_slice(&href[..m]);
        return n + m;
    }
    // Any other absolute URL (file:, data:, about:, ...) is used as-is."""

new = """        // The authority copy above keeps the "/" that ends the host, and an
        // href starting with "/" brings its own: "https://host" + "/x" must not
        // become "https://host//x".
        if n > 0 && out[n - 1] == b'/' && href[0] == b'/' {
            n -= 1;
        }
        let m = href.len().min(out.len() - n);
        out[n..n + m].copy_from_slice(&href[..m]);
        return n + m;
    }
    // Any other absolute URL (file:, data:, about:, ...) is used as-is."""

if old not in src:
    sys.exit("anchor not found")
src = src.replace(old, new, 1)

with io.open(PATH, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("resolve_url double-slash fix applied")