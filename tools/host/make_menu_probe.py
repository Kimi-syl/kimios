"""Write pages/probe_menu.html: the real Minerva menu icon in three wrappers.

The snapshot header does not paint its hamburger even though `.minerva-icon`
has a mask rule and menu.svg decodes. This probe isolates the wrapper:
0 - bare `<span class="minerva-icon minerva-icon--menu">` in a block;
1 - the same span inside `<label class="cdx-button cdx-button--icon-only">`;
2 - the same label inside a `display:flex` header row, like Minerva.

Each group also has a plain 20x20 `background-color` square as a control, so a
blank capture means masking, not painting, is at fault.
"""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "pages", "probe_menu.html")

CSS = """
body{margin:0;font-family:sans-serif}
.minerva-icon{min-width:10px;min-height:10px;width:20px;height:20px;
  display:inline-block;vertical-align:text-bottom;background-color:#54595d}
.minerva-icon--menu{-webkit-mask-image:url("static/images/icons/menu.svg");
  mask-image:url("static/images/icons/menu.svg")}
.cdx-button{display:inline-flex;align-items:center;justify-content:center;
  box-sizing:border-box;min-width:32px;height:32px;padding:0;
  border:1px solid #c8ccd1;border-radius:2px;background-color:#fff}
.row{display:flex;align-items:center;gap:8px;padding:4px}
.sq{display:inline-block;width:20px;height:20px;background-color:#54595d}
"""


def block(n, extra_css, body):
    return ("<div style=\"padding:8px;border-bottom:1px solid #ccc\">"
            "<div style=\"font-size:12px;color:#666\">group %d</div>"
            "<style>%s</style>%s</div>" % (n, extra_css, body))


def main():
    parts = [
        block(0, "", "<span class=\"minerva-icon minerva-icon--menu\">"
                     "</span> <span class=\"sq\"></span>"),
        block(1, "",
              "<label class=\"cdx-button cdx-button--icon-only\">"
              "<span class=\"minerva-icon minerva-icon--menu\"></span>"
              "</label> <span class=\"sq\"></span>"),
        block(2, "",
              "<div class=\"row\"><label class=\"cdx-button "
              "cdx-button--icon-only\">"
              "<span class=\"minerva-icon minerva-icon--menu\"></span>"
              "</label><span class=\"brand\">WIKIPEDIA</span>"
              "<span class=\"sq\"></span></div>"),
        block(3, "",
              "<div class=\"row\"><span class=\"minerva-icon "
              "minerva-icon--language\"></span>"
              "<span class=\"minerva-icon minerva-icon--unStar\"></span>"
              "<span class=\"sq\"></span></div>"),
    ]
    html = ("<html><head><meta charset=\"utf-8\"><style>%s</style></head>"
            "<body>%s</body></html>" % (CSS, "".join(parts)))
    with open(OUT, "w", encoding="utf-8", newline="\n") as f:
        f.write(html)
    print("wrote %s (%d bytes)" % (OUT, len(html.encode("utf-8"))))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())