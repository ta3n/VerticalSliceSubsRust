//! Opaque keyset-pagination cursor: base64url("yyyy-MM-dd|id") without padding (the Java/.NET format).

use base64::Engine;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::{DecodePaddingMode, general_purpose};
use chrono::NaiveDate;
use uuid::Uuid;

use super::model::problems;
use crate::error::AppResult;

const ENCODER: GeneralPurpose = general_purpose::URL_SAFE_NO_PAD;
const DECODER: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

pub fn encode(start_date: NaiveDate, id: Uuid) -> String {
    ENCODER.encode(format!("{}|{id}", start_date.format("%Y-%m-%d")))
}

pub fn decode(cursor: &str) -> AppResult<(NaiveDate, Uuid)> {
    let parsed = DECODER
        .decode(cursor)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|raw| {
            let (date, id) = raw.split_once('|')?;
            Some((
                NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?,
                Uuid::parse_str(id).ok()?,
            ))
        });
    parsed.ok_or_else(|| problems::invalid_cursor().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_in_the_reference_format() {
        let date = NaiveDate::from_ymd_opt(2026, 9, 5).unwrap();
        let id = Uuid::parse_str("0f8fad5b-d9cb-469f-a165-70867728950e").unwrap();
        let cursor = encode(date, id);
        assert!(!cursor.contains('=') && !cursor.contains('+') && !cursor.contains('/'));
        assert_eq!(
            String::from_utf8(ENCODER.decode(&cursor).unwrap()).unwrap(),
            "2026-09-05|0f8fad5b-d9cb-469f-a165-70867728950e"
        );
        assert_eq!(decode(&cursor).unwrap(), (date, id));
    }

    #[test]
    fn garbage_is_an_invalid_cursor() {
        for bad in [
            "%%%",
            "bm9waXBl",
            &ENCODER.encode("2026-02-30|0f8fad5b-d9cb-469f-a165-70867728950e"),
        ] {
            assert_eq!(decode(bad).unwrap_err().into_problem().slug, "invalid-cursor");
        }
    }
}
