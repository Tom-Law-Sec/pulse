#!/usr/bin/env python3
"""Build a read-only Pulse food catalogue from Open Food Facts (ODbL).
Linux, Python 3.11+, SQLite with FTS5, curl. Never opens a personal database.
"""
import argparse
import contextlib
import fcntl
import gzip
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import tempfile
import time

ROOT = "https://static.openfoodfacts.org/data/"
BASE = "en.openfoodfacts.org.products.csv.gz"
DAY = 86400
SHOPS = re.compile(r"\b(?:tesco|sainsbury'?s|morrisons|asda|waitrose|ocado|marks (?:and|&) spencer|m&s|iceland|farmfoods|the co-operative|coop uk|co-op uk|aldi uk|lidl uk)\b", re.I)
SCHEMA = """
CREATE TABLE products(
    code TEXT PRIMARY KEY, name TEXT NOT NULL, brand TEXT, kcal REAL,
    protein REAL, fat REAL, carbs REAL, sugar REAL, salt REAL, serving REAL,
    uk INTEGER NOT NULL, modified INTEGER NOT NULL
) WITHOUT ROWID;
CREATE VIRTUAL TABLE names USING fts5(code UNINDEXED, terms, tokenize='unicode61 remove_diacritics 2');
CREATE TABLE state(base INTEGER NOT NULL, cursor INTEGER NOT NULL);
"""
PUT = """INSERT INTO products VALUES (?,?,?,?,?,?,?,?,?,?,?,?)
ON CONFLICT(code) DO UPDATE SET
name=excluded.name, brand=excluded.brand, kcal=excluded.kcal, protein=excluded.protein,
fat=excluded.fat, carbs=excluded.carbs, sugar=excluded.sugar, salt=excluded.salt,
serving=excluded.serving, uk=excluded.uk, modified=excluded.modified
WHERE excluded.modified >= products.modified"""
MACROS = ("proteins", "fat", "carbohydrates", "sugars", "salt")


def gtin(code: str) -> bool:
    if len(code) not in (8, 12, 13, 14) or not code.isascii() or not code.isdecimal():
        return False
    return (3 * sum(map(int, code[-2::-2])) + sum(map(int, code[::-2]))) % 10 == 0 and bool(code.strip("0"))


def number(value, limit=100):
    if value is None or value == "" or isinstance(value, bool):
        return None
    try:
        n = float(value)
        return n if 0 <= n <= limit else None
    except (ValueError, TypeError):
        return None


def clean(value) -> str:
    return " ".join(value.split())[:200] if isinstance(value, str) else ""


def product(code, name, brand, stores, tags, modified, kcal, kj, macros, serving):
    name, brand = clean(name), clean(brand)
    kcal = number(kcal, 1000)
    if kcal is None and (energy := number(kj, 4184)) is not None:
        kcal = energy / 4.184
    macros = [number(n) for n in macros]
    serving = number(serving, 5000) or None
    # The pack is listed as "Strawberry Quark" in OFF. Curate the label only
    # while that identity still matches. Daily nutrients come from the feed.
    if code == "5025840005294" and "graham" in brand.lower() and "strawber" in name.lower():
        name = "Strawberry High Protein 25g Yogurt Pouch (200g)"
        brand = "Graham's The Family Dairy"
        serving = serving or 200
    if not name or (kcal is None and all(n is None for n in macros)):
        return None
    # Keep imports worldwide for exact scans. UK name search also covers
    # records with no country tag and a recognisable retailer or GS1 prefix.
    uk = 2 if "en:united-kingdom" in tags else int(
        code.zfill(14).startswith("050") or bool(SHOPS.search(brand + " " + clean(stores))))
    return (code, name, brand or None, kcal, *macros, serving, uk, int(modified or 0))


def snapshot(path):
    # OFF's "CSV" is one product per line with literal tabs, no CSV quoting.
    with gzip.open(path) as stream:
        header = stream.readline().decode().rstrip("\r\n").split("\t")
        columns = [header.index(k) for k in (
            "code", "product_name", "generic_name", "brands", "stores", "countries_tags",
            "last_modified_t", "energy-kcal_100g", "energy_100g", "serving_quantity",
            *(k + "_100g" for k in MACROS))]
        for line in stream:
            fields = line.rstrip(b"\r\n").split(b"\t")
            if len(fields) != len(header):
                continue
            code, name, generic, brand, stores, tags, stamp, kcal, kj, serving, *macros = (
                fields[i].decode("utf-8", "replace") for i in columns)
            if gtin(code):
                row = product(code, name or generic, brand, stores, tags.split(","), stamp,
                              kcal, kj, macros, serving)
                if row:
                    yield row


def decode(p):
    old = p.get("nutriments") or {}
    group = (p.get("nutrition") or {}).get("aggregated_set") or {}
    values = group.get("nutrients", {}) if (
        group.get("per") in ("100g", "100ml") and group.get("preparation") == "as_sold") else {}

    def nutrient(key, unit="g"):
        entry = values.get(key) or {}
        if entry.get("source") == "estimate":
            return None
        if entry.get("unit") == unit and entry.get("value") is not None:
            return entry["value"]
        return old.get(key + "_100g")

    kj = nutrient("energy-kj", "kJ")
    name = p.get("product_name_en") or p.get("product_name") or p.get("generic_name")
    if name and values and group.get("per") == "100ml":
        # Pulse v1 has one quantity field. Preserve the declared basis visibly.
        name = clean(name)[:170] + " (per 100 ml, enter ml)"
    return product(
        p["code"], name,
        p.get("brands"), p.get("stores"), p.get("countries_tags") or [], p.get("last_modified_t"),
        nutrient("energy-kcal", "kcal"), kj if kj is not None else nutrient("energy", "kJ"),
        [nutrient(k) for k in MACROS],
        p.get("serving_quantity") if p.get("serving_quantity_unit") in (None, "g", "ml") else None)


def apply_delta(db, path):
    updated = 0
    with gzip.open(path, "rt", encoding="utf-8") as stream:
        for line in stream:
            p = json.loads(line)
            code = str(p.get("code") or "")
            if not gtin(code):
                continue
            p["code"] = code
            if any(p.get(key) in (1, "1", "on", "yes")
                   for key in ("deleted", "obsolete", "no_nutrition_data")):
                db.execute("DELETE FROM products WHERE code=? AND modified<=?",
                           (code, int(p["last_modified_t"])))
            elif row := decode(p):
                db.execute(PUT, row)
            else:
                continue
            updated += 1
    if not updated:
        raise ValueError("No usable products in daily export")
    print(f"{path.name}: {updated} usable records", flush=True)


def search_index(db):
    # Rebuild from the final rows, so renamed or removed products disappear.
    db.execute("DELETE FROM names")
    db.execute("""INSERT INTO names(code,terms)
        SELECT code,replace(replace(name || ' ' || coalesce(brand,''),'''',''),'’','') ||
        CASE WHEN code='5025840005294' AND name LIKE 'Strawberry High Protein %'
             THEN ' yoghurt quark 25 gram g' ELSE '' END
        FROM products WHERE uk>0""")


def download(name: str, dest: Path, limit: int):
    subprocess.run(["curl", "-q", "--proto", "=https", "--proto-redir", "=https",
                    "-fsSL", "--max-redirs", "3", "--retry", "2", "--connect-timeout", "15",
                    "--max-time", "1800", "--max-filesize", str(limit), "--limit-rate", "12M",
                    "-A", "Pulse (+https://github.com/Tom-Law-Sec/pulse)", "-R", "-o",
                    str(dest), ROOT + name], check=True)


def intervals(index: str):
    rows = []
    for line in index.splitlines():
        m = re.fullmatch(r"openfoodfacts_products_(\d{10})_(\d{10})\.json\.gz", line)
        if not m or int(m[1]) >= int(m[2]):
            raise ValueError("Invalid daily filename")
        rows.append((int(m[1]), int(m[2]), line))
    if not 1 <= len(rows) <= 64:
        raise ValueError("Unexpected daily index size")
    return sorted(rows)


def refresh(folder: Path, tmp: Path, initial: Path | None = None):
    live = folder / "catalogue.sqlite"
    stage = tmp / live.name
    index = tmp / "index.txt"
    download("delta/index.txt", index, 65536)
    deltas = intervals(index.read_text(encoding="ascii"))
    now = int(time.time())
    newest = deltas[-1][1]
    if not now - 3 * DAY <= newest <= now + 3600:
        raise ValueError("Daily feed outside freshness window")
    base = cursor = previous = 0
    if live.exists():
        with contextlib.closing(sqlite3.connect(live.as_uri() + "?mode=ro", uri=True)) as db:
            base, cursor = db.execute("SELECT base,cursor FROM state").fetchone()
            previous = db.execute("SELECT count(*) FROM products").fetchone()[0]
        if newest < cursor:
            raise ValueError("Daily feed moved backwards")
    rebuild = cursor < deltas[0][0] or base < now - 30 * DAY or initial is not None
    if not rebuild and cursor == newest:
        print(f"Already current through {cursor} ({previous} products)")
        return
    if rebuild:
        source = initial or tmp / "base.csv.gz"
        if initial is None:
            download(BASE, source, 4 << 30)
        base = int(source.stat().st_mtime)
        # Exports take hours to generate. Replay overlapping days, comparing
        # product timestamps so an older edit cannot replace a newer one.
        if not deltas[0][0] <= base <= now + 3600:
            raise ValueError("Snapshot cannot be joined to daily feed")
        cursor = max(deltas[0][0], min(newest, base - 2 * DAY))
    else:
        shutil.copyfile(live, stage)
    with contextlib.closing(sqlite3.connect(stage)) as db:
        db.execute("PRAGMA cache_size=-131072")
        db.execute("PRAGMA journal_mode=OFF")  # disposable staging database only
        if rebuild:
            db.executescript(SCHEMA)
            db.executemany(PUT, snapshot(source))
            print("Loaded base export", flush=True)
        for start, end, filename in deltas:
            if end <= cursor:
                continue
            if start > cursor:
                raise ValueError("Gap in daily feed")
            path = tmp / filename
            download("delta/" + filename, path, 512 << 20)
            apply_delta(db, path)
            cursor = end
        search_index(db)
        total, tagged, names = db.execute(
            "SELECT count(*),sum(uk=2),sum(uk>0) FROM products").fetchone()
        if total < max(100000, previous * .90) or tagged < 10000:
            raise ValueError("Catalogue shrank unexpectedly")
        db.execute("DELETE FROM state")
        db.execute("INSERT INTO state VALUES (?,?)", (base, cursor))
        db.commit()
        if db.execute("PRAGMA quick_check").fetchone() != ("ok",):
            raise ValueError("Invalid catalogue")
    os.replace(stage, live)
    print(f"Published {total} barcodes, {tagged} UK-tagged, {names} searchable, through {cursor}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--initial", type=Path, help="Local OFF gzip with original mtime")
    args = parser.parse_args()
    folder = args.directory.resolve()
    os.umask(0o077)
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    with (folder / ".refresh.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with tempfile.TemporaryDirectory(dir=folder) as tmp:
            refresh(folder, Path(tmp), args.initial)


if __name__ == "__main__":
    main()
