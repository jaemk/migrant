//! The state of every managed migration, as `status`, `list`, and `tui` show
//! it: human-readable rows or machine-readable JSON.
//!
//! The rendering is factored out into pure functions over a serializable
//! [`StatusReport`] so it is unit-testable without a live database.

use std::time::UNIX_EPOCH;

use migrant_lib::MigrationStatus;
use serde::Serialize;

use crate::output::SCHEMA_VERSION;

/// A single migration's state.
#[derive(Debug, Clone, Serialize)]
pub struct StatusRow {
    pub tag: String,
    /// Has a bookkeeping row
    pub applied: bool,
    pub repeatable: bool,
    /// Runs on the next `apply`: not yet applied, or a repeatable migration
    /// whose SQL changed since it last ran
    pub pending: bool,
    /// An applied versioned migration whose SQL changed since it was applied
    pub drifted: bool,
    /// Applied, but not among the managed migrations
    pub missing: bool,
    /// Applied while an earlier migration is not
    pub out_of_order: bool,
    /// When it was applied (a repeatable migration: last ran), in unix seconds
    pub applied_at: Option<u64>,
    pub checksum: Option<String>,
    pub recorded_checksum: Option<String>,
}

impl From<&MigrationStatus> for StatusRow {
    fn from(s: &MigrationStatus) -> Self {
        StatusRow {
            tag: s.tag().to_string(),
            applied: s.applied(),
            repeatable: s.repeatable(),
            pending: s.pending(),
            drifted: s.drifted(),
            missing: s.missing(),
            out_of_order: s.out_of_order(),
            applied_at: s
                .applied_at()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs()),
            checksum: s.checksum().map(str::to_owned),
            recorded_checksum: s.recorded_checksum().map(str::to_owned),
        }
    }
}

impl StatusRow {
    /// The status mark: applied, not applied, applied but due to re-run, or
    /// applied but missing.
    pub fn mark(&self) -> char {
        match (self.applied, self.pending) {
            _ if self.missing => '!',
            (true, true) => '~',
            (true, false) => '✓',
            (false, _) => ' ',
        }
    }

    /// The trailing annotation, empty for an ordinary versioned migration. A
    /// repeatable migration that has never run "will run"; only one with a
    /// recorded row it no longer matches "will re-run".
    pub fn note(&self) -> String {
        let mut notes = Vec::new();
        if self.repeatable {
            notes.push("repeatable");
            match (self.pending, self.applied) {
                (true, true) => notes.push("will re-run"),
                (true, false) => notes.push("will run"),
                (false, _) => {}
            }
        }
        if self.missing {
            notes.push("applied, not in migrations");
        }
        if self.drifted {
            notes.push("changed since applied");
        }
        if self.out_of_order {
            notes.push("applied out of order");
        }
        if notes.is_empty() {
            String::new()
        } else {
            format!("  ({})", notes.join(", "))
        }
    }

    /// The row as text: `[<mark>] <tag>` and the annotation
    pub fn render_text(&self) -> String {
        format!("[{}] {}{}", self.mark(), self.tag, self.note())
    }
}

/// The full migration-table status: per-migration rows plus summary counts.
#[derive(Debug, Clone, Serialize)]
pub struct StatusReport {
    /// Version of the JSON format. Adding a field doesn't change it.
    pub schema_version: u32,
    pub total: usize,
    /// Migrations with a bookkeeping row
    pub applied: usize,
    /// Migrations the next `apply` runs, including repeatable re-runs (which
    /// are also counted in `applied`)
    pub pending: usize,
    /// Applied versioned migrations whose SQL changed since they were applied
    pub drifted: usize,
    /// Applied migrations that are not among the managed ones (also counted in
    /// `applied` and `total`)
    pub missing: usize,
    /// Migrations applied while an earlier one is not
    pub out_of_order: usize,
    pub migrations: Vec<StatusRow>,
}

impl StatusReport {
    /// Build a report from the library's migration statuses.
    pub fn from_statuses(statuses: &[MigrationStatus]) -> Self {
        Self::from_rows(statuses.iter().map(StatusRow::from).collect())
    }

    /// Build a report from rows, computing the summary counts.
    fn from_rows(migrations: Vec<StatusRow>) -> Self {
        StatusReport {
            schema_version: SCHEMA_VERSION,
            total: migrations.len(),
            applied: migrations.iter().filter(|r| r.applied).count(),
            pending: migrations.iter().filter(|r| r.pending).count(),
            drifted: migrations.iter().filter(|r| r.drifted).count(),
            missing: migrations.iter().filter(|r| r.missing).count(),
            out_of_order: migrations.iter().filter(|r| r.out_of_order).count(),
            migrations,
        }
    }

    /// Render the report as human-readable text: a summary line followed by one
    /// `[✓]`/`[ ]`/`[~]`/`[!]` row per migration.
    pub fn render_text(&self) -> String {
        let mut out = format!(
            "Migration status: {} applied, {} pending",
            self.applied, self.pending
        );
        // Only mentioned when there is something to report.
        for (count, what) in [
            (self.drifted, "changed since applied"),
            (self.missing, "not in migrations"),
            (self.out_of_order, "applied out of order"),
        ] {
            if count > 0 {
                out.push_str(&format!(", {} {}", count, what));
            }
        }
        out.push_str(&format!(" ({} total)", self.total));
        for row in &self.migrations {
            out.push_str("\n  ");
            out.push_str(&row.render_text());
        }
        out
    }

    /// `true` when `apply` would succeed with nothing to run: no migration is
    /// pending, changed since it was applied, out of order, or applied but
    /// missing. Runs ignore a removed repeatable migration, so this does too.
    pub fn is_current(&self) -> bool {
        self.migrations
            .iter()
            .all(|r| !(r.pending || r.drifted || r.out_of_order || (r.missing && !r.repeatable)))
    }

    /// Render the report as pretty-printed JSON.
    pub fn render_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(tag: &str, applied: bool, repeatable: bool, pending: bool) -> StatusRow {
        StatusRow {
            tag: tag.to_string(),
            applied,
            repeatable,
            pending,
            drifted: false,
            missing: false,
            out_of_order: false,
            applied_at: applied.then_some(1_700_000_000),
            checksum: Some("c".to_string()),
            recorded_checksum: applied.then(|| "c".to_string()),
        }
    }

    fn report() -> StatusReport {
        StatusReport::from_rows(vec![
            row("20170812145327_initial", true, false, false),
            row("20171126194042_second", false, false, true),
        ])
    }

    /// An up-to-date repeatable migration and one due to re-run, alongside an
    /// applied versioned migration.
    fn repeatable_report() -> StatusReport {
        StatusReport::from_rows(vec![
            row("20170812145327_initial", true, false, false),
            row("20171126194042_seed-roles", true, true, false),
            row("20171126194043_refresh-views", true, true, true),
        ])
    }

    #[test]
    fn is_current_needs_nothing_pending_or_drifted() {
        assert!(!report().is_current(), "a pending migration");
        let mut current = StatusReport::from_rows(vec![row("a", true, false, false)]);
        assert!(current.is_current());
        current.migrations[0].drifted = true;
        let drifted = StatusReport::from_rows(current.migrations);
        assert!(!drifted.is_current(), "a drifted migration");
    }

    #[test]
    fn counts_reflect_rows() {
        let r = report();
        assert_eq!(r.total, 2);
        assert_eq!(r.applied, 1);
        assert_eq!(r.pending, 1);
        assert_eq!(r.drifted, 0);
    }

    #[test]
    fn text_has_summary_and_a_row_per_migration() {
        let text = report().render_text();
        assert!(
            text.starts_with("Migration status: 1 applied, 1 pending (2 total)"),
            "unexpected summary line: {text}"
        );
        assert!(text.contains("[✓] 20170812145327_initial"));
        assert!(text.contains("[ ] 20171126194042_second"));
        // one summary line + one line per migration
        assert_eq!(text.lines().count(), 3);
    }

    #[test]
    fn empty_report_is_summary_only() {
        let text = StatusReport::from_rows(vec![]).render_text();
        assert_eq!(text, "Migration status: 0 applied, 0 pending (0 total)");
    }

    #[test]
    fn json_round_trips_to_the_documented_shape() {
        let json = report().render_json().unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["total"], 2);
        assert_eq!(value["applied"], 1);
        assert_eq!(value["pending"], 1);
        assert_eq!(value["drifted"], 0);
        let first = &value["migrations"][0];
        assert_eq!(first["tag"], "20170812145327_initial");
        assert_eq!(first["applied"], true);
        assert_eq!(first["repeatable"], false);
        assert_eq!(first["pending"], false);
        assert_eq!(first["drifted"], false);
        assert_eq!(first["applied_at"], 1_700_000_000);
        assert_eq!(first["checksum"], "c");
        assert_eq!(first["recorded_checksum"], "c");
        let second = &value["migrations"][1];
        assert_eq!(second["applied"], false);
        assert_eq!(second["pending"], true);
        assert!(second["applied_at"].is_null());
        assert!(second["recorded_checksum"].is_null());
    }

    // REPEAT-8
    #[test]
    fn repeatable_rows_are_annotated_and_reruns_marked() {
        let text = repeatable_report().render_text();
        // An up-to-date repeatable migration is applied and annotated.
        assert!(
            text.contains("[✓] 20171126194042_seed-roles  (repeatable)"),
            "unexpected up-to-date repeatable row: {text}"
        );
        // One due to re-run keeps its row but is marked.
        assert!(
            text.contains("[~] 20171126194043_refresh-views  (repeatable, will re-run)"),
            "unexpected re-run repeatable row: {text}"
        );
        // Versioned migrations are unannotated.
        assert!(text.contains("[✓] 20170812145327_initial\n"));
    }

    // REPEAT-8
    #[test]
    fn a_repeatable_rerun_counts_as_applied_and_pending() {
        let text = repeatable_report().render_text();
        assert!(
            text.starts_with("Migration status: 3 applied, 1 pending (3 total)"),
            "unexpected summary line: {text}"
        );
        let json = repeatable_report().render_json().unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["pending"], 1);
        assert_eq!(value["migrations"][1]["repeatable"], true);
        assert_eq!(value["migrations"][1]["pending"], false);
        assert_eq!(value["migrations"][2]["repeatable"], true);
        assert_eq!(value["migrations"][2]["pending"], true);
        assert_eq!(value["migrations"][2]["applied"], true);
    }

    // DRIFT-7
    #[test]
    fn drifted_rows_are_annotated_and_counted() {
        let mut drifted = row("20170812145327_initial", true, false, false);
        drifted.drifted = true;
        drifted.checksum = Some("new".to_string());
        let r = StatusReport::from_rows(vec![drifted]);
        let text = r.render_text();
        assert!(
            text.starts_with(
                "Migration status: 1 applied, 0 pending, 1 changed since applied (1 total)"
            ),
            "unexpected summary line: {text}"
        );
        assert!(text.contains("[✓] 20170812145327_initial  (changed since applied)"));
        let value: serde_json::Value = serde_json::from_str(&r.render_json().unwrap()).unwrap();
        assert_eq!(value["drifted"], 1);
        assert_eq!(value["migrations"][0]["drifted"], true);
    }

    // CLIMIG-6
    #[test]
    fn missing_and_out_of_order_rows_are_annotated_and_counted() {
        let mut missing = row("20160101000000_gone", true, false, false);
        missing.missing = true;
        let mut late = row("20180101000000_late", true, false, false);
        late.out_of_order = true;
        let r = StatusReport::from_rows(vec![
            row("20170812145327_initial", false, false, true),
            late,
            missing,
        ]);
        let text = r.render_text();
        assert!(
            text.starts_with(
                "Migration status: 2 applied, 1 pending, 1 not in migrations, \
                 1 applied out of order (3 total)"
            ),
            "unexpected summary line: {text}"
        );
        assert!(text.contains("[✓] 20180101000000_late  (applied out of order)"));
        assert!(text.contains("[!] 20160101000000_gone  (applied, not in migrations)"));
        let value: serde_json::Value = serde_json::from_str(&r.render_json().unwrap()).unwrap();
        assert_eq!(value["missing"], 1);
        assert_eq!(value["out_of_order"], 1);
        assert_eq!(value["migrations"][1]["out_of_order"], true);
        assert_eq!(value["migrations"][2]["missing"], true);
    }

    #[test]
    fn a_missing_versioned_migration_is_not_current() {
        let mut gone = row("20160101000000_gone", true, false, false);
        gone.missing = true;
        assert!(!StatusReport::from_rows(vec![gone.clone()]).is_current());
        // `apply` ignores a removed repeatable migration.
        gone.repeatable = true;
        let r = StatusReport::from_rows(vec![gone]);
        assert!(r.is_current());
        assert!(r
            .render_text()
            .contains("(repeatable, applied, not in migrations)"));
    }
}
