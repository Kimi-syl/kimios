"""Give the browser-facing fetches a real mobile browser User-Agent.

Sites serve a 440-px-wide phone a desktop layout when the UA looks like an
unknown client, which is exactly what was happening to Wikipedia: the engine
got Vector's desktop skin and its grid-based page container. Announcing
ourselves as mobile Chrome makes sites hand us the layout they built for this
width. The API fetches (VRoid Hub, geolocation) keep the plain app UA.
"""
import io
import sys

PATH = "android/java/com/kimios/libos/KimiBridge.java"
UA = ("Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 "
      "(KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36 KimiOS/1.0")
KEEP = '"KimiOS-libos"'

with io.open(PATH, "r", encoding="utf-8", newline="") as f:
    src = f.read()

const = ('    /** User-Agent for page fetches: a real mobile browser so sites send\n'
         '     *  the narrow-screen layout they built for this width. */\n'
         '    private static final String BROWSER_UA = "' + UA + '";\n\n')

if "BROWSER_UA" not in src:
    anchor = "    // Host services for GUI-thread syscalls."
    if anchor not in src:
        sys.exit("anchor for the constant not found")
    src = src.replace(anchor, const + anchor, 1)

# Only the page-fetching entry points: nativeFetchEx (sync) and the async one.
out = []
changed = 0
for line in src.splitlines(True):
    if 'setRequestProperty("User-Agent", ' + KEEP + ')' in line:
        out.append(line)
        continue
    out.append(line)
src = "".join(out)

for fn in ("public static long[] nativeFetchEx(String method",
           "    public static long nativeFetchAsyncEx("):
    i = src.find(fn)
    if i < 0:
        sys.exit("function not found: " + fn)
    j = src.find('setRequestProperty("User-Agent", ' + KEEP + ')', i)
    if j < 0:
        sys.exit("UA line not found in " + fn)
    src = src[:j] + 'setRequestProperty("User-Agent", BROWSER_UA)' + src[j + len('setRequestProperty("User-Agent", ' + KEEP + ')'):]
    changed += 1

with io.open(PATH, "w", encoding="utf-8", newline="") as f:
    f.write(src)

print("patched %d call sites; BROWSER_UA present: %s" % (changed, "BROWSER_UA" in src))