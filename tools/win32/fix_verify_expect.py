#!/usr/bin/env bash
# fix_verify_expect.py - drop the trailing space in the sort -u expectation.
import pathlib

p = pathlib.Path(__file__).resolve().parents[2] / "tools/win32/verify_busybox.sh"
t = p.read_text()
old = '"apple banana cherry "'
new = '"apple banana cherry"'
if old in t:
    t = t.replace(old, new)
    p.write_text(t)
    print("fixed")
else:
    print("already", new in t)