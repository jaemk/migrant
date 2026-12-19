/*!
Connection settings
*/
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::errors::*;
use crate::macros::{bail, err};
use crate::util::encode;
use crate::{DbKind, SQLITE_MEMORY_PATH};

use super::builders::{MySqlSettingsBuilder, PostgresSettingsBuilder, SqliteSettingsBuilder};

/// Resolve `env:VAR_NAME` values from the environment.
///
/// A missing `env:VAR_NAME` variable is a hard error rather than resolving to
/// an empty string: silently connecting with empty credentials (or an empty
/// database path) is worse than failing loudly.
fn resolve_env(value: &str) -> Result<String> {
    match value.strip_prefix("env:") {
        Some(var) => env::var(var).map_err(|_| {
            err!(
                Config,
                "Environment variable `{}` referenced in settings is not set",
                var
            )
        }),
        None => Ok(value.to_string()),
    }
}

fn resolve_env_opt(value: &Option<String>) -> Result<Option<String>> {
    value.as_deref().map(resolve_env).transpose()
}

fn resolve_env_path_opt(value: &Option<PathBuf>) -> Result<Option<PathBuf>> {
    value
        .as_deref()
        .map(|path| {
            let s = path
                .to_str()
                .ok_or_else(|| err!(Config, "Invalid utf8 path in settings: {:?}", path))?;
            Ok(PathBuf::from(resolve_env(s)?))
        })
        .transpose()
}

/// Deserialize an optional port from either a TOML integer or a string,
/// so both `database_port = 5432` and `database_port = "5432"` work.
fn de_port_opt<'de, D>(deserializer: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Port {
        Int(u64),
        Str(String),
    }
    Ok(
        Option::<Port>::deserialize(deserializer)?.map(|port| match port {
            Port::Int(n) => n.to_string(),
            Port::Str(s) => s,
        }),
    )
}

/// Sqlite connection settings
#[derive(Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct SqliteSettings {
    pub(crate) database_path: String,
    pub(crate) migration_location: Option<String>,
    #[serde(default)]
    pub(crate) migrations_table: Option<String>,
}

impl SqliteSettings {
    pub(crate) fn is_memory(&self) -> bool {
        self.database_path == SQLITE_MEMORY_PATH
    }

    fn resolve_env_vars(&self) -> Result<Self> {
        Ok(Self {
            database_path: resolve_env(&self.database_path)?,
            migration_location: resolve_env_opt(&self.migration_location)?,
            migrations_table: resolve_env_opt(&self.migrations_table)?,
        })
    }
}

/// Check a `migrations_table` name: lowercase letters, digits, and `_`, not
/// starting with a digit, and on postgres optionally `schema.table`. The name
/// is spliced into the bookkeeping SQL, so nothing else is allowed.
pub(crate) fn check_migrations_table(name: &str, kind: DbKind) -> Result<()> {
    let part = |p: &str| {
        !p.is_empty()
            && p.len() <= 63
            && !p.starts_with(|c: char| c.is_ascii_digit())
            && p.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    let valid = match name.split_once('.') {
        None => part(name),
        Some((schema, table)) => kind == DbKind::Postgres && part(schema) && part(table),
    };
    if !valid {
        let schema = if kind == DbKind::Postgres {
            ", optionally prefixed by `schema.`"
        } else {
            ""
        };
        bail!(
            Config,
            "Invalid `migrations_table` {:?}: use lowercase letters, digits, and `_`{}",
            name,
            schema
        );
    }
    Ok(())
}

/// Connection settings for server-based databases (postgres, mysql)
#[derive(Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct ServerSettings {
    pub(crate) database_name: String,
    pub(crate) database_user: String,
    pub(crate) database_password: String,
    pub(crate) database_host: Option<String>,
    #[serde(default, deserialize_with = "de_port_opt")]
    pub(crate) database_port: Option<String>,
    pub(crate) database_params: Option<BTreeMap<String, String>>,
    pub(crate) ssl_cert_file: Option<PathBuf>,
    pub(crate) migration_location: Option<String>,
    #[serde(default)]
    pub(crate) migrations_table: Option<String>,
}

impl ServerSettings {
    /// The configured host, or `localhost` when unset/empty
    pub(crate) fn host_or_default(&self) -> String {
        match self.database_host.as_deref() {
            Some(host) if !host.is_empty() => host.to_string(),
            _ => "localhost".to_string(),
        }
    }

    /// The configured port, or the given backend default when unset/empty
    pub(crate) fn port_or_default(&self, default_port: &str) -> String {
        match self.database_port.as_deref() {
            Some(port) if !port.is_empty() => port.to_string(),
            _ => default_port.to_string(),
        }
    }

    /// Build a `<scheme>://user:pass@host:port/db_name?params` url
    pub(crate) fn connect_string(&self, scheme: &str, default_port: &str) -> Result<String> {
        let host = encode(&self.host_or_default());
        let port = encode(&self.port_or_default(default_port));

        let s = format!(
            "{scheme}://{user}:{pass}@{host}:{port}/{db_name}",
            scheme = scheme,
            user = encode(&self.database_user),
            pass = encode(&self.database_password),
            host = host,
            port = port,
            db_name = encode(&self.database_name),
        );
        let mut url = url::Url::parse(&s)
            .map_err(|e| err!(Config, "Invalid database connection settings: {}", e))?;
        if let Some(ref params) = self.database_params {
            if !params.is_empty() {
                let mut pairs = url.query_pairs_mut();
                for (k, v) in params {
                    // `append_pair` percent-encodes for us; pre-encoding here
                    // would double-encode the keys and values.
                    pairs.append_pair(k, v);
                }
            }
        }
        Ok(url.to_string())
    }

    fn resolve_env_vars(&self) -> Result<Self> {
        let database_params = match self.database_params.as_ref() {
            Some(params) => {
                let mut resolved = BTreeMap::new();
                for (k, v) in params {
                    resolved.insert(resolve_env(k)?, resolve_env(v)?);
                }
                Some(resolved)
            }
            None => None,
        };
        Ok(Self {
            database_name: resolve_env(&self.database_name)?,
            database_user: resolve_env(&self.database_user)?,
            database_password: resolve_env(&self.database_password)?,
            database_host: resolve_env_opt(&self.database_host)?,
            database_port: resolve_env_opt(&self.database_port)?,
            database_params,
            ssl_cert_file: resolve_env_path_opt(&self.ssl_cert_file)?,
            migration_location: resolve_env_opt(&self.migration_location)?,
            migrations_table: resolve_env_opt(&self.migrations_table)?,
        })
    }
}

/// Settings for one of the supported databases
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DbSettings {
    Sqlite(SqliteSettings),
    Postgres(ServerSettings),
    MySql(ServerSettings),
}

impl DbSettings {
    pub(crate) fn db_kind(&self) -> DbKind {
        match self {
            DbSettings::Sqlite(_) => DbKind::Sqlite,
            DbSettings::Postgres(_) => DbKind::Postgres,
            DbSettings::MySql(_) => DbKind::MySql,
        }
    }

    pub(crate) fn migration_location(&self) -> Option<PathBuf> {
        let loc = match self {
            DbSettings::Sqlite(s) => &s.migration_location,
            DbSettings::Postgres(s) | DbSettings::MySql(s) => &s.migration_location,
        };
        loc.as_ref().map(PathBuf::from)
    }

    /// Is this an in-memory sqlite database?
    pub(crate) fn is_memory_sqlite(&self) -> bool {
        matches!(self, DbSettings::Sqlite(s) if s.is_memory())
    }

    pub(crate) fn database_path(&self) -> Result<PathBuf> {
        match self {
            DbSettings::Sqlite(s) => Ok(PathBuf::from(&s.database_path)),
            _ => bail!(
                Config,
                "Cannot generate database_path for database-type: {}",
                self.db_kind()
            ),
        }
    }

    pub(crate) fn connect_string(&self) -> Result<String> {
        match self {
            DbSettings::Postgres(s) => s.connect_string("postgres", "5432"),
            DbSettings::MySql(s) => s.connect_string("mysql", "3306"),
            DbSettings::Sqlite(_) => bail!(
                Config,
                "Cannot generate connect-string for database-type: {}",
                self.db_kind()
            ),
        }
    }

    pub(crate) fn ssl_cert_file(&self) -> Option<PathBuf> {
        match self {
            DbSettings::Postgres(s) => s.ssl_cert_file.clone(),
            _ => None,
        }
    }

    /// The bookkeeping table's name, `__migrant_migrations` unless set
    pub(crate) fn migrations_table(&self) -> &str {
        let table = match self {
            DbSettings::Sqlite(s) => &s.migrations_table,
            DbSettings::Postgres(s) | DbSettings::MySql(s) => &s.migrations_table,
        };
        table.as_deref().unwrap_or(crate::drivers::DEFAULT_TABLE)
    }

    /// Validate the values every way of building settings shares
    pub(crate) fn check(self) -> Result<Self> {
        check_migrations_table(self.migrations_table(), self.db_kind())?;
        Ok(self)
    }
}

/// A settings file that connects through `database_url`. The individual
/// connection fields are rejected so there is one source for each value.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UrlFile {
    database_type: Option<String>,
    database_url: String,
    migration_location: Option<String>,
    ssl_cert_file: Option<PathBuf>,
    migrations_table: Option<String>,
}

impl UrlFile {
    fn into_settings(self) -> Result<Settings> {
        let mut inner = super::database_url::parse(&resolve_env(&self.database_url)?)?;
        if let Some(ty) = resolve_env_opt(&self.database_type)? {
            if ty != inner.db_kind().to_string() {
                bail!(
                    Config,
                    "`database_type` is {:?} but `database_url` is for {}",
                    ty,
                    inner.db_kind()
                );
            }
        }
        let migration_location = resolve_env_opt(&self.migration_location)?;
        let ssl_cert_file = resolve_env_path_opt(&self.ssl_cert_file)?;
        let migrations_table = resolve_env_opt(&self.migrations_table)?;
        match inner {
            DbSettings::Sqlite(ref mut s) => {
                if ssl_cert_file.is_some() {
                    bail!(Config, "`ssl_cert_file` does not apply to sqlite");
                }
                s.migration_location = migration_location;
                s.migrations_table = migrations_table;
            }
            DbSettings::Postgres(ref mut s) | DbSettings::MySql(ref mut s) => {
                s.migration_location = migration_location;
                s.migrations_table = migrations_table;
                if ssl_cert_file.is_some() {
                    s.ssl_cert_file = ssl_cert_file;
                }
            }
        }
        Ok(Settings::new(inner.check()?))
    }
}

/// Project settings
///
/// These settings are serialized and saved in a project `Migrant.toml` config file
/// or defined explicitly in source using the provided builder methods.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub(crate) inner: DbSettings,
}

impl Settings {
    pub(crate) fn new(inner: DbSettings) -> Self {
        Self { inner }
    }

    /// Initialize from a serialized settings file
    ///
    /// The file either sets `database_type` and the individual connection
    /// fields, or a `database_url` (see [`Settings::from_url`]) plus optional
    /// `migration_location` and `ssl_cert_file`. Every value accepts the
    /// `env:VAR_NAME` form.
    pub fn from_file<T: AsRef<Path>>(path: T) -> Result<Self> {
        #[derive(Deserialize)]
        struct DbTypeField {
            database_type: String,
        }
        let path = path.as_ref();
        let content = fs::read_to_string(path)?;
        let invalid =
            |e: toml::de::Error| err!(Config, "Invalid settings file {}: {}", path.display(), e);
        let table: toml::Table = toml::from_str(&content).map_err(invalid)?;
        if table.contains_key("database_url") {
            let file: UrlFile = toml::from_str(&content).map_err(invalid)?;
            return file.into_settings();
        }
        let type_field: DbTypeField = toml::from_str(&content).map_err(invalid)?;
        let inner = match type_field.database_type.as_str() {
            "sqlite" => {
                let settings: SqliteSettings = toml::from_str(&content).map_err(invalid)?;
                DbSettings::Sqlite(settings.resolve_env_vars()?)
            }
            "postgres" => {
                let settings: ServerSettings = toml::from_str(&content).map_err(invalid)?;
                DbSettings::Postgres(settings.resolve_env_vars()?)
            }
            "mysql" => {
                let settings: ServerSettings = toml::from_str(&content).map_err(invalid)?;
                DbSettings::MySql(settings.resolve_env_vars()?)
            }
            t => bail!(Config, "Invalid database_type: {:?}", t),
        };
        Ok(Self {
            inner: inner.check()?,
        })
    }

    /// Initialize from a connection URL. The scheme selects the database:
    ///
    /// - `postgres://user:password@host:port/database?params` (or
    ///   `postgresql://`). A `sslrootcert` parameter sets `ssl_cert_file`.
    /// - `mysql://user:password@host:port/database?params`
    /// - `sqlite:path`, `sqlite://path`, `sqlite:///absolute/path`, or
    ///   `sqlite::memory:`
    ///
    /// The user, password, and database name are percent-decoded. Other
    /// query parameters become `database_params`. A relative sqlite path
    /// resolves like `database_path`. Errors are `Error::Config` and never
    /// include the URL.
    ///
    /// ```rust
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let settings = migrant_lib::Settings::from_url("postgres://me:secret@localhost/app")?;
    /// # Ok(())
    /// # }
    /// # run().unwrap();
    /// ```
    ///
    /// Use the `database_url` builder methods to also set a
    /// `migration_location`.
    pub fn from_url(url: &str) -> Result<Self> {
        Ok(Self::new(super::database_url::parse(url)?))
    }

    /// Initialize a `SqliteSettingsBuilder` to be configured
    pub fn configure_sqlite() -> SqliteSettingsBuilder {
        SqliteSettingsBuilder::default()
    }

    /// Initialize a `PostgresSettingsBuilder` to be configured
    pub fn configure_postgres() -> PostgresSettingsBuilder {
        PostgresSettingsBuilder::default()
    }

    /// Initialize a `MySqlSettingsBuilder` to be configured
    pub fn configure_mysql() -> MySqlSettingsBuilder {
        MySqlSettingsBuilder::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_settings() -> ServerSettings {
        ServerSettings {
            database_name: "mydb".into(),
            database_user: "user".into(),
            database_password: "pass".into(),
            database_host: Some("localhost".into()),
            database_port: Some("5432".into()),
            database_params: None,
            ssl_cert_file: None,
            migration_location: None,
            migrations_table: None,
        }
    }

    #[test]
    fn connect_string_params_single_encoded() {
        let mut settings = server_settings();
        let mut params = BTreeMap::new();
        // A value with a space and an `=`: both must be encoded exactly once.
        params.insert("options".to_string(), "-c search_path=myschema".to_string());
        params.insert("sslmode".to_string(), "require".to_string());
        settings.database_params = Some(params);

        let url = settings.connect_string("postgres", "5432").unwrap();
        assert_eq!(
            url,
            "postgres://user:pass@localhost:5432/mydb\
             ?options=-c+search_path%3Dmyschema&sslmode=require"
        );
    }

    #[test]
    fn connect_string_credentials_special_chars_encoded() {
        let mut settings = server_settings();
        settings.database_user = "user name".into();
        settings.database_password = "p@ss:word".into();
        settings.database_host = Some("my host".into());

        let url = settings.connect_string("postgres", "5432").unwrap();
        assert_eq!(
            url,
            "postgres://user%20name:p%40ss%3Aword@my%20host:5432/mydb"
        );
    }

    #[test]
    fn database_port_deserializes_from_integer_or_string() {
        // The book's example config uses a bare TOML integer; both forms must work.
        #[derive(Deserialize)]
        struct Probe {
            #[serde(default, deserialize_with = "de_port_opt")]
            database_port: Option<String>,
        }
        let int_form: Probe = toml::from_str("database_port = 5432").unwrap();
        assert_eq!(int_form.database_port.as_deref(), Some("5432"));
        let str_form: Probe = toml::from_str("database_port = \"5432\"").unwrap();
        assert_eq!(str_form.database_port.as_deref(), Some("5432"));
        let absent: Probe = toml::from_str("").unwrap();
        assert_eq!(absent.database_port, None);
    }

    #[test]
    fn resolve_env_vars_covers_ssl_cert_file_and_param_keys() {
        let cert_var = "MIGRANT_TEST_SSL_CERT_FILE_5D2B91";
        let key_var = "MIGRANT_TEST_PARAM_KEY_5D2B91";
        env::set_var(cert_var, "/certs/db.pem");
        env::set_var(key_var, "sslmode");

        let mut settings = server_settings();
        settings.ssl_cert_file = Some(PathBuf::from(format!("env:{}", cert_var)));
        let mut params = BTreeMap::new();
        params.insert(format!("env:{}", key_var), "require".to_string());
        settings.database_params = Some(params);

        let resolved = settings.resolve_env_vars().unwrap();
        assert_eq!(
            resolved.ssl_cert_file.as_deref(),
            Some(Path::new("/certs/db.pem"))
        );
        assert_eq!(
            resolved.database_params.unwrap().get("sslmode"),
            Some(&"require".to_string())
        );

        env::remove_var(cert_var);
        env::remove_var(key_var);
    }

    #[test]
    fn from_file_invalid_toml_is_config_error_naming_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Migrant.toml");
        fs::write(&path, "database_type = \"sqlite\"\ndatabase_path = [").unwrap();

        let err = Settings::from_file(&path).unwrap_err();
        assert!(err.is_config(), "expected config error, got: {:?}", err);
        assert!(
            err.to_string().contains("Migrant.toml"),
            "error should name the settings file, got: {}",
            err
        );
    }

    fn settings_file(content: &str) -> Result<Settings> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Migrant.toml");
        fs::write(&path, content).unwrap();
        Settings::from_file(&path)
    }

    #[test]
    fn from_file_reads_database_url_from_the_environment() {
        let var = "MIGRANT_TEST_DATABASE_URL_7C1E04";
        env::set_var(var, "postgres://me:p%40ss@db:5433/app?sslmode=require");
        let settings = settings_file(&format!(
            "database_url = \"env:{var}\"\n\
             migration_location = \"migrations\"\n\
             ssl_cert_file = \"/certs/ca.pem\"\n"
        ))
        .unwrap();
        env::remove_var(var);
        let DbSettings::Postgres(s) = settings.inner else {
            panic!("expected postgres settings, got {:?}", settings.inner)
        };
        assert_eq!(s.database_password, "p@ss");
        assert_eq!(s.database_port.as_deref(), Some("5433"));
        assert_eq!(s.migration_location.as_deref(), Some("migrations"));
        assert_eq!(s.ssl_cert_file, Some(PathBuf::from("/certs/ca.pem")));
    }

    #[test]
    fn from_file_database_url_sqlite_with_a_matching_type() {
        let settings =
            settings_file("database_type = \"sqlite\"\ndatabase_url = \"sqlite:app.db\"\n")
                .unwrap();
        assert_eq!(settings.inner.database_path().unwrap(), Path::new("app.db"));
    }

    #[test]
    fn from_file_database_url_rejects_conflicting_fields() {
        let err = settings_file(
            "database_url = \"postgres://me@localhost/app\"\ndatabase_name = \"other\"\n",
        )
        .unwrap_err();
        assert!(err.is_config(), "{err:?}");
        assert!(err.to_string().contains("database_name"), "{err}");

        let err = settings_file(
            "database_type = \"mysql\"\ndatabase_url = \"postgres://me@localhost/app\"\n",
        )
        .unwrap_err();
        assert!(err.is_config(), "{err:?}");

        let err = settings_file("database_url = \"sqlite:app.db\"\nssl_cert_file = \"ca.pem\"\n")
            .unwrap_err();
        assert!(err.is_config(), "{err:?}");
    }

    #[test]
    fn migrations_table_names_are_checked() {
        for ok in ["migrations", "app_migrations_2", "_m"] {
            for kind in [DbKind::Sqlite, DbKind::Postgres, DbKind::MySql] {
                check_migrations_table(ok, kind).unwrap();
            }
        }
        check_migrations_table("ops.migrations", DbKind::Postgres).unwrap();
        for kind in [DbKind::Sqlite, DbKind::MySql] {
            let err = check_migrations_table("ops.migrations", kind).unwrap_err();
            assert!(err.is_config(), "{err:?}");
        }
        let too_long = "a".repeat(64);
        for bad in [
            "",
            "Migrations",
            "1migrations",
            "migrations; drop table users",
            "mig-rations",
            "a.b.c",
            ".migrations",
            too_long.as_str(),
        ] {
            let err = check_migrations_table(bad, DbKind::Postgres).unwrap_err();
            assert!(err.is_config(), "{bad:?}: {err:?}");
        }
    }

    #[test]
    fn from_file_reads_and_checks_migrations_table() {
        let settings = settings_file(
            "database_type = \"sqlite\"\ndatabase_path = \"app.db\"\n\
             migrations_table = \"schema_history\"\n",
        )
        .unwrap();
        assert_eq!(settings.inner.migrations_table(), "schema_history");

        let settings = settings_file(
            "database_url = \"postgres://me@localhost/app\"\n\
             migrations_table = \"ops.schema_history\"\n",
        )
        .unwrap();
        assert_eq!(settings.inner.migrations_table(), "ops.schema_history");

        let err = settings_file(
            "database_type = \"mysql\"\ndatabase_name = \"app\"\ndatabase_user = \"me\"\n\
             database_password = \"pw\"\nmigrations_table = \"ops.schema_history\"\n",
        )
        .unwrap_err();
        assert!(err.is_config(), "{err:?}");

        let settings =
            settings_file("database_type = \"sqlite\"\ndatabase_path = \"app.db\"\n").unwrap();
        assert_eq!(settings.inner.migrations_table(), "__migrant_migrations");
    }

    #[test]
    fn resolve_env_plain_value_passthrough() {
        assert_eq!(resolve_env("plain-value").unwrap(), "plain-value");
    }

    #[test]
    fn resolve_env_missing_var_errors_and_names_var() {
        // A variable name unique to this test that is never set.
        let name = "MIGRANT_TEST_UNSET_VAR_9F3A7C21";
        assert!(
            env::var(name).is_err(),
            "test precondition: var must be unset"
        );

        let err = resolve_env(&format!("env:{}", name)).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(name),
            "error message should name the missing variable, got: {}",
            msg
        );
    }
}
