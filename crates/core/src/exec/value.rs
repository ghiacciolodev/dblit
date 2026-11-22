//! Values as the interface receives them. JavaScript numbers are doubles, so anything that
//! would lose precision travels as text: integers beyond 2^53, decimals, 128-bit integers.

use std::fmt::Write as _;

use serde::Serialize;

/// One value. Serialised untagged: `null`, `true`, `1.5` or `"text"`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(untagged)]
pub enum Cell {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
}

/// What a column holds, so the table can align numbers and the chart can pick axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum CellKind {
    Integer,
    Real,
    Decimal,
    Boolean,
    Text,
    Date,
    Time,
    Timestamp,
    Interval,
    Blob,
    Nested,
    Unknown,
}

/// The largest integer a double represents exactly.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

pub(crate) fn integer(value: i64) -> Cell {
    if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
        #[allow(clippy::cast_precision_loss)] // Exact within the safe range checked above.
        Cell::Number(value as f64)
    } else {
        Cell::Text(value.to_string())
    }
}

pub(crate) fn wide_integer(value: i128) -> Cell {
    i64::try_from(value).map_or_else(|_| Cell::Text(value.to_string()), integer)
}

pub(crate) fn unsigned(value: u64) -> Cell {
    i64::try_from(value).map_or_else(|_| Cell::Text(value.to_string()), integer)
}

pub(crate) fn real(value: f64) -> Cell {
    // JSON has no NaN or infinity; text keeps them visible instead of turning them into null.
    if value.is_finite() {
        Cell::Number(value)
    } else {
        Cell::Text(value.to_string())
    }
}

/// Shows the size and the first bytes in hex: enough to recognise a value without shipping
/// megabytes of binary data to the interface.
pub(crate) fn blob(bytes: &[u8]) -> Cell {
    const PREVIEW: usize = 16;
    let mut out = String::with_capacity(PREVIEW * 2 + 24);
    out.push_str("0x");
    for byte in bytes.iter().take(PREVIEW) {
        let _ = write!(out, "{byte:02x}");
    }
    if bytes.len() > PREVIEW {
        out.push('…');
    }
    let _ = write!(out, " ({} bytes)", bytes.len());
    Cell::Text(out)
}

/// Civil date for a day count since 1970-01-01 (Howard Hinnant's algorithm), so dates need no
/// extra crate.
pub(crate) fn date_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

pub(crate) fn time_from_micros(micros: i64) -> String {
    let total_seconds = micros.div_euclid(1_000_000);
    let fraction = micros.rem_euclid(1_000_000);
    let (h, m, s) = (
        total_seconds / 3600,
        (total_seconds / 60) % 60,
        total_seconds % 60,
    );
    if fraction == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}.{fraction:06}")
    }
}

pub(crate) fn timestamp_from_micros(micros: i64) -> String {
    let days = micros.div_euclid(86_400_000_000);
    let rest = micros.rem_euclid(86_400_000_000);
    format!("{} {}", date_from_days(days), time_from_micros(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_switch_to_text_past_the_safe_range() {
        assert_eq!(
            integer(MAX_SAFE_INTEGER),
            Cell::Number(9_007_199_254_740_991.0)
        );
        assert_eq!(
            integer(MAX_SAFE_INTEGER + 1),
            Cell::Text("9007199254740992".into())
        );
        assert_eq!(wide_integer(i128::MAX), Cell::Text(i128::MAX.to_string()));
        assert_eq!(unsigned(u64::MAX), Cell::Text(u64::MAX.to_string()));
    }

    #[test]
    fn non_finite_reals_stay_visible() {
        assert_eq!(real(f64::NAN), Cell::Text("NaN".into()));
        assert_eq!(real(1.5), Cell::Number(1.5));
    }

    #[test]
    fn dates_and_times() {
        assert_eq!(date_from_days(0), "1970-01-01");
        assert_eq!(date_from_days(19_782), "2024-02-29");
        assert_eq!(date_from_days(-1), "1969-12-31");
        assert_eq!(time_from_micros(3_723_000_000), "01:02:03");
        assert_eq!(
            timestamp_from_micros(1_709_208_000_500_000),
            "2024-02-29 12:00:00.500000"
        );
    }

    #[test]
    fn blobs_are_summarised() {
        assert_eq!(blob(&[0xde, 0xad]), Cell::Text("0xdead (2 bytes)".into()));
        let long = vec![0u8; 40];
        let Cell::Text(text) = blob(&long) else {
            panic!("expected text")
        };
        assert!(text.ends_with("… (40 bytes)"));
    }

    #[test]
    fn cells_serialise_untagged() {
        let json = serde_json::to_string(&vec![
            Cell::Null,
            Cell::Bool(true),
            Cell::Number(2.5),
            Cell::Text("a".into()),
        ])
        .unwrap();
        assert_eq!(json, r#"[null,true,2.5,"a"]"#);
    }
}
