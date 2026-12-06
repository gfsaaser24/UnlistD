//! The TLS a Cast device asks for on port 8009.
//!
//! A device presents a certificate it made for itself, which no authority
//! signed, so there is nothing to check it against: every sender accepts it.
//! The connection is encrypted all the same, as the device requires. What
//! the device then fetches from the relay goes over plain HTTP on the local
//! network.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use std::sync::Arc;

/// The client configuration for a connection to a Cast device.
///
/// The provider is named rather than taken from the process default: the app
/// builds rustls with two providers, and with two and no default rustls
/// refuses to choose.
pub fn client_config() -> Result<Arc<ClientConfig>, rustls::Error> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(DeviceCertificate(provider)))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Accepts the certificate a device made for itself.
///
/// The handshake signature is not checked either. Without an authority to
/// trust, a valid signature only proves that whoever answered holds the key
/// of the certificate they chose to send, which anyone can arrange; checking
/// it would only turn away devices whose certificates webpki cannot read.
#[derive(Debug)]
struct DeviceCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for DeviceCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
