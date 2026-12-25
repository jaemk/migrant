/*!
Apply the migrations of a `migrant` CLI project from its settings file, where the
`Migrant.toml` and the migration files are deployed with the application. See
`embedded_cli_compatible` to compile the migrations in instead.

The project is `migrant_lib/migrations`. The CLI works on it too, e.g.
`migrant list` in that directory.

Run it with `cargo run --example migrant_cli_compatible --features sqlite`
*/
use migrant_lib::{search_for_settings_file, Config, Direction, Migrator};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Looks in the directory and its parents. An application would start from
    // `std::env::current_dir()`, or be given the path of the file
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/migrations");
    let path = search_for_settings_file(dir).ok_or("no Migrant.toml found")?;
    let config = Config::from_settings_file(path)?;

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
