//! Output shared by the commands: the progress of a run, and a logger for what
//! the library reports.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use log::{Level, LevelFilter, Log, Metadata, Record};
use migrant_lib::{Direction, MigrationOutcome, Migrator, Progress, Report, ReportEntry};
use serde::{Serialize, Serializer};

/// `print!` and `println!` panic when stdout is closed, as in
/// `migrant apply | head`, which would stop a run half way. These go on without
/// the output.
macro_rules! out {
    ($($arg:tt)*) => { $crate::output::write_stdout(format_args!($($arg)*)) };
}
macro_rules! outln {
    () => { out!("\n") };
    ($($arg:tt)*) => { out!("{}\n", format_args!($($arg)*)) };
}
/// `eprintln!`, in the same way
macro_rules! errln {
    ($($arg:tt)*) => {
        $crate::output::write_stderr(format_args!("{}\n", format_args!($($arg)*)))
    };
}

/// The first error of a write to stdout, unless stdout was closed
static WRITE_ERROR: Mutex<Option<io::Error>> = Mutex::new(None);

fn note_write(result: io::Result<()>) {
    if let Err(e) = result {
        if e.kind() != io::ErrorKind::BrokenPipe {
            let mut first = WRITE_ERROR.lock().unwrap_or_else(PoisonError::into_inner);
            first.get_or_insert(e);
        }
    }
}

pub fn write_stdout(args: std::fmt::Arguments<'_>) {
    note_write(io::stdout().write_fmt(args));
}

pub fn write_stderr(args: std::fmt::Arguments<'_>) {
    let _ = io::stderr().write_fmt(args);
}

/// Whether everything printed was written, e.g. to a file on a disk that has
/// room for it
pub fn finish() -> io::Result<()> {
    note_write(io::stdout().flush());
    let mut first = WRITE_ERROR.lock().unwrap_or_else(PoisonError::into_inner);
    first.take().map_or(Ok(()), Err)
}

/// Version of the JSON that each command prints. Adding a field doesn't change
/// it.
pub const SCHEMA_VERSION: u32 = 1;

/// Whether stdout ends in a migration's line that has no result yet
static LINE_OPEN: AtomicBool = AtomicBool::new(false);

/// What a run did. Unlike a [`Report`], there is one for a run that failed, with
/// the migrations it finished before that.
#[derive(Debug, Serialize)]
pub struct Run {
    pub direction: Direction,
    pub entries: Vec<ReportEntry>,
    duration_ms: u64,
    /// The error that ended the run
    #[serde(serialize_with = "serialize_error")]
    error: Option<Box<dyn std::error::Error>>,
}

pub fn serialize_error<S: Serializer>(
    error: &Option<Box<dyn std::error::Error>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    error
        .as_ref()
        .map(ToString::to_string)
        .serialize(serializer)
}

impl Run {
    /// A run that did nothing because of `error`
    pub fn not_started(direction: Direction, error: Box<dyn std::error::Error>) -> Run {
        Run {
            direction,
            entries: vec![],
            duration_ms: 0,
            error: Some(error),
        }
    }

    /// Whether the run continued past a failure, with `--force`
    pub fn has_failures(&self) -> bool {
        self.entries.iter().any(|e| e.outcome().is_failure())
    }

    /// The tags whose record the run changed
    pub fn recorded_tags(&self) -> Vec<String> {
        let recorded = self.entries.iter().filter(|e| e.outcome().is_recorded());
        recorded.map(|e| e.tag().to_owned()).collect()
    }

    /// Whether an error ended the run
    pub fn failed(&self) -> bool {
        self.error.is_some()
    }

    /// The run, unless an error ended it
    pub fn finished(self) -> crate::Result<Run> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(self),
        }
    }

    /// Print the run as `apply --format json` does
    pub fn print_json(&self) -> serde_json::Result<()> {
        #[derive(Serialize)]
        struct Document<'a> {
            schema_version: u32,
            #[serde(flatten)]
            run: &'a Run,
        }
        print_json(&Document {
            schema_version: SCHEMA_VERSION,
            run: self,
        })
    }
}

/// Print the runs of a `redo --format json`. There is no `up` when `down` failed.
pub fn print_redo_json(down: &Run, up: Option<&Run>) -> serde_json::Result<()> {
    #[derive(Serialize)]
    struct Document<'a> {
        schema_version: u32,
        down: &'a Run,
        up: Option<&'a Run>,
    }
    print_json(&Document {
        schema_version: SCHEMA_VERSION,
        down,
        up,
    })
}

pub fn print_json(document: &impl Serialize) -> serde_json::Result<()> {
    outln!("{}", serde_json::to_string_pretty(document)?);
    Ok(())
}

/// The migrations that a run in `direction` would run, by its `plan`
pub fn planned(direction: Direction, plan: migrant_lib::Result<Report>) -> Run {
    match plan {
        Ok(plan) => Run {
            direction,
            entries: plan.entries().to_vec(),
            duration_ms: 0,
            error: None,
        },
        Err(error) => Run::not_started(direction, error.into()),
    }
}

/// Apply `migrator`, which runs in `direction`, printing each migration as it
/// runs. With `quiet`, only failures that `--force` continues past are printed.
pub fn apply(migrator: Migrator, direction: Direction, quiet: bool) -> Run {
    let started = Instant::now();
    let entries = Arc::new(Mutex::new(vec![]));
    let result = report_progress(migrator.direction(direction), entries.clone(), quiet);
    let entries = std::mem::take(&mut *entries.lock().unwrap_or_else(PoisonError::into_inner));
    Run {
        direction,
        entries,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        error: result.err().map(Into::into),
    }
}

fn report_progress(
    migrator: Migrator,
    entries: Arc<Mutex<Vec<ReportEntry>>>,
    quiet: bool,
) -> migrant_lib::Result<Report> {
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
                out!("{}: {}", verb, tag);
                let _ = io::stdout().flush();
                LINE_OPEN.store(true, Ordering::Relaxed);
            }
            Progress::Finished(entry) => {
                finished(entry, quiet);
                entries
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((*entry).clone());
            }
            _ => {}
        })
        .apply();
    if result.is_err() && LINE_OPEN.swap(false, Ordering::Relaxed) {
        outln!("  ✗");
    }
    result
}

fn finished(entry: &ReportEntry, quiet: bool) {
    let (result, consequence) = match entry.outcome() {
        MigrationOutcome::Faked => ("✓ (fake)", ""),
        MigrationOutcome::FailedRecorded => ("✗ (recorded)", "was recorded as if it hadn't"),
        MigrationOutcome::FailedSkipped => ("✗ (skipped)", "the next run will retry it"),
        _ => ("✓", ""),
    };
    if !quiet {
        // A message logged while it ran ended the migration's line.
        if !LINE_OPEN.swap(false, Ordering::Relaxed) {
            out!("{}", entry.tag());
        }
        outln!("  {}", result);
    }
    if let Some(error) = entry.error() {
        errln!(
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
            outln!();
        }
        errln!("{}{}", prefix, message);
    }

    fn flush(&self) {}
}
