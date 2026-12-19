//! Output shared by the commands: the progress of a run, and a logger for what
//! the library reports.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use log::{Level, LevelFilter, Log, Metadata, Record};
use migrant_lib::{Direction, MigrationOutcome, Migrator, Progress, Report, ReportEntry};

/// Whether stdout ends in a migration's line that has no result yet
static LINE_OPEN: AtomicBool = AtomicBool::new(false);

/// Apply `migrator`, printing each migration as it runs. With `quiet`, only
/// failures that `--force` continues past are printed.
pub fn apply(migrator: Migrator, quiet: bool) -> migrant_lib::Result<Report> {
    let result = migrator
        .on_progress(move |progress| match progress {
            Progress::Started {
                tag,
                direction,
                rerun,
                ..
            } if !quiet => {
                let verb = match direction {
                    Direction::Down => "Reverting",
                    Direction::Up if *rerun => "Re-applying",
                    Direction::Up => "Applying",
                };
                print!("{}: {}", verb, tag);
                let _ = io::stdout().flush();
                LINE_OPEN.store(true, Ordering::Relaxed);
            }
            Progress::Finished(entry) => finished(entry, quiet),
            _ => {}
        })
        .apply();
    if result.is_err() && LINE_OPEN.swap(false, Ordering::Relaxed) {
        println!("  ✗");
    }
    result
}

/// Whether a `--force`d run continued past a failure
pub fn has_failures(report: &Report) -> bool {
    report.entries().iter().any(|e| e.outcome().is_failure())
}

fn finished(entry: &ReportEntry, quiet: bool) {
    let (result, consequence) = match entry.outcome() {
        MigrationOutcome::Faked => ("✓ (fake)", ""),
        MigrationOutcome::FailedRecorded => ("✗ (recorded)", "was recorded as if it hadn't"),
        MigrationOutcome::FailedSkipped => ("✗ (skipped)", "the next run will retry it"),
        _ => ("✓", ""),
    };
    if !quiet {
        LINE_OPEN.store(false, Ordering::Relaxed);
        println!("  {}", result);
    }
    if let Some(error) = entry.error() {
        eprintln!(
            "Error: `{}` failed and {}: {}",
            entry.tag(),
            consequence,
            error
        );
    }
}

/// Print log records to stderr: errors only with `quiet`, otherwise `info` and
/// up, `debug` with one `verbose`, and everything, including what other crates
/// log, with two
pub fn init_logger(quiet: bool, verbose: u8) {
    static LOGGER: Logger = Logger {
        warned: Mutex::new(BTreeSet::new()),
    };
    log::set_max_level(match verbose {
        _ if quiet => LevelFilter::Error,
        0 => LevelFilter::Info,
        1 => LevelFilter::Debug,
        _ => LevelFilter::Trace,
    });
    // It only fails when a logger is already set.
    let _ = log::set_logger(&LOGGER);
}

struct Logger {
    /// Warnings already printed. One command can read the migrations directory
    /// several times, and each read warns about the same files.
    warned: Mutex<BTreeSet<String>>,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // The migrator logs each migration, which `apply` prints.
        metadata.target() != "migrant_lib::migrator"
            && (metadata.target().starts_with("migrant") || log::max_level() == LevelFilter::Trace)
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        let prefix = match record.level() {
            Level::Error => "Error: ",
            Level::Warn => "Warning: ",
            Level::Info => "",
            Level::Debug => "debug: ",
            Level::Trace => "trace: ",
        };
        if record.level() == Level::Warn {
            let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
            if !warned.insert(message.clone()) {
                return;
            }
        }
        if LINE_OPEN.swap(false, Ordering::Relaxed) {
            println!();
        }
        eprintln!("{}{}", prefix, message);
    }

    fn flush(&self) {}
}
