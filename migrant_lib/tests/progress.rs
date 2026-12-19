//! `Migrator::on_progress` events and the `log` records a run emits. Its own
//! test binary, since the logger is process-global.
#![cfg(feature = "sqlite")]

use std::sync::{Arc, Mutex};

use migrant_lib::{Config, Direction, EmbeddedMigration, ForceMode, Migrator, Progress, Settings};

struct Capture(Mutex<Vec<(log::Level, String)>>);

impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target().starts_with("migrant_lib")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let mut records = self.0.lock().unwrap();
            records.push((record.level(), record.args().to_string()));
        }
    }

    fn flush(&self) {}
}

static LOGS: Capture = Capture(Mutex::new(Vec::new()));

fn config() -> Config {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    Config::with_settings(settings)
        .use_migrations(&[
            EmbeddedMigration::with_tag("bad")
                .up("insert into does_not_exist values (1);")
                .down("select 1;")
                .boxed(),
            EmbeddedMigration::with_tag("create-widgets")
                .up("create table widgets (id integer);")
                .down("drop table widgets;")
                .boxed(),
        ])
        .unwrap()
}

#[test]
fn a_run_reports_progress_and_logs_each_migration() {
    log::set_logger(&LOGS).unwrap();
    log::set_max_level(log::LevelFilter::Info);

    let config = config();
    config.setup().unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    let report = Migrator::with_config(&config)
        .force(ForceMode::SkipFailures)
        .allow_out_of_order(true)
        .on_progress(move |progress| {
            let event = match progress {
                Progress::Started {
                    tag,
                    direction,
                    rerun,
                    ..
                } => format!("started {tag} {direction} rerun={rerun}"),
                Progress::Finished(entry) => {
                    format!("finished {} {:?}", entry.tag(), entry.outcome())
                }
                _ => unreachable!(),
            };
            seen.lock().unwrap().push(event);
        })
        .apply()
        .unwrap();

    assert_eq!(
        *events.lock().unwrap(),
        [
            "started bad Up rerun=false",
            "finished bad FailedSkipped",
            "started create-widgets Up rerun=false",
            "finished create-widgets Applied",
        ]
    );
    assert_eq!(report.skipped_tags(), ["bad"]);

    let logs = LOGS.0.lock().unwrap();
    let has = |level: log::Level, needle: &str| {
        logs.iter()
            .any(|(l, msg)| *l == level && msg.contains(needle))
    };
    assert!(has(log::Level::Info, "Applying[Up]: bad"), "{logs:?}");
    assert!(
        has(
            log::Level::Warn,
            "bad [Up] failed and continued as FailedSkipped"
        ),
        "{logs:?}"
    );
    assert!(has(log::Level::Warn, "does_not_exist"), "{logs:?}");
    assert!(
        has(log::Level::Info, "create-widgets [Up] Applied in"),
        "{logs:?}"
    );
    drop(logs);

    // A run that aborts on a failure sends no `Finished` for it.
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    let err = Migrator::with_config(&config)
        .allow_out_of_order(true)
        .on_progress(move |progress| {
            if let Progress::Finished(entry) = progress {
                seen.lock().unwrap().push(entry.tag().to_string());
            }
        })
        .apply()
        .unwrap_err();
    assert!(err.is_migration_failed(), "{err:?}");
    assert!(events.lock().unwrap().is_empty());

    // Down runs report their direction.
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    Migrator::with_config(&config)
        .direction(Direction::Down)
        .on_progress(move |progress| {
            if let Progress::Started { direction, .. } = progress {
                seen.lock().unwrap().push(*direction);
            }
        })
        .apply()
        .unwrap();
    assert_eq!(*events.lock().unwrap(), [Direction::Down]);
}
