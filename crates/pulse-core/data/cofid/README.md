# UK reference foods

Source — Public Health England, [McCance and Widdowson’s Composition of Foods Integrated Dataset (CoFID), March 2021](https://www.gov.uk/government/publications/composition-of-foods-integrated-dataset-cofid), tables 1.3 and 1.4. © Crown copyright 2021.

Contains public sector information licensed under the [Open Government Licence v3.0](https://www.nationalarchives.gov.uk/doc/open-government-licence/version/3/).

Pulse uses these generic reference values for offline name searches. They are estimates for the described food, independent of a particular pack or supermarket. The product label takes precedence. Pulse does not use these records to infer barcode ownership.

## Reproducible extraction

Download the [official XLSX](https://assets.publishing.service.gov.uk/media/60538b91e90e07527df82ae4/McCance_Widdowsons_Composition_of_Foods_Integrated_Dataset_2021..xlsx). In this directory, run the following command using Python 3 and the path to your copy. The script checks the workbook digest before reading it.

```sh
python generate.py path/to/cofid.xlsx
```

The UTF-8 TSV contains 2,856 rows. Each row gives the food name, kcal, protein, fat, carbohydrate, total sugars and salt. Nutrient weights are in grams per 100 g of food. Duplicate names retain their CoFID identifiers. The 31 alcoholic beverage entries in group Q have a different basis (per 100 ml) and are excluded.

Salt equivalent is calculated from sodium in milligrams using [UK nutrition labelling guidance](https://assets.publishing.service.gov.uk/media/5a8010d8e5274a2e87db7a62/Nutrition_Technical_Guidance.pdf#page=7). Divide by 1,000 to convert to grams, then multiply by 2.5. A dash denotes an absent, trace, unknown or out-of-range value. In particular, some [CoFID](https://assets.publishing.service.gov.uk/media/60538e66d3bf7f03249bac58/McCance_and_Widdowsons_Composition_of_Foods_integrated_dataset_2021.pdf) carbohydrate values expressed in monosaccharide equivalents exceed Pulse's 100 g limit and are left unknown.
