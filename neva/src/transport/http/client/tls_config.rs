//! The TLS configuration of the HTTP client transport.

use crate::error::Error;
use reqwest::{Certificate, Identity};
use std::path::PathBuf;

/// The TLS configuration of the HTTP client, set with `HttpClient::with_tls`.
///
/// By default it trusts the system's root certificates, presents no client certificate, and
/// verifies the server's certificate.
///
/// # Example
/// ```no_run
/// use neva::Client;
///
/// let client = Client::new()
///     .with_options(|opt| opt.with_http(|http| http
///         .with_tls(|tls| tls
///             .with_ca("certs/ca.pem")
///             .with_cert("certs/client.pem"))));
/// ```
#[derive(Debug)]
pub struct TlsConfig {
    ca_path: Option<PathBuf>,
    cert_path: Option<PathBuf>,
    certs_verification: bool,
}

/// Represents TLS certificates secrets
#[derive(Clone)]
pub(crate) struct ClientTlsConfig {
    pub(crate) ca: Option<Certificate>,
    pub(crate) identity: Option<Identity>,
    pub(crate) certs_verification: bool,
}

impl Default for TlsConfig {
    #[inline]
    fn default() -> Self {
        Self {
            ca_path: None,
            cert_path: None,
            certs_verification: true,
        }
    }
}

impl TlsConfig {
    /// Sets the PEM file holding the client certificate and its private key, presented to a
    /// server that asks for one (mutual TLS).
    ///
    /// A file that cannot be read or parsed fails [`Client::connect`](crate::Client::connect).
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_tls(|tls| tls.with_cert("certs/client.pem"))));
    /// ```
    pub fn with_cert(mut self, cert: impl Into<PathBuf>) -> Self {
        self.cert_path = Some(cert.into());
        self
    }

    /// Sets the PEM file of a certificate authority to trust, in addition to the system's root
    /// certificates.
    ///
    /// A file that cannot be read or parsed fails [`Client::connect`](crate::Client::connect).
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_tls(|tls| tls.with_ca("certs/ca.pem"))));
    /// ```
    pub fn with_ca(mut self, path: impl Into<PathBuf>) -> Self {
        self.ca_path = Some(path.into());
        self
    }

    /// Sets whether the server's certificate is verified; `false` turns verification off.
    ///
    /// Default: `true`.
    ///
    /// # Security
    /// With verification off, the client accepts any certificate for any host, expired ones
    /// included, so anyone on the network path can impersonate the server. Use it only
    /// against a server you control, such as one with a self-signed certificate in
    /// development.
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .bind("localhost:3000")
    ///         .with_tls(|tls| tls.with_certs_verification(false))));
    /// ```
    pub fn with_certs_verification(mut self, certs_verification: bool) -> Self {
        self.certs_verification = certs_verification;
        self
    }

    /// Creates MCP client TLS config
    ///
    /// Borrows rather than consumes: both certificates are read from disk and
    /// either read can fail, and a transport whose `start` failed has to be
    /// startable again -- with the TLS configuration it was given, not without
    /// it (<https://github.com/RomanEmreis/neva/issues/131>).
    pub(crate) fn build(&self) -> Result<ClientTlsConfig, Error> {
        let ca = if let Some(ca_path) = &self.ca_path {
            let ca = std::fs::read(ca_path)
                .map_err(Error::from)
                .and_then(|b| Certificate::from_pem(&b).map_err(Into::into))?;
            Some(ca)
        } else {
            None
        };

        let identity = if let Some(cert_path) = &self.cert_path {
            let identity = std::fs::read(cert_path)
                .map_err(Error::from)
                .and_then(|b| Identity::from_pem(&b).map_err(Into::into))?;
            Some(identity)
        } else {
            None
        };

        Ok(ClientTlsConfig {
            ca,
            identity,
            certs_verification: self.certs_verification,
        })
    }
}
