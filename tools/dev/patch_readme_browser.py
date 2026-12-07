"""Update the README browser bullets for the async pipeline and bigger page cap."""
import io

P = "README.md"

OLD = """- **Browser** is a real renderer written for this kernel — no WebView, no
  borrowed engine: HTML tokenizer/tree builder, CSS cascade (selectors,
  specificity, units, the `font` shorthand, max/min-width, `margin:auto`,
  attribute selectors, external stylesheets), block/inline/table flow, a
  painter for backgrounds, borders, text and images, form controls you can
  type into and submit, and a cookie jar. PNG, baseline JPEG, GIF and BMP
  decode in-process ([docs/web-engine.md](docs/web-engine.md))."""

NEW = """- **Browser** is a real renderer written for this kernel — no WebView, no
  borrowed engine: HTML tokenizer/tree builder, CSS cascade (selectors,
  specificity, units, the `font` shorthand, max/min-width, `margin:auto`,
  attribute selectors, external stylesheets, presentational attributes,
  off-canvas and hidden-content detection), block/inline/table flow with
  content-sized table columns, a painter for backgrounds, borders, text and
  images, form controls you can type into and submit, and a cookie jar.
  Navigation never blocks the UI: the page, its stylesheets and its pictures
  download in the background and restyle or repaint as they arrive. PNG,
  baseline JPEG, GIF and BMP decode in-process
  ([docs/web-engine.md](docs/web-engine.md))."""

OLD2 = "caps a page at\n  256 KiB"
NEW2 = "caps a page at\n  1 MiB"


def main():
    with io.open(P, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    crlf = "\r\n" in text
    norm = text.replace("\r\n", "\n")
    assert OLD in norm, "browser bullet anchor missing"
    assert OLD2 in norm, "page cap anchor missing"
    norm = norm.replace(OLD, NEW, 1).replace(OLD2, NEW2, 1)
    out = norm.replace("\n", "\r\n") if crlf else norm
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(out)
    print("readme updated, crlf=%s" % crlf)


if __name__ == "__main__":
    main()