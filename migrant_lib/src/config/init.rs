/*!
Settings file initialization
*/
use std::path::{Path, PathBuf};

use crate::drivers::DEFAULT_TABLE;
use crate::errors::*;
use crate::macros::{bail, err};
use crate::util::write_to_path;
use crate::{DbKind, CONFIG_FILE};

use super::builders::{
    MySqlSettingsBuilder, PostgresSettingsBuilder, ServerSettingsBuilder, SqliteSettingsBuilder,
};
use super::database_url;
use super::settings::{MYSQL_PORT, POSTGRES_PORT};

#[derive(Debug, Clone)]
enum DatabaseConfigOptions {
    Sqlite(SqliteSettingsBuilder),
    Postgres(PostgresSettingsBuilder),
    MySql(MySqlSettingsBuilder),
}

/// Writes a new `Migrant.toml` settings file template.
///
/// Created by [`Config::init_in`](super::Config::init_in). A database type must be chosen with one of
/// the `with_*_options` methods; [`initialize`](Self::initialize) writes the
/// file and returns its path without prompting or printing.
#[derive(Debug, Clone)]
#[must_use = "nothing is written until `initialize` is called"]
pub struct SettingsFileInitializer {
    dir: PathBuf,
    with_env_defaults: bool,
    database_options: Option<DatabaseConfigOptions>,
}

/// Template value resolution: explicit value, `env:VAR` placeholder, or
/// fallback, as a TOML string
fn value_or(explicit: Option<&str>, with_env: bool, env_var: &str, fallback: &str) -> String {
    match explicit {
        Some(v) => quote(v),
        None if with_env => quote(&format!("env:{}", env_var)),
        None => quote(fallback),
    }
}

/// `value` as a TOML string, escaped as needed
fn quote(value: &str) -> String {
    toml::Value::from(value).to_string()
}

/// Resolve an optional path option to its UTF-8 string form for template
/// substitution.
///
/// An explicitly-provided non-UTF-8 path is rejected with a `Error::Path`, mirroring
/// the `SqliteSettingsBuilder::build()` / `ServerSettingsBuilder::build()`
/// validation so `init` and `build()` agree. A genuinely-absent option yields
/// `None`, so the normal env/fallback default still applies.
fn path_opt_str(opt: Option<&Path>) -> Result<Option<&str>> {
    opt.map(|p| {
        p.to_str()
            .ok_or_else(|| err!(Path, "Unicode path error: {:?}", p))
    })
    .transpose()
}

/// The `database_url` setting. An `env:VAR` value is written as it is;
/// anything else has to be a URL for `kind`.
fn render_url(url: &str, kind: DbKind, has_other_settings: bool) -> Result<String> {
    if has_other_settings {
        bail!(
            Config,
            "A settings file can't have both `database_url` and other connection settings"
        )
    }
    if !url.starts_with("env:") {
        match kind {
            DbKind::Sqlite => database_url::parse_sqlite(url).map(|_| ())?,
            _ => database_url::parse_server(url, kind).map(|_| ())?,
        }
    }
    Ok(format!(
        "# Selects the database and how to connect to it\ndatabase_url = {}\n",
        quote(url)
    ))
}

/// The settings every database has
fn render_common(
    migration_location: Option<&Path>,
    migrations_table: Option<&str>,
    with_env: bool,
) -> Result<String> {
    let mut content = format!(
        "migration_location = {}  # default \"migrations\"\n",
        value_or(
            path_opt_str(migration_location)?,
            with_env,
            "MIGRATION_LOCATION",
            "migrations"
        )
    );
    match migrations_table {
        Some(table) => content.push_str(&format!("migrations_table = {}\n", quote(table))),
        None => content.push_str(&format!(
            "\n# Optional name of the table that records applied migrations\n\
             # migrations_table = {}\n",
            quote(DEFAULT_TABLE)
        )),
    }
    Ok(content)
}

fn render_sqlite(opts: &SqliteSettingsBuilder, with_env: bool) -> Result<String> {
    let common = render_common(
        opts.migration_location.as_deref(),
        opts.migrations_table.as_deref(),
        with_env,
    )?;
    if let Some(ref url) = opts.database_url {
        let url = render_url(url, DbKind::Sqlite, opts.database_path.is_some())?;
        return Ok(format!("{url}\n{common}"));
    }
    let path = value_or(
        path_opt_str(opts.database_path.as_deref())?,
        with_env,
        "DATABASE_PATH",
        "app.db",
    );
    Ok(format!(
        r#"# Required, do not edit
database_type = "sqlite"

# Required: path to the database file. A relative path is resolved from the
#           directory containing this file.
# ex.) database_path = "db/db.db"
database_path = {path}

{common}"#
    ))
}

fn render_server(opts: &ServerSettingsBuilder, kind: DbKind, with_env: bool) -> Result<String> {
    let mut common = render_common(
        opts.migration_location.as_deref(),
        opts.migrations_table.as_deref(),
        with_env,
    )?;
    match path_opt_str(opts.ssl_cert_file.as_deref())? {
        Some(cert) => common.push_str(&format!("ssl_cert_file = {}\n", quote(cert))),
        None => common.push_str(
            "\n# Optional root certificate to verify the server with\n\
             # ssl_cert_file = \"path/to/certificate.pem\"\n",
        ),
    }
    if let Some(ref url) = opts.database_url {
        let has_other_settings = opts.database_name.is_some()
            || opts.database_user.is_some()
            || opts.database_password.is_some()
            || opts.database_host.is_some()
            || opts.database_port.is_some()
            || opts.database_params.is_some();
        let url = render_url(url, kind, has_other_settings)?;
        return Ok(format!("{url}\n{common}"));
    }

    let default_port = match kind {
        DbKind::MySql => MYSQL_PORT,
        _ => POSTGRES_PORT,
    }
    .to_string();
    let port = opts.database_port.map(|port| port.to_string());
    let value = |explicit: &Option<String>, env_var: &str, fallback: &str| {
        value_or(explicit.as_deref(), with_env, env_var, fallback)
    };
    let name = value(&opts.database_name, "DATABASE_NAME", "");
    let user = value(&opts.database_user, "DATABASE_USER", "");
    let password = value(&opts.database_password, "DATABASE_PASSWORD", "");
    let host = value(&opts.database_host, "DATABASE_HOST", "localhost");
    let port = value(&port, "DATABASE_PORT", &default_port);
    let params: toml::Table = opts
        .database_params
        .iter()
        .flatten()
        .map(|(k, v)| (k.clone(), toml::Value::from(v.as_str())))
        .collect();
    Ok(format!(
        r#"# Required, do not edit
database_type = "{kind}"

# Required database info
database_name = {name}
database_user = {user}

# Configurable database info
database_password = {password}
database_host = {host}  # default "localhost"
database_port = {port}  # default "{default_port}"
{common}
# Extra database connection parameters
# with the format:
# key = "value"
[database_params]
{params}"#
    ))
}

impl SettingsFileInitializer {
    pub(crate) fn new<T: AsRef<Path>>(dir: T) -> Self {
        Self {
            dir: dir.as_ref().to_owned(),
            with_env_defaults: false,
            database_options: None,
        }
    }

    /// Default all file values `env:<ENV_VAR>` if unspecified
    pub fn with_env_defaults(mut self, b: bool) -> Self {
        self.with_env_defaults = b;
        self
    }

    /// Specify Sqlite database options
    ///
    /// ## Example:
    ///
    /// ```rust,no_run
    /// # use std::env;
    /// use migrant_lib::{Config, Settings};
    /// # fn main() { run().unwrap() }
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// Config::init_in(env::current_dir()?)
    ///     .with_sqlite_options(
    ///         Settings::configure_sqlite()
    ///             .database_path("/abs/path/to/my.db"))
    ///     .initialize()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_sqlite_options(mut self, options: SqliteSettingsBuilder) -> Self {
        self.database_options = Some(DatabaseConfigOptions::Sqlite(options));
        self
    }

    /// Specify Postgres database options
    ///
    /// ## Example:
    ///
    /// ```rust,no_run
    /// # use std::env;
    /// use migrant_lib::{Config, Settings};
    /// # fn main() { run().unwrap() }
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// Config::init_in(env::current_dir()?)
    ///     .with_postgres_options(
    ///         Settings::configure_postgres()
    ///             .database_name("my_db")
    ///             .database_user("me")
    ///             .database_port(4444))
    ///     .initialize()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_postgres_options(mut self, options: PostgresSettingsBuilder) -> Self {
        self.database_options = Some(DatabaseConfigOptions::Postgres(options));
        self
    }

    /// Specify MySQL database options
    ///
    /// ## Example:
    ///
    /// ```rust,no_run
    /// # use std::env;
    /// use migrant_lib::{Config, Settings};
    /// # fn main() { run().unwrap() }
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// Config::init_in(env::current_dir()?)
    ///     .with_mysql_options(
    ///         Settings::configure_mysql()
    ///             .database_name("my_db")
    ///             .database_user("me")
    ///             .database_port(4444))
    ///     .initialize()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_mysql_options(mut self, options: MySqlSettingsBuilder) -> Self {
        self.database_options = Some(DatabaseConfigOptions::MySql(options));
        self
    }

    /// The database type chosen with a `with_*_options` method, if any
    pub fn database_type(&self) -> Option<DbKind> {
        self.database_options.as_ref().map(|options| match options {
            DatabaseConfigOptions::Sqlite(_) => DbKind::Sqlite,
            DatabaseConfigOptions::Postgres(_) => DbKind::Postgres,
            DatabaseConfigOptions::MySql(_) => DbKind::MySql,
        })
    }

    /// The settings file path [`initialize`](Self::initialize) writes
    pub fn path(&self) -> PathBuf {
        self.dir.join(CONFIG_FILE)
    }

    /// Write the settings file template, overwriting any existing file, and
    /// return its path. The directory must exist.
    ///
    /// A `database_url` is written as it was given, and `env:VAR_NAME` is
    /// accepted there.
    ///
    /// Errors with [`Error::Config`] when no database type was chosen, or when
    /// a `database_url` is invalid or combined with other connection settings.
    pub fn initialize(&self) -> Result<PathBuf> {
        let config_path = self.path();
        let Some(db_options) = self.database_options.as_ref() else {
            bail!(
                Config,
                "A database type must be chosen with `with_sqlite_options`, \
                 `with_postgres_options`, or `with_mysql_options`"
            )
        };
        let with_env = self.with_env_defaults;
        let content = match db_options {
            DatabaseConfigOptions::Sqlite(opts) => render_sqlite(opts, with_env)?,
            DatabaseConfigOptions::Postgres(opts) => {
                render_server(&opts.inner, DbKind::Postgres, with_env)?
            }
            DatabaseConfigOptions::MySql(opts) => {
                render_server(&opts.inner, DbKind::MySql, with_env)?
            }
        };
        write_to_path(&config_path, content.as_bytes())?;
        Ok(config_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    /// The template renderer's `value_or(... Path::to_str ...)` resolution.
    #[test]
    fn value_or_resolves_explicit_env_and_fallback() {
        assert_eq!(value_or(Some("v"), false, "VAR", "fallback"), r#""v""#);
        // env-defaults on and no explicit value -> `env:VAR` placeholder
        assert_eq!(value_or(None, true, "VAR", "fallback"), r#""env:VAR""#);
        // no explicit value, no env-defaults -> the fallback
        assert_eq!(value_or(None, false, "VAR", "fallback"), r#""fallback""#);
        // an explicit value wins even with env-defaults on
        assert_eq!(value_or(Some("v"), true, "VAR", "fallback"), r#""v""#);
    }

    /// A non-UTF-8 path explicitly provided to sqlite `init` is rejected with a
    /// `Error::Path`, mirroring `SqliteSettingsBuilder::build()`, rather than
    /// silently falling back to a default. No settings file is written.
    #[cfg(unix)]
    #[test]
    fn sqlite_init_rejects_non_utf8_paths() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let bad = std::path::PathBuf::from(OsStr::from_bytes(&[0x2f, 0x66, 0x6f, 0x80, 0x6f]));
        let dir = tempfile::tempdir().unwrap();

        // A non-UTF-8 database_path is rejected.
        let err = SettingsFileInitializer::new(dir.path())
            .with_sqlite_options(Settings::configure_sqlite().database_path(&bad))
            .initialize()
            .unwrap_err();
        assert!(
            matches!(err, Error::Path(_)),
            "non-utf8 database_path must be rejected with Error::Path, got {err:?}"
        );

        // A non-UTF-8 migration_location is rejected too (with a valid db path).
        let err = SettingsFileInitializer::new(dir.path())
            .with_sqlite_options(
                Settings::configure_sqlite()
                    .database_path("/abs/db.db")
                    .migration_location(&bad),
            )
            .initialize()
            .unwrap_err();
        assert!(
            matches!(err, Error::Path(_)),
            "non-utf8 migration_location must be rejected with Error::Path, got {err:?}"
        );

        // The failed init did not leave a settings file behind.
        assert!(
            !dir.path().join(crate::CONFIG_FILE).exists(),
            "no settings file should be written when a path is rejected"
        );
    }

    /// The same rejection applies to the shared pg/mysql server template's
    /// `migration_location`.
    #[cfg(unix)]
    #[test]
    fn server_init_rejects_non_utf8_migration_location() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let bad = std::path::PathBuf::from(OsStr::from_bytes(&[0x2f, 0x66, 0x6f, 0x80, 0x6f]));
        let dir = tempfile::tempdir().unwrap();

        let err = SettingsFileInitializer::new(dir.path())
            .with_postgres_options(
                Settings::configure_postgres()
                    .database_name("db")
                    .database_user("me")
                    .database_password("secret")
                    .migration_location(&bad),
            )
            .initialize()
            .unwrap_err();
        assert!(
            matches!(err, Error::Path(_)),
            "non-utf8 server migration_location must be rejected with Error::Path, got {err:?}"
        );
        assert!(
            !dir.path().join(crate::CONFIG_FILE).exists(),
            "no settings file should be written when a path is rejected"
        );
    }

    /// Ordinary UTF-8 paths -- and omitted path options -- still render and write
    /// the settings file successfully, using explicit values where given and the
    /// normal defaults where absent.
    #[test]
    fn init_writes_template_for_utf8_and_omitted_paths() {
        // sqlite with explicit UTF-8 paths
        let dir = tempfile::tempdir().unwrap();
        SettingsFileInitializer::new(dir.path())
            .with_sqlite_options(
                Settings::configure_sqlite()
                    .database_path("db/db.db")
                    .migration_location("migrations/managed"),
            )
            .initialize()
            .expect("utf8 sqlite init succeeds");
        let written = std::fs::read_to_string(dir.path().join(crate::CONFIG_FILE)).unwrap();
        assert!(
            written.contains(r#"database_path = "db/db.db""#),
            "{written}"
        );
        assert!(
            written.contains(r#"migration_location = "migrations/managed""#),
            "{written}"
        );

        // postgres with migration_location omitted -> normal default is used
        let dir = tempfile::tempdir().unwrap();
        SettingsFileInitializer::new(dir.path())
            .with_postgres_options(
                Settings::configure_postgres()
                    .database_name("db")
                    .database_user("me")
                    .database_password("secret"),
            )
            .initialize()
            .expect("postgres init with omitted migration_location succeeds");
        let written = std::fs::read_to_string(dir.path().join(crate::CONFIG_FILE)).unwrap();
        assert!(
            written.contains(r#"migration_location = "migrations""#),
            "omitted migration_location uses its default: {written}"
        );
        assert!(
            written.contains(r#"# migrations_table = "__migrant_migrations""#),
            "{written}"
        );
    }

    fn initialized(
        initializer: impl Fn(SettingsFileInitializer) -> SettingsFileInitializer,
    ) -> Settings {
        let dir = tempfile::tempdir().unwrap();
        let path = initializer(SettingsFileInitializer::new(dir.path()))
            .initialize()
            .unwrap();
        Settings::from_file(path).unwrap()
    }

    /// Every value set on a builder reads back from the written file, whatever
    /// characters it has.
    #[test]
    fn written_settings_read_back_as_built() {
        let awkward = r#"a "quoted" \back\slash 'single' # __DB_USER__"#;
        for value in [awkward, "two\nlines", "caf\u{e9}"] {
            let options = Settings::configure_postgres()
                .database_name(value)
                .database_user(value)
                .database_password(value)
                .database_host(value)
                .database_port(5433)
                .database_params(&[("options", value), ("dotted.key", "v")])
                .ssl_cert_file(value)
                .migration_location(value)
                .migrations_table("ops.history");
            assert_eq!(
                initialized(|init| init.with_postgres_options(options.clone())),
                options.build().unwrap()
            );

            let options = Settings::configure_sqlite()
                .database_path(value)
                .migration_location(value)
                .migrations_table("history");
            assert_eq!(
                initialized(|init| init.with_sqlite_options(options.clone())),
                options.build().unwrap()
            );
        }
    }

    #[test]
    fn a_database_url_is_written_and_reads_back() {
        let options = Settings::configure_mysql()
            .database_url("mysql://me:p%40ss@db/app?x=y")
            .migration_location("migrations");
        assert_eq!(
            initialized(|init| init.with_mysql_options(options.clone())),
            options.build().unwrap()
        );
        let options = Settings::configure_sqlite()
            .database_url("sqlite:app.db")
            .migration_location("migrations");
        assert_eq!(
            initialized(|init| init.with_sqlite_options(options.clone())),
            options.build().unwrap()
        );

        let dir = tempfile::tempdir().unwrap();
        let path = SettingsFileInitializer::new(dir.path())
            .with_postgres_options(Settings::configure_postgres().database_url("env:DATABASE_URL"))
            .initialize()
            .unwrap();
        let written = std::fs::read_to_string(path).unwrap();
        assert!(
            written.contains(r#"database_url = "env:DATABASE_URL""#),
            "{written}"
        );
    }

    #[test]
    fn an_unusable_database_url_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        for options in [
            Settings::configure_postgres().database_url("mysql://me@db/app"),
            Settings::configure_postgres()
                .database_url("postgres://me@db/app")
                .database_name("other"),
        ] {
            let err = SettingsFileInitializer::new(dir.path())
                .with_postgres_options(options)
                .initialize()
                .unwrap_err();
            assert!(err.is_config(), "{err:?}");
        }
        assert!(!dir.path().join(crate::CONFIG_FILE).exists());
    }
}
