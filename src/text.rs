//! Text helpers shared by the UI.

/// Formats a count with its singular or plural noun.
///
/// The plural is used for every count other than exactly one, including zero.
pub fn plural(count: usize, singular: &str, plural: &str) -> String {
    let noun = if count == 1 { singular } else { plural };
    format!("{count} {noun}")
}

pub const SECONDS_PER_DAY: i64 = 86_400;

pub fn format_page_date(ts: i64) -> String {
    format_timestamp(ts, -3 * 3600)
}

pub fn show_absolute_edit_date(age: i64, preference: Option<bool>) -> bool {
    preference.unwrap_or(age >= SECONDS_PER_DAY)
}

pub fn format_edit_date(updated_at: i64, age: i64, absolute: bool) -> String {
    if updated_at == 0 {
        return "Nunca editada".to_owned();
    }
    if absolute {
        return format!("Editada em {}", format_page_date(updated_at));
    }
    match age {
        ..=59 => "Editada agora".to_owned(),
        60..=3_599 => format!("Editada há {} min", age / 60),
        3_600..SECONDS_PER_DAY => format!("Editada há {} h", age / 3600),
        _ => {
            let days = age / SECONDS_PER_DAY;
            let unit = if days == 1 { "dia" } else { "dias" };
            format!("Editada há {days} {unit}")
        }
    }
}

pub(crate) fn format_timestamp(ts: i64, offset_seconds: i64) -> String {
    let secs = ts.rem_euclid(SECONDS_PER_DAY) + offset_seconds;
    let days = ts.div_euclid(SECONDS_PER_DAY) + secs.div_euclid(SECONDS_PER_DAY);
    let secs = secs.rem_euclid(SECONDS_PER_DAY);
    // civil_from_days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{day:02}/{month:02}/{year:04} {:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_uses_plural() {
        assert_eq!(plural(0, "resultado", "resultados"), "0 resultados");
    }

    #[test]
    fn one_uses_singular() {
        assert_eq!(plural(1, "resultado", "resultados"), "1 resultado");
    }

    #[test]
    fn two_uses_plural() {
        assert_eq!(plural(2, "resultado", "resultados"), "2 resultados");
    }

    #[test]
    fn relative_edit_date_uses_minutes_and_hours() {
        let updated_at = 1_700_000_000;
        assert_eq!(format_edit_date(updated_at, 0, false), "Editada agora");
        assert_eq!(format_edit_date(updated_at, 59, false), "Editada agora");
        assert_eq!(format_edit_date(updated_at, 300, false), "Editada há 5 min");
        assert_eq!(format_edit_date(updated_at, 7200, false), "Editada há 2 h");
        assert_eq!(format_edit_date(0, 7200, false), "Nunca editada");
        assert_eq!(format_edit_date(0, 7200, true), "Nunca editada");
    }

    #[test]
    fn edit_date_switches_at_24_hours_unless_overridden() {
        let updated_at = 1_700_000_000;
        for (age, preference, expected) in [
            (SECONDS_PER_DAY - 1, None, "Editada há 23 h"),
            (SECONDS_PER_DAY, None, "Editada em 14/11/2023 19:13"),
            (SECONDS_PER_DAY, Some(false), "Editada há 1 dia"),
            (2 * SECONDS_PER_DAY, Some(false), "Editada há 2 dias"),
            (0, Some(true), "Editada em 14/11/2023 19:13"),
        ] {
            let absolute = show_absolute_edit_date(age, preference);
            assert_eq!(format_edit_date(updated_at, age, absolute), expected);
        }
    }

    #[test]
    fn page_date_uses_fixed_utc_minus_three_across_midnight() {
        assert_eq!(format_page_date(0), "31/12/1969 21:00");
        assert_eq!(format_page_date(951_868_800), "29/02/2000 21:00");
        assert_eq!(format_page_date(1_700_000_000), "14/11/2023 19:13");
    }
}
