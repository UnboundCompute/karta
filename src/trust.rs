//! Which certificates a connection may have. The usual authorities are always trusted, and
//! `certificates:` in `config.yaml` adds the company's own. Nothing turns the check off.

use rustls::pki_types::{CertificateDer, pem::PemObject};
use rustls::{CertificateError, RootCertStore};
use ureq::tls::{Certificate, RootCerts, TlsConfig};

/// The authorities that are trusted next to the usual ones.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trust(Vec<CertificateDer<'static>>);

impl Trust {
    /// Takes all certificates in a PEM file.
    pub fn read(pem: &[u8]) -> Result<Trust, String> {
        let mut all = Vec::new();
        for cert in CertificateDer::pem_slice_iter(pem) {
            let cert = cert.map_err(|e| format!("it is damaged: {e}"))?;
            RootCertStore::empty()
                .add(cert.clone())
                .map_err(|e| format!("certificate {} in it is wrong: {e}", all.len() + 1))?;
            all.push(cert);
        }
        if all.is_empty() {
            return Err("there is no certificate in it".into());
        }
        Ok(Trust(all))
    }

    /// For the connections of `ureq`.
    pub fn tls(&self) -> TlsConfig {
        let roots = if self.0.is_empty() {
            RootCerts::WebPki
        } else {
            // It takes one list or the other, so this one has both.
            let usual = webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter();
            let own = usual.chain(&self.0);
            RootCerts::from(own.map(|c| Certificate::from_der(c).to_owned()))
        };
        TlsConfig::builder().root_certs(roots).build()
    }

    /// For the connections to databases.
    pub fn roots(&self) -> RootCertStore {
        let mut roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        roots.add_parsable_certificates(self.0.iter().cloned());
        roots
    }
}

/// What is wrong with the certificate, if that is why there is no connection.
pub fn refused(e: &ureq::Error) -> Option<&'static str> {
    let e = match e {
        ureq::Error::Rustls(e) => e,
        // This is how it comes back from under the connection.
        ureq::Error::Io(e) => e.get_ref()?.downcast_ref()?,
        _ => return None,
    };
    let rustls::Error::InvalidCertificate(why) = e else {
        return None;
    };
    Some(match why {
        CertificateError::UnknownIssuer => {
            "comes from an authority that is not trusted here. If it is your own, name the file with the certificate of the authority in config.yaml: `certificates: company.pem`"
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            "is for another host"
        }
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => "has expired",
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            "is not valid yet"
        }
        _ => "is wrong",
    })
}
