use rust_decimal::{Decimal, RoundingStrategy};

/// The value a `NUMERIC(20,4)` column stores: rounded half away from zero (as PostgreSQL rounds) to 4 decimals,
/// written with exactly 4 decimals.
pub fn round4(value: Decimal) -> Decimal {
    let mut rounded = value.round_dp_with_strategy(4, RoundingStrategy::MidpointAwayFromZero);
    rounded.rescale(4);
    rounded
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn d(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    #[test]
    fn rounds_half_away_from_zero_to_four_places() {
        assert_eq!(round4(d("1.00005")).to_string(), "1.0001");
        assert_eq!(round4(d("1.00004")).to_string(), "1.0000");
        assert_eq!(round4(d("99000")).to_string(), "99000.0000");
        assert_eq!(round4(d("0.0000000000000000000000000001")).to_string(), "0.0000");
    }
}
