#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Makes crates/shackhub/web/coast.json: land and borders for the world map.

From Natural Earth, 1:50m (public domain, naturalearthdata.com):

    python3 tools/build_coast.py ne_50m_land.json ne_50m_admin_0_boundary_lines_land.json

Lines: whole numbers, tenths of a degree, longitude and latitude in turn.
Each pair after the first is the way from the one before.
"""
import json
import os
import sys

sys.setrecursionlimit(5000)


def lines(geometry):
    c = geometry["coordinates"]
    return {
        "Polygon": lambda: c,
        "MultiPolygon": lambda: [ring for p in c for ring in p],
        "LineString": lambda: [c],
        "MultiLineString": lambda: c,
    }[geometry["type"]]()


def simple(line, far=0.09):
    """Without the points that are less than `far` degrees beside the line."""
    if len(line) < 3:
        return line
    (ax, ay), (bx, by) = line[0][:2], line[-1][:2]
    dx, dy = bx - ax, by - ay
    long = dx * dx + dy * dy

    def off(p):
        t = max(0, min(1, ((p[0] - ax) * dx + (p[1] - ay) * dy) / long)) if long else 0
        return ((p[0] - ax - t * dx) ** 2 + (p[1] - ay - t * dy) ** 2) ** 0.5

    i = max(range(1, len(line) - 1), key=lambda n: off(line[n]))
    if off(line[i]) <= far:
        return [line[0], line[-1]]
    return simple(line[: i + 1], far)[:-1] + simple(line[i:], far)


def small(line):
    out, last = [], None
    for lon, lat in simple(line):
        p = (round(lon * 10), round(lat * 10))
        if last is None:
            out += p
        elif p != last:
            out += (p[0] - last[0], p[1] - last[1])
        last = p
    return out


def read(name, least):
    with open(name, encoding="utf-8") as f:
        all_lines = [small(x) for g in json.load(f)["features"] for x in lines(g["geometry"])]
    return [x for x in all_lines if len(x) >= 2 * least]


out = {"source": "Made with Natural Earth, public domain", "land": read(sys.argv[1], 4), "borders": read(sys.argv[2], 2)}
to = os.path.join(os.path.dirname(__file__), "../crates/shackhub/web/coast.json")
with open(to, "w", encoding="utf-8") as f:
    json.dump(out, f, separators=(",", ":"))
    f.write("\n")
print(len(out["land"]), "pieces of land,", len(out["borders"]), "borders,", os.path.getsize(to), "bytes")
