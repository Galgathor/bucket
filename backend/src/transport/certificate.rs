use crate::config::Config;
use openssl::{
    asn1::Asn1Time,
    bn::{BigNum, MsbOption},
    ec::{EcGroup, EcKey},
    hash::MessageDigest,
    nid::Nid,
    pkey::{PKey, Private},
    x509::{
        X509, X509Name,
        extension::{BasicConstraints, ExtendedKeyUsage, SubjectAlternativeName},
    },
};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use url::{Host, Url};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn issue(host: Host<&str>, key: &PKey<Private>, days: u32) -> Result<Vec<u8>> {
    let mut san = SubjectAlternativeName::new();
    match host {
        Host::Domain(name) => {
            san.dns(name);
        }
        Host::Ipv4(ip) => {
            san.ip(&ip.to_string());
        }
        Host::Ipv6(ip) => {
            san.ip(&ip.to_string());
        }
    }
    let mut name = X509Name::builder()?;
    name.append_entry_by_nid(Nid::COMMONNAME, "Bucket")?;
    let name = name.build();
    let mut cert = X509::builder()?;
    cert.set_version(2)?;
    let mut serial = BigNum::new()?;
    serial.rand(128, MsbOption::ONE, false)?;
    cert.set_serial_number(serial.to_asn1_integer()?.as_ref())?;
    cert.set_subject_name(&name)?;
    cert.set_issuer_name(&name)?;
    cert.set_pubkey(key)?;
    cert.set_not_before(Asn1Time::days_from_now(0)?.as_ref())?;
    cert.set_not_after(Asn1Time::days_from_now(days)?.as_ref())?;
    cert.append_extension(BasicConstraints::new().critical().build()?)?;
    cert.append_extension(ExtendedKeyUsage::new().server_auth().build()?)?;
    cert.append_extension(san.build(&cert.x509v3_context(None, None))?)?;
    cert.sign(key, MessageDigest::sha256())?;
    let mut pem = cert.build().to_pem()?;
    pem.extend(marker(&pem, &key.private_key_to_pem_pkcs8()?).as_bytes());
    Ok(pem)
}

fn stage(path: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

// Bind ownership to the exact pair, not the issuer or the fact it is self-signed.
// A PEM comment travels atomically with the certificate, including on renewal.
fn marker(cert: &[u8], key: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::new()
        .chain_update(cert)
        .chain_update(key)
        .finalize();
    format!("# Bucket managed v1 {hash:x}\n")
}

fn renew(cert: &Path, key: &Path, host: Host<&str>) -> Result<bool> {
    if cert.is_symlink() || key.is_symlink() {
        return Ok(false);
    }
    let bytes = fs::read(cert)?;
    let Some(index) = bytes.iter().rposition(|&b| b == b'#') else {
        return Ok(false);
    };
    let (pem, tag) = bytes.split_at(index);
    let secret = fs::read(key)?;
    if tag != marker(pem, &secret).as_bytes() {
        return Ok(false);
    }
    let old = X509::from_pem(pem)?;
    let matches = old.subject_alt_names().is_some_and(|names| {
        names.iter().any(|name| match host {
            Host::Domain(domain) => name.dnsname() == Some(domain),
            Host::Ipv4(ip) => name.ipaddress() == Some(ip.octets().as_slice()),
            Host::Ipv6(ip) => name.ipaddress() == Some(ip.octets().as_slice()),
        })
    });
    if matches && old.not_after() > Asn1Time::days_from_now(30)?.as_ref() {
        return Ok(false);
    }
    // Keep the key stable so only a single atomic rename is needed.
    let private = PKey::private_key_from_pem(&secret)?;
    let next = stage(cert, &issue(host, &private, 365)?)?;
    if fs::read(cert)? != bytes || fs::read(key)? != secret {
        return Ok(false);
    }
    next.persist(cert)?;
    tracing::info!("Renewed Bucket self-signed certificate");
    Ok(true)
}

pub(super) fn refresh(config: &Config) -> Result<bool> {
    let url = Url::parse(&config.public_url)?;
    renew(
        Path::new(&config.tls_cert),
        Path::new(&config.tls_key),
        url.host().ok_or("missing hostname")?,
    )
}

pub(super) fn prepare(config: &Config) -> Result<()> {
    let cert = Path::new(&config.tls_cert);
    let key = Path::new(&config.tls_key);
    if cert == key {
        return Err("TLS paths must be distinct".into());
    }
    match (cert.try_exists()?, key.try_exists()?) {
        (true, true) => return refresh(config).map(|_| ()),
        (false, false) => {}
        _ => {
            return Err(
                "Incomplete TLS pair: supply both files or remove both to generate them".into(),
            );
        }
    }
    let url = Url::parse(&config.public_url)?;
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
    let private = PKey::from_ec_key(EcKey::generate(&group)?)?;
    let pem = issue(url.host().ok_or("missing hostname")?, &private, 365)?;
    let staged = stage(cert, &pem)?;
    let saved = stage(key, &private.private_key_to_pem_pkcs8()?)?.persist_noclobber(key)?;
    if let Err(error) = staged.persist_noclobber(cert) {
        drop(saved);
        fs::remove_file(key)?;
        return Err(error.into());
    }
    tracing::info!("Generated Bucket self-signed certificate");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renews_before_expiry_without_rotating_key() {
        let dir = tempfile::tempdir().unwrap();
        let cert = dir.path().join("cert.pem");
        let key = dir.path().join("key.pem");
        let host = Host::Domain("bucket.example.org");
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        let private = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        let secret = private.private_key_to_pem_pkcs8().unwrap();
        fs::write(&key, &secret).unwrap();
        fs::write(&cert, issue(host.clone(), &private, 29).unwrap()).unwrap();
        assert!(renew(&cert, &key, host.clone()).unwrap());
        assert!(!renew(&cert, &key, host).unwrap());
        assert!(fs::read(&key).unwrap() == secret);
        let renewed = X509::from_pem(&fs::read(cert).unwrap()).unwrap();
        assert!(renewed.verify(&private).unwrap());
        assert!(renewed.not_after() > Asn1Time::days_from_now(364).unwrap().as_ref());
    }
}
