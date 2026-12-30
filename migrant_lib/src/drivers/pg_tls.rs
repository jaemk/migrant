/*!
Postgres connection setup: `sslmode` handling and the TLS backends.

`sslmode` follows libpq:

| `sslmode`     | TLS        | verifies                                            |
|---------------|------------|-----------------------------------------------------|
| absent        | if offered | nothing, or as `verify-full` with `ssl_cert_file`   |
| `disable`     | no         | -                                                   |
| `prefer`      | if offered | nothing                                             |
| `require`     | yes        | nothing, or the chain when `ssl_cert_file` is set   |
| `verify-ca`   | yes        | the chain                                           |
| `verify-full` | yes        | the chain and the hostname                          |

The chain is checked against `ssl_cert_file` when set, otherwise the system
roots. Without a TLS backend compiled in, an absent `sslmode` connects without
TLS. `sslnegotiation=direct` needs a mode that requires TLS.
*/
use std::net::{IpAddr, ToSocketAddrs};
use std::path::Path;

use log::debug;
use postgres::config::{Host, SslMode, SslNegotiation};
use postgres::error::SqlState;
use postgres::{Client, NoTls};

use super::{read_root_cert, split_param};
use crate::errors::*;
use crate::macros::bail;
#[cfg(all(feature = "postgres-native-tls", not(feature = "postgres-rustls")))]
use crate::macros::err;

/// Whether a TLS backend is compiled in
const HAS_TLS: bool = cfg!(any(
    feature = "postgres-native-tls",
    feature = "postgres-rustls"
));

/// How much of the server certificate to verify
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verify {
    Nothing,
    Chain,
    Full,
}

/// The TLS mode and verification an `sslmode` asks for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TlsPlan {
    mode: SslMode,
    verify: Verify,
}

/// Resolve an `sslmode` value. `None` means connect without TLS.
pub(crate) fn tls_plan(
    sslmode: Option<&str>,
    has_root_cert: bool,
    has_tls: bool,
) -> Result<Option<TlsPlan>> {
    let require = |verify| TlsPlan {
        mode: SslMode::Require,
        verify,
    };
    let chain_if_root_cert = if has_root_cert {
        Verify::Chain
    } else {
        Verify::Nothing
    };
    let sslmode = sslmode.map(str::to_ascii_lowercase);
    let plan = match sslmode.as_deref() {
        None if has_root_cert => require(Verify::Full),
        None if !has_tls => return Ok(None),
        Some("disable") => return Ok(None),
        None | Some("prefer") => TlsPlan {
            mode: SslMode::Prefer,
            verify: Verify::Nothing,
        },
        Some("require") => require(chain_if_root_cert),
        Some("verify-ca") => require(Verify::Chain),
        Some("verify-full") => require(Verify::Full),
        Some(other) => bail!(
            Config,
            "Unsupported postgres sslmode `{}`: expected disable, prefer, require, verify-ca, \
             or verify-full",
            other
        ),
    };
    Ok(Some(plan))
}

/// Split the `sslmode` param out of a URL connection string, since the
/// driver only understands `disable`, `prefer`, and `require`.
pub(crate) fn split_sslmode(conn_str: &str) -> Result<(String, Option<String>)> {
    split_param(conn_str, |key| key.eq_ignore_ascii_case("sslmode"))
}

/// Connect with the TLS backend and verification the `sslmode` asks for.
pub(crate) fn connect(conn_str: &str, root_cert: Option<&Path>) -> Result<Client> {
    let (conn_str, sslmode) = split_sslmode(conn_str)?;
    let mut config: postgres::Config = conn_str
        .parse()
        .map_err(|e| Error::Config(super::pg::error_message(&e, None)))?;
    // Shown in `pg_stat_activity`, e.g. while a run waits for a lock.
    if config.get_application_name().is_none() {
        config.application_name("migrant");
    }
    let plan = tls_plan(sslmode.as_deref(), root_cert.is_some(), HAS_TLS)?;
    let requires_tls = plan.is_some_and(|plan| plan.mode == SslMode::Require);
    if config.get_ssl_negotiation() == SslNegotiation::Direct && !requires_tls {
        bail!(
            Config,
            "`sslnegotiation=direct` needs an `sslmode` of require, verify-ca, or verify-full"
        )
    }
    let Some(plan) = plan else {
        return connect_plain(&mut config);
    };
    config.ssl_mode(plan.mode);
    let root_cert = root_cert.map(read_root_cert).transpose()?;
    match connect_tls(&config, plan.verify, root_cert.as_deref()) {
        Err(e) if plan.mode == SslMode::Prefer && plain_may_work(&e) => {
            debug!("Connecting to postgres without TLS, since it failed with TLS: {e}");
            connect_plain(&mut config)
        }
        res => res,
    }
}

/// Whether to name the protocol in the handshake (ALPN), without which a server
/// closes a connection that starts with one
#[cfg(any(feature = "postgres-native-tls", feature = "postgres-rustls"))]
fn needs_alpn(config: &postgres::Config) -> bool {
    config.get_ssl_negotiation() == SslNegotiation::Direct
}

fn connect_plain(config: &mut postgres::Config) -> Result<Client> {
    config.ssl_mode(SslMode::Disable);
    connect_to_host(config, |config| config.connect(NoTls))
}

/// Run `connect` for the host of `config`. The driver tries each address of a name
/// itself, but returns the error of the last one. On a machine without IPv6 that is
/// one that can't be reached, whatever the server said at the others.
fn connect_to_host(
    config: &postgres::Config,
    connect: impl Fn(&postgres::Config) -> Result<Client, postgres::Error>,
) -> Result<Client> {
    let addresses: Vec<IpAddr> = match config.get_hosts() {
        [Host::Tcp(name)] if config.get_hostaddrs().is_empty() => (name.as_str(), 0)
            .to_socket_addrs()
            .map(|addresses| addresses.map(|address| address.ip()).collect())
            .unwrap_or_default(),
        _ => vec![],
    };
    connect_to_first(config, &addresses, connect)
}

/// Run `connect` for each address until one works. If none does, returns the error of
/// the first that was reached, or else of the first.
fn connect_to_first(
    config: &postgres::Config,
    addresses: &[IpAddr],
    connect: impl Fn(&postgres::Config) -> Result<Client, postgres::Error>,
) -> Result<Client> {
    // The error's kind is only public through its message.
    let reached = |e: &postgres::Error| !e.to_string().starts_with("error connecting to server");
    let mut error: Option<postgres::Error> = None;
    for address in addresses {
        let mut config = config.clone();
        config.hostaddr(*address);
        match connect(&config) {
            Ok(client) => return Ok(client),
            Err(e)
                if error
                    .as_ref()
                    .is_none_or(|first| !reached(first) && reached(&e)) =>
            {
                error = Some(e)
            }
            Err(e) => debug!("Connecting to {address} failed too: {e}"),
        }
    }
    match error {
        Some(e) => Err(e).driver(),
        // A socket, several hosts, or a name that the driver can't look up either.
        None => connect(config).driver(),
    }
}

/// Whether a connection that failed with TLS is worth another try without: the
/// handshake failed, or `pg_hba.conf` only lets the user in without TLS. The
/// driver itself only goes on without TLS when the server doesn't offer it.
fn plain_may_work(e: &Error) -> bool {
    let Some(e) = e
        .driver_error()
        .and_then(|e| e.downcast_ref::<postgres::Error>())
    else {
        return false;
    };
    e.code() == Some(&SqlState::INVALID_AUTHORIZATION_SPECIFICATION)
        // The error's kind is only public through its message.
        || e.to_string().starts_with("error performing TLS handshake")
}

#[cfg(feature = "postgres-rustls")]
fn connect_tls(
    config: &postgres::Config,
    verify: Verify,
    root_cert: Option<&[u8]>,
) -> Result<Client> {
    let mut tls = rustls_tls::client_config(verify, root_cert)?;
    if needs_alpn(config) {
        tls.alpn_protocols = vec![b"postgresql".to_vec()];
    }
    let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls);
    connect_to_host(config, |config| config.connect(tls.clone()))
}

#[cfg(all(feature = "postgres-native-tls", not(feature = "postgres-rustls")))]
fn connect_tls(
    config: &postgres::Config,
    verify: Verify,
    root_cert: Option<&[u8]>,
) -> Result<Client> {
    let mut builder = native_tls::TlsConnector::builder();
    if needs_alpn(config) {
        postgres_native_tls::set_postgresql_alpn(&mut builder);
    }
    if let Some(pem) = root_cert {
        let certs = native_tls::Certificate::stack_from_pem(pem)
            .map_err(|e| err!(Config, "Invalid ssl_cert_file (expected PEM): {}", e))?;
        if certs.is_empty() {
            bail!(Config, "ssl_cert_file contains no PEM certificates")
        }
        for cert in certs {
            builder.add_root_certificate(cert);
        }
        builder.disable_built_in_roots(true);
    }
    match verify {
        Verify::Nothing => {
            builder.danger_accept_invalid_certs(true);
        }
        Verify::Chain => {
            builder.danger_accept_invalid_hostnames(true);
        }
        Verify::Full => {}
    }
    let tls = postgres_native_tls::MakeTlsConnector::new(builder.build().driver()?);
    connect_to_host(config, |config| config.connect(tls.clone()))
}

#[cfg(not(any(feature = "postgres-native-tls", feature = "postgres-rustls")))]
fn connect_tls(_: &postgres::Config, _: Verify, _: Option<&[u8]>) -> Result<Client> {
    Err(Error::FeatureRequired(
        "postgres-native-tls` or `postgres-rustls",
    ))
}

#[cfg(feature = "postgres-rustls")]
mod rustls_tls {
    use std::sync::Arc;

    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::client::WebPkiServerVerifier;
    use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{
        CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    };

    use super::Verify;
    use crate::errors::*;
    use crate::macros::{bail, err};

    pub(super) fn client_config(verify: Verify, root_cert: Option<&[u8]>) -> Result<ClientConfig> {
        // A provider the application installed wins over the bundled one.
        let provider = CryptoProvider::get_default()
            .cloned()
            .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()));
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .driver()?;
        let builder = match verify {
            Verify::Nothing => builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoVerification(provider))),
            Verify::Chain => {
                let inner = WebPkiServerVerifier::builder_with_provider(
                    Arc::new(roots(root_cert)?),
                    provider,
                )
                .build()
                .driver()?;
                builder
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(ChainOnly(inner)))
            }
            Verify::Full => builder.with_root_certificates(roots(root_cert)?),
        };
        Ok(builder.with_no_client_auth())
    }

    /// `ssl_cert_file`'s certificates, or the system roots
    fn roots(root_cert: Option<&[u8]>) -> Result<RootCertStore> {
        let mut roots = RootCertStore::empty();
        match root_cert {
            Some(pem) => {
                for cert in CertificateDer::pem_slice_iter(pem) {
                    let cert = cert
                        .map_err(|e| err!(Config, "Invalid ssl_cert_file (expected PEM): {}", e))?;
                    roots
                        .add(cert)
                        .map_err(|e| err!(Config, "Invalid ssl_cert_file certificate: {}", e))?;
                }
                if roots.is_empty() {
                    bail!(Config, "ssl_cert_file contains no PEM certificates")
                }
            }
            None => {
                let native = rustls_native_certs::load_native_certs();
                roots.add_parsable_certificates(native.certs);
                if roots.is_empty() {
                    bail!(
                        Config,
                        "No system root certificates found: {:?}",
                        native.errors
                    )
                }
            }
        }
        Ok(roots)
    }

    /// Verifies the chain but not the hostname (`verify-ca`)
    #[derive(Debug)]
    struct ChainOnly(Arc<WebPkiServerVerifier>);

    impl ServerCertVerifier for ChainOnly {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            intermediates: &[CertificateDer<'_>],
            server_name: &ServerName<'_>,
            ocsp_response: &[u8],
            now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            // The name is checked last, after the chain verified.
            match self.0.verify_server_cert(
                end_entity,
                intermediates,
                server_name,
                ocsp_response,
                now,
            ) {
                Err(rustls::Error::InvalidCertificate(
                    CertificateError::NotValidForName
                    | CertificateError::NotValidForNameContext { .. },
                )) => Ok(ServerCertVerified::assertion()),
                other => other,
            }
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            self.0.verify_tls12_signature(message, cert, dss)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            self.0.verify_tls13_signature(message, cert, dss)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.supported_verify_schemes()
        }
    }

    /// Accepts any certificate (`prefer`/`require`); handshake signatures
    /// are still checked
    #[derive(Debug)]
    struct NoVerification(Arc<CryptoProvider>);

    impl ServerCertVerifier for NoVerification {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls12_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls13_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Ipv6Addr, SocketAddr, TcpListener};

    use super::*;

    fn plan(mode: SslMode, verify: Verify) -> Option<TlsPlan> {
        Some(TlsPlan { mode, verify })
    }

    #[test]
    fn sslmode_follows_libpq() {
        use SslMode::{Prefer, Require};
        use Verify::*;
        let cases: &[(Option<&str>, bool, Option<TlsPlan>)] = &[
            (None, false, plan(Prefer, Nothing)),
            (None, true, plan(Require, Full)),
            (Some("disable"), false, None),
            (Some("disable"), true, None),
            (Some("prefer"), false, plan(Prefer, Nothing)),
            (Some("prefer"), true, plan(Prefer, Nothing)),
            (Some("require"), false, plan(Require, Nothing)),
            (Some("require"), true, plan(Require, Chain)),
            (Some("verify-ca"), false, plan(Require, Chain)),
            (Some("verify-ca"), true, plan(Require, Chain)),
            (Some("verify-full"), false, plan(Require, Full)),
            (Some("VERIFY-FULL"), true, plan(Require, Full)),
        ];
        for &(sslmode, has_root_cert, expected) in cases {
            assert_eq!(
                tls_plan(sslmode, has_root_cert, true).unwrap(),
                expected,
                "sslmode {sslmode:?}, root cert {has_root_cert}"
            );
        }
        let err = tls_plan(Some("allow"), false, true).unwrap_err();
        assert!(err.is_config(), "{err:?}");
        assert_eq!(tls_plan(None, false, false).unwrap(), None);
    }

    #[test]
    fn split_sslmode_keeps_other_params() {
        assert_eq!(
            split_sslmode("postgres://u:p@h:5432/db").unwrap(),
            ("postgres://u:p@h:5432/db".to_string(), None)
        );
        assert_eq!(
            split_sslmode("postgres://u:p@h:5432/db?sslmode=verify-full").unwrap(),
            (
                "postgres://u:p@h:5432/db".to_string(),
                Some("verify-full".into())
            )
        );
        assert_eq!(
            split_sslmode(
                "postgres://u:p@h:5432/db?options=-c+search_path%3Ds&SSLMODE=require&connect_timeout=5"
            )
            .unwrap(),
            (
                "postgres://u:p@h:5432/db?options=-c%20search_path%3Ds&connect_timeout=5"
                    .to_string(),
                Some("require".into())
            )
        );
    }

    #[test]
    fn direct_negotiation_needs_a_mode_that_requires_tls() {
        for mode in ["", "&sslmode=prefer", "&sslmode=disable"] {
            let url = format!("postgres://u:p@localhost:1/db?sslnegotiation=direct{mode}");
            let Err(err) = connect(&url, None) else {
                panic!("{mode}: connected");
            };
            assert!(err.is_config(), "{mode}: {err:?}");
            assert!(err.to_string().contains("verify-full"), "{mode}: {err}");
        }
    }

    /// A server that rejects every user
    fn rejecting_server() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buffer = [0; 1024];
                let _ = stream.read(&mut buffer);
                let fields = b"SFATAL\0VFATAL\0C28P01\0Mno such user\0\0";
                let length = u32::try_from(fields.len() + 4).unwrap().to_be_bytes();
                let _ = stream.write_all(&[b"E", &length[..], fields].concat());
                // Closing before the client has read it can lose it.
                let _ = stream.read(&mut buffer);
            }
        });
        address
    }

    // BACKEND-14
    #[test]
    fn the_error_is_of_an_address_that_was_reached() {
        let server = rejecting_server();
        let mut config = postgres::Config::new();
        config.host("db").port(server.port()).user("me");
        let connect = |addresses: &[IpAddr]| match connect_to_first(&config, addresses, |config| {
            config.connect(NoTls)
        }) {
            Ok(_) => panic!("connected"),
            Err(e) => e.to_string(),
        };
        let nobody = IpAddr::from(Ipv6Addr::LOCALHOST);
        assert_eq!(connect(&[server.ip(), nobody]), "FATAL: no such user");
        assert_eq!(connect(&[nobody, server.ip()]), "FATAL: no such user");
        let err = connect(&[nobody]);
        assert!(err.starts_with("error connecting to server"), "{err}");
    }

    #[test]
    fn an_unknown_parameter_is_a_config_error() {
        let Err(err) = connect("postgres://u:p@localhost:1/db?schema=public", None) else {
            panic!("connected");
        };
        assert_eq!(
            err.to_string(),
            "ConfigError: invalid connection string: unknown option `schema`"
        );
    }

    #[test]
    fn unreadable_root_cert_is_a_config_error() {
        let Err(err) = connect(
            "postgres://u:p@localhost:1/db?sslmode=verify-full",
            Some(Path::new("/does/not/exist.pem")),
        ) else {
            panic!("connected without a readable ssl_cert_file");
        };
        assert!(err.is_config(), "{err:?}");
        assert!(err.to_string().contains("ssl_cert_file"), "{err}");
    }

    #[cfg(any(feature = "postgres-native-tls", feature = "postgres-rustls"))]
    #[test]
    fn a_root_cert_without_certificates_is_a_config_error() {
        let config: postgres::Config = "postgres://u:p@localhost:1/db".parse().unwrap();
        for pem in ["", "not a certificate"] {
            let Err(err) = connect_tls(&config, Verify::Full, Some(pem.as_bytes())) else {
                panic!("connected with {pem:?}");
            };
            assert!(err.is_config(), "{err:?}");
            assert!(err.to_string().contains("no PEM certificates"), "{err}");
        }
    }
}
