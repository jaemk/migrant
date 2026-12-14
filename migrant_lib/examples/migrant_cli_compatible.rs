/*!
The functionality of the Migrant CLI tool can be used as a library so you can embed general
database & migration management in your binary and don't need to use a secondary tool
in production environments.

Select functionality can be copied from https://github.com/jaemk/migrant/blob/main/src/main.rs

This example shows using `migrant_lib` in a CLI compatible manner in environments where
the database configuration file (`Migrant.toml`) and migration files are available to run-time.
For CLI compatibility and embedded capabilities, see the
[embedded_cli_compatible](https://github.com/jaemk/migrant/blob/main/migrant_lib/examples/embedded_cli_compatible.rs)
example.

This should be run with `cargo run --example migrant_cli_compatible --features sqlite`
*/
use migrant_lib::config::SqliteSettingsBuilder;
use migrant_lib::Config;
use std::env;
// use migrant_lib::config::PostgresSettingsBuilder;
// use migrant_lib::config::MySqlSettingsBuilder;

fn print_statuses(config: &Config) -> Result<(), migrant_lib::Error> {
    for status in migrant_lib::migration_statuses(config)? {
        let mark = if status.applied() { "x" } else { " " };
        println!("  [{}] {}", mark, status.tag());
    }
    Ok(())
}

fn run() -> Result<(), migrant_lib::Error> {
    let dir = env::current_dir().unwrap();
    let config = match migrant_lib::search_for_settings_file(&dir) {
        None => {
            let path = Config::init_in(&dir)
                .with_sqlite_options(
                    SqliteSettingsBuilder::empty()
                        .database_path("db/db.db")
                        .migration_location("migrations/managed"),
                )
                // .with_postgres_options(
                //     PostgresSettingsBuilder::empty()
                //         .database_name("testing")
                //         .database_user("testing")
                //         .database_password("testing")
                //         .database_host("localhost")
                //         .database_port(5432)
                //         .database_params(&[("port", "5432"), ("sslmode", "disable")])
                //         .migration_location("migrations/managed")?)
                // .with_mysql_options(
                //     MySqlSettingsBuilder::empty()
                //         .database_name("testing")
                //         .database_user("testing")
                //         .database_password("pass")
                //         .database_host("localhost")
                //         .database_port(3306)
                //         .database_params(&[("prefer_socket", "true")])
                //         .migration_location("migrations/managed")?)
                .initialize()?;
            Config::from_settings_file(&path)?.setup()?;
            println!(
                "\nSettings file {} and migrations table initialized. \
                 Please run again to apply migrations.",
                path.display()
            );
            return Ok(());
        }
        Some(p) => Config::from_settings_file(&p)?,
    };

    println!("Applying all migrations...");
    migrant_lib::Migrator::with_config(&config)
        .direction(migrant_lib::Direction::Up)
        .all()
        .apply()?;
    print_statuses(&config)?;

    println!("Unapplying all migrations...");
    migrant_lib::Migrator::with_config(&config)
        .direction(migrant_lib::Direction::Down)
        .all()
        .apply()?;
    print_statuses(&config)?;
    Ok(())
}

pub fn main() {
    if let Err(e) = run() {
        println!("[ERROR] {}", e);
    }
}
