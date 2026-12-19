//! MySQL `ssl-mode` handling against a TLS server whose certificate is signed
//! by a throwaway CA and valid for `localhost` only. Needs
//! `MYSQL_TLS_TEST_CONN_STR`, with a user that can turn the server's TLS off,
//! and `TLS_TEST_CA`; `test.sh` starts the server with `tls-mysql.sh`.
#![cfg(feature = "mysql")]

#[cfg(not(any(feature = "mysql-native-tls", feature = "mysql-rustls")))]
#[test]
fn tls_without_a_backend_names_the_features() {
    let url = "mysql://u:p@localhost:1/db";
    for settings in [
        migrant_lib::Settings::from_url(&format!("{url}?ssl-mode=REQUIRED")),
        migrant_lib::Settings::from_url(&format!("{url}?ssl-ca=ca.pem")),
        migrant_lib::Settings::from_url(&format!("{url}?root_cert_path=ca.pem")),
    ] {
        let err = migrant_lib::Config::with_settings(settings.unwrap())
            .setup()
            .unwrap_err();
        assert!(err.is_feature_required(), "{err:?}");
        assert!(
            err.to_string()
                .contains("`mysql-native-tls` or `mysql-rustls`"),
            "{err}"
        );
    }
}

#[cfg(any(feature = "mysql-native-tls", feature = "mysql-rustls"))]
mod tls {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use migrant_lib::mysql::{self, prelude::Queryable};
    use migrant_lib::{Config, FnMigration, Migrator, Settings};

    struct Server {
        url: url::Url,
        ca: PathBuf,
    }

    fn server() -> Option<Server> {
        let conn_str = std::env::var("MYSQL_TLS_TEST_CONN_STR").ok()?;
        let ca = std::env::var("TLS_TEST_CA").ok()?;
        Some(Server {
            url: url::Url::parse(&conn_str).expect("MYSQL_TLS_TEST_CONN_STR is a url"),
            ca: PathBuf::from(ca),
        })
    }

    static CASE: AtomicUsize = AtomicUsize::new(0);

    /// Connect through `Migrator::apply` with one migration that checks whether
    /// the session is encrypted.
    fn connect(
        server: &Server,
        host: &str,
        ssl_mode: Option<&str>,
        with_ca: bool,
    ) -> migrant_lib::Result<bool> {
        let mut url = server.url.clone();
        url.set_host(Some(host)).unwrap();
        if let Some(ssl_mode) = ssl_mode {
            url.query_pairs_mut().append_pair("ssl-mode", ssl_mode);
        }
        let mut settings = Settings::configure_mysql().database_url(url);
        if with_ca {
            settings = settings.ssl_cert_file(&server.ca);
        }

        let run = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let tag = format!(
            "tls-{}-{}",
            run.as_nanos(),
            CASE.fetch_add(1, Ordering::SeqCst)
        );
        let encrypted = Arc::new(AtomicBool::new(false));
        let seen = encrypted.clone();
        let check = FnMigration::with_tag(&tag).up(move |conn: migrant_lib::ConnConfig| {
            let cipher = conn.with_mysql_conn(|conn| {
                let row: Option<(String, String)> =
                    conn.query_first("show session status like 'Ssl_cipher'")?;
                Ok(row.expect("Ssl_cipher is always listed").1)
            })?;
            seen.store(!cipher.is_empty(), Ordering::SeqCst);
            Ok::<_, migrant_lib::BoxError>(())
        });

        let config = Config::with_settings(settings.build()?).use_migrations(&[check.boxed()])?;
        config.setup()?;
        Migrator::with_config(&config)
            .allow_unknown_tags(true)
            .apply()?;
        Ok(encrypted.load(Ordering::SeqCst))
    }

    #[test]
    fn ssl_modes() {
        let Some(server) = server() else {
            eprintln!("MYSQL_TLS_TEST_CONN_STR / TLS_TEST_CA not set, skipping");
            return;
        };
        let ok = |host, ssl_mode, with_ca| match connect(&server, host, ssl_mode, with_ca) {
            Ok(encrypted) => encrypted,
            Err(e) => panic!("{host} ssl-mode={ssl_mode:?} ca={with_ca}: {e}"),
        };
        let rejected = |host, ssl_mode, with_ca| match connect(&server, host, ssl_mode, with_ca) {
            Ok(_) => panic!("{host} ssl-mode={ssl_mode:?} ca={with_ca}: connected"),
            Err(e) => assert!(
                e.to_string().to_lowercase().contains("certificate"),
                "{e:?}"
            ),
        };

        // TLS when the server offers it, unless turned off.
        assert!(ok("localhost", None, false));
        assert!(!ok("localhost", Some("DISABLED"), false));
        assert!(!ok("localhost", Some("disabled"), true));

        // `PREFERRED` and `REQUIRED` encrypt without verifying.
        assert!(ok("localhost", Some("PREFERRED"), false));
        assert!(ok("127.0.0.1", Some("REQUIRED"), false));

        // `REQUIRED` with a root cert verifies the chain but not the name.
        assert!(ok("127.0.0.1", Some("REQUIRED"), true));

        // `VERIFY_CA` checks the chain only.
        assert!(ok("127.0.0.1", Some("VERIFY_CA"), true));
        rejected("localhost", Some("VERIFY_CA"), false);

        // `VERIFY_IDENTITY` checks the chain and the name.
        assert!(ok("localhost", Some("VERIFY_IDENTITY"), true));
        rejected("127.0.0.1", Some("VERIFY_IDENTITY"), true);
        rejected("localhost", Some("VERIFY_IDENTITY"), false);

        // A root cert alone means `VERIFY_IDENTITY`.
        assert!(ok("localhost", None, true));
        rejected("127.0.0.1", None, true);

        // Against a server without TLS, only the modes that don't require it
        // connect.
        let versions = turn_off_tls(&server);
        let without_tls = [None, Some("PREFERRED"), Some("REQUIRED")]
            .map(|ssl_mode| connect(&server, "localhost", ssl_mode, false));
        turn_on_tls(&server, &versions);
        let [absent, preferred, required] = without_tls;
        assert!(!absent.unwrap());
        assert!(!preferred.unwrap());
        assert!(required.is_err());
    }

    fn admin(server: &Server) -> mysql::Conn {
        mysql::Conn::new(mysql::Opts::from_url(server.url.as_str()).unwrap()).unwrap()
    }

    /// Stop the server offering TLS, returning the versions it offered
    fn turn_off_tls(server: &Server) -> String {
        let mut conn = admin(server);
        let versions = conn
            .query_first("select @@global.tls_version")
            .unwrap()
            .unwrap();
        conn.query_drop("set global tls_version = ''").unwrap();
        // The reload fails without a version, which then leaves TLS off.
        let _ = conn.query_drop("alter instance reload tls no rollback on error");
        versions
    }

    fn turn_on_tls(server: &Server, versions: &str) {
        let mut conn = admin(server);
        conn.query_drop(format!("set global tls_version = '{versions}'"))
            .unwrap();
        conn.query_drop("alter instance reload tls").unwrap();
    }
}
