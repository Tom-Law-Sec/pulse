//! Generic UK foods from CoFID 2021. These are name suggestions, never barcode matches.
//! See `data/cofid/README.md` for Crown copyright, OGL v3.0 and conversion details.

use pulse_types::{FoodData, Nutrients};
use std::sync::LazyLock;

const TABLE: &str = include_str!("../data/cofid/foods.tsv");

// Keep the numbers as text until a row is selected for display.
static INDEX: LazyLock<Vec<(String, &'static str)>> = LazyLock::new(|| {
    TABLE
        .lines()
        .filter_map(|row| row.split_once('\t').map(|(name, _)| (normalise(name), row)))
        .collect()
});

fn normalise(s: &str) -> String {
    s.to_lowercase()
        .replace("yoghurt", "yogurt")
        .replace('è', "e")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse(row: &str) -> Option<FoodData> {
    let mut fields = row.split('\t');
    let name = fields.next()?.to_owned();
    let mut value = || match fields.next()? {
        "-" => Some(None),
        number => number.parse::<f64>().ok().map(Some),
    };
    Some(FoodData {
        name,
        barcode: None,
        brand: None,
        serving_g: None,
        per_100g: Nutrients {
            kcal: value()?,
            protein: value()?,
            fat: value()?,
            carbs: value()?,
            sugar: value()?,
            salt: value()?,
        },
    })
}

/// Search by words in any order. Prefer matches in the food name over words
/// further down the description, such as ingredients in a prepared dish.
pub fn search(query: &str, limit: usize) -> Vec<FoodData> {
    if limit == 0 || query.len() > 512 {
        return vec![];
    }
    let query = normalise(query);
    let words: Vec<_> = query
        .split_whitespace()
        .filter(|s| !matches!(*s, "aldi" | "lidl" | "tesco" | "morrisons"))
        .collect();
    if words.is_empty() || words.len() > 16 || words.iter().all(|word| word.len() < 2) {
        return vec![];
    }
    let phrase = words.join(" ");
    let mut matches: Vec<_> = INDEX
        .iter()
        .filter_map(|(name, row)| {
            let mut last = 0;
            for word in &words {
                let i = name.split_whitespace().position(|w| w.starts_with(word))?;
                last = last.max(i);
            }
            let rank = (
                !name.starts_with(&phrase),
                last,
                !name.contains("average"),
                name.len(),
            );
            Some((rank, *row))
        })
        .collect();
    matches.sort_unstable();
    matches
        .into_iter()
        .take(limit)
        .filter_map(|(_, row)| parse(row))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_rows_are_valid_and_never_claim_a_pack_match() {
        assert_eq!(INDEX.len(), 2856);
        for (_, row) in INDEX.iter() {
            let food = parse(row).unwrap();
            assert!(food.brand.is_none() && food.barcode.is_none() && food.serving_g.is_none());
            assert_eq!(crate::validate_food(&food).unwrap(), food);
        }
    }

    #[test]
    fn uk_terms_rank_generic_foods_before_recipes() {
        let milk = search("Tesco semi skimmed milk", 1);
        assert_eq!(milk.len(), 1);
        assert_eq!(milk[0].name, "Milk, semi-skimmed, pasteurised, average");
        assert_eq!(milk[0].per_100g.kcal, Some(46.0));
        assert_eq!(
            search("plain Greek yoghurt", 1)[0].name,
            "Yogurt, Greek style, plain"
        );
        assert!(search("Lidl", 5).is_empty());
        assert!(search("", 5).is_empty());
        assert!(search("milk", 0).is_empty());
    }

    #[test]
    fn label_values_are_per_100g_and_traces_stay_unknown() {
        let beans = search("baked beans tomato sauce", 1);
        let nutrients = &beans[0].per_100g;
        assert_eq!(nutrients.protein, Some(5.0));
        assert_eq!(nutrients.salt, Some(0.6525));
        assert_eq!(search("banana flesh", 1)[0].per_100g.salt, None);
        assert!(search("wine red", 8).iter().all(|f| f.name != "Wine, red"));
    }
}
