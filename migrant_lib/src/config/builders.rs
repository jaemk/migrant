/*!
Settings builders
*/
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::errors::*;
use crate::macros::err;
use crate::{DbKind, SQLITE_MEMORY_PATH};

use super::database_url;
use super::settings::{
    redact_params, DbSettings, Redacted, ServerSettings, Settings, SqliteSettings,
};

fn path_to_string(p: &Path) -> Result<String> {
    p.to_str()
        .map(str::to_owned)
        .ok_or_else(|| err!(Path, "Unicode path error: {:?}", p))
}

/// Sqlite settings builder
///
/// Created by [`Settings::configure_sqlite`].
#[derive(Clone, Default)]
#[must_use = "a builder does nothing until it is used"]
pub struct SqliteSettingsBuilder {
    pub(crate) database_url: Option<String>,
    pub(crate) database_path: Option<PathBuf>,
    pub(crate) migration_location: Option<PathBuf>,
    pub(crate) migrations_table: Option<String>,
}

impl fmt::Debug for SqliteSettingsBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteSettingsBuilder")
            // A URL for another database, rejected by `build`, may have a
            // password.
            .field(
                "database_url",
                &self.database_url.as_ref().map(|_| Redacted),
            )
            .field("database_path", &self.database_path)
            .field("migration_location", &self.migration_location)
            .field("migrations_table", &self.migrations_table)
            .finish()
    }
}

impl SqliteSettingsBuilder {
    /// Set the database from a `sqlite:` URL, as [`Settings::from_url`] parses
    /// it.
    ///
    /// `database_path` and `memory` override it, whatever the call order. A URL
    /// for a different database, or one that does not parse, surfaces as
    /// `Error::Config` when `build()` is called.
    pub fn database_url(mut self, url: impl Into<String>) -> Self {
        self.database_url = Some(url.into());
        self
    }

    /// **Required** (unless `memory` or `database_url` is used) -- Set the path
    /// of a database file.
    ///
    /// The special path `:memory:` selects an in-memory database.
    ///
    /// This can be an absolute or relative path, resolved like
    /// [`migration_location`](SqliteSettingsBuilder::migration_location): relative
    /// to the settings file's directory if a settings file exists, or the current
    /// directory otherwise.
    ///
    /// A non-UTF-8 path surfaces as an error when `build()` is called.
    pub fn database_path<T: AsRef<Path>>(mut self, p: T) -> Self {
        self.database_path = Some(p.as_ref().to_path_buf());
        self
    }

    /// Use an in-memory database.
    ///
    /// The database connection is established once and then kept alive
    /// (shared by all clones of the built `Config`) so migrations and
    /// application queries all see the same database.
    pub fn memory(mut self) -> Self {
        self.database_path = Some(PathBuf::from(SQLITE_MEMORY_PATH));
        self
    }

    /// Set directory to look for migration files.
    ///
    /// This can be an absolute or relative path. An absolute path should be preferred.
    /// If a relative path is provided, the path will be assumed relative to either the
    /// settings file's directory if a settings file exists, or the current directory.
    pub fn migration_location<T: AsRef<Path>>(mut self, p: T) -> Self {
        self.migration_location = Some(p.as_ref().to_path_buf());
        self
    }

    /// Keep the bookkeeping rows in `name` instead of `__migrant_migrations`.
    ///
    /// The name may use lowercase letters, digits, and `_`; anything else
    /// surfaces as `Error::Config` when `build()` is called.
    pub fn migrations_table(mut self, name: impl Into<String>) -> Self {
        self.migrations_table = Some(name.into());
        self
    }

    /// Build a `Settings` object
    pub fn build(&self) -> Result<Settings> {
        let url = self
            .database_url
            .as_deref()
            .map(database_url::parse_sqlite)
            .transpose()?;
        let database_path = match (self.database_path.as_deref(), url) {
            (Some(path), _) => path_to_string(path)?,
            (None, Some(url)) => url.database_path,
            (None, None) => return Err(err!(Config, "Missing `database_path` parameter")),
        };
        let migration_location = self
            .migration_location
            .as_deref()
            .map(path_to_string)
            .transpose()?;
        let inner = DbSettings::Sqlite(SqliteSettings {
            database_path,
            migration_location,
            migrations_table: self.migrations_table.clone(),
        });
        Ok(Settings::new(inner.check()?))
    }
}

/// Fields shared by the server-database (postgres, mysql) builders
#[derive(Clone, Default)]
pub(crate) struct ServerSettingsBuilder {
    pub(crate) database_url: Option<String>,
    pub(crate) database_name: Option<String>,
    pub(crate) database_user: Option<String>,
    pub(crate) database_password: Option<String>,
    pub(crate) database_host: Option<String>,
    pub(crate) database_port: Option<u16>,
    pub(crate) database_params: Option<BTreeMap<String, String>>,
    pub(crate) ssl_cert_file: Option<PathBuf>,
    pub(crate) migration_location: Option<PathBuf>,
    pub(crate) migrations_table: Option<String>,
}

impl fmt::Debug for ServerSettingsBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redact = |value: &Option<String>| value.as_ref().map(|_| Redacted);
        f.debug_struct("ServerSettingsBuilder")
            .field("database_url", &redact(&self.database_url))
            .field("database_name", &self.database_name)
            .field("database_user", &self.database_user)
            .field("database_password", &redact(&self.database_password))
            .field("database_host", &self.database_host)
            .field("database_port", &self.database_port)
            .field(
                "database_params",
                &redact_params(self.database_params.as_ref()),
            )
            .field("ssl_cert_file", &self.ssl_cert_file)
            .field("migration_location", &self.migration_location)
            .field("migrations_table", &self.migrations_table)
            .finish()
    }
}

impl ServerSettingsBuilder {
    fn build(&self, kind: DbKind) -> Result<ServerSettings> {
        let url = self
            .database_url
            .as_deref()
            .map(|url| database_url::parse_server(url, kind))
            .transpose()?;
        // A value set on the builder overrides the URL's.
        let pick = |set: &Option<String>, from_url: Option<String>| set.clone().or(from_url);
        let required = |value: Option<String>, name: &str| {
            value.ok_or_else(|| err!(Config, "Missing `{}` parameter", name))
        };
        let (name, user, password, host, port, params, cert) = match url {
            Some(u) => (
                Some(u.database_name),
                Some(u.database_user),
                Some(u.database_password),
                u.database_host,
                u.database_port,
                u.database_params,
                u.ssl_cert_file,
            ),
            None => Default::default(),
        };
        Ok(ServerSettings {
            database_name: required(pick(&self.database_name, name), "database_name")?,
            database_user: required(pick(&self.database_user, user), "database_user")?,
            database_password: pick(&self.database_password, password).unwrap_or_default(),
            database_host: pick(&self.database_host, host),
            database_port: self.database_port.or(port),
            database_params: self.database_params.clone().or(params),
            ssl_cert_file: self.ssl_cert_file.clone().or(cert),
            migration_location: self
                .migration_location
                .as_deref()
                .map(path_to_string)
                .transpose()?,
            migrations_table: self.migrations_table.clone(),
        })
    }

    fn set_params(&mut self, params: &[(&str, &str)]) {
        self.database_params = Some(
            params
                .iter()
                .map(|&(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
    }
}

macro_rules! server_builder_methods {
    () => {
        /// Set the connection from a URL, as [`Settings::from_url`] parses it.
        ///
        /// The required name and user then come from the URL. A value set with
        /// another builder method overrides the URL's, whatever the call
        /// order. A URL for a different database, or one that does not
        /// parse, surfaces as `Error::Config` when `build()` is called.
        pub fn database_url(mut self, url: impl Into<String>) -> Self {
            self.inner.database_url = Some(url.into());
            self
        }

        /// **Required** -- Set the database name.
        pub fn database_name(mut self, name: impl Into<String>) -> Self {
            self.inner.database_name = Some(name.into());
            self
        }

        /// **Required** -- Set the database user.
        pub fn database_user(mut self, user: impl Into<String>) -> Self {
            self.inner.database_user = Some(user.into());
            self
        }

        /// Set the database password. Without one, none is sent.
        pub fn database_password(mut self, pass: impl Into<String>) -> Self {
            self.inner.database_password = Some(pass.into());
            self
        }

        /// Set the database host.
        pub fn database_host(mut self, host: impl Into<String>) -> Self {
            self.inner.database_host = Some(host.into());
            self
        }

        /// Set the database port.
        pub fn database_port(mut self, port: u16) -> Self {
            self.inner.database_port = Some(port);
            self
        }

        /// Set a collection of database connection parameters.
        pub fn database_params(mut self, params: &[(&str, &str)]) -> Self {
            self.inner.set_params(params);
            self
        }

        /// Set a PEM file of root certificates to verify the server with.
        ///
        /// Unless the connection parameters have an ssl mode, setting this
        /// requires TLS and verifies the certificate and the hostname. A
        /// relative path is resolved like `migration_location`.
        pub fn ssl_cert_file<P: AsRef<Path>>(mut self, file: P) -> Self {
            self.inner.ssl_cert_file = Some(file.as_ref().to_path_buf());
            self
        }

        /// Set directory to look for migration files.
        ///
        /// This can be an absolute or relative path. An absolute path should be preferred.
        /// If a relative path is provided, the path will be assumed relative to either the
        /// settings file's directory if a settings file exists, or the current directory.
        ///
        /// A non-UTF-8 path surfaces as an error when `build()` is called.
        pub fn migration_location<T: AsRef<Path>>(mut self, p: T) -> Self {
            self.inner.migration_location = Some(p.as_ref().to_path_buf());
            self
        }

        /// Keep the bookkeeping rows in `name` instead of
        /// `__migrant_migrations`.
        ///
        /// The name may use lowercase letters, digits, and `_`, and on
        /// postgres may be `schema.table` (the schema must exist). Anything
        /// else surfaces as `Error::Config` when `build()` is called.
        pub fn migrations_table(mut self, name: impl Into<String>) -> Self {
            self.inner.migrations_table = Some(name.into());
            self
        }
    };
}

/// Postgres settings builder
///
/// Created by [`Settings::configure_postgres`].
#[derive(Debug, Clone, Default)]
#[must_use = "a builder does nothing until it is used"]
pub struct PostgresSettingsBuilder {
    pub(crate) inner: ServerSettingsBuilder,
}

impl PostgresSettingsBuilder {
    server_builder_methods!();

    /// Build a `Settings` object
    pub fn build(&self) -> Result<Settings> {
        let inner = DbSettings::Postgres(self.inner.build(DbKind::Postgres)?);
        Ok(Settings::new(inner.check()?))
    }
}

/// MySQL settings builder
///
/// Created by [`Settings::configure_mysql`].
#[derive(Debug, Clone, Default)]
#[must_use = "a builder does nothing until it is used"]
pub struct MySqlSettingsBuilder {
    pub(crate) inner: ServerSettingsBuilder,
}

impl MySqlSettingsBuilder {
    server_builder_methods!();

    /// Build a `Settings` object
    pub fn build(&self) -> Result<Settings> {
        let inner = DbSettings::MySql(self.inner.build(DbKind::MySql)?);
        Ok(Settings::new(inner.check()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The owned (`self -> Self`) setters must chain without an intermediate
    // `mut` binding and carry every value through. The path setters are now
    // infallible; validation is deferred to `build()`.

    #[test]
    fn sqlite_owned_setters_chain_and_build() {
        let settings = Settings::configure_sqlite()
            .database_path("/abs/path/to/my.db")
            .migration_location("/abs/migrations")
            .build()
            .unwrap();
        match settings.inner {
            DbSettings::Sqlite(s) => {
                assert_eq!(s.database_path, "/abs/path/to/my.db");
                assert_eq!(s.migration_location.as_deref(), Some("/abs/migrations"));
            }
            other => panic!("expected sqlite settings, got {:?}", other),
        }
    }

    #[test]
    fn sqlite_memory_owned_setter_chains() {
        // `memory()` consumes and returns owned self, chainable into `build()`.
        let builder = Settings::configure_sqlite().memory();
        assert_eq!(
            builder.database_path.as_deref(),
            Some(Path::new(SQLITE_MEMORY_PATH))
        );
        let settings = builder.build().unwrap();
        match settings.inner {
            DbSettings::Sqlite(s) => assert_eq!(s.database_path, SQLITE_MEMORY_PATH),
            other => panic!("expected sqlite settings, got {:?}", other),
        }
    }

    #[test]
    fn postgres_owned_server_setters_chain_and_build() {
        let settings = Settings::configure_postgres()
            .database_name("mydb")
            .database_user("me")
            .database_password("secret")
            .database_host("db.example.com")
            .database_port(4444)
            .database_params(&[("sslmode", "require")])
            .ssl_cert_file("/certs/db.pem")
            .migration_location("/abs/migrations")
            .build()
            .unwrap();
        match settings.inner {
            DbSettings::Postgres(s) => {
                assert_eq!(s.database_name, "mydb");
                assert_eq!(s.database_user, "me");
                assert_eq!(s.database_password, "secret");
                assert_eq!(s.database_host.as_deref(), Some("db.example.com"));
                assert_eq!(s.database_port, Some(4444));
                assert_eq!(
                    s.database_params.unwrap().get("sslmode"),
                    Some(&"require".to_string())
                );
                assert_eq!(s.ssl_cert_file, Some(PathBuf::from("/certs/db.pem")));
                assert_eq!(s.migration_location.as_deref(), Some("/abs/migrations"));
            }
            other => panic!("expected postgres settings, got {:?}", other),
        }
    }

    #[test]
    fn sqlite_relative_database_path_resolves_against_the_current_dir() {
        // Without a settings file, a relative database path resolves against
        // the current directory, the same as a relative `migration_location`.
        let settings = Settings::configure_sqlite()
            .database_path("relative/path/my.db")
            .migration_location("relative/migrations")
            .build()
            .unwrap();
        let config = crate::Config::with_settings(settings);
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            config.database_path().unwrap(),
            cwd.join("relative/path/my.db")
        );
        assert_eq!(
            config.migration_location().unwrap(),
            cwd.join("relative/migrations")
        );
    }

    #[cfg(unix)]
    #[test]
    fn sqlite_non_utf8_database_path_is_rejected_at_build_time() {
        // A non-UTF-8 path is accepted by the infallible setter but rejected by
        // `build()` (paths are stored as strings in the settings file).
        let bad = non_utf8_path();
        let builder = Settings::configure_sqlite().database_path(&bad);
        let err = builder.build().unwrap_err();
        assert!(
            matches!(err, Error::Path(_)),
            "expected Error::Path for a non-utf8 path, got {:?}",
            err
        );
    }

    #[cfg(unix)]
    #[test]
    fn server_non_utf8_migration_location_is_rejected_at_build_time() {
        let bad = non_utf8_path();
        let err = Settings::configure_postgres()
            .database_name("mydb")
            .database_user("me")
            .database_password("secret")
            .migration_location(&bad)
            .build()
            .unwrap_err();
        assert!(
            matches!(err, Error::Path(_)),
            "expected Error::Path for a non-utf8 migration location, got {:?}",
            err
        );
    }

    /// A path whose bytes are not valid UTF-8, for validating `build()`-time
    /// UTF-8 checks.
    #[cfg(unix)]
    fn non_utf8_path() -> PathBuf {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(OsStr::from_bytes(&[0x2f, 0x66, 0x6f, 0x80, 0x6f]))
    }

    #[test]
    fn database_url_fills_fields_and_setters_override_it() {
        let settings = Settings::configure_postgres()
            .database_password("override")
            .database_url("postgres://me:secret@db:6543/app?sslmode=require")
            .migration_location("/abs/migrations")
            .build()
            .unwrap();
        let DbSettings::Postgres(s) = settings.inner else {
            panic!("expected postgres settings, got {:?}", settings.inner)
        };
        assert_eq!(s.database_name, "app");
        assert_eq!(s.database_user, "me");
        assert_eq!(s.database_password, "override");
        assert_eq!(s.database_host.as_deref(), Some("db"));
        assert_eq!(s.database_port, Some(6543));
        assert_eq!(
            s.database_params
                .unwrap()
                .get("sslmode")
                .map(String::as_str),
            Some("require")
        );
        assert_eq!(s.migration_location.as_deref(), Some("/abs/migrations"));
    }

    #[test]
    fn database_url_for_another_backend_fails_at_build() {
        let err = Settings::configure_mysql()
            .database_url("postgres://me:secret@db/app")
            .build()
            .unwrap_err();
        assert!(err.is_config(), "{err:?}");
        assert!(!err.to_string().contains("secret"), "{err}");
    }

    #[test]
    fn sqlite_database_url_is_overridden_by_a_path() {
        let builder = Settings::configure_sqlite().database_url("sqlite:from-url.db");
        let settings = builder.build().unwrap();
        assert_eq!(settings.database_path(), Some(Path::new("from-url.db")));
        let settings = builder.database_path("set.db").build().unwrap();
        assert_eq!(settings.database_path(), Some(Path::new("set.db")));

        let err = Settings::configure_sqlite()
            .database_url("postgres://me:secret@db/app")
            .build()
            .unwrap_err();
        assert!(err.is_config(), "{err:?}");
        assert!(!err.to_string().contains("secret"), "{err}");
    }

    #[test]
    fn builder_debug_output_leaves_out_passwords() {
        for output in [
            format!(
                "{:?}",
                Settings::configure_postgres()
                    .database_password("hunter2")
                    .database_params(&[("password", "hunter3")])
            ),
            format!(
                "{:?}",
                Settings::configure_mysql().database_url("mysql://me:hunter2@db/app")
            ),
            format!(
                "{:?}",
                Settings::configure_sqlite().database_url("mysql://me:hunter2@db/app")
            ),
        ] {
            assert!(!output.contains("hunter"), "{output}");
            assert!(output.contains("<redacted>"), "{output}");
        }
    }

    #[test]
    fn mysql_owned_server_setters_chain_and_build() {
        let settings = Settings::configure_mysql()
            .database_name("mydb")
            .database_user("me")
            .database_password("secret")
            .database_port(3307)
            .build()
            .unwrap();
        match settings.inner {
            DbSettings::MySql(s) => {
                assert_eq!(s.database_name, "mydb");
                assert_eq!(s.database_port, Some(3307));
            }
            other => panic!("expected mysql settings, got {:?}", other),
        }
    }
}
