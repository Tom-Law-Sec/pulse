# Pulse food catalogue

The optional hub catalogue contains public product data from [Open Food Facts contributors](https://world.openfoodfacts.org/data) under the [ODbL 1.0](https://opendatacommons.org/licenses/odbl/1-0/). The database stays separate from personal sync. Only a selected or scanned product goes into the existing food cache. No changes to the sync schema are needed.

## Install on a Linux hub

Use Pulse 0.1.19 or later on both sides. The updater needs Python 3.11+, SQLite with FTS5, curl and a systemd user session. Allow several GB of temporary space for the compressed snapshot and staged database. From the repository root as the account running the hub, run

```sh
python3 -B -m unittest discover -s scripts/foods
install -d -m 700 ~/.local/share/pulse-food ~/.config/systemd/user
install -m 600 scripts/foods/catalogue.py ~/.local/share/pulse-food/
install -m 600 scripts/foods/pulse-food-refresh.service scripts/foods/pulse-food-refresh.timer ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user start pulse-food-refresh.service
systemctl --user enable --now pulse-food-refresh.timer
```

Set `PULSE_FOOD_DB` to the absolute path of `~/.local/share/pulse-food/catalogue.sqlite` in the hub service environment. For a systemd user unit, add the following with `systemctl --user edit pulse-hub` and restart the updated hub when idle.

```ini
[Service]
Environment=PULSE_FOOD_DB=%h/.local/share/pulse-food/catalogue.sqlite
```

The service checks the [daily export list](https://static.openfoodfacts.org/data/delta/index.txt) at 09:00 UTC plus up to ten minutes of jitter. Missed starts run at the next user service startup. Use a persistent user manager for unattended updates after reboot. Overlapping files are replayed in chronological order with modification checks. A feed gap outside the retained history or a snapshot older than 30 days triggers a new bulk import. Stale, malformed or incomplete downloads and large drops in product counts leave the last published file in place. The service retries failed runs twice at 45-minute intervals. Inspect freshness with

```sh
systemctl --user list-timers pulse-food-refresh.timer
journalctl --user -u pulse-food-refresh.service -n 15
PULSE_TEST_CATALOGUE="$HOME/.local/share/pulse-food/catalogue.sqlite" cargo test -p pulse-hub --test http live_food_catalogue -- --ignored --nocapture
```

To disable this feature, remove the environment entry, restart the hub and disable the timer with `systemctl --user disable --now pulse-food-refresh.timer`. Previously selected products remain available on the phone.

## Matching and limits

- Paired phones make authenticated POST requests on the existing pinned connection. `/v1/foods/lookup` takes a barcode and returns one food or null. `/v1/foods/search` accepts a submitted query in `q` and returns up to 20 foods. Requests are read-only and the catalogue stores no queries.
- Exact scans include imports from around the world. The index requires a valid code, a name and at least one usable nutrient. It never uses fuzzy text matching to identify a scanned pack. A new barcode needs a source record of its own.
- Name search prioritises products tagged for the UK. Additional retailer names and the 50 prefix help surface candidates with missing country tags. These signals do not establish where a product is sold. A short list may be supplemented by Open Food Facts online search.
- The daily feed supports legacy nutrients and as-sold structured nutrition. Unknowns stay blank. For updated drinks marked “per 100 ml, enter ml”, use the volume in ml in the amount field. The legacy interface uses a single numeric field labelled in grams. Check the packet before logging.
- A descriptive label for [Graham’s strawberry Protein 25 pouch](https://www.grahamsfamilydairy.com/our-products/protein-25/protein-25-pouch-strawberry/) helps find the record listed as Strawberry Quark. Its nutrition is read from the feed. A different pot or flavour retains its own code.
- Coverage and corrections depend on source contributions. Variable-price labels and retailer-specific barcodes may be ambiguous. Daily changes update the server index. They leave existing phone foods, custom labels and past meals alone.
