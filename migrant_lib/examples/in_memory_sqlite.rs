/*!
Migrate an in-memory sqlite database, e.g. for tests, and use it afterwards. The
database lives in one connection, which the `Config` keeps open and shares with its
clones.

Run it with `cargo run --example in_memory_sqlite --features sqlite`
*/
use migrant_lib::{Config, EmbeddedMigration, Migrator, Settings};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::configure_sqlite().memory().build()?;
    let config = Config::with_settings(settings).use_migrations([
        EmbeddedMigration::with_tag("create-users-table")
            .up("create table users (id integer primary key, name text);")
            .down("drop table users;")
            .boxed(),
        EmbeddedMigration::with_tag("add-users")
            .up("insert into users (name) values ('james'), ('lauren'), ('bean');")
            .down("delete from users;")
            .boxed(),
    ])?;
    Migrator::with_config(&config).apply()?;

    // `Config::sqlite_connection` returns the shared connection itself, for an
    // application that keeps using it
    let count: i64 = config.with_sqlite_connection(|conn| {
        Ok(conn.query_row("select count(*) from users", [], |row| row.get(0))?)
    })?;
    println!("users in the in-memory database: {count}");
    Ok(())
}
