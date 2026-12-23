//! Numbers as an agent reads them: rounded, short, and times as a clock shows them.

/// `value` with at most `places` decimal places; halves go away from zero.
pub(crate) fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

/// A number without a needless ".0" or a minus before zero.
pub(crate) fn num(value: f64) -> String {
    format!("{}", value + 0.0)
}

/// Seconds as `m:ss`, or `h:mm:ss` from one hour on.
pub(crate) fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0).round() as u64;
    let (hours, minutes, rest) = (whole / 3600, (whole % 3600) / 60, whole % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{rest:02}")
    } else {
        format!("{minutes}:{rest:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_short_and_times_like_a_clock() {
        assert_eq!((round(1.005, 1), round(-2.25, 1)), (1.0, -2.3));
        assert_eq!(
            (num(-0.0), num(3.0), num(0.25)),
            ("0".into(), "3".into(), "0.25".into())
        );
        assert_eq!(
            (clock(4.6), clock(3723.0)),
            ("0:05".into(), "1:02:03".into())
        );
    }
}
