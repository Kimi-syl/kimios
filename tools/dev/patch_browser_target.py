"""Expose the address-bar classifier and the search builder to the host harness.

The rule "a URL is fetched verbatim, anything else becomes a search" is real
browser glue that nothing else covers, so it gets a tiny hook and a harness.
"""
import io
import sys

P = "user/kimi-gui/src/apps.rs"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

if "pub(crate) fn looks_like_address" not in src:
    src = src.replace("fn looks_like_address(text: &str) -> bool {",
                      "pub(crate) fn looks_like_address(text: &str) -> bool {", 1)
if "pub(crate) fn search_url" not in src:
    src = src.replace("fn search_url<'a>(text: &str, out: &'a mut [u8; 320]) -> Option<&'a str> {",
                      "pub(crate) fn search_url<'a>(text: &str, out: &'a mut [u8; 320]) -> Option<&'a str> {", 1)

anchor = "/// Percent-encode a query and wrap it in the DuckDuckGo Lite endpoint."
helper = """/// Host-test aid: decide what `text` should become and, when it is a query,
/// write the search URL into `out`.
///
/// Returns 0 for an address (nothing written), 1 for a search with the URL in
/// `out`, and 2 when the encoded query does not fit.
pub fn test_browser_target(text: &str, out: &mut [u8; 320]) -> u8 {
    if looks_like_address(text) {
        return 0;
    }
    match search_url(text, out) {
        Some(_) => 1,
        None => 2,
    }
}

"""
if "pub fn test_browser_target" not in src:
    if anchor not in src:
        sys.exit("search_url anchor not found")
    src = src.replace(anchor, helper + anchor, 1)

with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("apps.rs hook helper added")