//! Pure-Rust TLS client transport backed by `rustls` (`ring` + `rustls-platform-verifier`).

use std::io::{self, Read, Write};
use std::sync::{Arc, LazyLock};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use rustls_platform_verifier::BuilderVerifierExt;

/// A synchronous or stepped TLS stream over `S`.
pub type TlsStream<S> = StreamOwned<ClientConnection, S>;

/// Cached process-wide client TLS configuration using the OS trust store.
fn build_platform_config_string() -> Result<Arc<ClientConfig>, String> {
    build_platform_config().map_err(|error| error.to_string())
}

pub fn platform_client_config() -> io::Result<Arc<ClientConfig>> {
    static CONFIG: LazyLock<Result<Arc<ClientConfig>, String>> =
        LazyLock::new(build_platform_config_string);
    match &*CONFIG {
        Ok(cfg) => Ok(Arc::clone(cfg)),
        Err(msg) => Err(io::Error::other(msg.clone())),
    }
}

#[expect(
    deprecated,
    reason = "rustls 0.23.48 deprecates the ring provider (no post-quantum key exchange); this crate builds rustls with the `ring` feature only"
)]
fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn build_platform_config() -> Result<Arc<ClientConfig>, rustls::Error> {
    let versions = [&rustls::version::TLS13, &rustls::version::TLS12];
    let config = ClientConfig::builder_with_provider(crypto_provider())
        .with_protocol_versions(&versions)?
        .with_platform_verifier()?
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Parse `host` into a `rustls` server name (DNS name or IP literal).
pub fn server_name(host: &str) -> io::Result<ServerName<'static>> {
    ServerName::try_from(host.to_owned())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

/// Create an un-handshaken `TlsStream` for stepped non-blocking I/O.
pub fn start_stream<S: Read + Write>(
    config: Arc<ClientConfig>,
    host: &str,
    stream: S,
) -> io::Result<TlsStream<S>> {
    let name = server_name(host)?;
    let conn = ClientConnection::new(config, name).map_err(io::Error::other)?;
    Ok(StreamOwned::new(conn, stream))
}

/// Connect and complete a synchronous TLS handshake over `stream` using `config`.
pub fn connect_with<S: Read + Write>(
    config: Arc<ClientConfig>,
    host: &str,
    stream: S,
) -> io::Result<TlsStream<S>> {
    let mut tls = start_stream(config, host, stream)?;
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock)?;
    }
    Ok(tls)
}

/// Connect and complete a synchronous TLS handshake using the OS trust store.
pub fn connect<S: Read + Write>(host: &str, stream: S) -> io::Result<TlsStream<S>> {
    connect_with(platform_client_config()?, host, stream)
}

#[cfg(test)]
pub(crate) mod test_tls {
    use std::io::{Read, Write};
    use std::sync::{Arc, OnceLock};

    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::{ClientConfig, RootCertStore, ServerConfig, ServerConnection, StreamOwned};

    struct EphemeralFixture {
        client: Arc<ClientConfig>,
        server: Arc<ServerConfig>,
    }

    fn fixture() -> &'static EphemeralFixture {
        static FIXTURE: OnceLock<EphemeralFixture> = OnceLock::new();
        FIXTURE.get_or_init(|| {
            let certified = rcgen::generate_simple_self_signed(vec![
                "localhost".to_owned(),
                "127.0.0.1".to_owned(),
            ])
            .expect("generate ephemeral localhost TLS cert");
            let cert_der = CertificateDer::from(certified.cert.der().to_vec());
            let key_der =
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(certified.key_pair.serialize_der()));
            let mut roots = RootCertStore::empty();
            roots.add(cert_der.clone()).unwrap();
            let versions = [&rustls::version::TLS13, &rustls::version::TLS12];
            let client = Arc::new(
                ClientConfig::builder_with_provider(super::crypto_provider())
                    .with_protocol_versions(&versions)
                    .unwrap()
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            );
            let server = Arc::new(
                ServerConfig::builder_with_provider(super::crypto_provider())
                    .with_protocol_versions(&versions)
                    .unwrap()
                    .with_no_client_auth()
                    .with_single_cert(vec![cert_der], key_der)
                    .unwrap(),
            );
            EphemeralFixture { client, server }
        })
    }

    pub(crate) fn fixture_client_config() -> Arc<ClientConfig> {
        Arc::clone(&fixture().client)
    }

    pub(crate) fn fixture_server_config() -> Arc<ServerConfig> {
        Arc::clone(&fixture().server)
    }

    pub(crate) fn accept<S: Read + Write>(
        config: &Arc<ServerConfig>,
        stream: S,
    ) -> std::io::Result<StreamOwned<ServerConnection, S>> {
        let conn = ServerConnection::new(Arc::clone(config)).map_err(std::io::Error::other)?;
        let mut tls = StreamOwned::new(conn, stream);
        while tls.conn.is_handshaking() {
            tls.conn.complete_io(&mut tls.sock)?;
        }
        Ok(tls)
    }
}
