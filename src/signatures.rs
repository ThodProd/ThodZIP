use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

#[derive(Deserialize, Serialize)]
struct Manifest {
    schema: u8,
    sha256: String,
    sha512: String,
    signature: String,
}

pub fn sign(private: &Path, destination: &Path, sha256: &str, sha512: &str) -> Result<()> {
    let mut manifest = Manifest {
        schema: 1,
        sha256: sha256.to_owned(),
        sha512: sha512.to_owned(),
        signature: String::new(),
    };
    let key = Zeroizing::new(read_key(private)?);
    let signing = SigningKey::from_bytes(&key);
    manifest.signature = hex::encode(signing.sign(&payload(&manifest)).to_bytes());
    let folder = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut output = tempfile::NamedTempFile::new_in(folder)?;
    let mut content = serde_json::to_vec_pretty(&manifest)?;
    content.push(b'\n');
    output.write_all(&content)?;
    output.as_file().sync_all()?;
    output.persist_noclobber(destination)?;
    Ok(())
}

pub fn verify(public: &Path, source: &Path, sha256: &str, sha512: &str) -> Result<()> {
    ensure!(source.metadata()?.len() <= 4096, "Манифест слишком велик");
    let manifest: Manifest = serde_json::from_slice(&fs::read(source)?)?;
    ensure!(manifest.schema == 1, "Версия манифеста не поддерживается");
    ensure!(
        manifest.sha256 == sha256 && manifest.sha512 == sha512,
        "Контрольные суммы архива не совпадают с манифестом"
    );
    let key = VerifyingKey::from_bytes(&read_key(public)?)?;
    let signed = Signature::from_slice(&hex::decode(&manifest.signature)?)?;
    key.verify_strict(&payload(&manifest), &signed)
        .context("Подпись не соответствует доверенному открытому ключу")
}

fn payload(manifest: &Manifest) -> Vec<u8> {
    format!(
        "ThodZIP archive manifest v1\nSHA-256 {}\nSHA-512 {}\n",
        manifest.sha256, manifest.sha512
    )
    .into_bytes()
}

fn read_key(path: &Path) -> Result<[u8; 32]> {
    ensure!(
        path.metadata()?.len() <= 128,
        "Ожидается ключ Ed25519 длиной 32 байта в шестнадцатеричной форме"
    );
    let text = Zeroizing::new(fs::read_to_string(path)?);
    let mut key = [0; 32];
    hex::decode_to_slice(text.trim(), &mut key).context("Некорректный ключ Ed25519")?;
    Ok(key)
}
