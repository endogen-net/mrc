//! Emitter-owned wall-clock conversion; durations use monotonic clocks elsewhere.
pub fn timestamp_ms() -> std::io::Result<i64> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let millis = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => i128::try_from(duration.as_millis()).map_err(std::io::Error::other)?,
        Err(error) => -i128::try_from(error.duration().as_millis()).map_err(std::io::Error::other)?,
    };
    i64::try_from(millis).map_err(std::io::Error::other)
}
