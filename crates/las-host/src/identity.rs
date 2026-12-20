//! Public certificate on disk; private key exclusively in the OS credential store.
use rcgen::{CertificateParams, KeyPair};
use serde::{Deserialize, Serialize};
use std::{fs::OpenOptions, io::Write, path::Path};
use uuid::Uuid;

pub struct Identity {
    pub certificate: String,
    pub private_key: String,
}
#[derive(Serialize, Deserialize)]
struct PublicIdentity {
    key_id: Uuid,
    names: Vec<String>,
    certificate: String,
}

pub fn generate(names: Vec<String>) -> Result<Identity, &'static str> {
    if names.is_empty() || names.len() > 8 || names.iter().any(|n| n.len() > 253 || n.is_empty()) {
        return Err("INVALID_TLS_NAMES");
    }
    let key_pair = KeyPair::generate().map_err(|_| "TLS_GENERATION_FAILED")?;
    let mut params = CertificateParams::new(names).map_err(|_| "TLS_GENERATION_FAILED")?;
    params.not_before = time::OffsetDateTime::now_utc() - time::Duration::minutes(5);
    params.not_after = time::OffsetDateTime::now_utc() + time::Duration::days(365);
    let cert = params
        .self_signed(&key_pair)
        .map_err(|_| "TLS_GENERATION_FAILED")?;
    Ok(Identity {
        certificate: cert.pem(),
        private_key: key_pair.serialize_pem(),
    })
}

pub fn load_or_create(directory: &Path, names: Vec<String>) -> Result<Identity, &'static str> {
    let path = directory.join("host-certificate.json");
    if path.exists() {
        let content = std::fs::read(&path).map_err(|_| "CERTIFICATE_READ_FAILED")?;
        let public: PublicIdentity =
            serde_json::from_slice(&content).map_err(|_| "CERTIFICATE_INVALID")?;
        if public.names != names {
            return Err("TLS_NAMES_CHANGED");
        }
        let entry = keyring::Entry::new("local-ai-studio-host", &public.key_id.to_string())
            .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")?;
        let private_key = entry
            .get_password()
            .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")?;
        return Ok(Identity {
            certificate: public.certificate,
            private_key,
        });
    }
    let identity = generate(names.clone())?;
    let key_id = Uuid::new_v4();
    let entry = keyring::Entry::new("local-ai-studio-host", &key_id.to_string())
        .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")?;
    entry
        .set_password(&identity.private_key)
        .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")?;
    let public = PublicIdentity {
        key_id,
        names,
        certificate: identity.certificate.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&public).map_err(|_| "CERTIFICATE_INVALID")?;
    let saved = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(&bytes)?;
        file.sync_all()
    })();
    if saved.is_err() {
        let _ = entry.delete_credential();
        return Err("CERTIFICATE_SAVE_FAILED");
    }
    Ok(identity)
}

/// Explicit owner-approved rotation only while host is stopped. Clients must re-trust.
pub fn rotate(directory: &Path, names: Vec<String>) -> Result<Identity, &'static str> {
    let path = directory.join("host-certificate.json");
    let previous: Option<PublicIdentity> = if path.exists() {
        Some(
            serde_json::from_slice(&std::fs::read(&path).map_err(|_| "CERTIFICATE_READ_FAILED")?)
                .map_err(|_| "CERTIFICATE_INVALID")?,
        )
    } else {
        None
    };
    let identity = generate(names.clone())?;
    let key_id = Uuid::new_v4();
    let entry = keyring::Entry::new("local-ai-studio-host", &key_id.to_string())
        .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")?;
    entry
        .set_password(&identity.private_key)
        .map_err(|_| "OS_SECRET_STORE_UNAVAILABLE")?;
    let bytes = serde_json::to_vec_pretty(&PublicIdentity {
        key_id,
        names,
        certificate: identity.certificate.clone(),
    })
    .map_err(|_| "CERTIFICATE_INVALID")?;
    let temporary = directory.join(format!("host-certificate-{key_id}.new"));
    let saved = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, &path)
    })();
    if saved.is_err() {
        let _ = entry.delete_credential();
        let _ = std::fs::remove_file(temporary);
        return Err("CERTIFICATE_SAVE_FAILED");
    }
    if let Some(previous) = previous {
        if let Ok(old) = keyring::Entry::new("local-ai-studio-host", &previous.key_id.to_string()) {
            let _ = old.delete_credential();
        }
    }
    Ok(identity)
}
