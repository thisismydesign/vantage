use std::collections::BTreeMap;

pub const BASES: [&str; 2] = ["EUR", "USD"];

/// Sorted by key; keys are ISO times or dates, compared as strings.
pub type Points = Vec<(String, f64)>;
/// USD→currency points per currency code. USD itself needs no entry.
pub type RateBook<'a> = BTreeMap<&'a str, &'a [(String, f64)]>;
/// Per base currency.
pub type Converted<T> = BTreeMap<&'static str, T>;

/// The last rate at or before the key, else the first.
fn rate_at(series: &[(String, f64)], key: &str) -> Option<f64> {
    let after = series.partition_point(|(at, _)| at.as_str() <= key);
    series.get(after.saturating_sub(1)).map(|(_, rate)| *rate)
}

pub fn convert(value: f64, native: &str, base: &str, key: &str, rates: &RateBook) -> Option<f64> {
    if native == base {
        return Some(value);
    }
    let usd_to = |currency: &str| match currency {
        "USD" => Some(1.0),
        _ => rate_at(rates.get(currency)?, key).filter(|rate| *rate != 0.0),
    };
    Some(value / usd_to(native)? * usd_to(base)?)
}

pub fn convert_points(
    points: &Points,
    native: &str,
    rates: &RateBook,
) -> Converted<Vec<Option<f64>>> {
    let all =
        |base| points.iter().map(move |(key, value)| convert(*value, native, base, key, rates));
    BASES.map(|base| (base, all(base).collect())).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(points: &[(&str, f64)]) -> Points {
        points.iter().map(|(key, value)| (key.to_string(), *value)).collect()
    }

    fn eur() -> Points {
        points(&[("2026-10-14T00:00:00.000Z", 0.9), ("2026-10-15T00:00:00.000Z", 0.8)])
    }

    #[test]
    fn takes_the_last_rate_at_or_before_the_key_else_the_first() {
        assert_eq!(rate_at(&eur(), "2026-10-14T12:00:00.000Z"), Some(0.9));
        assert_eq!(rate_at(&eur(), "2026-10-15T00:00:00.000Z"), Some(0.8));
        assert_eq!(rate_at(&eur(), "2026-10-13T00:00:00.000Z"), Some(0.9));
        assert_eq!(rate_at(&[], "2026-10-13T00:00:00.000Z"), None);
    }

    #[test]
    fn pivots_through_usd_with_the_rate_valid_at_that_time() {
        let (eur, gbp) = (eur(), points(&[("2026-10-14T00:00:00.000Z", 0.75)]));
        let rates = RateBook::from([("EUR", &eur[..]), ("GBP", &gbp[..])]);
        let to_eur = |value, native, key| {
            convert(value, native, "EUR", key, &rates).map(|value| format!("{value:.2}"))
        };
        // 100 GBP → USD at 0.75 → 133.33 USD → EUR at 0.9 → 120 EUR.
        assert_eq!(to_eur(100.0, "GBP", "2026-10-14T12:00:00.000Z").as_deref(), Some("120.00"));
        assert_eq!(to_eur(100.0, "GBP", "2026-10-15T12:00:00.000Z").as_deref(), Some("106.67"));
        assert_eq!(to_eur(100.0, "USD", "2026-10-15T12:00:00.000Z").as_deref(), Some("80.00"));
        assert_eq!(to_eur(100.0, "EUR", "2026-10-15T12:00:00.000Z").as_deref(), Some("100.00"));
        assert_eq!(to_eur(100.0, "KRW", "2026-10-15T12:00:00.000Z"), None);
    }

    #[test]
    fn aligns_every_base_with_the_points() {
        let eur = eur();
        let rates = RateBook::from([("EUR", &eur[..])]);
        let ten = points(&[("2026-10-14T10:00:00.000Z", 10.0), ("2026-10-15T10:00:00.000Z", 10.0)]);
        let converted = convert_points(&ten, "USD", &rates);
        assert_eq!(converted["USD"], [Some(10.0), Some(10.0)]);
        assert_eq!(converted["EUR"], [Some(9.0), Some(8.0)]);
    }
}
