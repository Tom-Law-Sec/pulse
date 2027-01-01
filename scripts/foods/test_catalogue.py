"""Offline tests. Run with python3 -m unittest discover -s scripts/foods."""
import gzip
import json
from pathlib import Path
import sqlite3
import tempfile
import time
import unittest
from unittest.mock import patch

import catalogue as cat


class CatalogueTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.path = self.root / "catalogue.sqlite"
        self.db = sqlite3.connect(self.path)
        self.addCleanup(self.db.close)
        self.db.executescript(cat.SCHEMA)
        self.milk = {"code": "5000181024050", "product_name": "Whole milk",
                     "countries_tags": ["en:united-kingdom"], "last_modified_t": 42,
                     "nutrition": {"aggregated_set": {
                         "per": "100ml", "preparation": "as_sold", "nutrients": {
                             "energy-kcal": {"value": 65, "unit": "kcal"},
                             "proteins": {"value": 3.4, "unit": "g"},
                             "salt": {"value": 0.1, "unit": "g", "source": "estimate"},
                             "fat": {"value": 3600, "unit": "mg"}}}}}

    def apply(self, *changes):
        path = self.root / "delta.gz"
        with gzip.open(path, "wt", encoding="utf-8") as file:
            for p in changes:
                file.write(json.dumps(p) + "\n")
        cat.apply_delta(self.db, path)
        cat.search_index(self.db)

    def test_pouch_and_pot_are_different(self):
        for code in ("5025840005294", "5025840005256"):
            self.assertTrue(cat.gtin(code))
        self.assertFalse(cat.gtin("5025840005295"))
        self.assertFalse(cat.gtin("00000000"))
        pouch = dict(code="5025840005294", product_name="Strawberry Quark", brands="Graham's",
                     nutriments={"energy-kcal_100g": 83, "proteins_100g": 12.4})
        self.apply(pouch, dict(pouch, code="5025840005256"))
        self.assertEqual(self.db.execute("SELECT code FROM names WHERE names MATCH 'pouch'").fetchall(),
                         [("5025840005294",)])
        self.assertEqual(self.db.execute("SELECT kcal,protein,serving FROM products WHERE code='5025840005294'").fetchone(),
                         (83, 12.4, 200))

    def test_new_liquid_format_and_unknown_values(self):
        row = cat.decode(self.milk)
        self.assertIn("100 ml", row[1])
        self.assertEqual(row[3:9], (65, 3.4, None, None, None, None))
        group = self.milk["nutrition"]["aggregated_set"]
        group["per"] = "100g"
        self.assertEqual(cat.decode(self.milk)[3], 65)
        group["preparation"] = "prepared"
        self.assertIsNone(cat.decode(self.milk))

    def test_older_edit_and_changed_code(self):
        self.apply(self.milk, dict(self.milk, last_modified_t=40, product_name="Older"),
                   dict(self.milk, code="5449000006011", product_name="Other", last_modified_t=43))
        self.assertEqual(self.db.execute("SELECT count(*) FROM products").fetchone()[0], 2)
        self.assertEqual(self.db.execute("SELECT count(*) FROM names WHERE names MATCH 'milk'").fetchone()[0], 1)
        self.apply(dict(self.milk, last_modified_t=45, obsolete="on"))
        self.assertEqual(self.db.execute("SELECT code FROM products").fetchall(), [("5449000006011",)])

    def test_failed_or_replayed_feed_keeps_live_file(self):
        t = int(time.time()) - 100
        self.db.execute("INSERT INTO state VALUES (?,?)", (t - 86400, t))
        self.db.commit()
        original = self.path.read_bytes()

        def feed(name, dest, limit):
            if name == "delta/index.txt":
                dest.write_text(f"openfoodfacts_products_{t}_{t+1}.json.gz\n", encoding="ascii")
            else:
                dest.write_bytes(b"truncated")

        tmp = self.root / "stage"
        tmp.mkdir()
        with patch.object(cat, "download", feed), self.assertRaises(gzip.BadGzipFile):
            cat.refresh(self.root, tmp)
        self.assertEqual(self.path.read_bytes(), original)
        with self.assertRaises(ValueError):
            cat.intervals("../../foo.json.gz")
