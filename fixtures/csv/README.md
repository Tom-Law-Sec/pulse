# Synthetic bank CSVs

Made up for tests. No real data. Each file covers one case from the brief (§9.4, §10):

- `comma_signed_mdy.csv`: comma, quoted field with a comma, one signed amount column, mm/dd dates, category column, a same-day duplicate that is two real purchases.
- `semicolon_comma_dmy_bom.csv`: UTF-8 with BOM, `;`, metadata lines above the header, `1.234,56` amounts, dd.mm.yyyy, a trailing balance line that must show as an error, not vanish.
- `cp1252_debit_credit.csv`: Windows-1252 (é, €), separate Paid out / Paid in columns, dd/mm.
- `ambiguous_dates.csv`: every day ≤ 12, so dd/mm vs mm/dd must be chosen by the user.
- `tab_iso_time.tsv`: tab-separated, ISO dates with times, `(45.10)` and `9.99-` negatives.
