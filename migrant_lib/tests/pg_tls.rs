//! Postgres `sslmode` handling against a TLS server whose certificate is
//! signed by a throwaway CA, the second in `TLS_TEST_CA`, and valid for
//! `localhost` only. Needs `POSTGRES_TLS_TEST_CONN_STR` and `TLS_TEST_CA`;
//! `test.sh` starts the server with `tls-postgres.sh`.
#![cfg(feature = "postgres")]

#[cfg(not(any(feature = "postgres-native-tls", feature = "postgres-rustls")))]
#[test]
fn tls_without_a_backend_names_the_features() {
    let settings = migrant_lib::Settings::configure_postgres()
        .database_name("db")
        .database_user("u")
        .database_password("p")
        .database_host("localhost")
        .database_port(1)
        .database_params(&[("sslmode", "require")])
        .build()
        .unwrap();
    let err = migrant_lib::Config::with_settings(settings)
        .setup()
        .unwrap_err();
    assert!(err.is_feature_required(), "{err:?}");
    assert!(
        err.to_string()
            .contains("`postgres-native-tls` or `postgres-rustls`"),
        "{err}"
    );
}

#[cfg(any(feature = "postgres-native-tls", feature = "postgres-rustls"))]
mod tls {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use migrant_lib::{Config, FnMigration, Migrator, Settings};

    #[derive(Clone)]
    struct Server {
        user: String,
        password: String,
        port: u16,
        database: String,
        ca: PathBuf,
    }

    fn server() -> Option<Server> {
        let conn_str = std::env::var("POSTGRES_TLS_TEST_CONN_STR").ok()?;
        let ca = std::env::var("TLS_TEST_CA").ok()?;
        let url = url::Url::parse(&conn_str).expect("POSTGRES_TLS_TEST_CONN_STR is a url");
        Some(Server {
            user: url.username().to_string(),
            password: url.password().unwrap_or_default().to_string(),
            port: url.port().unwrap_or(5432),
            database: url.path().trim_start_matches('/').to_string(),
            ca: PathBuf::from(ca),
        })
    }

    static CASE: AtomicUsize = AtomicUsize::new(0);

    /// Connect through `Migrator::apply` with one migration that checks whether
    /// the session is encrypted.
    fn connect(
        server: &Server,
        host: &str,
        sslmode: Option<&str>,
        with_ca: bool,
    ) -> migrant_lib::Result<bool> {
        let params: Vec<_> = sslmode.map(|mode| ("sslmode", mode)).into_iter().collect();
        connect_with(server, host, &params, with_ca)
    }

    fn connect_with(
        server: &Server,
        host: &str,
        params: &[(&str, &str)],
        with_ca: bool,
    ) -> migrant_lib::Result<bool> {
        // Each user owns its bookkeeping table.
        let mut settings = Settings::configure_postgres()
            .migrations_table(format!("tls_{}", server.user))
            .database_name(server.database.as_str())
            .database_user(server.user.as_str())
            .database_password(server.password.as_str())
            .database_host(host)
            .database_port(server.port);
        if !params.is_empty() {
            settings = settings.database_params(params);
        }
        if with_ca {
            settings = settings.ssl_cert_file(&server.ca);
        }

        let run = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let tag = format!(
            "tls-{}-{}",
            run.as_nanos(),
            CASE.fetch_add(1, Ordering::SeqCst)
        );
        let encrypted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = encrypted.clone();
        let check = FnMigration::with_tag(&tag).up(move |conn: migrant_lib::ConnConfig| {
            let ssl = conn.with_postgres_client(|client| {
                let row = client.query_one(
                    "select ssl from pg_stat_ssl where pid = pg_backend_pid()",
                    &[],
                )?;
                Ok(row.get::<_, bool>(0))
            })?;
            seen.store(ssl, Ordering::SeqCst);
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
    fn sslmode_follows_libpq() {
        let Some(server) = server() else {
            eprintln!("POSTGRES_TLS_TEST_CONN_STR / TLS_TEST_CA not set, skipping");
            return;
        };
        let ok = |host, sslmode, with_ca| match connect(&server, host, sslmode, with_ca) {
            Ok(encrypted) => encrypted,
            Err(e) => panic!("{host} sslmode={sslmode:?} ca={with_ca}: {e}"),
        };
        let rejected = |host, sslmode, with_ca| match connect(&server, host, sslmode, with_ca) {
            Ok(_) => panic!("{host} sslmode={sslmode:?} ca={with_ca}: connected"),
            Err(e) => assert!(e.to_string().contains("TLS handshake"), "{e:?}"),
        };

        // TLS when the server offers it, unless turned off.
        assert!(ok("localhost", None, false));
        assert!(!ok("localhost", Some("disable"), false));
        assert!(!ok("localhost", Some("disable"), true));

        // `prefer` and `require` encrypt without verifying.
        assert!(ok("localhost", Some("prefer"), false));
        assert!(ok("127.0.0.1", Some("require"), false));

        // `require` with a root cert verifies the chain but not the name.
        assert!(ok("127.0.0.1", Some("require"), true));

        // `verify-ca` checks the chain only.
        assert!(ok("127.0.0.1", Some("verify-ca"), true));
        rejected("localhost", Some("verify-ca"), false);

        // `verify-full` checks the chain and the name.
        assert!(ok("localhost", Some("verify-full"), true));
        rejected("127.0.0.1", Some("verify-full"), true);
        rejected("localhost", Some("verify-full"), false);

        // A root cert alone means `verify-full`.
        assert!(ok("localhost", None, true));
        rejected("127.0.0.1", None, true);

        // TLS from the first byte, which the server only takes with ALPN.
        let direct = [("sslmode", "verify-full"), ("sslnegotiation", "direct")];
        assert!(connect_with(&server, "localhost", &direct, true).unwrap());

        // A user that `pg_hba.conf` rejects over TLS connects without it.
        let plain_only = Server {
            user: "plain_only".into(),
            ..server
        };
        for sslmode in [None, Some("prefer")] {
            assert!(!connect(&plain_only, "localhost", sslmode, false).unwrap());
        }
        let err = connect(&plain_only, "localhost", Some("require"), false).unwrap_err();
        assert!(err.to_string().contains("pg_hba.conf"), "{err}");
    }
}
