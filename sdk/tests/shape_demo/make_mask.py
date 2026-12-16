#!/usr/bin/env python3
"""Draws shape_demo's mask.png: the Masked window's outline (its alpha).

A 300 x 300 disc with a round hole near its lower right, drawn 4 times as
big and scaled down, so its edges are smooth. Where the hole is, the window
isn't: what is behind it shows, and takes the clicks. Needs Pillow:
    python3 make_mask.py
"""
from PIL import Image, ImageDraw

SIZE, K = 300, 4
big = Image.new("L", (SIZE * K, SIZE * K), 0)
d = ImageDraw.Draw(big)
d.ellipse((0, 0, SIZE * K - 1, SIZE * K - 1), fill=255)
cx, cy, r = 222, 222, 24
d.ellipse(((cx - r) * K, (cy - r) * K, (cx + r) * K, (cy + r) * K), fill=0)
alpha = big.resize((SIZE, SIZE), Image.LANCZOS)
out = Image.new("RGBA", (SIZE, SIZE), (255, 255, 255, 0))
out.putalpha(alpha)
out.save("mask.png", optimize=True)
