//! Finish markers use owner-measured duration, never attachment or receipt time.
use presentation::model::Purpose;

pub fn settlement(status: &str, elapsed_ms: Option<u64>, uncertain: bool) -> (String, Purpose) {
    let label = if status == "completed" { "finished" } else { status };
    let purpose = match status {
        "failed" => Purpose::Error,
        _ if uncertain => Purpose::Warning,
        "completed" => Purpose::Success,
        "cancelled" | "limit" => Purpose::Warning,
        _ => Purpose::Status,
    };
    let marker = match elapsed_ms {
        Some(ms) => {
            let duration = duration(ms / 1000);
            format!("<{label}: {duration}>")
        }
        None => format!("<{label}>"),
    };
    (marker, purpose)
}

pub(super) fn duration(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{}h {}m {}s", seconds / 3600, seconds / 60 % 60, seconds % 60)
    } else if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_time_is_compact_and_uses_whole_seconds() {
        for (ms, expected) in [
            (0, "0s"), (999, "0s"), (1000, "1s"), (59999, "59s"),
            (60000, "1m 0s"), (134000, "2m 14s"),
            (3599999, "59m 59s"), (3600000, "1h 0m 0s"),
            (90061000, "25h 1m 1s"),
        ] {
            assert_eq!(settlement("completed", Some(ms), false),
                (format!("<finished: {expected}>"), Purpose::Success));
        }
    }

    #[test]
    fn outcome_labels_and_semantic_colors_are_preserved() {
        for (status, label, purpose) in [
            ("completed", "finished", Purpose::Success),
            ("failed", "failed", Purpose::Error),
            ("cancelled", "cancelled", Purpose::Warning),
            ("limit", "limit", Purpose::Warning),
            ("settled", "settled", Purpose::Status),
        ] {
            assert_eq!(settlement(status, Some(38000), false),
                (format!("<{label}: 38s>"), purpose));
            assert_eq!(settlement(status, None, false), (format!("<{label}>"), purpose));
        }
        assert_eq!(settlement("completed", Some(1000), true).1, Purpose::Warning);
        assert_eq!(settlement("failed", Some(1000), true).1, Purpose::Error);
    }
}
