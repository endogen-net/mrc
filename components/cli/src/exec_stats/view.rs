use super::{ExecStats, ranked};
use presentation::{content::Content, model::{Context, Origin, Purpose, Role}, theme::Theme};
use unicode_width::UnicodeWidthStr;

pub(super) fn render(stats: &ExecStats, theme: &Theme, columns: usize, active: bool) -> Content {
    render_inner(stats, theme, columns, active, None)
}
pub(super) fn render_history(stats: &ExecStats, theme: &Theme, columns: usize, runs: u64) -> Content {
    render_inner(stats, theme, columns, false, Some(runs))
}
fn render_inner(stats: &ExecStats, theme: &Theme, columns: usize, active: bool, history: Option<u64>) -> Content {
    let width = columns.saturating_sub(1).clamp(1, 80);
    let context = Context { origin: Origin::Command, purpose: Purpose::Status };
    let styled = |text: &str, role| Content::text(text, theme.resolve(context, role, true));
    let mut out = Content::default();
    let paragraph = |out: &mut Content, text: &str, role| {
        for line in crate::stats::wrap(text, width) {
            out.extend(&styled(&line, role)); out.newline();
        }
    };
    if stats.trace.is_none() && history.is_none() {
        paragraph(&mut out, "Shell statistics unavailable: no run observed in this goal attachment.", Role::Description);
        return out;
    }
    if let Some(runs) = history {
        paragraph(&mut out, "Shell command totals · last 90 days · this goal", Role::Label);
        paragraph(&mut out, &format!("{runs} observed runs"), Role::Metadata);
    } else {
        paragraph(&mut out, "Latest run · observed shell commands", Role::Label);
        paragraph(&mut out, &stats.trace.unwrap().to_string(), Role::Metadata);
    }
    if active { paragraph(&mut out, "Run in progress · snapshot so far", Role::Metadata); }
    if stats.reattached {
        paragraph(&mut out, "Partial coverage: includes attachment after admission; earlier submissions are not replayed.", Role::Metadata);
    }
    paragraph(&mut out, "Command occurrences in received launch attempts, not runtime execution counts.", Role::Metadata);
    if stats.submissions == 0 {
        paragraph(&mut out, "No shell submissions observed (not proof that none ran).", Role::Description);
    } else {
        let rows = ranked(&stats.profile.commands);
        let total: u64 = rows.iter().map(|r| r.1).sum();
        paragraph(&mut out, &format!("{} exec submissions · {total} classified occurrences · {} command names", stats.submissions, rows.len()), Role::Description);
        out.newline();
        let count_width = total.to_string().len().max(5);
        if width < count_width + 10 {
            for (name, count) in rows {
                paragraph(&mut out, name, Role::Code);
                paragraph(&mut out, &format!("Count {count}"), Role::Value);
                out.newline();
            }
        } else {
            let name_width = rows.iter().map(|r| UnicodeWidthStr::width(crate::input::safe(r.0).as_str()))
                .max().unwrap_or(7).max(7).min(width - count_width - 3);
            out.extend(&styled(&format!("{:<name_width$} │ {:>count_width$}", "Command", "Count"), Role::Description)); out.newline();
            out.extend(&styled(&format!("{}─┼─{}", "─".repeat(name_width), "─".repeat(count_width)), Role::Separator)); out.newline();
            for (name, count) in rows {
                let lines = crate::stats::wrap(name, name_width);
                for (index, line) in lines.iter().enumerate() {
                    out.extend(&styled(line, Role::Code));
                    out.extend(&styled(&format!("{} │ ", " ".repeat(name_width.saturating_sub(UnicodeWidthStr::width(line.as_str())))), Role::Separator));
                    let value = if index == 0 { format!("{count:>count_width$}") } else { " ".repeat(count_width) };
                    out.extend(&styled(&value, Role::Value)); out.newline();
                }
            }
        }
    }
    if stats.parse_errors > 0 { paragraph(&mut out, &format!("{} submissions omitted: shell parse errors.", stats.parse_errors), Role::Metadata); }
    if stats.missing > 0 { paragraph(&mut out, &format!("{} records omitted: missing command or correlation fields.", stats.missing), Role::Metadata); }
    if stats.profile.unresolved > 0 { paragraph(&mut out, &format!("{} command names unresolved (dynamic or unsupported literal syntax).", stats.profile.unresolved), Role::Metadata); }
    if stats.profile.functions > 0 { paragraph(&mut out, &format!("{} function bodies omitted; definitions are not body invocations.", stats.profile.functions), Role::Metadata); }
    if stats.profile.heredocs > 0 { paragraph(&mut out, &format!("{} unquoted heredoc bodies opaque; their substitutions are not counted.", stats.profile.heredocs), Role::Metadata); }
    paragraph(&mut out, "Branches/loops count once in syntax. Script files, interpreter arguments and child processes are not expanded. Best-effort observations only. Latest-run view is in memory; completed-run totals are retained for 90 days (/bin cli exec_history).", Role::Metadata);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_is_ranked_sanitized_semantic_and_phone_width_aware() {
        let mut stats = ExecStats::default(); stats.select(crate::client::trace(), true);
        stats.submissions = 4;
        stats.profile.commands.extend([("git".into(), 3), ("cargo".into(), 1), ("長いコマンド名前".repeat(5), 1), ("bad\x1b[2J".into(), 1)]);
        let theme = Theme::default();
        for columns in 5..=120 {
            let output = render(&stats, &theme, columns, true);
            let plain = output.plain();
            assert!(!plain.contains('\x1b'));
            assert!(plain.lines().all(|s| UnicodeWidthStr::width(s) <= columns - 1), "columns {columns}: {plain}");
        }
        let content = render(&stats, &theme, 80, true);
        let plain = content.plain();
        assert!(plain.find("git").unwrap() < plain.find("cargo").unwrap());
        assert!(plain.contains("Partial coverage")); assert!(plain.contains("Run in progress"));
        assert!(content.lines.iter().flatten().any(|s| s.text.contains("git") && s.style == theme.resolve(Context { origin: Origin::Command, purpose: Purpose::Status }, Role::Code, true)));
    }
    #[test]
    fn no_observations_is_not_reported_as_no_execution() {
        let theme = Theme::default(); let mut stats = ExecStats::default();
        assert!(render(&stats, &theme, 80, false).plain().contains("unavailable"));
        stats.select(crate::client::trace(), false);
        assert!(render(&stats, &theme, 80, false).plain().contains("No shell submissions observed"));
    }
}
