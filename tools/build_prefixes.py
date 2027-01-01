#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Makes crates/shackhub/web/prefixes.json: which country a callsign is from.

From cty.dat of Jim Reisert AD1C (country-files.com, MIT license):

    python3 tools/build_prefixes.py cty.dat

Countries: [name, latitude, longitude, prefixes]. Single callsigns ("=W1AW")
are left out: they change too often for a list that is built in.
"""
import json
import os
import re
import sys

MIT = (
    "Country data: Copyright (c) 1994- Jim Reisert AD1C, country-files.com. "
    "Permission is hereby granted, free of charge, to any person obtaining a copy of this software "
    'and associated documentation files (the "Software"), to deal in the Software without '
    "restriction, including without limitation the rights to use, copy, modify, merge, publish, "
    "distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the "
    "Software is furnished to do so, subject to the following conditions: The above copyright notice "
    "and this permission notice shall be included in all copies or substantial portions of the "
    'Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, '
    "INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE "
    "AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, "
    "DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, "
    "OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."
)

countries = []
for block in open(sys.argv[1], encoding="latin-1").read().split(";"):
    f = [x.strip() for x in block.split(":")]
    if len(f) < 9:
        continue
    own = f[7]
    if own.startswith("*"):  # Counts for some contests only.
        continue
    found = {re.match(r"[A-Z0-9/]+", p.strip())[0] for p in f[8].split(",") if p.strip() and p.strip()[0] != "="}
    if "/" not in own:
        found.add(own)
    # What a shorter one of the same country covers already.
    short = sorted(p for p in found if not any(p != q and p.startswith(q) for q in found))
    others = sorted(found - set(short))
    countries.append([f[0], round(float(f[4]), 1), round(-float(f[5]), 1), short, others])

# The longer ones are needed where another country has one in between.
every = {p: c[0] for c in countries for p in c[3] + c[4]}
for c in countries:
    for p in c[4]:
        before = max((q for q in every if q != p and p.startswith(q)), key=len)
        if every[before] != c[0]:
            c[3].append(p)
    c[3] = " ".join(c[3])
    del c[4]
countries = [c for c in countries if c[3]]

out = os.path.join(os.path.dirname(__file__), "../crates/shackhub/web/prefixes.json")
with open(out, "w", encoding="utf-8") as w:
    json.dump({"license": MIT, "countries": countries}, w, ensure_ascii=False, separators=(",", ":"))
print(f"{len(countries)} countries, {os.path.getsize(out) // 1000} kB")
