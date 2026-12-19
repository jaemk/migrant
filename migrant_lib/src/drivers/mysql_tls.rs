/*!
MySQL connection setup: `ssl-mode` handling.

| `ssl-mode`        | TLS        | verifies                                          |
|-------------------|------------|---------------------------------------------------|
| absent            | if offered | nothing, or as `VERIFY_IDENTITY` with             |
|                   |            | `ssl_cert_file`                                   |
| `DISABLED`        | no         | -                                                 |
| `PREFERRED`       | if offered | nothing                                           |
| `REQUIRED`        | yes        | nothing, or the chain when `ssl_cert_file` is set |
| `VERIFY_CA`       | yes        | the chain                                         |
| `VERIFY_IDENTITY` | yes        | the chain and the hostname                        |

The driver checks the chain against `ssl_cert_file` and its backend's own roots
(the system's, or the Mozilla roots built into the rustls backend). It has no
way to trust only the former. Without a TLS backend compiled in, an absent
`ssl-mode` connects without TLS.
*/
use std::path::Path;

use log::debug;
use mysql::{Conn, DriverError, Opts, OptsBuilder, SslOpts};

use super::{read_root_cert, split_param};
use crate::errors::*;
use crate::macros::{bail, err};

/// Whether a TLS backend is compiled in
const HAS_TLS: bool = cfg!(any(feature = "mysql-native-tls", feature = "mysql-rustls"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SslMode {
    Disabled,
    Preferred,
    Required,
    VerifyCa,
    VerifyIdentity,
}

/// Parse an `ssl-mode` value in any case
fn parse_ssl_mode(value: &str) -> Result<SslMode> {
    Ok(match value.to_ascii_uppercase().as_str() {
        "DISABLED" => SslMode::Disabled,
        "PREFERRED" => SslMode::Preferred,
        "REQUIRED" => SslMode::Required,
        "VERIFY_CA" => SslMode::VerifyCa,
        "VERIFY_IDENTITY" => SslMode::VerifyIdentity,
        _ => bail!(
            Config,
            "Unsupported mysql ssl-mode `{}`: expected DISABLED, PREFERRED, REQUIRED, VERIFY_CA, \
             or VERIFY_IDENTITY",
            value
        ),
    })
}

/// Connection options without TLS when `None`, and whether TLS is only
/// preferred
#[derive(Debug, PartialEq)]
struct TlsPlan {
    ssl_opts: Option<SslOpts>,
    preferred: bool,
}

/// Resolve the `ssl-mode`. `driver_opts` is what the driver's own URL params
/// (e.g. `pkcs12_path`, a client certificate) set. Without an `ssl-mode` or
/// `root_cert` those are used as they are.
fn tls_plan(
    ssl_mode: Option<&str>,
    root_cert: Option<&Path>,
    driver_opts: Option<SslOpts>,
    has_tls: bool,
) -> Result<TlsPlan> {
    let mode = match ssl_mode.map(parse_ssl_mode).transpose()? {
        Some(mode) => mode,
        None if root_cert.is_some() => SslMode::VerifyIdentity,
        None if driver_opts.is_some() => {
            return Ok(TlsPlan {
                ssl_opts: driver_opts,
                preferred: false,
            })
        }
        None if has_tls => SslMode::Preferred,
        None => SslMode::Disabled,
    };
    let verify_chain = match mode {
        SslMode::Disabled => {
            return Ok(TlsPlan {
                ssl_opts: None,
                preferred: false,
            })
        }
        SslMode::Preferred => false,
        SslMode::Required => root_cert.is_some(),
        SslMode::VerifyCa | SslMode::VerifyIdentity => true,
    };
    let mut ssl_opts = driver_opts
        .unwrap_or_default()
        .with_danger_accept_invalid_certs(!verify_chain)
        .with_danger_skip_domain_validation(mode != SslMode::VerifyIdentity);
    if let Some(path) = root_cert {
        ssl_opts = ssl_opts.with_root_cert_path(Some(path.to_owned()));
    }
    Ok(TlsPlan {
        ssl_opts: Some(ssl_opts),
        preferred: mode == SslMode::Preferred,
    })
}

/// Split the `ssl-mode` param, which the driver doesn't know, out of a URL
/// connection string. Other clients spell it `sslmode`, `ssl_mode`, or
/// `sslMode`.
fn split_ssl_mode(conn_str: &str) -> Result<(String, Option<String>)> {
    split_param(conn_str, |key| {
        key.chars()
            .filter(|c| !matches!(c, '-' | '_'))
            .collect::<String>()
            .eq_ignore_ascii_case("sslmode")
    })
}

/// Connect with the TLS and verification the `ssl-mode` asks for, returning the
/// connection and the name of its database
pub(super) fn connect(conn_str: &str, root_cert: Option<&Path>) -> Result<(Conn, String)> {
    #[cfg(feature = "mysql-rustls")]
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // The driver uses the process's default provider. Without one it
        // installs its own, or panics when the build has more than one to
        // choose from. An error means another thread installed one first.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }

    let (conn_str, ssl_mode) = split_ssl_mode(conn_str)?;
    let opts = Opts::from_url(&conn_str)
        .map_err(|e| err!(Config, "Error parsing mysql connection string: {}", e))?;
    let database = opts.get_db_name().unwrap_or_default().to_owned();
    let plan = tls_plan(
        ssl_mode.as_deref(),
        root_cert,
        opts.get_ssl_opts().cloned(),
        HAS_TLS,
    )?;
    if plan.ssl_opts.is_some() && !HAS_TLS {
        // The driver panics.
        return Err(Error::FeatureRequired("mysql-native-tls` or `mysql-rustls"));
    }
    if let Some(path) = root_cert.filter(|_| plan.ssl_opts.is_some()) {
        // The driver ignores a file without certificates.
        let pem = read_root_cert(path)?;
        let marker = b"-----BEGIN CERTIFICATE-----";
        if !pem.windows(marker.len()).any(|w| w == marker) {
            bail!(Config, "ssl_cert_file contains no PEM certificates")
        }
    }

    let builder = OptsBuilder::from_opts(opts);
    let conn = match Conn::new(builder.clone().ssl_opts(plan.ssl_opts)) {
        Err(e) if plan.preferred && is_tls_failure(&e) => {
            debug!("Connecting to mysql without TLS, since it failed with TLS: {e}");
            Conn::new(builder.ssl_opts(None))
        }
        res => res,
    };
    Ok((conn.driver()?, database))
}

/// Whether the server doesn't offer TLS, or the handshake failed
fn is_tls_failure(e: &mysql::Error) -> bool {
    match e {
        mysql::Error::DriverError(DriverError::TlsNotSupported) => true,
        #[cfg(any(feature = "mysql-native-tls", feature = "mysql-rustls"))]
        mysql::Error::TlsError(_) => true,
        // rustls handshakes on the first write, which reports it this way.
        mysql::Error::IoError(e) => e.kind() == std::io::ErrorKind::InvalidData,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(preferred, accepts any certificate, skips the hostname)`, or `None`
    /// without TLS
    fn plan(ssl_mode: Option<&str>, root_cert: bool, has_tls: bool) -> Option<(bool, bool, bool)> {
        let root_cert = root_cert.then(|| Path::new("ca.pem"));
        let plan = tls_plan(ssl_mode, root_cert, None, has_tls).unwrap();
        plan.ssl_opts.map(|opts| {
            assert_eq!(opts.root_cert_path(), root_cert);
            (
                plan.preferred,
                opts.accept_invalid_certs(),
                opts.skip_domain_validation(),
            )
        })
    }

    #[test]
    fn ssl_modes() {
        let preferred = Some((true, true, true));
        let unverified = Some((false, true, true));
        let chain = Some((false, false, true));
        let full = Some((false, false, false));
        for (ssl_mode, root_cert, expected) in [
            (None, false, preferred),
            (None, true, full),
            (Some("DISABLED"), false, None),
            (Some("disabled"), true, None),
            (Some("PREFERRED"), false, preferred),
            (Some("PREFERRED"), true, preferred),
            (Some("REQUIRED"), false, unverified),
            (Some("REQUIRED"), true, chain),
            (Some("VERIFY_CA"), false, chain),
            (Some("VERIFY_CA"), true, chain),
            (Some("VERIFY_IDENTITY"), false, full),
            (Some("verify_identity"), true, full),
        ] {
            assert_eq!(
                plan(ssl_mode, root_cert, true),
                expected,
                "ssl-mode {ssl_mode:?}, root cert {root_cert}"
            );
        }
        assert_eq!(plan(None, false, false), None);
        let err = tls_plan(Some("require"), None, None, true).unwrap_err();
        assert!(err.is_config(), "{err:?}");
    }

    #[test]
    fn driver_tls_params_are_kept() {
        let driver_opts = SslOpts::default().with_root_cert_path(Some(Path::new("own.pem")));
        let plan = tls_plan(None, None, Some(driver_opts.clone()), true).unwrap();
        assert_eq!(plan.ssl_opts, Some(driver_opts.clone()));
        assert!(!plan.preferred);
        let plan = tls_plan(Some("VERIFY_CA"), None, Some(driver_opts), true).unwrap();
        let opts = plan.ssl_opts.unwrap();
        assert_eq!(opts.root_cert_path(), Some(Path::new("own.pem")));
        assert!(opts.skip_domain_validation());
    }

    #[test]
    fn split_ssl_mode_takes_each_spelling() {
        for key in ["ssl-mode", "sslmode", "ssl_mode", "sslMode", "SSL-MODE"] {
            assert_eq!(
                split_ssl_mode(&format!(
                    "mysql://u:p@h:3306/db?{key}=REQUIRED&compress=true"
                ))
                .unwrap(),
                (
                    "mysql://u:p@h:3306/db?compress=true".to_string(),
                    Some("REQUIRED".into())
                )
            );
        }
    }

    #[test]
    fn the_driver_decodes_an_encoded_host() {
        // The host is compared to the certificate.
        let settings = crate::Settings::from_url("mysql://u:p@db.example.com/app").unwrap();
        let conn_str = settings.inner.connect_string().unwrap();
        let opts = Opts::from_url(&conn_str).unwrap();
        assert_eq!(opts.get_ip_or_hostname(), "db.example.com");
    }

    #[test]
    fn a_root_cert_without_certificates_is_a_config_error() {
        if !HAS_TLS {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.pem");
        std::fs::write(&empty, "not a certificate").unwrap();
        for path in [empty, dir.path().join("missing.pem")] {
            let Err(err) = connect("mysql://u:p@localhost:1/db", Some(&path)) else {
                panic!("connected with {}", path.display())
            };
            assert!(err.is_config(), "{err:?}");
            assert!(err.to_string().contains("ssl_cert_file"), "{err}");
        }
    }
}
