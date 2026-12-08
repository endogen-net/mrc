//! CLI-owned, per-run aggregate snapshots. Never stores scripts or individual launches.
use super::ExecStats;
use rusqlite::{Connection, params};
use std::{path::Path, time::{SystemTime, UNIX_EPOCH}};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

pub const RETENTION_DAYS: i64 = 90;
const RETENTION_MS: i64 = RETENTION_DAYS * 24 * 60 * 60 * 1000;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}
fn open(path: &Path) -> Result<Connection, Error> {
    let parent = path.parent().ok_or("statistics path has no parent")?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    // Private on creation; do not alter permissions on existing user directories.
    std::fs::OpenOptions::new().write(true).create(true).mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW).open(path)?;
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_millis(100))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match version {
        0 => db.execute_batch("BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS runs (
                trace TEXT PRIMARY KEY, goal TEXT NOT NULL, observed_at_ms INTEGER NOT NULL,
                submissions INTEGER NOT NULL, commands_json TEXT NOT NULL,
                partial INTEGER NOT NULL, missing INTEGER NOT NULL, parse_errors INTEGER NOT NULL,
                unresolved INTEGER NOT NULL, functions INTEGER NOT NULL, heredocs INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS runs_observed_at ON runs(observed_at_ms);
            PRAGMA user_version=1; COMMIT;")?,
        1 => (),
        _ => return Err(format!("unsupported exec statistics database version {version}").into()),
    }
    Ok(db)
}

pub fn save(path: &Path, goal: &str, stats: &ExecStats) -> Result<(), Error> {
    save_at(path, goal, stats, now())
}
fn save_at(path: &Path, goal: &str, stats: &ExecStats, time: i64) -> Result<(), Error> {
    let Some(trace) = stats.trace else { return Ok(()); };
    let mut db = open(path)?;
    let tx = db.transaction()?;
    tx.execute("DELETE FROM runs WHERE observed_at_ms < ?1", [time - RETENTION_MS])?;
    // Multiple viewers may observe the same run. Retain one coherent snapshot with
    // the most submissions, rather than summing overlapping observations.
    let previous: Option<i64> = tx.query_row("SELECT submissions FROM runs WHERE trace=?1",
        [trace.to_string()], |r| r.get(0)).optional()?;
    if previous.is_none_or(|n| stats.submissions > n as u64) {
        tx.execute("INSERT INTO runs VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
            ON CONFLICT(trace) DO UPDATE SET
            submissions=excluded.submissions, commands_json=excluded.commands_json,
            partial=excluded.partial, missing=excluded.missing,
            parse_errors=excluded.parse_errors, unresolved=excluded.unresolved,
            functions=excluded.functions, heredocs=excluded.heredocs",
            params![trace.to_string(), goal, time, i64::try_from(stats.submissions)?,
                serde_json::to_string(&stats.profile.commands)?, stats.reattached,
                i64::try_from(stats.missing)?, i64::try_from(stats.parse_errors)?, i64::try_from(stats.profile.unresolved)?,
                i64::try_from(stats.profile.functions)?, i64::try_from(stats.profile.heredocs)?])?;
    }
    tx.commit()?;
    Ok(())
}
use rusqlite::OptionalExtension;
fn count(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let n: i64 = row.get(index)?;
    u64::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, n))
}


/// Read-only historical totals. Presentation and structured access share this query.
fn aggregate(path: &Path, goal: &str) -> Result<(ExecStats, u64, bool), Error> {
    let mut stats = ExecStats::default();
    let mut runs = 0u64;
    let present = match std::fs::metadata(path) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if present {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_millis(100))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != 1 { return Err(format!("unsupported exec statistics database version {version}").into()); }
        let mut query = db.prepare("SELECT trace, submissions, partial, missing, parse_errors,
            unresolved, functions, heredocs, commands_json FROM runs WHERE goal=?1 AND observed_at_ms>=?2")?;
        let rows = query.query_map(params![goal, now() - RETENTION_MS], |r| {
            Ok((r.get::<_, String>(0)?, count(r, 1)?, r.get::<_, bool>(2)?,
                count(r, 3)?, count(r, 4)?, count(r, 5)?,
                count(r, 6)?, count(r, 7)?, r.get::<_, String>(8)?))
        })?;
        for row in rows {
            let (_trace, submissions, partial, missing, errors, unresolved, functions, heredocs, commands) = row?;
            runs += 1; stats.submissions += submissions; stats.reattached |= partial;
            stats.missing += missing; stats.parse_errors += errors;
            stats.profile.unresolved += unresolved; stats.profile.functions += functions;
            stats.profile.heredocs += heredocs;
            let counts: std::collections::BTreeMap<String, u64> = serde_json::from_str(&commands)?;
            for (name, n) in counts { *stats.profile.commands.entry(name).or_default() += n; }
        }
    }
    Ok((stats, runs, present))
}
pub fn query(path: &Path, goal: &str) -> Result<protocol::interfaces::cli::ExecHistory, Error> {
    protocol::interfaces::state::identifier(goal)?;
    let (stats, runs, present) = aggregate(path, goal)?;
    Ok(protocol::interfaces::cli::ExecHistory { goal_id:goal.into(), database_present:present,
        retention_days:RETENTION_DAYS, observed_runs:runs, reattached:stats.reattached,
        observation_complete:false, counts:stats.snapshot().counts })
}
pub fn render(path: &Path, goal: &str, theme: &presentation::theme::Theme, columns: usize)
    -> Result<presentation::content::Content, Error>
{
    let (stats, runs, _) = aggregate(path, goal)?;
    Ok(super::view::render_history(&stats, theme, columns, runs))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_sum_across_runs_not_updates_and_prune_after_90_days() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("exec-stats.sqlite");
        let mut stats = ExecStats::default(); stats.select(crate::client::trace(), false);
        stats.submissions = 2; stats.profile.commands.insert("git".into(), 3);
        let time = now(); save_at(&path, "goal", &stats, time - RETENTION_MS - 1).unwrap();
        let old = stats.trace.unwrap().to_string();
        stats.select(crate::client::trace(), false); stats.submissions = 1;
        stats.profile.commands.insert("git".into(), 2);
        save_at(&path, "goal", &stats, time).unwrap(); save_at(&path, "goal", &stats, time).unwrap();
        stats.submissions = 2; stats.profile.commands.insert("git".into(), 4);
        save_at(&path, "goal", &stats, time).unwrap();
        let db = Connection::open(&path).unwrap();
        assert_eq!(db.query_row("SELECT count(*) FROM runs WHERE trace=?1", [old], |r| r.get::<_, i64>(0)).unwrap(), 0);
        let commands: String = db.query_row("SELECT commands_json FROM runs", [], |r| r.get(0)).unwrap();
        assert_eq!(commands, r#"{"git":4}"#);
        // A less complete viewer must not replace the stored snapshot.
        stats.submissions = 1; stats.profile.commands.clear(); save_at(&path, "goal", &stats, time).unwrap();
        stats.select(crate::client::trace(), false); stats.submissions = 1;
        stats.profile.commands.insert("git".into(), 2); save_at(&path, "goal", &stats, time).unwrap();
        let text = render(&path, "goal", &Default::default(), 80).unwrap().plain();
        assert!(text.contains("2 observed runs"), "{text}");
        assert!(text.contains("6 classified occurrences"), "{text}");
        assert!(!render(&path, "other", &Default::default(), 80).unwrap().plain().contains("git"));
    }
    #[test]
    fn empty_run_is_one_timestamped_goal_record_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("nested/exec-stats.sqlite");
        let mut stats = ExecStats::default(); stats.select(crate::client::trace(), false);
        save_at(&path, "goal-id", &stats, now()).unwrap();
        let db = Connection::open(&path).unwrap();
        let (goal, commands, n): (String, String, i64) = db.query_row(
            "SELECT goal, commands_json, submissions FROM runs", [],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(goal, "goal-id"); assert_eq!(commands, "{}"); assert_eq!(n, 0);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    }
    #[test]
    fn missing_database_is_empty_and_corruption_is_reported() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("exec-stats.sqlite");
        assert!(render(&path, "goal", &Default::default(), 47).is_ok()); assert!(!path.exists());
        std::fs::write(&path, "not sqlite").unwrap();
        assert!(render(&path, "goal", &Default::default(), 47).is_err());
    }
}
