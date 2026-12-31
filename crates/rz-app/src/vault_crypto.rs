//! End-to-end encrypted password vault envelope (`.rzvault`) and deterministic bidirectional merge.
//!
//! Format `RZV1` (binary):
//! - `0..4`   : magic `b"RZV1"`
//! - `4..6`   : version `1u16` (big-endian)
//! - `6..8`   : flags `0u16` (big-endian, reserved)
//! - `8..12`  : PBKDF2-HMAC-SHA256 iteration count `u32` (big-endian)
//! - `12..44` : 32-byte random salt
//! - `44..60` : 16-byte random IV
//! - `60..N`  : AES-256-CBC (PKCS#7) ciphertext of JSON [`VaultSnapshot`]
//! - `N..N+32`: HMAC-SHA256 over bytes `0..N` (Encrypt-then-MAC)
//!
//! The MAC is verified in constant time before decryption ever begins, preventing
//! padding-oracle attacks. All key material and plaintext buffers are zeroized on drop.

use crate::passwords::{
    is_valid_fingerprint, validate_label, SecretStore, VaultMeta, MAX_FINGERPRINTS_PER_ENTRY,
    MAX_TOMBSTONES,
};
use aes::Aes256;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use hmac::{Hmac, KeyInit, Mac};
use pbkdf2::pbkdf2_hmac_array;
use rz_core::{Error, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::Sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

type Aes256CbcEnc = cbc::Encryptor<Aes256>;
type Aes256CbcDec = cbc::Decryptor<Aes256>;
type HmacSha256 = Hmac<Sha256>;

const MAGIC: &[u8; 4] = b"RZV1";
const FORMAT_VERSION: u16 = 1;
const SNAPSHOT_VERSION: u32 = 1;
const HEADER_LEN: usize = 4 + 2 + 2 + 4 + 32 + 16;
const MAC_LEN: usize = 32;
const BLOCK_LEN: usize = 16;
const ENC_KEY_DOMAIN: &[u8] = b"RustZIP-Vault-v1-Enc";
const MAC_KEY_DOMAIN: &[u8] = b"RustZIP-Vault-v1-Mac";

/// Default PBKDF2-HMAC-SHA256 work factor (OWASP recommended baseline).
pub const DEFAULT_KDF_ITERATIONS: u32 = 600_000;
/// Minimum PBKDF2 iterations accepted when opening untrusted vault files.
pub const MIN_KDF_ITERATIONS: u32 = 100_000;
/// Maximum PBKDF2 iterations accepted so a crafted file cannot stall CPU.
pub const MAX_KDF_ITERATIONS: u32 = 5_000_000;
/// Maximum encrypted vault envelope size accepted from disk or remote storage (4 MiB).
pub const MAX_VAULT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of password entries accepted inside one vault snapshot.
pub const MAX_VAULT_ENTRIES: usize = 4_096;
/// Maximum accepted sync/export passphrase length in UTF-8 bytes.
pub const MAX_PASSPHRASE_BYTES: usize = 1_024;

/// Password string wrapper that is zeroized on drop and always redacted in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct VaultSecret(Zeroizing<String>);

impl VaultSecret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for VaultSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Serialize for VaultSecret {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0.as_str())
    }
}

impl<'de> Deserialize<'de> for VaultSecret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::new(raw))
    }
}

/// One password entry stored inside an encrypted [`VaultSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultRecord {
    pub label: String,
    pub secret: VaultSecret,
    #[serde(default)]
    pub fingerprints: Vec<String>,
    #[serde(default)]
    pub updated_at: i64,
}

/// Decrypted password book snapshot used for `.rzvault` import/export and cloud sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSnapshot {
    pub version: u32,
    #[serde(default)]
    pub exported_at: i64,
    #[serde(default)]
    pub entries: Vec<VaultRecord>,
    #[serde(default)]
    pub tombstones: BTreeMap<String, i64>,
}

impl Default for VaultSnapshot {
    fn default() -> Self {
        Self {
            version: SNAPSHOT_VERSION,
            exported_at: 0,
            entries: Vec::new(),
            tombstones: BTreeMap::new(),
        }
    }
}

impl VaultSnapshot {
    /// Returns true when the snapshot holds neither live entries nor deletion tombstones.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.tombstones.is_empty()
    }

    /// Normalizes ordering, deduplicates labels/fingerprints, and rejects malformed data.
    pub fn validated(self) -> Result<Self> {
        if self.version != SNAPSHOT_VERSION {
            return Err(Error::Unsupported(format!(
                "unsupported vault snapshot version {}",
                self.version
            )));
        }
        if self.entries.len() > MAX_VAULT_ENTRIES {
            return Err(Error::LimitExceeded(
                "vault exceeds maximum entry count".into(),
            ));
        }
        if self.tombstones.len() > MAX_TOMBSTONES {
            return Err(Error::LimitExceeded(
                "vault exceeds maximum tombstone count".into(),
            ));
        }

        let mut deduped: BTreeMap<String, VaultRecord> = BTreeMap::new();
        for mut record in self.entries {
            if !validate_label(&record.label) || record.secret.as_str().is_empty() {
                return Err(Error::Corrupt("invalid password entry in vault".into()));
            }
            let mut fps = Vec::new();
            for fp in record.fingerprints.drain(..) {
                if is_valid_fingerprint(&fp) && !fps.contains(&fp) {
                    fps.push(fp);
                    if fps.len() >= MAX_FINGERPRINTS_PER_ENTRY {
                        break;
                    }
                }
            }
            record.fingerprints = fps;
            match deduped.get(&record.label) {
                Some(existing) if existing.updated_at > record.updated_at => {}
                _ => {
                    deduped.insert(record.label.clone(), record);
                }
            }
        }

        let mut tombstones = BTreeMap::new();
        for (label, ts) in self.tombstones {
            if !validate_label(&label) {
                return Err(Error::Corrupt("invalid tombstone label in vault".into()));
            }
            if !deduped.contains_key(&label) {
                tombstones.insert(label, ts);
            }
        }

        Ok(Self {
            version: SNAPSHOT_VERSION,
            exported_at: self.exported_at,
            entries: deduped.into_values().collect(),
            tombstones,
        })
    }

    fn content_eq(&self, other: &Self) -> bool {
        self.version == other.version
            && self.entries == other.entries
            && self.tombstones == other.tombstones
    }
}

/// Summary of merging two snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeResult {
    pub merged: VaultSnapshot,
    pub local_changed: bool,
    pub remote_changed: bool,
    pub added_locally: usize,
    pub updated_locally: usize,
    pub removed_locally: usize,
}

/// Summary returned after importing a vault file into the local store.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportReport {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub total_entries: usize,
}

fn validate_passphrase(passphrase: &str) -> Result<()> {
    if passphrase.is_empty() || passphrase.len() > MAX_PASSPHRASE_BYTES {
        return Err(Error::Password);
    }
    Ok(())
}

fn derive_subkey(master: &[u8; 32], domain: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let mut mac =
        HmacSha256::new_from_slice(master).map_err(|_| Error::Corrupt("invalid kdf key".into()))?;
    mac.update(domain);
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&mac.finalize().into_bytes());
    Ok(out)
}

fn compute_mac(mac_key: &[u8; 32], data: &[u8]) -> Result<[u8; MAC_LEN]> {
    let mut mac = HmacSha256::new_from_slice(mac_key)
        .map_err(|_| Error::Corrupt("invalid mac key".into()))?;
    mac.update(data);
    let mut tag = [0u8; MAC_LEN];
    tag.copy_from_slice(&mac.finalize().into_bytes());
    Ok(tag)
}

/// Encrypts `snapshot` into a self-contained authenticated `.rzvault` binary envelope.
pub fn seal_vault(snapshot: &VaultSnapshot, passphrase: &str) -> Result<Vec<u8>> {
    seal_vault_with_iterations(snapshot, passphrase, DEFAULT_KDF_ITERATIONS)
}

/// Internal helper that allows tests to exercise encryption with lower PBKDF2 rounds.
pub(crate) fn seal_vault_with_iterations(
    snapshot: &VaultSnapshot,
    passphrase: &str,
    iterations: u32,
) -> Result<Vec<u8>> {
    validate_passphrase(passphrase)?;
    if iterations == 0 || iterations > MAX_KDF_ITERATIONS {
        return Err(Error::Unsupported("invalid KDF iteration count".into()));
    }
    let canonical = snapshot.clone().validated()?;
    let plaintext =
        Zeroizing::new(serde_json::to_vec(&canonical).map_err(|e| Error::Corrupt(e.to_string()))?);
    // Reserve space for header + PKCS#7 padding (up to 16 bytes) + MAC tag.
    if plaintext.len() + HEADER_LEN + BLOCK_LEN + MAC_LEN > MAX_VAULT_BYTES {
        return Err(Error::LimitExceeded(
            "encrypted vault exceeds maximum allowed size".into(),
        ));
    }

    let mut salt = [0u8; 32];
    let mut iv = [0u8; 16];
    getrandom::fill(&mut salt)
        .map_err(|e| Error::Io(std::io::Error::other(format!("csprng failed: {e}"))))?;
    getrandom::fill(&mut iv)
        .map_err(|e| Error::Io(std::io::Error::other(format!("csprng failed: {e}"))))?;

    let master_key = Zeroizing::new(pbkdf2_hmac_array::<Sha256, 32>(
        passphrase.as_bytes(),
        &salt,
        iterations,
    ));
    let enc_key = derive_subkey(&master_key, ENC_KEY_DOMAIN)?;
    let mac_key = derive_subkey(&master_key, MAC_KEY_DOMAIN)?;

    let ciphertext =
        Aes256CbcEnc::new((&*enc_key).into(), (&iv).into()).encrypt_padded_vec::<Pkcs7>(&plaintext);

    let total_len = HEADER_LEN + ciphertext.len() + MAC_LEN;
    if total_len > MAX_VAULT_BYTES {
        return Err(Error::LimitExceeded(
            "encrypted vault exceeds maximum allowed size".into(),
        ));
    }

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&iterations.to_be_bytes());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&iv);
    out.extend_from_slice(&ciphertext);
    let tag = compute_mac(&mac_key, &out)?;
    out.extend_from_slice(&tag);
    Ok(out)
}

/// Verifies and decrypts a `.rzvault` binary envelope using `passphrase`.
pub fn open_vault(bytes: &[u8], passphrase: &str) -> Result<VaultSnapshot> {
    open_vault_with_min_iterations(bytes, passphrase, MIN_KDF_ITERATIONS)
}

pub(crate) fn open_vault_with_min_iterations(
    bytes: &[u8],
    passphrase: &str,
    min_iterations: u32,
) -> Result<VaultSnapshot> {
    validate_passphrase(passphrase)?;
    if bytes.len() > MAX_VAULT_BYTES {
        return Err(Error::LimitExceeded(
            "encrypted vault exceeds maximum allowed size".into(),
        ));
    }
    if bytes.len() < HEADER_LEN + BLOCK_LEN + MAC_LEN {
        return Err(Error::Corrupt("encrypted vault is truncated".into()));
    }
    if &bytes[..4] != MAGIC {
        return Err(Error::Corrupt("not a RustZIP encrypted vault".into()));
    }
    let version = u16::from_be_bytes([bytes[4], bytes[5]]);
    if version != FORMAT_VERSION {
        return Err(Error::Unsupported(format!(
            "unsupported encrypted vault version {version}"
        )));
    }
    let flags = u16::from_be_bytes([bytes[6], bytes[7]]);
    if flags != 0 {
        return Err(Error::Unsupported(
            "unsupported encrypted vault flags".into(),
        ));
    }
    let iterations = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if iterations < min_iterations || iterations > MAX_KDF_ITERATIONS {
        return Err(Error::Corrupt(
            "encrypted vault KDF parameters out of allowed range".into(),
        ));
    }
    let salt = &bytes[12..44];
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&bytes[44..60]);
    let tag_offset = bytes.len() - MAC_LEN;
    let ciphertext = &bytes[HEADER_LEN..tag_offset];
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(BLOCK_LEN) {
        return Err(Error::Corrupt(
            "encrypted vault ciphertext has invalid block alignment".into(),
        ));
    }

    let master_key = Zeroizing::new(pbkdf2_hmac_array::<Sha256, 32>(
        passphrase.as_bytes(),
        salt,
        iterations,
    ));
    let enc_key = derive_subkey(&master_key, ENC_KEY_DOMAIN)?;
    let mac_key = derive_subkey(&master_key, MAC_KEY_DOMAIN)?;

    let expected_tag = compute_mac(&mac_key, &bytes[..tag_offset])?;
    if !bool::from(expected_tag.ct_eq(&bytes[tag_offset..])) {
        return Err(Error::Password);
    }

    let plaintext = Zeroizing::new(
        Aes256CbcDec::new((&*enc_key).into(), (&iv).into())
            .decrypt_padded_vec::<Pkcs7>(ciphertext)
            .map_err(|_| Error::Corrupt("encrypted vault padding is damaged".into()))?,
    );
    let snapshot: VaultSnapshot = serde_json::from_slice(&plaintext)
        .map_err(|_| Error::Corrupt("encrypted vault payload is damaged".into()))?;
    snapshot.validated()
}

/// Deterministically merges `local` and `remote` snapshots using per-entry timestamps
/// and deletion tombstones, unioning fingerprints when both sides share the same password.
pub fn merge_snapshots(
    local: &VaultSnapshot,
    remote: &VaultSnapshot,
    now: i64,
) -> Result<MergeResult> {
    let local = local.clone().validated()?;
    let remote = remote.clone().validated()?;

    let local_entries: BTreeMap<&str, &VaultRecord> = local
        .entries
        .iter()
        .map(|entry| (entry.label.as_str(), entry))
        .collect();
    let remote_entries: BTreeMap<&str, &VaultRecord> = remote
        .entries
        .iter()
        .map(|entry| (entry.label.as_str(), entry))
        .collect();

    let mut all_labels = BTreeSet::new();
    all_labels.extend(local_entries.keys().copied());
    all_labels.extend(remote_entries.keys().copied());
    all_labels.extend(local.tombstones.keys().map(String::as_str));
    all_labels.extend(remote.tombstones.keys().map(String::as_str));

    let mut merged_entries = Vec::new();
    let mut merged_tombstones = BTreeMap::new();
    let mut added_locally = 0usize;
    let mut updated_locally = 0usize;
    let mut removed_locally = 0usize;

    for label in all_labels {
        let local_live = local_entries.get(label).copied();
        let remote_live = remote_entries.get(label).copied();
        let del_ts = match (local.tombstones.get(label), remote.tombstones.get(label)) {
            (Some(&l), Some(&r)) => Some(l.max(r)),
            (Some(&l), None) => Some(l),
            (None, Some(&r)) => Some(r),
            (None, None) => None,
        };

        let winning_live: Option<VaultRecord> = match (local_live, remote_live) {
            (Some(l), Some(r)) if l.secret == r.secret => {
                // Keep the newer side's fingerprint priority, then union unseen fingerprints.
                let (primary, secondary) = if r.updated_at > l.updated_at {
                    (r, l)
                } else {
                    (l, r)
                };
                let mut fingerprints = primary.fingerprints.clone();
                for fp in &secondary.fingerprints {
                    if !fingerprints.contains(fp) && fingerprints.len() < MAX_FINGERPRINTS_PER_ENTRY
                    {
                        fingerprints.push(fp.clone());
                    }
                }
                Some(VaultRecord {
                    label: label.to_string(),
                    secret: primary.secret.clone(),
                    fingerprints,
                    updated_at: l.updated_at.max(r.updated_at),
                })
            }
            (Some(l), Some(r)) => {
                if r.updated_at > l.updated_at {
                    Some(r.clone())
                } else {
                    Some(l.clone())
                }
            }
            (Some(l), None) => Some(l.clone()),
            (None, Some(r)) => Some(r.clone()),
            (None, None) => None,
        };

        match winning_live {
            Some(live) if del_ts.is_some_and(|deleted_at| deleted_at > live.updated_at) => {
                if local_live.is_some() {
                    removed_locally += 1;
                }
                if let Some(deleted_at) = del_ts {
                    merged_tombstones.insert(label.to_string(), deleted_at);
                }
            }
            Some(live) => {
                match local_live {
                    None => added_locally += 1,
                    Some(prev) if prev != &live => updated_locally += 1,
                    Some(_) => {}
                }
                merged_entries.push(live);
            }
            None => {
                if let Some(deleted_at) = del_ts {
                    merged_tombstones.insert(label.to_string(), deleted_at);
                }
            }
        }
    }

    if merged_entries.len() > MAX_VAULT_ENTRIES {
        return Err(Error::LimitExceeded(
            "merged vault exceeds maximum entry count".into(),
        ));
    }
    if merged_tombstones.len() > MAX_TOMBSTONES {
        let mut by_age: Vec<(i64, String)> = merged_tombstones
            .iter()
            .map(|(label, &ts)| (ts, label.clone()))
            .collect();
        by_age.sort();
        let drop_count = merged_tombstones.len().saturating_sub(MAX_TOMBSTONES);
        for (_, label) in by_age.into_iter().take(drop_count) {
            merged_tombstones.remove(&label);
        }
    }

    let merged = VaultSnapshot {
        version: SNAPSHOT_VERSION,
        exported_at: now,
        entries: merged_entries,
        tombstones: merged_tombstones,
    };
    let local_changed = !local.content_eq(&merged);
    let remote_changed = !remote.content_eq(&merged);
    Ok(MergeResult {
        merged,
        local_changed,
        remote_changed,
        added_locally,
        updated_locally,
        removed_locally,
    })
}

/// Builds a [`VaultSnapshot`] from the local [`SecretStore`] and [`VaultMeta`].
pub fn export_snapshot(
    store: &dyn SecretStore,
    meta: &VaultMeta,
    now: i64,
) -> Result<VaultSnapshot> {
    let mut entries = Vec::new();
    let mut labels = store.try_labels()?;
    labels.sort();
    labels.dedup();
    for label in labels {
        if !validate_label(&label) {
            continue;
        }
        if let Some(secret) = store.try_get(&label)? {
            if secret.is_empty() {
                continue;
            }
            let entry_meta = meta.entries.get(&label);
            entries.push(VaultRecord {
                label,
                secret: VaultSecret::new(secret),
                fingerprints: entry_meta
                    .map(|m| m.fingerprints.clone())
                    .unwrap_or_default(),
                updated_at: entry_meta.map_or(0, |m| m.updated_at),
            });
        }
    }
    let live_labels: BTreeSet<&str> = entries.iter().map(|e| e.label.as_str()).collect();
    let tombstones = meta
        .tombstones
        .iter()
        .filter(|(label, _)| validate_label(label) && !live_labels.contains(label.as_str()))
        .map(|(label, &ts)| (label.clone(), ts))
        .collect();
    VaultSnapshot {
        version: SNAPSHOT_VERSION,
        exported_at: now,
        entries,
        tombstones,
    }
    .validated()
}

/// Applies `snapshot` into the local [`SecretStore`] and [`VaultMeta`].
pub fn apply_snapshot(
    store: &dyn SecretStore,
    meta: &mut VaultMeta,
    snapshot: &VaultSnapshot,
) -> Result<()> {
    let snapshot = snapshot.clone().validated()?;
    let target_labels: BTreeSet<&str> = snapshot.entries.iter().map(|e| e.label.as_str()).collect();

    for existing_label in store.try_labels()? {
        if validate_label(&existing_label) && !target_labels.contains(existing_label.as_str()) {
            store.delete(&existing_label)?;
        }
    }

    let mut new_entries = BTreeMap::new();
    for record in &snapshot.entries {
        let needs_write = match store.try_get(&record.label)?.map(Zeroizing::new) {
            Some(current) => current.as_str() != record.secret.as_str(),
            None => true,
        };
        if needs_write {
            store.set(&record.label, record.secret.as_str())?;
        }
        new_entries.insert(
            record.label.clone(),
            crate::passwords::EntryMeta {
                fingerprints: record.fingerprints.clone(),
                updated_at: record.updated_at,
            },
        );
    }

    meta.entries = new_entries;
    meta.tombstones = snapshot.tombstones;
    Ok(())
}

/// Exports the local password vault to an encrypted `.rzvault` file atomically.
pub fn export_vault_file(
    path: &Path,
    store: &dyn SecretStore,
    meta: &VaultMeta,
    passphrase: &str,
    now: i64,
) -> Result<usize> {
    let snapshot = export_snapshot(store, meta, now)?;
    let count = snapshot.entries.len();
    let sealed = seal_vault(&snapshot, passphrase)?;
    write_vault_bytes_atomic(path, &sealed)?;
    Ok(count)
}

/// Imports an encrypted `.rzvault` file and merges it into the local store and metadata.
pub fn import_vault_file(
    path: &Path,
    store: &dyn SecretStore,
    meta: &mut VaultMeta,
    passphrase: &str,
    now: i64,
) -> Result<ImportReport> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(Error::Unsupported(
            "vault import requires a regular file".into(),
        ));
    }
    if metadata.len() > MAX_VAULT_BYTES as u64 {
        return Err(Error::LimitExceeded(
            "encrypted vault exceeds maximum allowed size".into(),
        ));
    }
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take((MAX_VAULT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_VAULT_BYTES {
        return Err(Error::LimitExceeded(
            "encrypted vault exceeds maximum allowed size".into(),
        ));
    }
    let remote = open_vault(&bytes, passphrase)?;
    let local = export_snapshot(store, meta, now)?;
    let result = merge_snapshots(&local, &remote, now)?;
    if result.local_changed {
        apply_snapshot(store, meta, &result.merged)?;
    }
    Ok(ImportReport {
        added: result.added_locally,
        updated: result.updated_locally,
        removed: result.removed_locally,
        total_entries: result.merged.entries.len(),
    })
}

fn write_vault_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("vault.rzvault"));
    tmp_name.push(format!(".rz-{}-{seq}.tmp", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Io(error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passwords::{remember_archive_password, MemoryStore};

    fn sample_fp(ch: char) -> String {
        format!("v1:b3s:4096:{}", ch.to_string().repeat(64))
    }

    #[test]
    fn seal_and_open_roundtrip_and_redacts_debug() {
        let mut snap = VaultSnapshot {
            version: 1,
            exported_at: 1_700_000_000,
            entries: vec![VaultRecord {
                label: "secret.7z".into(),
                secret: VaultSecret::new("super-secret-pw"),
                fingerprints: vec![sample_fp('a')],
                updated_at: 1_700_000_000,
            }],
            tombstones: BTreeMap::from([("deleted.zip".into(), 1_699_000_000)]),
        };
        let debug_text = format!("{snap:?}");
        assert!(!debug_text.contains("super-secret-pw"));
        assert!(debug_text.contains("<redacted>"));

        let sealed = seal_vault_with_iterations(&snap, "master-passphrase", 1_000).unwrap();
        assert!(!sealed.windows(15).any(|w| w == b"super-secret-pw"));
        assert!(!sealed.windows(9).any(|w| w == b"secret.7z"));

        let opened = open_vault_with_min_iterations(&sealed, "master-passphrase", 1_000).unwrap();
        snap.exported_at = opened.exported_at;
        assert_eq!(opened, snap);

        // Wrong passphrase returns Error::Password.
        assert!(matches!(
            open_vault_with_min_iterations(&sealed, "wrong-pass", 1_000),
            Err(Error::Password)
        ));

        // Flipping any byte in header, ciphertext, or MAC tag is caught before decryption.
        for pos in [0, 5, 15, 50, HEADER_LEN + 2, sealed.len() - 1] {
            let mut tampered = sealed.clone();
            tampered[pos] ^= 0x01;
            let err =
                open_vault_with_min_iterations(&tampered, "master-passphrase", 1_000).unwrap_err();
            assert!(
                matches!(
                    err,
                    Error::Password | Error::Corrupt(_) | Error::Unsupported(_)
                ),
                "pos {pos} produced unexpected {err:?}"
            );
        }
    }

    #[test]
    fn default_kdf_parameters_reject_downgrade_and_corrupt_envelopes() {
        let snap = VaultSnapshot {
            version: 1,
            exported_at: 100,
            entries: vec![VaultRecord {
                label: "a.zip".into(),
                secret: VaultSecret::new("p1"),
                fingerprints: vec![],
                updated_at: 100,
            }],
            tombstones: BTreeMap::new(),
        };
        // Low-iteration envelope must be rejected by production open_vault (MIN_KDF_ITERATIONS).
        let weak = seal_vault_with_iterations(&snap, "pass", 1_000).unwrap();
        assert!(matches!(open_vault(&weak, "pass"), Err(Error::Corrupt(_))));

        // Truncated / bad magic / non-zero flags / empty passphrase.
        assert!(matches!(
            open_vault(b"short", "pass"),
            Err(Error::Corrupt(_))
        ));
        assert!(matches!(seal_vault(&snap, ""), Err(Error::Password)));
        let mut bad_flags = weak.clone();
        bad_flags[7] = 1;
        assert!(matches!(
            open_vault_with_min_iterations(&bad_flags, "pass", 1_000),
            Err(Error::Unsupported(_))
        ));

        // Real production default rounds (600,000) round-trip cleanly.
        let strong = seal_vault(&snap, "strong-passphrase").unwrap();
        let recovered = open_vault(&strong, "strong-passphrase").unwrap();
        assert_eq!(recovered, snap);
    }

    #[test]
    fn merge_unions_fingerprints_resolves_lww_and_respects_tombstones() {
        let fp1 = sample_fp('1');
        let fp2 = sample_fp('2');
        let local = VaultSnapshot {
            version: 1,
            exported_at: 200,
            entries: vec![
                VaultRecord {
                    label: "shared.zip".into(),
                    secret: VaultSecret::new("same-pw"),
                    fingerprints: vec![fp1.clone()],
                    updated_at: 100,
                },
                VaultRecord {
                    label: "conflict.7z".into(),
                    secret: VaultSecret::new("old-pw"),
                    fingerprints: vec![],
                    updated_at: 100,
                },
                VaultRecord {
                    label: "removed-remotely.zip".into(),
                    secret: VaultSecret::new("bye"),
                    fingerprints: vec![],
                    updated_at: 100,
                },
                VaultRecord {
                    label: "readded-locally.zip".into(),
                    secret: VaultSecret::new("back"),
                    fingerprints: vec![],
                    updated_at: 250,
                },
            ],
            tombstones: BTreeMap::new(),
        };
        let remote = VaultSnapshot {
            version: 1,
            exported_at: 220,
            entries: vec![
                VaultRecord {
                    label: "shared.zip".into(),
                    secret: VaultSecret::new("same-pw"),
                    fingerprints: vec![fp2.clone()],
                    updated_at: 120,
                },
                VaultRecord {
                    label: "conflict.7z".into(),
                    secret: VaultSecret::new("new-pw"),
                    fingerprints: vec![fp1.clone()],
                    updated_at: 150,
                },
                VaultRecord {
                    label: "remote-only.rar".into(),
                    secret: VaultSecret::new("only-remote"),
                    fingerprints: vec![fp2.clone()],
                    updated_at: 180,
                },
            ],
            tombstones: BTreeMap::from([
                ("removed-remotely.zip".into(), 200),
                ("readded-locally.zip".into(), 190),
            ]),
        };

        let res = merge_snapshots(&local, &remote, 300).unwrap();
        assert!(res.local_changed);
        assert!(res.remote_changed);
        assert_eq!(res.added_locally, 1);
        assert_eq!(res.updated_locally, 2);
        assert_eq!(res.removed_locally, 1);

        let by_label: BTreeMap<_, _> = res
            .merged
            .entries
            .iter()
            .map(|e| (e.label.as_str(), e))
            .collect();
        assert_eq!(
            by_label["shared.zip"].fingerprints,
            vec![fp2.clone(), fp1.clone()]
        );
        assert_eq!(by_label["conflict.7z"].secret.as_str(), "new-pw");
        assert!(!by_label.contains_key("removed-remotely.zip"));
        assert_eq!(
            res.merged.tombstones.get("removed-remotely.zip"),
            Some(&200)
        );
        assert_eq!(by_label["readded-locally.zip"].secret.as_str(), "back");
        assert!(!res.merged.tombstones.contains_key("readded-locally.zip"));
        assert_eq!(by_label["remote-only.rar"].secret.as_str(), "only-remote");

        // Merging the converged snapshot with itself must be strictly idempotent.
        let again = merge_snapshots(&res.merged, &res.merged, 350).unwrap();
        assert!(!again.local_changed);
        assert!(!again.remote_changed);
    }

    #[test]
    fn export_and_import_vault_file_roundtrip_merges_into_target_store() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("backup.rzvault");
        let fp = sample_fp('f');

        let store_a = MemoryStore::default();
        let mut meta_a = VaultMeta::default();
        remember_archive_password(&store_a, &mut meta_a, "alpha.zip", Some(&fp), "pw-a", 100)
            .unwrap();
        let exported = export_vault_file(&file, &store_a, &meta_a, "sync-pass", 100).unwrap();
        assert_eq!(exported, 1);

        let store_b = MemoryStore::default();
        let mut meta_b = VaultMeta::default();
        remember_archive_password(&store_b, &mut meta_b, "beta.7z", None, "pw-b", 110).unwrap();

        let report = import_vault_file(&file, &store_b, &mut meta_b, "sync-pass", 120).unwrap();
        assert_eq!(report.added, 1);
        assert_eq!(report.total_entries, 2);
        assert_eq!(store_b.get("alpha.zip").as_deref(), Some("pw-a"));
        assert_eq!(store_b.get("beta.7z").as_deref(), Some("pw-b"));
        assert_eq!(meta_b.labels_for_fingerprint(&fp), vec!["alpha.zip"]);
    }

    #[test]
    fn snapshot_validation_and_envelope_limits_reject_crafted_inputs() {
        // Unsupported snapshot version.
        let bad_ver = VaultSnapshot {
            version: 99,
            ..VaultSnapshot::default()
        };
        assert!(matches!(bad_ver.validated(), Err(Error::Unsupported(_))));

        // Invalid label or empty secret inside snapshot.
        let bad_entry = VaultSnapshot {
            version: 1,
            exported_at: 0,
            entries: vec![VaultRecord {
                label: "bad/label".into(),
                secret: VaultSecret::new("x"),
                fingerprints: vec![],
                updated_at: 1,
            }],
            tombstones: BTreeMap::new(),
        };
        assert!(matches!(bad_entry.validated(), Err(Error::Corrupt(_))));

        let empty_secret = VaultSnapshot {
            version: 1,
            exported_at: 0,
            entries: vec![VaultRecord {
                label: "ok.zip".into(),
                secret: VaultSecret::new(""),
                fingerprints: vec![],
                updated_at: 1,
            }],
            tombstones: BTreeMap::new(),
        };
        assert!(matches!(empty_secret.validated(), Err(Error::Corrupt(_))));

        // Invalid tombstone label.
        let bad_tomb = VaultSnapshot {
            version: 1,
            exported_at: 0,
            entries: vec![],
            tombstones: BTreeMap::from([("__labels__".into(), 10)]),
        };
        assert!(matches!(bad_tomb.validated(), Err(Error::Corrupt(_))));

        // Too many entries.
        let too_many = VaultSnapshot {
            version: 1,
            exported_at: 0,
            entries: (0..=MAX_VAULT_ENTRIES)
                .map(|i| VaultRecord {
                    label: format!("e-{i}.zip"),
                    secret: VaultSecret::new("pw"),
                    fingerprints: vec![],
                    updated_at: 1,
                })
                .collect(),
            tombstones: BTreeMap::new(),
        };
        assert!(matches!(too_many.validated(), Err(Error::LimitExceeded(_))));

        // Over-long passphrase, bad iteration bounds, oversized blob, unaligned ciphertext, bad magic.
        let empty = VaultSnapshot::default();
        assert!(empty.is_empty());
        assert!(matches!(
            seal_vault_with_iterations(&empty, &"a".repeat(MAX_PASSPHRASE_BYTES + 1), 1_000),
            Err(Error::Password)
        ));
        assert!(matches!(
            seal_vault_with_iterations(&empty, "pass", 0),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            seal_vault_with_iterations(&empty, "pass", MAX_KDF_ITERATIONS + 1),
            Err(Error::Unsupported(_))
        ));

        let valid = seal_vault_with_iterations(&empty, "pass", 1_000).unwrap();
        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert!(matches!(
            open_vault_with_min_iterations(&bad_magic, "pass", 1_000),
            Err(Error::Corrupt(_))
        ));
        let mut bad_version = valid.clone();
        bad_version[5] = 2;
        assert!(matches!(
            open_vault_with_min_iterations(&bad_version, "pass", 1_000),
            Err(Error::Unsupported(_))
        ));
        let mut unaligned = valid.clone();
        unaligned.push(0);
        assert!(matches!(
            open_vault_with_min_iterations(&unaligned, "pass", 1_000),
            Err(Error::Corrupt(_))
        ));
        let huge = vec![0u8; MAX_VAULT_BYTES + 1];
        assert!(matches!(
            open_vault_with_min_iterations(&huge, "pass", 1_000),
            Err(Error::LimitExceeded(_))
        ));

        // Directory and oversized file rejected on import.
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let mut meta = VaultMeta::default();
        assert!(matches!(
            import_vault_file(dir.path(), &store, &mut meta, "pass", 1),
            Err(Error::Unsupported(_))
        ));
        let big_file = dir.path().join("huge.rzvault");
        std::fs::write(&big_file, vec![0u8; MAX_VAULT_BYTES + 1]).unwrap();
        assert!(matches!(
            import_vault_file(&big_file, &store, &mut meta, "pass", 1),
            Err(Error::LimitExceeded(_))
        ));
    }
}
