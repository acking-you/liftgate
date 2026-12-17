use std::{
    io,
    sync::{Arc, LazyLock},
};

use liftgate_types::config::GatewayEndpoint;
use tokio::net::TcpStream;
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs, pki_types::ServerName},
};
use tokio_util::either::Either;

/// Box only the large TLS state; plain loopback reads and writes stay inline.
pub type Connection = Either<TcpStream, Box<TlsStream<TcpStream>>>;

static CONNECTOR: LazyLock<Result<TlsConnector, tokio_rustls::rustls::Error>> =
    LazyLock::new(|| {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(TlsConnector::from(Arc::new(config)))
    });

/// Connect directly to the stored authority, never following redirects or a
/// proxy from the harness environment. The caller supplies an overall deadline.
pub async fn connect(endpoint: &GatewayEndpoint) -> io::Result<Connection> {
    let tcp = TcpStream::connect((endpoint.host(), endpoint.port())).await?;
    tcp.set_nodelay(true)?;
    if !endpoint.is_https() {
        return Ok(Either::Left(tcp));
    }
    let name = ServerName::try_from(endpoint.host())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid gateway name"))?
        .to_owned();
    let connector = CONNECTOR
        .as_ref()
        .map_err(|err| io::Error::other(err.clone()))?;
    let stream = connector.connect(name, tcp).await?;
    Ok(Either::Right(Box::new(stream)))
}
