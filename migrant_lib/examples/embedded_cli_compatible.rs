/*!
This example shows functionality for behaving in a fully compatible manner with the migrant CLI tool,
while still embedding migrations in the application. During development, the CLI tool can be used
to apply migrations from files. When deployed, the application will have the migration file
contents embedded. During development, the CLI tool can use a `Migrant.toml` configuration file,
while the application can embed the settings to avoid configuration in deployed environments.

NOTE: The feature-gates are only required here so the example will compile when running
      tests with and without features. In regular usage, the `cfg`s are not required since
      the specified database feature should be enabled in your `Cargo.toml` entry.

This should be run with `cargo run --example embedded_cli_compatible --features sqlite`
*/
#[cfg(feature = "sqlite")]
use migrant_lib::{Config, Direction, Migrator, Settings};
#[cfg(feature = "sqlite")]
use std::env;

#[cfg(feature = "sqlite")]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::current_dir()?;
    let path = path.join("db/embedded_example.db");
    let settings = Settings::configure_sqlite().database_path(&path).build()?;

    // Toggle setting so tags are validated in a cli compatible manner.
    // This needs to happen before any call to `Config::use_migrations`
    let config = Config::with_settings(settings).use_cli_compatible_tags(true);

    // Initialize database migrations table
    config.setup()?;

    // Define macro to embed cli compatible migrations
    macro_rules! make_migration {
        ($tag:expr) => {
            migrant_lib::EmbeddedMigration::with_tag($tag)
                .up(include_str!(concat!(
                    "../migrations/managed/",
                    $tag,
                    "/up.sql"
                )))
                .down(include_str!(concat!(
                    "../migrations/managed/",
                    $tag,
                    "/down.sql"
                )))
                .boxed()
        };
    }

    // Define migrations
    let config = config.use_migrations(&[
        make_migration!("20180105040947_initial"),
        make_migration!("20180105040952_second"),
    ])?;

    println!("Applying migrations...");
    Migrator::with_config(&config).all().apply()?;
    print_statuses(&config)?;

    println!("\nUnapplying migrations...");
    Migrator::with_config(&config)
        .all()
        .direction(Direction::Down)
        .apply()?;
    print_statuses(&config)?;
    Ok(())
}

#[cfg(feature = "sqlite")]
fn print_statuses(config: &Config) -> Result<(), migrant_lib::Error> {
    for status in migrant_lib::migration_statuses(config)? {
        let mark = if status.applied() { "x" } else { " " };
        println!("  [{}] {}", mark, status.tag());
    }
    Ok(())
}

#[cfg(not(feature = "sqlite"))]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    Err("sqlite database feature required")?;
    Ok(())
}

pub fn main() {
    if let Err(e) = run() {
        println!("[ERROR] {}", e);
    }
}
