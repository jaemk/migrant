/*!
Connection settings
*/
use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};

use serde::de::IgnoredAny;
use serde::Deserialize;

use crate::errors::*;
use crate::macros::{bail, err};
use crate::util::{encode, read_from_path, set_params};
use crate::{DbKind, SQLITE_MEMORY_PATH};

use super::builders::{MySqlSettingsBuilder, PostgresSettingsBuilder, SqliteSettingsBuilder};

pub(super) const POSTGRES_PORT: u16 = 5432;
pub(super) const MYSQL_PORT: u16 = 3306;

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

/// Parse a port, treating an empty value as unset
fn parse_port(value: Option<String>) -> Result<Option<u16>> {
    match value.as_deref() {
        None | Some("") => Ok(None),
        Some(port) => port
            .parse()
            .map(Some)
            .map_err(|_| err!(Config, "Invalid `database_port`: {:?}", port)),
    }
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

/// Deserialize the password. serde's own error for a value that isn't a string
/// includes the value.
fn de_password_opt<'de, D>(deserializer: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match toml::Value::deserialize(deserializer)? {
        toml::Value::String(s) => Ok(Some(s)),
        _ => Err(serde::de::Error::custom(
            "`database_password` must be a string",
        )),
    }
}

/// Stands in for a value that may hold a password in `Debug` output
pub(super) struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// `database_params` for `Debug` output, without the values of keys like
/// `password` and `sslpassword`
pub(super) fn redact_params(
    params: Option<&BTreeMap<String, String>>,
) -> Option<BTreeMap<&str, &dyn fmt::Debug>> {
    let redact = |(k, v)| -> (&str, &dyn fmt::Debug) {
        let (k, v): (&String, &String) = (k, v);
        if k.to_ascii_lowercase().contains("pass") {
            (k, &Redacted)
        } else {
            (k, v)
        }
    };
    params.map(|params| params.iter().map(redact).collect())
}

/// Sqlite connection settings
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SqliteSettings {
    pub(crate) database_path: String,
    pub(crate) migration_location: Option<String>,
    pub(crate) migrations_table: Option<String>,
}

impl SqliteSettings {
    pub(crate) fn is_memory(&self) -> bool {
        self.database_path == SQLITE_MEMORY_PATH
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
#[derive(Clone, PartialEq)]
pub(crate) struct ServerSettings {
    pub(crate) database_name: String,
    pub(crate) database_user: String,
    /// Empty when there is none
    pub(crate) database_password: String,
    pub(crate) database_host: Option<String>,
    pub(crate) database_port: Option<u16>,
    pub(crate) database_params: Option<BTreeMap<String, String>>,
    pub(crate) ssl_cert_file: Option<PathBuf>,
    pub(crate) migration_location: Option<String>,
    pub(crate) migrations_table: Option<String>,
}

impl fmt::Debug for ServerSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerSettings")
            .field("database_name", &self.database_name)
            .field("database_user", &self.database_user)
            .field("database_password", &Redacted)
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

impl ServerSettings {
    /// The configured host, or `localhost` when unset/empty
    pub(crate) fn host_or_default(&self) -> &str {
        match self.database_host.as_deref() {
            Some(host) if !host.is_empty() => host,
            _ => "localhost",
        }
    }

    /// Build a `<scheme>://user[:pass]@host:port/db_name?params` url
    pub(crate) fn connect_string(&self, scheme: &str, default_port: u16) -> Result<String> {
        let password = match self.database_password.as_str() {
            "" => String::new(),
            password => format!(":{}", encode(password)),
        };
        // An IPv6 address is in brackets in a url, which it can have already.
        let host = self.host_or_default();
        let address = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        let host = match address.parse::<Ipv6Addr>() {
            Ok(address) => format!("[{address}]"),
            Err(_) => encode(host),
        };
        let s = format!(
            "{scheme}://{user}{password}@{host}:{port}/{db_name}",
            user = encode(&self.database_user),
            port = self.database_port.unwrap_or(default_port),
            db_name = encode(&self.database_name),
        );
        let mut url = url::Url::parse(&s)
            .map_err(|e| err!(Config, "Invalid database connection settings: {}", e))?;
        set_params(&mut url, self.database_params.iter().flatten());
        Ok(url.to_string())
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
            DbSettings::Postgres(s) => s.connect_string("postgres", POSTGRES_PORT),
            DbSettings::MySql(s) => s.connect_string("mysql", MYSQL_PORT),
            DbSettings::Sqlite(_) => bail!(
                Config,
                "Cannot generate connect-string for database-type: {}",
                self.db_kind()
            ),
        }
    }

    pub(crate) fn ssl_cert_file(&self) -> Option<PathBuf> {
        match self {
            DbSettings::Postgres(s) | DbSettings::MySql(s) => s.ssl_cert_file.clone(),
            DbSettings::Sqlite(_) => None,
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
        let required = match self {
            DbSettings::Sqlite(ref s) => vec![("database_path", &s.database_path)],
            DbSettings::Postgres(ref s) | DbSettings::MySql(ref s) => vec![
                ("database_name", &s.database_name),
                ("database_user", &s.database_user),
            ],
        };
        for (name, value) in required {
            if value.is_empty() {
                bail!(Config, "`{}` is empty", name);
            }
        }
        Ok(self)
    }
}

/// A settings file for a sqlite database
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SqliteFile {
    #[serde(rename = "database_type")]
    _database_type: IgnoredAny,
    database_path: String,
    migration_location: Option<String>,
    migrations_table: Option<String>,
}

impl SqliteFile {
    fn resolve(&self) -> Result<SqliteSettings> {
        Ok(SqliteSettings {
            database_path: resolve_env(&self.database_path)?,
            migration_location: resolve_env_opt(&self.migration_location)?,
            migrations_table: resolve_env_opt(&self.migrations_table)?,
        })
    }
}

/// A settings file for a server-based database
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerFile {
    #[serde(rename = "database_type")]
    _database_type: IgnoredAny,
    database_name: String,
    database_user: String,
    #[serde(default, deserialize_with = "de_password_opt")]
    database_password: Option<String>,
    database_host: Option<String>,
    #[serde(default, deserialize_with = "de_port_opt")]
    database_port: Option<String>,
    database_params: Option<BTreeMap<String, String>>,
    ssl_cert_file: Option<PathBuf>,
    migration_location: Option<String>,
    migrations_table: Option<String>,
}

impl ServerFile {
    fn resolve(&self) -> Result<ServerSettings> {
        let database_params = self
            .database_params
            .as_ref()
            .map(|params| {
                params
                    .iter()
                    .map(|(k, v)| Ok((resolve_env(k)?, resolve_env(v)?)))
                    .collect::<Result<_>>()
            })
            .transpose()?;
        Ok(ServerSettings {
            database_name: resolve_env(&self.database_name)?,
            database_user: resolve_env(&self.database_user)?,
            database_password: resolve_env_opt(&self.database_password)?.unwrap_or_default(),
            database_host: resolve_env_opt(&self.database_host)?,
            database_port: parse_port(resolve_env_opt(&self.database_port)?)?,
            database_params,
            ssl_cert_file: resolve_env_path_opt(&self.ssl_cert_file)?,
            migration_location: resolve_env_opt(&self.migration_location)?,
            migrations_table: resolve_env_opt(&self.migrations_table)?,
        })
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
///
/// `Debug` output leaves out the password.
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
    /// `migration_location`, `migrations_table`, and `ssl_cert_file`. Every
    /// value accepts the `env:VAR_NAME` form. A key that isn't a setting of the
    /// database is an `Error::Config`.
    pub fn from_file<T: AsRef<Path>>(path: T) -> Result<Self> {
        let path = path.as_ref();
        let content = read_from_path(path)?;
        // `toml`'s own message quotes the line, which may hold a password.
        let invalid = |e: toml::de::Error| {
            let line = e
                .span()
                // There is no line to point at for a key that isn't there.
                .filter(|_| !e.message().starts_with("missing field"))
                .and_then(|span| content.get(..span.start))
                .map(|before| format!(" at line {}", before.matches('\n').count() + 1))
                .unwrap_or_default();
            err!(
                Config,
                "Invalid settings file {}{}: {}",
                path.display(),
                line,
                e.message()
            )
        };
        let table: toml::Table = toml::from_str(&content).map_err(invalid)?;
        if table.contains_key("database_url") {
            let file: UrlFile = toml::from_str(&content).map_err(invalid)?;
            return file.into_settings();
        }
        let database_type = match table.get("database_type") {
            Some(toml::Value::String(ty)) => resolve_env(ty)?,
            Some(_) => bail!(
                Config,
                "Invalid settings file {}: `database_type` must be a string",
                path.display()
            ),
            None => bail!(
                Config,
                "Invalid settings file {}: set `database_type` or `database_url`",
                path.display()
            ),
        };
        let inner = match database_type.as_str() {
            "sqlite" => {
                let file: SqliteFile = toml::from_str(&content).map_err(invalid)?;
                DbSettings::Sqlite(file.resolve()?)
            }
            "postgres" => {
                let file: ServerFile = toml::from_str(&content).map_err(invalid)?;
                DbSettings::Postgres(file.resolve()?)
            }
            "mysql" => {
                let file: ServerFile = toml::from_str(&content).map_err(invalid)?;
                DbSettings::MySql(file.resolve()?)
            }
            other => bail!(
                Config,
                "Invalid `database_type` `{}`: expected sqlite, postgres, or mysql",
                other
            ),
        };
        Ok(Self {
            inner: inner.check()?,
        })
    }

    /// Initialize from a connection URL. The scheme selects the database:
    ///
    /// - `postgres://user:password@host:port/database?params` (or
    ///   `postgresql://`). A `sslrootcert` parameter sets `ssl_cert_file`, or
    ///   with the value `system` asks for `sslmode=verify-full` with the system
    ///   roots.
    /// - `mysql://user:password@host:port/database?params` (or `mariadb://`).
    ///   An `ssl-ca` parameter sets `ssl_cert_file`.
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
        Ok(Self::new(super::database_url::parse(url)?.check()?))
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

    /// The database type
    pub fn database_type(&self) -> DbKind {
        self.inner.db_kind()
    }

    /// The server settings, unless this is sqlite
    fn server(&self) -> Option<&ServerSettings> {
        match self.inner {
            DbSettings::Sqlite(_) => None,
            DbSettings::Postgres(ref s) | DbSettings::MySql(ref s) => Some(s),
        }
    }

    /// The sqlite database file as it was set, or `:memory:`. `None` for
    /// postgres and mysql. [`Config::database_path`](super::Config::database_path)
    /// resolves a relative path.
    pub fn database_path(&self) -> Option<&Path> {
        match self.inner {
            DbSettings::Sqlite(ref s) => Some(Path::new(&s.database_path)),
            _ => None,
        }
    }

    /// The database name. `None` for sqlite.
    pub fn database_name(&self) -> Option<&str> {
        self.server().map(|s| s.database_name.as_str())
    }

    /// The database user. `None` for sqlite.
    pub fn database_user(&self) -> Option<&str> {
        self.server().map(|s| s.database_user.as_str())
    }

    /// The host to connect to, `localhost` unless one was set. `None` for
    /// sqlite.
    pub fn database_host(&self) -> Option<&str> {
        self.server().map(ServerSettings::host_or_default)
    }

    /// The port to connect to, the database's default unless one was set.
    /// `None` for sqlite.
    pub fn database_port(&self) -> Option<u16> {
        match self.inner {
            DbSettings::Sqlite(_) => None,
            DbSettings::Postgres(ref s) => Some(s.database_port.unwrap_or(POSTGRES_PORT)),
            DbSettings::MySql(ref s) => Some(s.database_port.unwrap_or(MYSQL_PORT)),
        }
    }

    /// The migrations directory as it was set, if it was.
    /// [`Config::migration_location`](super::Config::migration_location)
    /// resolves a relative path and the default.
    pub fn migration_location(&self) -> Option<&Path> {
        match self.inner {
            DbSettings::Sqlite(ref s) => s.migration_location.as_deref(),
            DbSettings::Postgres(ref s) | DbSettings::MySql(ref s) => {
                s.migration_location.as_deref()
            }
        }
        .map(Path::new)
    }

    /// The name of the table that records applied migrations,
    /// `__migrant_migrations` unless one was set
    pub fn migrations_table(&self) -> &str {
        self.inner.migrations_table()
    }

    /// The root certificate file as it was set, if any. `None` for sqlite.
    /// [`Config::ssl_cert_file`](super::Config::ssl_cert_file) resolves a
    /// relative path.
    pub fn ssl_cert_file(&self) -> Option<&Path> {
        self.server().and_then(|s| s.ssl_cert_file.as_deref())
    }

    /// The names and values of the extra connection parameters, sorted by name.
    /// There are none for sqlite.
    ///
    /// A value can be a secret, e.g. of `sslpassword`.
    pub fn database_params(&self) -> impl Iterator<Item = (&str, &str)> {
        self.server()
            .and_then(|s| s.database_params.as_ref())
            .into_iter()
            .flatten()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn server_settings() -> ServerSettings {
        ServerSettings {
            database_name: "mydb".into(),
            database_user: "user".into(),
            database_password: "pass".into(),
            database_host: Some("localhost".into()),
            database_port: Some(5432),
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

        let url = settings.connect_string("postgres", 5432).unwrap();
        assert_eq!(
            url,
            "postgres://user:pass@localhost:5432/mydb\
             ?options=-c%20search_path%3Dmyschema&sslmode=require"
        );
    }

    #[test]
    fn connect_string_credentials_special_chars_encoded() {
        let mut settings = server_settings();
        settings.database_user = "user name".into();
        settings.database_password = "p@ss:word".into();
        settings.database_host = Some("my host".into());

        let url = settings.connect_string("postgres", 5432).unwrap();
        assert_eq!(
            url,
            "postgres://user%20name:p%40ss%3Aword@my%20host:5432/mydb"
        );
    }

    #[test]
    fn connect_string_preserves_ipv6_hosts() {
        for (host, expected) in [
            ("::1", "[::1]"),
            ("[::1]", "[::1]"),
            ("2001:db8::1", "[2001:db8::1]"),
            ("[2001:db8::1]", "[2001:db8::1]"),
            // Only an address belongs in brackets.
            ("[a@b]", "%5Ba%40b%5D"),
        ] {
            let mut settings = server_settings();
            settings.database_host = Some(host.into());
            let url = settings.connect_string("postgres", 5432).unwrap();
            assert_eq!(
                url,
                format!("postgres://user:pass@{expected}:5432/mydb"),
                "host={host}"
            );
        }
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

        let settings = settings_file(&format!(
            "database_type = \"postgres\"\ndatabase_name = \"app\"\ndatabase_user = \"me\"\n\
             ssl_cert_file = \"env:{cert_var}\"\n\
             [database_params]\n\"env:{key_var}\" = \"require\"\n"
        ))
        .unwrap();
        let DbSettings::Postgres(resolved) = settings.inner else {
            panic!("expected postgres settings, got {:?}", settings.inner)
        };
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
        assert_eq!(s.database_port, Some(5433));
        assert_eq!(s.migration_location.as_deref(), Some("migrations"));
        assert_eq!(s.ssl_cert_file, Some(PathBuf::from("/certs/ca.pem")));
    }

    const SERVER_FILE: &str =
        "database_type = \"postgres\"\ndatabase_name = \"app\"\ndatabase_user = \"me\"\n";

    #[test]
    fn from_file_rejects_unknown_keys() {
        for (content, key) in [
            (
                "database_type = \"sqlite\"\ndatabase_path = \"a.db\"\nmigration_locaton = \"m\"\n"
                    .to_owned(),
                "migration_locaton",
            ),
            (
                "database_type = \"sqlite\"\ndatabase_path = \"a.db\"\ndatabase_name = \"app\"\n"
                    .to_owned(),
                "database_name",
            ),
            (
                format!("{SERVER_FILE}databse_password = \"hunter2\"\n"),
                "databse_password",
            ),
        ] {
            let err = settings_file(&content).unwrap_err();
            assert!(err.is_config(), "{err:?}");
            let msg = err.to_string();
            assert!(msg.contains(key), "{msg}");
            assert!(msg.contains("at line "), "{msg}");
            assert!(!msg.contains("hunter2"), "{msg}");
        }
    }

    #[test]
    fn from_file_errors_do_not_show_the_password() {
        for password in ["12345", "\"12345", "[12345]"] {
            let err = settings_file(&format!("{SERVER_FILE}database_password = {password}\n"))
                .unwrap_err();
            assert!(err.is_config(), "{err:?}");
            let msg = err.to_string();
            assert!(msg.contains("at line 4"), "{msg}");
            assert!(!msg.contains("12345"), "{msg}");
        }
    }

    #[test]
    fn from_file_without_a_required_key() {
        let msg = settings_file("database_path = \"a.db\"\n")
            .unwrap_err()
            .to_string();
        assert!(msg.contains("`database_type` or `database_url`"), "{msg}");

        let msg = settings_file("database_type = \"mariadb\"\n")
            .unwrap_err()
            .to_string();
        assert!(msg.contains("`mariadb`: expected sqlite"), "{msg}");

        let msg = settings_file("database_type = \"sqlite\"\n")
            .unwrap_err()
            .to_string();
        assert!(msg.contains("database_path"), "{msg}");
        assert!(!msg.contains("at line"), "{msg}");

        let msg = settings_file("database_type = \"sqlite\"\ndatabase_path = \"\"\n")
            .unwrap_err()
            .to_string();
        assert!(msg.contains("`database_path` is empty"), "{msg}");
    }

    #[test]
    fn password_is_optional() {
        let settings = settings_file(SERVER_FILE).unwrap();
        assert_eq!(
            settings.inner.connect_string().unwrap(),
            "postgres://me@localhost:5432/app"
        );
    }

    #[test]
    fn ports_are_checked() {
        let settings = settings_file(&format!("{SERVER_FILE}database_port = \"\"\n")).unwrap();
        assert_eq!(settings.database_port(), Some(5432));
        for port in ["\"54x\"", "70000"] {
            let err = settings_file(&format!("{SERVER_FILE}database_port = {port}\n")).unwrap_err();
            assert!(err.is_config(), "{err:?}");
            assert!(err.to_string().contains("database_port"), "{err}");
        }
    }

    #[test]
    fn debug_output_leaves_out_passwords() {
        let settings = Settings::from_url(
            "postgres://me:hunter2@localhost/app?sslmode=require&sslpassword=hunter3",
        )
        .unwrap();
        let config = crate::Config::with_settings(settings.clone());
        for output in [format!("{settings:?}"), format!("{config:#?}")] {
            assert!(!output.contains("hunter"), "{output}");
            assert!(output.contains("<redacted>"), "{output}");
            assert!(output.contains("require"), "{output}");
        }
    }

    #[test]
    fn accessors_return_what_is_connected_to() {
        let settings = settings_file(SERVER_FILE).unwrap();
        assert_eq!(settings.database_type(), DbKind::Postgres);
        assert_eq!(settings.database_name(), Some("app"));
        assert_eq!(settings.database_user(), Some("me"));
        assert_eq!(settings.database_host(), Some("localhost"));
        assert_eq!(settings.database_port(), Some(5432));
        assert_eq!(settings.database_path(), None);
        assert_eq!(settings.migration_location(), None);
        assert_eq!(settings.migrations_table(), "__migrant_migrations");

        let settings = Settings::from_url("mysql://me@db/app").unwrap();
        assert_eq!(settings.database_host(), Some("db"));
        assert_eq!(settings.database_port(), Some(3306));

        let settings = Settings::configure_sqlite()
            .database_path("app.db")
            .migration_location("db/migrations")
            .build()
            .unwrap();
        assert_eq!(settings.database_type(), DbKind::Sqlite);
        assert_eq!(settings.database_path(), Some(Path::new("app.db")));
        assert_eq!(
            settings.migration_location(),
            Some(Path::new("db/migrations"))
        );
        assert_eq!(settings.database_name(), None);
        assert_eq!(settings.database_port(), None);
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
