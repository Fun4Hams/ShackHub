#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Makes crates/shackhub/web/places.json, where the rotator finds a place.

From Natural Earth (naturalearthdata.com), which is in the public domain:

    U=https://raw.githubusercontent.com/nvkelso/natural-earth-vector/master/geojson
    curl -O $U/ne_10m_populated_places.geojson -O $U/ne_50m_admin_0_countries.geojson
    python3 tools/build_places.py ne_10m_populated_places.geojson ne_50m_admin_0_countries.geojson

Countries: [English, German, latitude, longitude, other names].
Places, the largest first: [English, German if other, region, number of the
country, latitude, longitude].
"""

import json
import pathlib
import sys

# Other names that people type.
ALSO = {
    "United States of America": "USA US Amerika America",
    "United Kingdom": "UK GB England Britain Großbritannien",
    "Netherlands": "Holland",
    "United Arab Emirates": "UAE Emirate",
    "People's Republic of China": "China",
    "Czech Republic": "Czechia Tschechien",
}
# The middle of a large country tells little about the direction to its ends,
# and these islands are far from their country.
EXTRA = [
    ("USA, East Coast", "USA, Ostküste", 40.0, -76.0),
    ("USA, Midwest", "USA, Mittlerer Westen", 41.5, -93.0),
    ("USA, South", "USA, Süden", 31.5, -97.0),
    ("USA, West Coast", "USA, Westküste", 37.5, -121.0),
    ("Alaska", "Alaska", 62.0, -150.0),
    ("Hawaii", "Hawaii", 20.8, -156.5),
    ("Canada, East", "Kanada, Osten", 45.5, -73.5),
    ("Canada, West", "Kanada, Westen", 50.5, -120.0),
    ("Russia, European part", "Russland, europäischer Teil", 55.5, 42.0),
    ("Russia, Siberia", "Russland, Sibirien", 56.5, 88.0),
    ("Russia, Far East", "Russland, Ferner Osten", 47.0, 135.0),
    ("Australia, East", "Australien, Osten", -33.0, 150.0),
    ("Australia, West", "Australien, Westen", -32.0, 117.0),
    ("Brazil, South", "Brasilien, Süden", -25.0, -49.0),
    ("Brazil, North-East", "Brasilien, Nordosten", -7.5, -36.5),
    ("Canary Islands", "Kanarische Inseln", 28.3, -15.8, "Kanaren"),
    ("Azores", "Azoren", 38.0, -27.0),
    ("Madeira", "Madeira", 32.75, -17.0),
    ("Balearic Islands", "Balearen", 39.6, 2.9, "Mallorca"),
    ("Svalbard", "Spitzbergen", 78.5, 16.0),
    ("Galápagos", "Galapagosinseln", -0.6, -90.5),
    ("Easter Island", "Osterinsel", -27.1, -109.35),
    ("Réunion", "Réunion", -21.1, 55.5),
    ("Guadeloupe", "Guadeloupe", 16.25, -61.55),
    ("Martinique", "Martinique", 14.65, -61.0),
    ("French Guiana", "Französisch-Guayana", 4.0, -53.0),
    ("Scotland", "Schottland", 56.8, -4.2),
    ("Wales", "Wales", 52.3, -3.7),
    ("Northern Ireland", "Nordirland", 54.6, -6.7),
    ("Caribbean", "Karibik", 17.0, -66.0),
]


def load(path):
    with open(path, encoding="utf-8") as f:
        return [x["properties"] for x in json.load(f)["features"]]


def main():
    places, countries = load(sys.argv[1]), load(sys.argv[2])
    out, number = [], {}
    for c in sorted(countries, key=lambda c: c["NAME_EN"]):
        number[c["ADM0_A3"]] = len(out)
        name = c["NAME_EN"]
        row = [name, c["NAME_DE"], round(c["LABEL_Y"], 1), round(c["LABEL_X"], 1)]
        out.append(row + ([ALSO[name]] if name in ALSO else []))
    missing = ALSO.keys() - {c[0] for c in out}
    assert not missing, f"no country is called {missing}"
    lines, seen = [], set()
    for p in sorted(places, key=lambda p: (-p["POP_MAX"], p["NAME"])):
        en, de = p["NAME_EN"] or p["NAME"], p["NAME_DE"] or ""
        at = number.get(p["ADM0_A3"])
        if at is None:
            at = number.get(p["SOV_A3"])
        if at is None:
            out.append([p["ADM0NAME"], p["ADM0NAME"], round(p["LATITUDE"], 1), round(p["LONGITUDE"], 1)])
            at = number[p["ADM0_A3"]] = len(out) - 1
        key = (en, p["ADM1NAME"], at)
        if key in seen:
            continue
        seen.add(key)
        lines.append([en, "" if de == en else de, p["ADM1NAME"] or "", at,
                      round(p["LATITUDE"], 2), round(p["LONGITUDE"], 2)])
    have = {c[0] for c in out}
    out += [list(x) for x in EXTRA if x[0] not in have]
    dump = lambda rows: ",\n".join(json.dumps(r, ensure_ascii=False, separators=(",", ":")) for r in rows)
    text = '{"countries":[\n' + dump(out) + '\n],\n"places":[\n' + dump(lines) + "\n]}\n"
    to = pathlib.Path(__file__).parent.parent / "crates/shackhub/web/places.json"
    to.write_text(text, encoding="utf-8")
    print(len(out), "countries,", len(lines), "places,", len(text.encode()) // 1024, "kB")


if __name__ == "__main__":
    main()
