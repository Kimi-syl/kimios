#!/usr/bin/env python3
"""inject_ws2_resolve.py - route descriptor-shaped socket arguments to handles.

busybox-w32 converts every socket to a CRT descriptor with _open_osfhandle()
and keeps using that descriptor for connect/recv/select/... .  The layer stores
the real SOCKET in a table keyed by the handle, so each entry point that takes
a socket must translate a descriptor back to its handle before using it.

The rewrite is idempotent: a function that already resolves is left alone.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SRC = ROOT / "android/jni/win32/win32_ws2.c"

FUNCS = [
    "bind", "connect", "listen", "accept", "send", "recv", "sendto",
    "recvfrom", "shutdown", "closesocket", "getsockname", "getpeername",
    "getsockopt", "setsockopt", "ioctlsocket", "WSAEventSelect",
    "WSAEnumNetworkEvents", "WSAIoctl", "__WSAFDIsSet",
]
RESOLVE = "    s = kimi_ws2_sock(WS2_CX(), s);\n"

text = SRC.read_text(encoding="utf-8")
changed = []

for fn in FUNCS:
    # find the definition header
    hdr = re.search(
        r"^KIMI_WINAPI [^\n]*\bshim_ws2_" + re.escape(fn) + r"\(w32_handle s[,)]",
        text, re.M)
    if not hdr:
        print("MISS  shim_ws2_" + fn)
        continue
    brace = text.find("\n{\n", hdr.end())
    if brace < 0:
        print("NOBRACE shim_ws2_" + fn)
        continue
    body_start = brace + 3
    snippet = text[body_start:body_start + 200]
    if "kimi_ws2_sock(" in snippet:
        continue
    text = text[:body_start] + RESOLVE + text[body_start:]
    changed.append(fn)

SRC.write_text(text, encoding="utf-8")
print("resolved:", ", ".join(changed) if changed else "(already up to date)")
print("missed:", ", ".join(f for f in FUNCS if f not in changed))