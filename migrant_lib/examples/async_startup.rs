/*!
Apply migrations when an async application starts, before it serves anything. The
`*_async` methods of the `tokio` feature run the blocking work on tokio's blocking
thread pool.

Several instances can start at the same time: on postgres and mysql, a run takes an
advisory lock, and the later ones find nothing left to apply.

Run it with `cargo run --example async_startup --features sqlite,tokio`
*/
use migrant_lib::{Config, EmbeddedMigration, Migrator, Settings};

async fn migrate(settings: Settings) -> migrant_lib::Result<()> {
    let config = Config::with_settings(settings).use_migrations([
        EmbeddedMigration::with_tag("create-users-table")
            .up("create table users (id integer primary key, name text);")
            .down("drop table users;")
            .boxed(),
        EmbeddedMigration::with_tag("add-users-email")
            .up("alter table users add column email text;")
            .down("alter table users drop column email;")
            .boxed(),
    ])?;
    let report = Migrator::with_config(&config).apply_async().await?;
    for entry in report.entries() {
        println!("applied {} in {:?}", entry.tag(), entry.duration());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::configure_sqlite().memory().build()?;
    migrate(settings).await?;

    println!("migrated, starting the application");
    Ok(())
}
