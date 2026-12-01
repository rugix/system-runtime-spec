//! Parse the command-line syntax for durations.

/// Parse a duration in whole milliseconds, allowing zero.
pub(crate) fn parse_duration(input: &str) -> Result<u64, &'static str> {
    const SYNTAX_ERROR: &str = "expected a nonnegative integer followed by ms, s, m, h, or d";
    let unit_start = input
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(input.len());
    let (amount, unit) = input.split_at(unit_start);
    if amount.is_empty() {
        return Err(SYNTAX_ERROR);
    }
    let factor = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return Err(SYNTAX_ERROR),
    };
    amount
        .parse::<u64>()
        .ok()
        .and_then(|amount| amount.checked_mul(factor))
        .ok_or("duration must fit in a 64-bit millisecond count")
}

pub(crate) fn parse_positive_duration(input: &str) -> Result<u64, &'static str> {
    let millis = parse_duration(input)?;
    if millis == 0 {
        return Err("duration must be positive");
    }
    Ok(millis)
}
