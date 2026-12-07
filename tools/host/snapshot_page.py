"""Snapshot a web page into a self-contained HTML file for the host browser harness.

Downloads every <link rel=stylesheet> target and inlines it as <style>, so the
page renders the same in the offline harness as it does on the device.

usage: python tools/host/snapshot_page.py <in.html> <out.html> [base-url]
"""
import io
import re
import sys
import urllib.parse
import urllib.request

UA = ('Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) '
      'Chrome/120.0.0.0 Mobile Safari/537.36')


def fetch(url):
    req = urllib.request.Request(url, headers={'User-Agent': UA})
    with urllib.request.urlopen(req, timeout=30) as r:
        data = r.read()
    return data.decode('utf-8', 'replace')


def main():
    src, dst = sys.argv[1], sys.argv[2]
    base = sys.argv[3] if len(sys.argv) > 3 else None
    html = io.open(src, encoding='utf-8', errors='replace').read()
    # The engine does not execute script: drop it so the snapshot fits the
    # harness's 1 MiB HTML buffer and stays deterministic.
    html = re.sub(r'<script\b[^>]*>.*?</script>', '', html, flags=re.I | re.S)
    html = re.sub(r'<link\b[^>]*rel="(?:preload|modulepreload|preconnect|dns-prefetch)"[^>]*>',
                  '', html, flags=re.I)
    if base is None:
        m = re.search(r'<link[^>]+href="(https?://[^"]+)"', html)
        base = m.group(1) if m else 'https://en.wikipedia.org/'
    sheets = 0
    total = 0
    out = []
    pos = 0
    pat = re.compile(r'<link\b[^>]*>', re.I)
    for m in pat.finditer(html):
        tag = m.group(0)
        if 'stylesheet' not in tag.lower():
            continue
        href = re.search(r'href="([^"]+)"', tag, re.I)
        if not href:
            continue
        url = urllib.parse.urljoin(base, href.group(1).replace('&amp;', '&'))
        try:
            css = fetch(url)
        except Exception as exc:  # noqa: BLE001 - report and keep going
            sys.stderr.write('skip %s: %s\n' % (url, exc))
            continue
        out.append(html[pos:m.start()])
        css = css.replace('</style', '<\\/style')
        out.append('<style>/* %s */\n%s\n</style>' % (url, css))
        pos = m.end()
        sheets += 1
        total += len(css)
    out.append(html[pos:])
    data = ''.join(out)
    io.open(dst, 'w', encoding='utf-8', errors='replace').write(data)
    print('inlined %d sheets, %d bytes of CSS, out=%d bytes' % (sheets, total, len(data)))


main()