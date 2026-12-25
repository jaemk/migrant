/*!
Define migrations in the source code: SQL in a string or embedded from a file, SQL
read from a file at run time, and Rust functions.

Run it with `cargo run --example embedded_programmable --features sqlite`
*/
use migrant_lib::{
    rusqlite::params, Config, ConnConfig, Direction, EmbeddedMigration, FileMigration, FnMigration,
    Migrator, Settings,
};

const USERS: [&str; 3] = ["james", "lauren", "bean"];

/// Function migrations run on the migrator's connection, here in the migration's
/// transaction (see `in_transaction` below)
fn add_users(conn: ConnConfig) -> migrant_lib::Result<()> {
    conn.with_sqlite_connection(|conn| {
        for (id, name) in (1_i64..).zip(USERS) {
            conn.execute(
                "insert into users (id, name) values (?1, ?2)",
                params![id, name],
            )?;
        }
        Ok(())
    })
}

fn remove_users(conn: ConnConfig) -> migrant_lib::Result<()> {
    conn.with_sqlite_connection(|conn| {
        for name in USERS {
            conn.execute("delete from users where name = ?1", [name])?;
        }
        Ok(())
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::configure_sqlite().memory().build()?;

    // They are applied in this order
    let config = Config::with_settings(settings).use_migrations([
        EmbeddedMigration::with_tag("create-users-table")
            .up(include_str!(
                "../migrations/embedded/create_users_table/up.sql"
            ))
            .down(include_str!(
                "../migrations/embedded/create_users_table/down.sql"
            ))
            .boxed(),
        FnMigration::with_tag("add-users")
            .up(add_users)
            .down(remove_users)
            .in_transaction()
            .boxed(),
        // An application would use paths that exist where it is deployed
        FileMigration::with_tag("create-places-table")
            .up(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/migrations/embedded/create_places_table/up.sql"
            ))
            .down(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/migrations/embedded/create_places_table/down.sql"
            ))
            .boxed(),
        EmbeddedMigration::with_tag("add-places-address")
            .up("alter table places add column address text;")
            .down("alter table places drop column address;")
            .boxed(),
    ])?;

    println!("Applying migrations...");
    Migrator::with_config(&config).apply()?;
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
