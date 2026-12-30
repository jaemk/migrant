//! CLI integration tests against server databases
//!
//! These run the compiled `migrant` binary, and are skipped unless the
//! connection string is provided: `POSTGRES_TEST_CONN_STR` (e.g.
//! `postgres://user:pass@localhost:5432/db`) and `MYSQL_TEST_CONN_STR` (e.g.
//! `mysql://user:pass@localhost:3306/db`). `migrant_lib/test.sh` provides both:
//!
//! ```text
//! cargo test --features postgres,mysql,integration_tests --test server_dbs
//! ```
#![cfg(all(
    feature = "integration_tests",
    any(
        feature = "postgres",
        feature = "postgres-rustls",
        feature = "mysql",
        feature = "mysql-rustls"
    )
))]

use assert_cmd::assert::Assert;
use assert_cmd::Command;
use predicates::prelude::*;
use predicates::str::contains;

struct Project {
    dir: tempfile::TempDir,
    url: String,
}

impl Project {
    /// A project that connects to `url` and has two migrations. It shares the
    /// database with the library's tests, so it has its own table names.
    fn new(kind: &str, url: &str) -> Project {
        let project = Project {
            dir: tempfile::tempdir().expect("create tempdir"),
            url: url.to_owned(),
        };
        project
            .run(&[
                "init",
                "--type",
                kind,
                "--url",
                "env:CLI_TEST_URL",
                "--no-confirm",
            ])
            .success();
        let path = project.dir.path().join("Migrant.toml");
        let mut settings = std::fs::read_to_string(&path).expect("read Migrant.toml");
        settings.push_str("migrations_table = \"cli_test_migrations\"\n");
        std::fs::write(&path, settings).expect("write Migrant.toml");

        project.migration(
            "20260101000000_users",
            "create table cli_test_users (name varchar(64));",
            "drop table cli_test_users;",
        );
        project.migration(
            "20260102000000_seed",
            "insert into cli_test_users (name) values ('james');",
            "delete from cli_test_users;",
        );
        project
    }

    fn migration(&self, tag: &str, up: &str, down: &str) {
        let dir = self.dir.path().join("migrations").join(tag);
        std::fs::create_dir_all(&dir).expect("create migration dir");
        std::fs::write(dir.join("up.sql"), up).expect("write up.sql");
        std::fs::write(dir.join("down.sql"), down).expect("write down.sql");
    }

    fn run(&self, args: &[&str]) -> Assert {
        Command::cargo_bin("migrant")
            .expect("binary built")
            .env_remove("MIGRANT_CONFIG")
            .env("CLI_TEST_URL", &self.url)
            .current_dir(self.dir.path())
            .args(args)
            .assert()
    }
}

/// `setup` reports what the database said, and what to do about it
fn connection_errors_have_hints(kind: &str, url: &str) {
    let mut missing = url::Url::parse(url).expect("parse url");
    missing.set_path("/no_such_db");
    Project::new(kind, missing.as_str())
        .run(&["setup"])
        .code(1)
        .stderr(contains("no_such_db"))
        .stderr(contains("hint: create the database").or(contains("hint: the database doesn't")));

    // For an unknown user, the error from mysql depends on the name.
    let mut rejected = url::Url::parse(url).expect("parse url");
    rejected.set_password(Some("wrong")).expect("set password");
    Project::new(kind, rejected.as_str())
        .run(&["setup"])
        .code(1)
        .stderr(contains(rejected.username()))
        .stderr(contains("hint: check the user and password"));
}

// CLIMIG-7: with the messages of the drivers. This needs no server.
#[test]
fn a_server_that_is_not_up_has_a_hint() {
    // Docker accepts and closes connections like this while a container starts.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let starting = listener.local_addr().expect("local address").port();
    std::thread::spawn(move || listener.incoming().for_each(drop));

    for kind in [
        #[cfg(any(feature = "postgres", feature = "postgres-rustls"))]
        "postgres",
        #[cfg(any(feature = "mysql", feature = "mysql-rustls"))]
        "mysql",
    ] {
        for (port, hint) in [
            (1, "hint: check that the database server is running"),
            (starting, "hint: the server may still be starting"),
        ] {
            Project::new(kind, &format!("{kind}://me:secret@127.0.0.1:{port}/app"))
                .run(&["status"])
                .code(1)
                .stderr(contains(hint).and(contains("secret").not()));
        }
    }
}

// CLIMIG-7: Prisma's `DATABASE_URL` has a parameter that the drivers don't know.
#[test]
fn a_url_for_another_client_has_a_hint() {
    for kind in [
        #[cfg(any(feature = "postgres", feature = "postgres-rustls"))]
        "postgres",
        #[cfg(any(feature = "mysql", feature = "mysql-rustls"))]
        "mysql",
    ] {
        let url = format!("{kind}://me:secret@127.0.0.1:1/app?schema=public");
        Project::new(kind, &url)
            .run(&["status"])
            .code(1)
            .stderr(contains("schema").and(contains("hint: it is not a parameter of the driver")));
    }
}

// CLIMIG-7: only a `database_url` can have the clients' own parameter for it.
#[test]
fn a_root_certificate_among_the_parameters_has_a_hint() {
    for (kind, parameter) in [
        #[cfg(any(feature = "postgres", feature = "postgres-rustls"))]
        ("postgres", "sslrootcert"),
        #[cfg(any(feature = "mysql", feature = "mysql-rustls"))]
        ("mysql", "ssl-ca"),
    ] {
        let dir = tempfile::tempdir().expect("create tempdir");
        let settings = format!(
            "database_type = \"{kind}\"\ndatabase_name = \"app\"\ndatabase_user = \"me\"\n\
             database_host = \"127.0.0.1\"\ndatabase_port = 1\n\
             [database_params]\n{parameter} = \"ca.pem\"\n"
        );
        std::fs::write(dir.path().join("Migrant.toml"), settings).expect("write Migrant.toml");
        Command::cargo_bin("migrant")
            .expect("binary built")
            .current_dir(dir.path())
            .arg("status")
            .assert()
            .code(1)
            .stderr(contains(parameter).and(contains("hint: set `ssl_cert_file`")));
    }
}

// SELFUP-1: here since CI builds the binary for these tests without `update`.
#[cfg(not(feature = "update"))]
#[test]
fn self_update_without_its_feature_says_how_to_get_it() {
    Command::cargo_bin("migrant")
        .expect("binary built")
        .args(["self", "update"])
        .assert()
        .code(1)
        .stderr(contains("requires the `update` cargo feature"))
        .stderr(contains("hint: this `migrant` was built with only: "))
        .stderr(contains(" update'`"));
}

/// CLIMIG-4, CLIMIG-5: while another run has the lock, `--lock-timeout` gives up
/// on it and `--no-sync` goes ahead without it.
fn lock_flags_apply_to_each_run(project: &Project, kind: &str) {
    use migrant_lib::{Config, ConnConfig, FnMigration, Migrator, Settings};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    const TABLE: &str = "cli_test_migrations";
    let url = project.url.as_str();
    let settings = match kind {
        "postgres" => Settings::configure_postgres()
            .database_url(url)
            .migrations_table(TABLE)
            .build(),
        _ => Settings::configure_mysql()
            .database_url(url)
            .migrations_table(TABLE)
            .build(),
    };
    let (locked, is_locked) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    // It fails in the end, so that it isn't recorded.
    let hold = FnMigration::with_tag("hold").up(move |_: ConnConfig| -> Result<(), String> {
        locked.send(()).map_err(|e| e.to_string())?;
        let _ = released.lock().unwrap().recv();
        Err("released".into())
    });
    let config = Config::with_settings(settings.expect("settings"))
        .use_migrations([hold.boxed()])
        .expect("use migrations");
    let holder = std::thread::spawn(move || {
        Migrator::with_config(&config)
            .allow_unknown_tags(true)
            .allow_out_of_order(true)
            .apply()
    });
    is_locked
        .recv_timeout(Duration::from_secs(30))
        .expect("the other run has the lock");

    for command in ["apply", "redo"] {
        project
            .run(&[command, "--lock-timeout", "1"])
            .code(1)
            .stderr(contains("LockTimeout"));
        project.run(&[command, "--no-sync"]).success();
    }
    drop(release);
    let err = holder.join().expect("join").unwrap_err();
    assert!(err.to_string().contains("released"), "{err}");
}

/// `failure` is what the database says about inserting into a missing column.
fn end_to_end(kind: &str, url: &str, failure: &[&str]) {
    let project = Project::new(kind, url);
    connection_errors_have_hints(kind, url);

    // Reset what a failed run left behind.
    project.run(&["apply", "--down", "--all"]).success();

    project
        .run(&["setup"])
        .success()
        .stdout(contains("`cli_test_migrations`"));
    project
        .run(&["status", "--check"])
        .code(3)
        .stdout(contains("2 pending"));
    project
        .run(&["apply", "--lock-timeout", "30"])
        .success()
        .stdout(contains("Applying: 20260101000000_users  ✓"))
        .stdout(contains("Applying: 20260102000000_seed  ✓"));
    project.run(&["status", "--check"]).success();
    project
        .run(&["redo"])
        .success()
        .stdout(contains("Reverting: 20260102000000_seed  ✓"))
        .stdout(contains("Applying: 20260102000000_seed  ✓"));
    lock_flags_apply_to_each_run(&project, kind);

    project.migration(
        "20260103000000_broken",
        "insert into cli_test_users\n    (nme) values ('james');",
        "",
    );
    let mut failed = project
        .run(&["apply"])
        .code(1)
        .stdout(contains("Applying: 20260103000000_broken  ✗"))
        .stderr(contains("20260103000000_broken"));
    for message in failure {
        failed = failed.stderr(contains(*message));
    }
    project
        .run(&["list"])
        .success()
        .stdout(contains("[✓] 20260102000000_seed"))
        .stdout(contains("[ ] 20260103000000_broken"));

    // CLIMIG-19: a migration that changes where tables are looked up. The one for
    // postgres is in the output of `pg_dump`.
    let database = url::Url::parse(url).expect("parse url").path()[1..].to_owned();
    let (begin, change, restore) = match kind {
        "postgres" => (
            "begin;",
            "set role pg_monitor; select pg_catalog.set_config('search_path', '', false);",
            "reset search_path;\nreset role;\n".to_owned(),
        ),
        _ => (
            "start transaction;",
            "use information_schema;",
            format!("use `{database}`;\n"),
        ),
    };
    project.migration("20260103000000_broken", change, "--");
    let script = format!("_broken\n{begin}\n{change}\ncommit;\n{restore}");
    project
        .run(&["apply", "--dry-run", "--sql"])
        .success()
        .stdout(contains(script));
    project.run(&["apply"]).success();
    project.run(&["status", "--check"]).success();

    project
        .run(&["apply", "--down", "--all"])
        .success()
        .stdout(contains("Reverting: 20260101000000_users  ✓"));
    project
        .run(&["status", "--check"])
        .code(3)
        .stdout(contains("3 pending"));
    // Only after the one that needs it.
    project
        .run(&["apply", "--dry-run", "--sql"])
        .success()
        .stdout(contains("-- apply: ").count(3))
        .stdout(contains(restore).count(1));
}

#[cfg(any(feature = "postgres", feature = "postgres-rustls"))]
#[test]
fn postgres_end_to_end() {
    let Ok(url) = std::env::var("POSTGRES_TEST_CONN_STR") else {
        eprintln!("skipping: POSTGRES_TEST_CONN_STR is not set");
        return;
    };
    end_to_end(
        "postgres",
        &url,
        &[
            "column \"nme\" of relation \"cli_test_users\" does not exist",
            "line 2",
        ],
    );
}

#[cfg(any(feature = "mysql", feature = "mysql-rustls"))]
#[test]
fn mysql_end_to_end() {
    let Ok(url) = std::env::var("MYSQL_TEST_CONN_STR") else {
        eprintln!("skipping: MYSQL_TEST_CONN_STR is not set");
        return;
    };
    end_to_end("mysql", &url, &["Unknown column 'nme'"]);
}
