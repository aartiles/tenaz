//! Times as RFC 3339 text in UTC, as the journal and `run.json` write
//! them.

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// `at` with milliseconds, like JavaScript's `toISOString`: how the run's
/// clock writes times.
pub fn millis(at: OffsetDateTime) -> String {
    let utc = at.to_offset(time::UtcOffset::UTC);
    let truncated = utc
        .replace_nanosecond(u32::from(utc.millisecond()) * 1_000_000)
        .unwrap_or(utc);
    truncated
        .format(&Rfc3339)
        .unwrap_or_else(|_| utc.to_string())
}

/// `at` to the nanosecond, such as the reset time an agent names.
pub fn exact(at: OffsetDateTime) -> String {
    let utc = at.to_offset(time::UtcOffset::UTC);
    utc.format(&Rfc3339).unwrap_or_else(|_| utc.to_string())
}

/// The instant `text` names.
pub fn parse(text: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(text, &Rfc3339).ok()
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    const AT: time::OffsetDateTime = datetime!(2026-12-10 14:00:00.123456 +02:00);

    #[test]
    fn exact_keeps_sub_milliseconds_in_utc() {
        assert_eq!(exact(AT), "2026-12-10T12:00:00.123456Z");
    }

    #[test]
    fn millis_truncates_to_milliseconds_in_utc() {
        assert_eq!(millis(AT), "2026-12-10T12:00:00.123Z");
    }

    #[test]
    fn parse_reads_rfc3339_and_rejects_other_text() {
        assert_eq!(
            parse("2026-12-10T12:00:00Z"),
            Some(datetime!(2026-12-10 12:00:00 UTC))
        );
        assert_eq!(parse("soon"), None);
    }
}
