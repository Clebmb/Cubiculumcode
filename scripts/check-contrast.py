#!/usr/bin/env python3
"""Fail the build when a themed text-on-surface pair drops below its threshold.

Only opaque colours are checked. Alpha tints (selection, faint fills) are
decorative and deliberately excluded.
"""

import sys
import tomllib

THEME = "defaults/dark-theme.toml"


def luminance(hex_color):
    h = hex_color.lstrip("#")
    if len(h) == 8:
        raise ValueError("alpha colour is not checkable: " + hex_color)
    rgb = [int(h[i:i + 2], 16) / 255 for i in (0, 2, 4)]
    lin = [c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4 for c in rgb]
    return 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2]


def contrast(a, b):
    la, lb = luminance(a), luminance(b)
    hi, lo = max(la, lb), min(la, lb)
    return (hi + 0.05) / (lo + 0.05)


def resolve(base, key, depth=0):
    if depth > 6:
        raise ValueError("variable cycle at " + key)
    value = base[key]
    if value.startswith("$"):
        return resolve(base, value[1:], depth + 1)
    return value


with open(THEME, "rb") as f:
    theme = tomllib.load(f)

base = theme["color-theme"]["base"]
c = lambda name: resolve(base, name)

# (foreground role, background role, minimum ratio, why)
PAIRS = [
    ("text", "primary-background", 4.5, "body text"),
    ("dim-text", "primary-background", 4.5, "secondary text"),
    ("text", "secondary-background", 4.5, "panel text"),
    ("dim-text", "secondary-background", 4.5, "panel secondary text"),
    ("accent-fg", "accent", 4.5, "labels on accent fills"),
    ("accent-text", "primary-background", 4.5, "accent text on base"),
    ("accent-text", "secondary-background", 4.5, "accent text on raised"),
    ("accent-bright", "primary-background", 3.0, "1px indicator on base"),
    ("accent-bright", "secondary-background", 3.0, "1px indicator on raised"),
]

failures = 0
for fg_role, bg_role, minimum, why in PAIRS:
    fg, bg = c(fg_role), c(bg_role)
    ratio = contrast(fg, bg)
    ok = ratio >= minimum
    failures += 0 if ok else 1
    print("%-4s %-14s on %-22s %.2f:1 (need %.1f)  %s"
          % ("ok" if ok else "FAIL", fg_role, bg_role, ratio, minimum, why))

print("\n%d pair(s) failed" % failures)
sys.exit(1 if failures else 0)
