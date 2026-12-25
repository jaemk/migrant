/*!
Parse a `database_url` connection URL into settings
*/
use std::collections::BTreeMap;
use std::path::PathBuf;

use percent_encoding::percent_decode_str;

use crate::errors::*;
use crate::macros::{bail, err};
use crate::DbKind;

use super::settings::{DbSettings, ServerSettings, SqliteSettings};

/// Parse a connection URL. The scheme selects the backend: `sqlite:`,
/// `postgres:` (or `postgresql:`), or `mysql:` (or `mariadb:`).
///
/// Error messages never include the URL, which may carry a password.
pub(crate) fn parse(raw: &str) -> Result<DbSettings> {
    let Some((scheme, _)) = raw.split_once(':') else {
        bail!(
            Config,
            "Invalid `database_url`: missing a scheme, as in `sqlite:app.db` or \
             `postgres://user@localhost/app`"
        )
    };
    match scheme.to_ascii_lowercase().as_str() {
        "sqlite" => Ok(DbSettings::Sqlite(sqlite(raw)?)),
        "postgres" | "postgresql" => Ok(DbSettings::Postgres(server(raw, DbKind::Postgres)?)),
        "mysql" | "mariadb" => Ok(DbSettings::MySql(server(raw, DbKind::MySql)?)),
        other => bail!(
            Config,
            "Unsupported `database_url` scheme `{}`: expected sqlite, postgres, or mysql",
            other
        ),
    }
}

fn wrong_backend(found: &DbSettings, kind: DbKind) -> Error {
    err!(
        Config,
        "`database_url` is for {}, not {}",
        found.db_kind(),
        kind
    )
}

/// Parse a URL that must be for the given server backend
pub(crate) fn parse_server(raw: &str, kind: DbKind) -> Result<ServerSettings> {
    match parse(raw)? {
        DbSettings::Postgres(s) if kind == DbKind::Postgres => Ok(s),
        DbSettings::MySql(s) if kind == DbKind::MySql => Ok(s),
        other => Err(wrong_backend(&other, kind)),
    }
}

/// Parse a URL that must be for sqlite
pub(crate) fn parse_sqlite(raw: &str) -> Result<SqliteSettings> {
    match parse(raw)? {
        DbSettings::Sqlite(s) => Ok(s),
        other => Err(wrong_backend(&other, DbKind::Sqlite)),
    }
}

fn decode(s: &str) -> Result<String> {
    percent_decode_str(s)
        .decode_utf8()
        .map(|s| s.into_owned())
        .map_err(|_| err!(Config, "Invalid `database_url`: not UTF-8 once decoded"))
}

/// `sqlite:path`, `sqlite://path`, `sqlite:///abs/path`, or `sqlite::memory:`
fn sqlite(raw: &str) -> Result<SqliteSettings> {
    let rest = &raw["sqlite:".len()..];
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    if rest.contains('?') {
        bail!(Config, "A sqlite `database_url` does not take parameters")
    }
    let mut database_path = decode(rest)?;
    if cfg!(windows) && has_slash_before_drive(&database_path) {
        database_path.remove(0);
    }
    if database_path.is_empty() {
        bail!(Config, "The `database_url` is missing a database path")
    }
    Ok(SqliteSettings {
        database_path,
        migration_location: None,
        migrations_table: None,
    })
}

/// Whether `path` is an absolute Windows path as a URL has it, e.g. `/C:/app.db`
fn has_slash_before_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [b'/', drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

/// What to add to an error when the user or password has a character that ends
/// that part of the URL, so that the `@` comes after it
fn unencoded_hint(raw: &str) -> &'static str {
    let rest = raw.split_once("://").map_or("", |(_, rest)| rest);
    match rest.find(['/', '?', '#']) {
        Some(end) if !rest[..end].contains('@') && rest[end..].contains('@') => {
            ". A `/`, `?`, or `#` in the user or password has to be percent-encoded, as `%2F`, \
             `%3F`, or `%23`"
        }
        _ => "",
    }
}

/// What libpq does for `sslrootcert=system`: verify with the system's roots,
/// which any public server passes, and so with the hostname too
fn verify_with_system_roots(params: &mut BTreeMap<String, String>) -> Result<()> {
    let sslmode = params
        .entry("sslmode".to_owned())
        .or_insert_with(|| "verify-full".to_owned());
    if !sslmode.eq_ignore_ascii_case("verify-full") {
        bail!(
            Config,
            "`sslrootcert=system` needs `sslmode=verify-full`, not `{}`",
            sslmode
        )
    }
    Ok(())
}

/// `<scheme>://user[:password]@host[:port]/database[?params]`
fn server(raw: &str, kind: DbKind) -> Result<ServerSettings> {
    let hint = unencoded_hint(raw);
    let url =
        url::Url::parse(raw).map_err(|e| err!(Config, "Invalid `database_url`: {}{}", e, hint))?;
    let database_user = decode(url.username())?;
    if database_user.is_empty() {
        bail!(Config, "The `database_url` is missing a user{}", hint)
    }
    let database_password = url.password().map(decode).transpose()?.unwrap_or_default();
    let database_name = decode(url.path().trim_start_matches('/'))?;
    if database_name.is_empty() || database_name.contains('/') {
        bail!(Config, "The `database_url` is missing a database name")
    }
    let database_host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .map(decode)
        .transpose()?;

    let mut params: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
    // Each client's root certificate parameter maps onto `ssl_cert_file`.
    let ssl_cert_file = match kind {
        DbKind::Postgres => match params.remove("sslrootcert") {
            Some(roots) if roots == "system" => {
                verify_with_system_roots(&mut params)?;
                None
            }
            roots => roots.map(PathBuf::from),
        },
        DbKind::MySql => params.remove("ssl-ca").map(PathBuf::from),
        DbKind::Sqlite => None,
    };

    Ok(ServerSettings {
        database_name,
        database_user,
        database_password,
        database_host,
        database_port: url.port(),
        database_params: (!params.is_empty()).then_some(params),
        ssl_cert_file,
        migration_location: None,
        migrations_table: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SQLITE_MEMORY_PATH;

    fn sqlite_path(raw: &str) -> String {
        match parse(raw).unwrap() {
            DbSettings::Sqlite(s) => s.database_path,
            other => panic!("expected sqlite settings, got {:?}", other),
        }
    }

    #[test]
    fn sqlite_forms() {
        assert_eq!(sqlite_path("sqlite::memory:"), SQLITE_MEMORY_PATH);
        assert_eq!(sqlite_path("sqlite://:memory:"), SQLITE_MEMORY_PATH);
        assert_eq!(sqlite_path("sqlite:///abs/app.db"), "/abs/app.db");
        assert_eq!(sqlite_path("sqlite://rel/app.db"), "rel/app.db");
        assert_eq!(sqlite_path("sqlite:app.db"), "app.db");
        assert_eq!(sqlite_path("sqlite:my%20app.db"), "my app.db");
        assert!(parse("sqlite:").unwrap_err().is_config());
        assert!(parse("sqlite:app.db?mode=rwc").unwrap_err().is_config());
    }

    // SETTIN-8
    #[test]
    fn sqlite_windows_drive_paths() {
        for (path, slash) in [
            ("/C:/db/app.db", true),
            (r"/c:\db\app.db", true),
            ("C:/db/app.db", false),
            ("/C:app.db", false),
            ("/abs/app.db", false),
        ] {
            assert_eq!(has_slash_before_drive(path), slash, "{path}");
        }
        let expected = if cfg!(windows) {
            "C:/db/app.db"
        } else {
            "/C:/db/app.db"
        };
        assert_eq!(sqlite_path("sqlite:///C:/db/app.db"), expected);
        assert_eq!(sqlite_path(r"sqlite:C:\app.db"), r"C:\app.db");
    }

    #[test]
    fn postgres_url_decodes_every_component() {
        let settings = parse(
            "postgresql://us%40er:p%3Ass@db.example.com:6543/my%20db\
             ?sslmode=verify-full&sslrootcert=%2Fcerts%2Fca.pem&application_name=app",
        )
        .unwrap();
        let DbSettings::Postgres(s) = settings else {
            panic!("expected postgres settings, got {:?}", settings)
        };
        assert_eq!(s.database_user, "us@er");
        assert_eq!(s.database_password, "p:ss");
        assert_eq!(s.database_host.as_deref(), Some("db.example.com"));
        assert_eq!(s.database_port, Some(6543));
        assert_eq!(s.database_name, "my db");
        assert_eq!(s.ssl_cert_file, Some(PathBuf::from("/certs/ca.pem")));
        let params = s.database_params.unwrap();
        assert_eq!(
            params.get("sslmode").map(String::as_str),
            Some("verify-full")
        );
        assert_eq!(
            params.get("application_name").map(String::as_str),
            Some("app")
        );
        assert!(!params.contains_key("sslrootcert"));
    }

    // SETTIN-8
    #[test]
    fn postgres_url_with_the_system_roots() {
        for params in ["", "&sslmode=verify-full"] {
            let url = format!("postgres://me@localhost/app?sslrootcert=system{params}");
            let DbSettings::Postgres(s) = parse(&url).unwrap() else {
                panic!("expected postgres settings")
            };
            assert_eq!(s.ssl_cert_file, None, "{url}");
            let params: Vec<_> = s.database_params.unwrap().into_iter().collect();
            assert_eq!(params, [("sslmode".into(), "verify-full".into())], "{url}");
        }
        let url = "postgres://me@localhost/app?sslrootcert=system&sslmode=require";
        let err = parse(url).unwrap_err();
        assert!(err.is_config(), "{err:?}");
        assert!(err.to_string().contains("verify-full"), "{err}");
    }

    #[test]
    fn postgres_url_round_trips_through_the_connect_string() {
        let DbSettings::Postgres(s) = parse("postgres://me:p%40ss@localhost/app").unwrap() else {
            panic!("expected postgres settings")
        };
        assert_eq!(s.database_password, "p@ss");
        assert_eq!(s.database_port, None);
        assert_eq!(
            s.connect_string("postgres", 5432).unwrap(),
            "postgres://me:p%40ss@localhost:5432/app"
        );
    }

    #[test]
    fn schemes_are_case_insensitive_and_ipv6_hosts_round_trip() {
        assert_eq!(sqlite_path("SQLITE::memory:"), SQLITE_MEMORY_PATH);
        let DbSettings::Postgres(s) = parse("POSTGRESQL://me:pw@[::1]:5433/app").unwrap() else {
            panic!("expected postgres settings")
        };
        assert_eq!(s.database_host.as_deref(), Some("[::1]"));
        assert_eq!(
            s.connect_string("postgres", 5432).unwrap(),
            "postgres://me:pw@[::1]:5433/app"
        );
        let DbSettings::MySql(s) = parse("MySQL://me@[::1]/app").unwrap() else {
            panic!("expected mysql settings")
        };
        assert_eq!(
            s.connect_string("mysql", 3306).unwrap(),
            "mysql://me@[::1]:3306/app"
        );
    }

    // SETTIN-8
    #[test]
    fn a_mariadb_url_is_a_mysql_one() {
        let settings = parse_server("mariadb://me:pw@db/app?ssl-ca=ca.pem", DbKind::MySql);
        assert_eq!(
            settings.unwrap().connect_string("mysql", 3306).unwrap(),
            "mysql://me:pw@db:3306/app"
        );
    }

    #[test]
    fn mysql_url_params() {
        let url = "mysql://me@localhost:3307/app?sslrootcert=x&ssl-ca=ca.pem";
        let DbSettings::MySql(s) = parse(url).unwrap() else {
            panic!("expected mysql settings")
        };
        assert_eq!(s.database_password, "");
        assert_eq!(s.database_port, Some(3307));
        assert_eq!(s.ssl_cert_file, Some(PathBuf::from("ca.pem")));
        assert_eq!(
            s.database_params
                .unwrap()
                .get("sslrootcert")
                .map(String::as_str),
            Some("x")
        );
    }

    #[test]
    fn invalid_urls_are_config_errors_without_the_password() {
        for raw in [
            "app.db",
            "redis://me:secret@localhost/0",
            "postgres://localhost/app",
            "postgres://me:secret@localhost",
            "postgres://me:secret@localhost/",
            "mysql://me:secret@localhost/a/b",
        ] {
            let err = parse(raw).unwrap_err();
            assert!(err.is_config(), "{raw}: {err:?}");
            assert!(!err.to_string().contains("secret"), "{raw}: {err}");
        }
    }

    #[test]
    fn an_unencoded_password_is_explained() {
        for raw in [
            "postgres://me:se#cret@localhost/app",
            "postgres://me:se/cret@localhost/app",
            "mysql://me:1?cret@localhost/app",
        ] {
            let err = parse(raw).unwrap_err().to_string();
            assert!(err.contains("percent-encoded"), "{raw}: {err}");
            assert!(!err.contains("cret"), "{raw}: {err}");
        }
        for raw in ["postgres://me@localhost:x/app", "postgres://localhost/app"] {
            let err = parse(raw).unwrap_err().to_string();
            assert!(!err.contains("percent-encoded"), "{raw}: {err}");
        }
    }

    #[test]
    fn parse_server_requires_the_matching_backend() {
        assert!(parse_server("postgres://me@localhost/app", DbKind::Postgres).is_ok());
        let err = parse_server("mysql://me@localhost/app", DbKind::Postgres).unwrap_err();
        assert!(err.is_config());
        assert!(err.to_string().contains("mysql"), "{err}");
    }
}
