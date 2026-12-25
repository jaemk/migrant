/*!
Embed the migrations that the `migrant` CLI works on. During development the CLI
creates and applies them from their files, with the settings in a `Migrant.toml`.
The deployed application has them compiled in, and its own settings.

Run it with `cargo run --example embedded_cli_compatible --features sqlite,embed`
*/
use migrant_lib::{embed_migrations, Config, Direction, Migrator, Settings};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // An application would use its own configuration, e.g. `Settings::from_url` with
    // the url that it connects to
    let settings = Settings::configure_sqlite().memory().build()?;

    // Every migration in the directory, which is relative to the `Cargo.toml`
    let config =
        Config::with_settings(settings).use_migrations(embed_migrations!("migrations/managed"))?;

    println!("Applying migrations...");
    let report = Migrator::with_config(&config).apply()?;
    println!("  applied {:?}", report.tags());
    print_statuses(&config)?;

    println!("Reverting migrations...");
    Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .apply()?;
    print_statuses(&config)?;
    Ok(())
}

fn print_statuses(config: &Config) -> migrant_lib::Result<()> {
    for status in config.migration_statuses()? {
        let mark = if status.applied() { "x" } else { " " };
        println!("  [{}] {}", mark, status.tag());
    }
    Ok(())
}
