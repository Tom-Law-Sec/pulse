"""Reproduce the offline UK reference table with Python 3, using only the standard library.

Run this script with the downloaded CoFID 2021 workbook path as the sole argument.
Source, attribution, units and exclusions are documented in README.md.
"""

from collections import Counter
from decimal import Decimal
from hashlib import sha256
from io import BytesIO
from pathlib import Path
import sys
import xml.etree.ElementTree as ET
from zipfile import ZipFile


WORKBOOK_SHA256 = "436e9445ef2adb2a75f3d7edd51302de3adad25385f9795fc94ba58bd030e97d"


def rows(book, sheet, strings):
    root = ET.fromstring(book.read(f"xl/worksheets/sheet{sheet}.xml"))
    for row in root.findall(".//{*}row"):
        fields = {}
        for cell in row.findall("{*}c"):
            value = cell.findtext("{*}v")
            if value is not None:
                col = cell.attrib["r"].rstrip("0123456789")
                fields[col] = strings[int(value)] if cell.get("t") == "s" else value
        yield fields


def amount(value, maximum=100, factor=Decimal(1)):
    if value in (None, "Tr", "N"):
        return "-"
    result = Decimal(value) * factor
    if not 0 <= result <= maximum:
        return "-"
    return format(result.normalize(), "f")


def generate(workbook):
    raw = workbook.read_bytes()
    if sha256(raw).hexdigest() != WORKBOOK_SHA256:
        raise ValueError("Expected the March 2021 CoFID workbook")
    with ZipFile(BytesIO(raw)) as book:
        strings = [
            "".join(t.text or "" for t in s.findall(".//{*}t"))
            for s in ET.fromstring(book.read("xl/sharedStrings.xml"))
        ]
        foods = list(rows(book, 4, strings))[3:]
        minerals = {r["A"]: r for r in list(rows(book, 5, strings))[3:]}

    counts = Counter(food["B"] for food in foods)
    lines = []
    for row in foods:
        if row["D"].startswith("Q"):  # Alcoholic drinks are given per 100 ml.
            continue
        code = row["A"]
        name = " ".join(row["B"].split())
        if counts[row["B"]] > 1:
            name += f" (CoFID {code})"
        # CoFID tables 1.3 and 1.4. Sodium mg to salt g per 100 g.
        values = [amount(row.get("M"), 1000)]
        values.extend(amount(row.get(col)) for col in "JKLQ")
        values.append(amount(minerals[code]["H"], factor=Decimal("0.0025")))
        lines.append("\t".join([name, *values]))
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    table = generate(Path(sys.argv[1]))
    Path(__file__).with_name("foods.tsv").write_bytes(table.encode("utf-8"))
    print(f"{len(table.splitlines())} foods")
