//! Passwords: a book of remembered passwords and a way to find which one opens an archive.
//!
//! Where passwords are stored is the platform's business (Keychain, Credential
//! Manager, Secret Service), so storage sits behind [`SecretStore`]. A store
//! backed by the system keychain belongs to the GUI layer.

use rz_core::{CancelToken, EntryKind, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

/// Size of each head/middle/tail sample read for fast archive fingerprinting.
pub const FINGERPRINT_SAMPLE_BYTES: usize = 64 * 1024;
/// Maximum number of content fingerprints retained per password-book label.
pub const MAX_FINGERPRINTS_PER_ENTRY: usize = 8;
/// Maximum number of deletion tombstones kept in local sync metadata.
pub const MAX_TOMBSTONES: usize = 1_000;
/// Reserved index key used by keychain backends; rejected as a user label.
pub const RESERVED_INDEX_LABEL: &str = "__labels__";
const FINGERPRINT_PREFIX: &str = "v1:b3s:";
const FINGERPRINT_DOMAIN: &[u8] = b"rz-archive-fp-v1\0";
const VAULT_META_VERSION: u32 = 1;

fn vault_meta_version() -> u32 {
    VAULT_META_VERSION
}

/// Validates a password-book label before writing it to the store or metadata.
pub fn validate_label(label: &str) -> bool {
    !label.is_empty()
        && label != RESERVED_INDEX_LABEL
        && label.len() <= 1024
        && !label.contains(['/', '\\'])
        && !label.chars().any(char::is_control)
}

/// Checks whether a fingerprint string matches the canonical `v1:b3s:<size>:<blake3_hex>` form.
pub fn is_valid_fingerprint(fingerprint: &str) -> bool {
    let Some(rest) = fingerprint.strip_prefix(FINGERPRINT_PREFIX) else {
        return false;
    };
    let Some((size_part, hex)) = rest.split_once(':') else {
        return false;
    };
    size_part.parse::<u64>().is_ok()
        && hex.len() == 64
        && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns the leading 8 lowercase hex characters of a valid fingerprint for display.
pub fn short_fingerprint(fingerprint: &str) -> Option<&str> {
    if !is_valid_fingerprint(fingerprint) {
        return None;
    }
    let hex = fingerprint.rsplit_once(':')?.1;
    hex.get(..8)
}

/// Computes a fast O(1) content fingerprint for an archive file.
///
/// Files up to 192 KiB are hashed in full; larger files hash their byte length plus
/// 64 KiB samples from the head, middle, and tail with BLAKE3 so multi-gigabyte
/// archives never stall opening.
pub fn archive_fingerprint(path: &Path) -> Result<String> {
    archive_fingerprint_with_cancel(path, &CancelToken::new())
}

/// Computes a fast content fingerprint while honouring cancellation.
pub fn archive_fingerprint_with_cancel(path: &Path, cancel: &CancelToken) -> Result<String> {
    cancel.check()?;
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(Error::Unsupported(
            "fingerprinting requires a regular file".into(),
        ));
    }
    let len = metadata.len();
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(FINGERPRINT_DOMAIN);
    hasher.update(&len.to_le_bytes());

    let full_threshold = (3 * FINGERPRINT_SAMPLE_BYTES) as u64;
    if len <= full_threshold {
        let mut buf = [0u8; 32 * 1024];
        loop {
            cancel.check()?;
            let read = file.read(&mut buf)?;
            if read == 0 {
                break;
            }
            hasher.update(&buf[..read]);
        }
    } else {
        let sample = FINGERPRINT_SAMPLE_BYTES as u64;
        let offsets = [0u64, (len - sample) / 2, len - sample];
        let mut buf = vec![0u8; FINGERPRINT_SAMPLE_BYTES];
        for offset in offsets {
            cancel.check()?;
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut buf)?;
            hasher.update(&buf);
        }
    }
    cancel.check()?;
    Ok(format!(
        "{FINGERPRINT_PREFIX}{len}:{}",
        hasher.finalize().to_hex()
    ))
}

/// Non-secret metadata associated with one password-book label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EntryMeta {
    #[serde(default)]
    pub fingerprints: Vec<String>,
    #[serde(default)]
    pub updated_at: i64,
}

/// Local non-secret metadata index for content fingerprints and sync tombstones.
///
/// Never stores plaintext passwords; secrets live strictly in [`SecretStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VaultMeta {
    #[serde(default = "vault_meta_version")]
    pub version: u32,
    #[serde(default)]
    pub entries: BTreeMap<String, EntryMeta>,
    #[serde(default)]
    pub tombstones: BTreeMap<String, i64>,
    #[serde(default)]
    pub last_etag: Option<String>,
    #[serde(default)]
    pub last_sync_at: Option<i64>,
}

impl Default for VaultMeta {
    fn default() -> Self {
        Self {
            version: VAULT_META_VERSION,
            entries: BTreeMap::new(),
            tombstones: BTreeMap::new(),
            last_etag: None,
            last_sync_at: None,
        }
    }
}

impl VaultMeta {
    /// Removes malformed labels/fingerprints and enforces bounded metadata sizes.
    pub fn sanitized(mut self) -> Self {
        self.version = VAULT_META_VERSION;
        self.entries.retain(|label, _| validate_label(label));
        for entry in self.entries.values_mut() {
            let mut deduped = Vec::new();
            for fp in entry.fingerprints.drain(..) {
                if is_valid_fingerprint(&fp) && !deduped.contains(&fp) {
                    deduped.push(fp);
                    if deduped.len() >= MAX_FINGERPRINTS_PER_ENTRY {
                        break;
                    }
                }
            }
            entry.fingerprints = deduped;
        }
        self.tombstones
            .retain(|label, _| validate_label(label) && !self.entries.contains_key(label));
        self.trim_tombstones();
        self
    }

    fn trim_tombstones(&mut self) {
        if self.tombstones.len() <= MAX_TOMBSTONES {
            return;
        }
        let mut by_age: Vec<(i64, String)> = self
            .tombstones
            .iter()
            .map(|(label, &ts)| (ts, label.clone()))
            .collect();
        by_age.sort();
        let drop_count = self.tombstones.len().saturating_sub(MAX_TOMBSTONES);
        for (_, label) in by_age.into_iter().take(drop_count) {
            self.tombstones.remove(&label);
        }
    }

    /// Loads metadata from disk; missing files return empty defaults and damaged files
    /// are moved aside with a `.bad` suffix.
    pub fn load(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => return Self::default(),
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(meta) => meta.sanitized(),
            Err(_) => {
                let mut bad = path.as_os_str().to_owned();
                bad.push(".bad");
                let _ = std::fs::rename(path, bad);
                Self::default()
            }
        }
    }

    /// Writes metadata atomically to disk with restrictive user-only permissions on Unix.
    pub fn save(&self, path: &Path) -> Result<()> {
        static SERIALIZE: Mutex<()> = Mutex::new(());
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let _turn = SERIALIZE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| Error::Corrupt(e.to_string()))?;
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut tmp_name = path
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_else(|| std::ffi::OsString::from("vault_meta.json"));
        tmp_name.push(format!(".rz-{}-{seq}.tmp", std::process::id()));
        let tmp = path.with_file_name(tmp_name);
        let write_result = (|| -> std::io::Result<()> {
            let mut file = File::create(&tmp)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
            }
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&tmp, path)
        })();
        if let Err(error) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Io(error));
        }
        Ok(())
    }

    /// Records a created or updated password entry and optionally attaches a fingerprint.
    pub fn record_upsert(&mut self, label: &str, fingerprint: Option<&str>, now: i64) {
        if !validate_label(label) {
            return;
        }
        self.tombstones.remove(label);
        let entry = self.entries.entry(label.to_string()).or_default();
        entry.updated_at = entry.updated_at.max(now);
        if let Some(fp) = fingerprint.filter(|fp| is_valid_fingerprint(fp)) {
            entry.fingerprints.retain(|existing| existing != fp);
            entry.fingerprints.insert(0, fp.to_string());
            entry.fingerprints.truncate(MAX_FINGERPRINTS_PER_ENTRY);
        }
    }

    /// Records deletion of a label so sync propagates removal instead of resurrecting it.
    pub fn record_delete(&mut self, label: &str, now: i64) {
        if !validate_label(label) {
            return;
        }
        self.entries.remove(label);
        let entry = self.tombstones.entry(label.to_string()).or_insert(now);
        *entry = (*entry).max(now);
        self.trim_tombstones();
    }

    /// Returns labels associated with `fingerprint`, most recently updated first.
    pub fn labels_for_fingerprint(&self, fingerprint: &str) -> Vec<String> {
        if !is_valid_fingerprint(fingerprint) {
            return Vec::new();
        }
        let mut matched: Vec<(i64, String)> = self
            .entries
            .iter()
            .filter(|(_, meta)| meta.fingerprints.iter().any(|fp| fp == fingerprint))
            .map(|(label, meta)| (meta.updated_at, label.clone()))
            .collect();
        matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        matched.into_iter().map(|(_, label)| label).collect()
    }

    /// Returns all fingerprints currently associated with `label`.
    pub fn fingerprints_for_label(&self, label: &str) -> &[String] {
        self.entries
            .get(label)
            .map_or(&[], |meta| meta.fingerprints.as_slice())
    }

    /// Chooses the storage label for an archive password, disambiguating when a different
    /// archive shares the same file name with a different password.
    pub fn resolve_label_for_archive(
        &self,
        base_label: &str,
        fingerprint: Option<&str>,
        store: &dyn SecretStore,
        secret: &str,
    ) -> Result<String> {
        if !validate_label(base_label) {
            return Err(Error::Corrupt("invalid password label".into()));
        }
        let Some(existing_secret) = store.try_get(base_label)?.map(Zeroizing::new) else {
            return Ok(base_label.to_string());
        };
        if existing_secret.as_str() == secret {
            return Ok(base_label.to_string());
        }
        let Some(fp) = fingerprint.filter(|fp| is_valid_fingerprint(fp)) else {
            return Ok(base_label.to_string());
        };
        let existing_fps = self.fingerprints_for_label(base_label);
        if existing_fps.is_empty() || existing_fps.iter().any(|existing| existing == fp) {
            return Ok(base_label.to_string());
        }
        let Some(short) = short_fingerprint(fp) else {
            return Ok(base_label.to_string());
        };
        let suffix = format!(" [{short}]");
        let max_base = 1024usize.saturating_sub(suffix.len());
        let mut prefix = base_label;
        while prefix.len() > max_base {
            let mut cut = max_base;
            while cut > 0 && !prefix.is_char_boundary(cut) {
                cut -= 1;
            }
            prefix = &prefix[..cut];
        }
        Ok(format!("{prefix}{suffix}"))
    }
}

/// Saves an archive password to `store` and attaches its content fingerprint to `meta`.
pub fn remember_archive_password(
    store: &dyn SecretStore,
    meta: &mut VaultMeta,
    base_label: &str,
    fingerprint: Option<&str>,
    secret: &str,
    now: i64,
) -> Result<String> {
    let label = meta.resolve_label_for_archive(base_label, fingerprint, store, secret)?;
    store.set(&label, secret)?;
    meta.record_upsert(&label, fingerprint, now);
    Ok(label)
}

pub trait SecretStore: Send + Sync {
    /// Fallible access for management screens: a locked store is not an empty store.
    fn try_get(&self, label: &str) -> Result<Option<String>> {
        Ok(self.get(label))
    }
    fn try_labels(&self) -> Result<Vec<String>> {
        Ok(self.labels())
    }
    fn is_persistent(&self) -> bool {
        false
    }
    fn get(&self, label: &str) -> Option<String>;
    fn set(&self, label: &str, secret: &str) -> Result<()>;
    fn delete(&self, label: &str) -> Result<()>;
    fn labels(&self) -> Vec<String>;
}

impl<T: SecretStore + ?Sized> SecretStore for Arc<T> {
    fn try_get(&self, label: &str) -> Result<Option<String>> {
        (**self).try_get(label)
    }

    fn try_labels(&self) -> Result<Vec<String>> {
        (**self).try_labels()
    }

    fn is_persistent(&self) -> bool {
        (**self).is_persistent()
    }

    fn get(&self, label: &str) -> Option<String> {
        (**self).get(label)
    }

    fn set(&self, label: &str, secret: &str) -> Result<()> {
        (**self).set(label, secret)
    }

    fn delete(&self, label: &str) -> Result<()> {
        (**self).delete(label)
    }

    fn labels(&self) -> Vec<String> {
        (**self).labels()
    }
}

/// A store that lives only in memory: for tests and for users who choose not to save passwords.
#[derive(Default)]
pub struct MemoryStore(Mutex<BTreeMap<String, Zeroizing<String>>>);

impl SecretStore for MemoryStore {
    fn try_get(&self, label: &str) -> Result<Option<String>> {
        self.0
            .lock()
            .map(|m| m.get(label).map(|v| v.to_string()))
            .map_err(|_| Error::Corrupt("password store poisoned".into()))
    }

    fn try_labels(&self) -> Result<Vec<String>> {
        self.0
            .lock()
            .map(|m| m.keys().cloned().collect())
            .map_err(|_| Error::Corrupt("password store poisoned".into()))
    }
    fn get(&self, label: &str) -> Option<String> {
        self.0.lock().ok()?.get(label).map(|v| v.to_string())
    }

    fn set(&self, label: &str, secret: &str) -> Result<()> {
        self.0
            .lock()
            .map_err(|_| Error::Corrupt("password store poisoned".into()))?
            .insert(label.to_string(), Zeroizing::new(secret.to_string()));
        Ok(())
    }

    fn delete(&self, label: &str) -> Result<()> {
        self.0
            .lock()
            .map_err(|_| Error::Corrupt("password store poisoned".into()))?
            .remove(label);
        Ok(())
    }

    fn labels(&self) -> Vec<String> {
        self.0
            .lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }
}

/// The largest entry read to check a password.
const PROBE_LIMIT: u64 = 64 << 20;
/// Bound automatic password attempts so opening an archive cannot turn into an
/// unbounded sequence of full-entry integrity checks.
pub const MAX_AUTO_PASSWORD_CANDIDATES: usize = 16;

/// Finds which candidate opens `archive`, trying each in order.
///
/// Returns `Ok(None)` when none fits. `Err` is reserved for an archive that cannot
/// be read at all. The check reads a small encrypted file completely, so a wrong
/// password is caught by the archive's own integrity check and not just by luck.
pub fn find_password(archive: &Path, candidates: &[String]) -> Result<Option<String>> {
    let candidates = candidates
        .iter()
        .cloned()
        .map(Zeroizing::new)
        .collect::<Vec<_>>();
    find_password_with_cancel(archive, &candidates, &CancelToken::new())
        .map(|password| password.map(|password| password.to_string()))
}

/// Finds a matching candidate while keeping each attempt bounded and cancellable.
///
/// Password values are zeroized when this call returns. The candidate count is
/// capped even when the caller supplies a larger list.
pub fn find_password_with_cancel(
    archive: &Path,
    candidates: &[Zeroizing<String>],
    cancel: &CancelToken,
) -> Result<Option<Zeroizing<String>>> {
    if candidates.is_empty() {
        return Ok(None);
    }
    let Some(probe) = password_probe(archive, cancel)? else {
        return Ok(None);
    };
    for pw in candidates.iter().take(MAX_AUTO_PASSWORD_CANDIDATES) {
        cancel.check()?;
        let mut reader = rz_formats::open(archive)?;
        reader.set_read_control(cancel.clone(), PROBE_LIMIT);
        reader.set_password(pw.as_str())?;
        let entries = match reader.entries() {
            Ok(e) => e,
            // An encrypted header (7z) rejects a wrong password right here.
            Err(Error::Password) => continue,
            Err(e) => return Err(e),
        };
        let entry_index = match probe {
            PasswordProbe::Header => {
                return Ok(Some(Zeroizing::new(pw.to_string())));
            }
            PasswordProbe::Entry(index) => index,
        };
        let Some(entry) = entries.iter().find(|entry| entry.index == entry_index) else {
            return Err(Error::Corrupt("password probe entry disappeared".into()));
        };
        let ok = match reader.open(entry) {
            Ok(mut data) => {
                let mut sink = [0u8; 64 * 1024];
                loop {
                    cancel.check()?;
                    match data.read(&mut sink) {
                        Ok(0) => break true,
                        Ok(_) => {}
                        Err(_) if cancel.is_cancelled() => return Err(Error::Cancelled),
                        Err(_) => break false,
                    }
                }
            }
            Err(Error::Password | Error::Corrupt(_) | Error::Io(_)) => false,
            Err(e) => return Err(e),
        };
        if ok {
            return Ok(Some(Zeroizing::new(pw.to_string())));
        }
    }
    Ok(None)
}

#[derive(Clone, Copy)]
enum PasswordProbe {
    Header,
    Entry(usize),
}

fn password_probe(archive: &Path, cancel: &CancelToken) -> Result<Option<PasswordProbe>> {
    cancel.check()?;
    let mut reader = rz_formats::open(archive)?;
    reader.set_read_control(cancel.clone(), PROBE_LIMIT);
    let format = reader.format_name();
    let entries = match reader.entries() {
        Ok(entries) => entries,
        Err(Error::Password) => return Ok(Some(PasswordProbe::Header)),
        Err(error) => return Err(error),
    };

    if let Some(entry) = entries
        .iter()
        .filter(|entry| {
            entry.kind == EntryKind::File && entry.encrypted && entry.size <= PROBE_LIMIT
        })
        .min_by_key(|entry| entry.size)
    {
        return Ok(Some(PasswordProbe::Entry(entry.index)));
    }

    if format != "7z" {
        return Ok(None);
    }
    let Some(entry) = entries
        .iter()
        .filter(|entry| entry.kind == EntryKind::File && entry.size <= PROBE_LIMIT)
        .min_by_key(|entry| entry.size)
    else {
        return Ok(None);
    };
    let index = entry.index;
    let mut data = match reader.open(entry) {
        Ok(data) => data,
        Err(Error::Password | Error::Corrupt(_) | Error::Io(_)) => {
            return Ok(Some(PasswordProbe::Entry(index)));
        }
        Err(error) => return Err(error),
    };
    let mut sink = [0u8; 64 * 1024];
    loop {
        cancel.check()?;
        match data.read(&mut sink) {
            Ok(0) => return Ok(None),
            Ok(_) => {}
            // 7z readers do not expose per-file encryption flags, so a failed
            // unpassworded read is the only safe signal to probe this entry.
            Err(_) if cancel.is_cancelled() => return Err(Error::Cancelled),
            Err(_) => return Ok(Some(PasswordProbe::Entry(index))),
        }
    }
}

/// Remembered passwords, tried most recently added first.
pub struct PasswordBook<S: SecretStore> {
    store: S,
}

impl<S: SecretStore> PasswordBook<S> {
    pub fn new(store: S) -> Self {
        Self { store }
    }

    pub fn remember(&self, label: &str, secret: &str) -> Result<()> {
        self.store.set(label, secret)
    }

    pub fn forget(&self, label: &str) -> Result<()> {
        self.store.delete(label)
    }

    pub fn labels(&self) -> Vec<String> {
        self.store.labels()
    }

    /// Every saved password, for [`find_password`].
    pub fn candidates(&self) -> Vec<String> {
        self.store
            .labels()
            .iter()
            .filter_map(|l| self.store.get(l))
            .collect()
    }

    /// Collects a bounded list of saved passwords, preferring one archive label.
    ///
    /// Keychain indexes append labels as passwords are added, so reverse iteration
    /// tries newer general-purpose entries first after the archive-specific label.
    pub fn try_candidates(
        &self,
        preferred_label: Option<&str>,
        maximum: usize,
    ) -> Result<Vec<Zeroizing<String>>> {
        self.try_candidates_with_cancel(preferred_label, maximum, &CancelToken::new())
    }

    /// Collects saved candidates while checking cancellation between store operations.
    pub fn try_candidates_with_cancel(
        &self,
        preferred_label: Option<&str>,
        maximum: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<Zeroizing<String>>> {
        self.try_candidates_for_archive_with_cancel(
            None,
            preferred_label,
            &VaultMeta::default(),
            maximum,
            cancel,
        )
    }

    /// Collects saved candidates prioritizing exact archive content fingerprint matches,
    /// followed by the archive file name label and then newer saved passwords.
    pub fn try_candidates_for_archive_with_cancel(
        &self,
        fingerprint: Option<&str>,
        preferred_label: Option<&str>,
        meta: &VaultMeta,
        maximum: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<Zeroizing<String>>> {
        cancel.check()?;
        let maximum = maximum.min(MAX_AUTO_PASSWORD_CANDIDATES);
        if maximum == 0 {
            return Ok(Vec::new());
        }

        let mut passwords: Vec<Zeroizing<String>> = Vec::with_capacity(maximum);
        let mut visited_labels = Vec::new();
        let mut push_label = |label: &str, passwords: &mut Vec<Zeroizing<String>>| -> Result<()> {
            cancel.check()?;
            if passwords.len() >= maximum || visited_labels.iter().any(|seen| seen == label) {
                return Ok(());
            }
            visited_labels.push(label.to_string());
            if let Some(password) = self.store.try_get(label)? {
                let password = Zeroizing::new(password);
                if !passwords
                    .iter()
                    .any(|candidate| candidate.as_str() == password.as_str())
                {
                    passwords.push(password);
                }
            }
            Ok(())
        };

        if let Some(fp) = fingerprint {
            for label in meta.labels_for_fingerprint(fp) {
                push_label(&label, &mut passwords)?;
                if passwords.len() >= maximum {
                    break;
                }
            }
        }

        if let Some(label) = preferred_label {
            push_label(label, &mut passwords)?;
        }

        if passwords.len() < maximum {
            cancel.check()?;
            let mut labels = self.store.try_labels()?;
            labels.reverse();
            for label in labels {
                push_label(&label, &mut passwords)?;
                if passwords.len() >= maximum {
                    break;
                }
            }
        }
        cancel.check()?;
        Ok(passwords)
    }

    /// Looks for a saved password that opens the archive.
    pub fn find_for(&self, archive: &Path) -> Result<Option<String>> {
        self.find_for_with_cancel(archive, &CancelToken::new())
            .map(|password| password.map(|password| password.to_string()))
    }

    /// Looks for a saved password and allows the caller to cancel the search.
    pub fn find_for_with_cancel(
        &self,
        archive: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<Zeroizing<String>>> {
        let candidates =
            self.try_candidates_with_cancel(None, MAX_AUTO_PASSWORD_CANDIDATES, cancel)?;
        find_password_with_cancel(archive, &candidates, cancel)
    }

    /// Looks for a saved password using content fingerprint first, then filename and recents.
    pub fn find_for_archive_with_cancel(
        &self,
        archive: &Path,
        preferred_label: Option<&str>,
        meta: &VaultMeta,
        cancel: &CancelToken,
    ) -> Result<Option<Zeroizing<String>>> {
        let fingerprint = match archive_fingerprint_with_cancel(archive, cancel) {
            Ok(fp) => Some(fp),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => None,
        };
        let candidates = self.try_candidates_for_archive_with_cancel(
            fingerprint.as_deref(),
            preferred_label,
            meta,
            MAX_AUTO_PASSWORD_CANDIDATES,
            cancel,
        )?;
        find_password_with_cancel(archive, &candidates, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rz_core::{CancelToken, CreateOptions, NoProgress};
    use rz_engine::compress;
    use rz_formats::OutputFormat;
    use std::path::PathBuf;

    fn make(dir: &Path, name: &str, password: &str) -> PathBuf {
        let src = dir.join("src");
        let _ = std::fs::create_dir_all(&src);
        let _ = std::fs::write(src.join("a.txt"), "secret text ".repeat(50));
        let _ = std::fs::write(src.join("b.txt"), "x");
        let out = dir.join(name);
        let opts = CreateOptions {
            password: Some(password.into()),
            threads: 2,
            ..CreateOptions::default()
        };
        let format = OutputFormat::from_path(&out).unwrap_or(OutputFormat::Zip);
        assert!(compress(
            &[src],
            &out,
            format,
            &opts,
            &CancelToken::new(),
            &mut NoProgress
        )
        .is_ok());
        out
    }

    fn pws(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn finds_the_right_password_for_zip_and_7z() {
        for ext in ["zip", "7z"] {
            let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
            let archive = make(dir.path(), &format!("s.{ext}"), "hunter2");
            let got = find_password(&archive, &pws(&["123456", "password", "hunter2", "qwerty"]));
            assert_eq!(got.ok().flatten().as_deref(), Some("hunter2"), "{ext}");
        }
    }

    #[test]
    fn reports_none_when_no_candidate_fits() {
        for ext in ["zip", "7z"] {
            let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
            let archive = make(dir.path(), &format!("s.{ext}"), "hunter2");
            let got = find_password(&archive, &pws(&["123456", "password"]));
            assert_eq!(got.ok(), Some(None), "{ext}");
            assert_eq!(find_password(&archive, &[]).ok(), Some(None), "{ext}");
        }
    }

    #[test]
    fn unreadable_archives_are_errors_not_misses() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let junk = dir.path().join("junk.zip");
        let _ = std::fs::write(&junk, "nope");
        assert!(find_password(&junk, &pws(&["a"])).is_err());
    }

    #[test]
    fn cancelled_password_search_stops_before_probing_the_archive() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let archive = make(dir.path(), "s.zip", "hunter2");
        let candidates = pws(&["hunter2"])
            .into_iter()
            .map(Zeroizing::new)
            .collect::<Vec<_>>();
        let cancel = CancelToken::new();
        cancel.cancel();

        assert!(matches!(
            find_password_with_cancel(&archive, &candidates, &cancel),
            Err(Error::Cancelled)
        ));
    }

    #[test]
    fn the_book_keeps_passwords_in_its_store() {
        let book = PasswordBook::new(MemoryStore::default());
        assert!(book.remember("work", "w0rk").is_ok());
        assert!(book.remember("home", "h0me").is_ok());
        assert_eq!(book.labels(), ["home", "work"]);
        assert_eq!(book.candidates().len(), 2);
        assert!(book.forget("home").is_ok());
        assert_eq!(book.candidates(), ["w0rk"]);
    }

    #[test]
    fn the_book_finds_a_saved_password_for_an_archive() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let archive = make(dir.path(), "s.zip", "from-the-book");
        let book = PasswordBook::new(MemoryStore::default());
        let _ = book.remember("a", "wrong");
        let _ = book.remember("b", "from-the-book");
        assert_eq!(
            book.find_for(&archive).ok().flatten().as_deref(),
            Some("from-the-book")
        );
    }

    #[test]
    fn fingerprint_samples_head_middle_tail_and_rejects_dirs_or_cancel() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            archive_fingerprint(dir.path()),
            Err(Error::Unsupported(_))
        ));

        let small = dir.path().join("small.zip");
        std::fs::write(&small, b"hello small archive").unwrap();
        let fp_small = archive_fingerprint(&small).unwrap();
        assert!(is_valid_fingerprint(&fp_small));
        assert_eq!(short_fingerprint(&fp_small).unwrap().len(), 8);

        let token = CancelToken::new();
        token.cancel();
        assert!(matches!(
            archive_fingerprint_with_cancel(&small, &token),
            Err(Error::Cancelled)
        ));

        // Large file (> 192 KiB) uses head, middle, and tail 64 KiB samples.
        let large_a = dir.path().join("large_a.bin");
        let mut data = vec![0x42u8; 300 * 1024];
        std::fs::write(&large_a, &data).unwrap();
        let fp_orig = archive_fingerprint(&large_a).unwrap();

        let large_copy = dir.path().join("renamed_large.bin");
        std::fs::write(&large_copy, &data).unwrap();
        assert_eq!(archive_fingerprint(&large_copy).unwrap(), fp_orig);

        // Mutating head, middle, or tail changes the fingerprint.
        for offset in [10usize, 150 * 1024, data.len() - 10] {
            let mut mutated = data.clone();
            mutated[offset] ^= 0xff;
            let p = dir.path().join(format!("mut_{offset}.bin"));
            std::fs::write(&p, &mutated).unwrap();
            assert_ne!(archive_fingerprint(&p).unwrap(), fp_orig);
        }
        data.push(1);
        let longer = dir.path().join("longer.bin");
        std::fs::write(&longer, &data).unwrap();
        assert_ne!(archive_fingerprint(&longer).unwrap(), fp_orig);

        // Validation edge cases.
        assert!(!validate_label(""));
        assert!(!validate_label(RESERVED_INDEX_LABEL));
        assert!(!validate_label("a/b.zip"));
        assert!(!validate_label("a\\b.zip"));
        assert!(!validate_label("bad\nname"));
        assert!(!validate_label(&"x".repeat(1025)));
        assert!(validate_label("normal.7z"));
        assert!(!is_valid_fingerprint("v2:b3s:1:abc"));
        assert!(!is_valid_fingerprint("v1:b3s:notnum:abc"));
        assert!(!is_valid_fingerprint(&format!(
            "v1:b3s:1:{}",
            "A".repeat(64)
        )));
        assert_eq!(short_fingerprint("invalid"), None);
    }

    #[test]
    fn vault_meta_persists_sanitizes_and_prioritizes_fingerprint_over_filename() {
        let dir = tempfile::tempdir().unwrap();
        let meta_path = dir.path().join("vault_meta.json");

        // Missing file loads empty defaults; corrupt JSON is moved aside to `.bad`.
        assert!(VaultMeta::load(&meta_path).entries.is_empty());
        std::fs::write(&meta_path, "{broken json").unwrap();
        assert!(VaultMeta::load(&meta_path).entries.is_empty());
        assert!(dir.path().join("vault_meta.json.bad").exists());

        // Create two archives with different contents and passwords, then rename the first.
        let arch1 = make(dir.path(), "backup.zip", "pw-one");
        let fp1 = archive_fingerprint(&arch1).unwrap();
        let renamed1 = dir.path().join("totally_different_name.zip");
        std::fs::copy(&arch1, &renamed1).unwrap();

        let sub = dir.path().join("other");
        std::fs::create_dir_all(&sub).unwrap();
        let arch2 = make(&sub, "backup.zip", "pw-two");
        let fp2 = archive_fingerprint(&arch2).unwrap();
        assert_ne!(fp1, fp2);

        let store = MemoryStore::default();
        let mut meta = VaultMeta::default();
        let l1 =
            remember_archive_password(&store, &mut meta, "backup.zip", Some(&fp1), "pw-one", 100)
                .unwrap();
        assert_eq!(l1, "backup.zip");
        // Different content + different password + same filename gets disambiguated!
        let l2 =
            remember_archive_password(&store, &mut meta, "backup.zip", Some(&fp2), "pw-two", 110)
                .unwrap();
        assert_ne!(l2, "backup.zip");
        assert!(l2.starts_with("backup.zip ["));

        // Fill 20 decoy entries so MAX_AUTO_PASSWORD_CANDIDATES (16) would miss without fingerprint!
        for i in 0..20 {
            let label = format!("decoy-{i:02}.zip");
            store.set(&label, &format!("decoy-pw-{i}")).unwrap();
            meta.record_upsert(&label, None, 200 + i);
        }

        meta.save(&meta_path).unwrap();
        let reloaded = VaultMeta::load(&meta_path);
        assert_eq!(reloaded.labels_for_fingerprint(&fp1), vec![l1.clone()]);
        assert_eq!(reloaded.labels_for_fingerprint(&fp2), vec![l2.clone()]);

        let book = PasswordBook::new(store);
        let cancel = CancelToken::new();
        assert_eq!(
            book.find_for_archive_with_cancel(
                &renamed1,
                Some("totally_different_name.zip"),
                &reloaded,
                &cancel
            )
            .unwrap()
            .as_deref()
            .map(String::as_str),
            Some("pw-one")
        );
        assert_eq!(
            book.find_for_archive_with_cancel(&arch2, Some("backup.zip"), &reloaded, &cancel)
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("pw-two")
        );

        // Sanitization trims malformed labels, fingerprints > 8, and tombstones > MAX_TOMBSTONES.
        let mut dirty = VaultMeta::default();
        dirty.record_upsert("bad/label", Some(&fp1), 10);
        for i in 0..(MAX_TOMBSTONES + 15) {
            dirty.record_delete(&format!("del-{i:04}.zip"), i as i64);
        }
        let clean = dirty.sanitized();
        assert_eq!(clean.tombstones.len(), MAX_TOMBSTONES);
        assert!(!clean.tombstones.contains_key("del-0000.zip"));
        assert!(clean
            .tombstones
            .contains_key(&format!("del-{:04}.zip", MAX_TOMBSTONES + 14)));
    }

    #[test]
    fn secret_store_arc_disambiguation_edge_cases_and_unencrypted_probe() {
        let dir = tempfile::tempdir().unwrap();

        // Exercise Arc<dyn SecretStore> forwarding and default trait helpers.
        let inner: Arc<dyn SecretStore> = Arc::new(MemoryStore::default());
        assert!(!inner.is_persistent());
        inner.set("a.zip", "pw-a").unwrap();
        assert_eq!(inner.try_get("a.zip").unwrap().as_deref(), Some("pw-a"));
        assert_eq!(inner.get("a.zip").as_deref(), Some("pw-a"));
        assert_eq!(inner.try_labels().unwrap(), vec!["a.zip"]);
        assert_eq!(inner.labels(), vec!["a.zip"]);
        inner.delete("a.zip").unwrap();
        assert!(inner.get("a.zip").is_none());

        // Exercise resolve_label_for_archive branches: invalid label, same password reuse,
        // password change on same fingerprint, no fingerprint, and > 1024-byte UTF-8 truncation.
        let store = MemoryStore::default();
        let mut meta = VaultMeta::default();
        let fp1 = format!("v1:b3s:512:{}", "1".repeat(64));
        let fp2 = format!("v1:b3s:512:{}", "2".repeat(64));
        let fp3 = format!("v1:b3s:512:{}", "3".repeat(64));
        assert!(meta
            .resolve_label_for_archive("bad/name", Some(&fp1), &store, "pw")
            .is_err());

        // Same password on another archive attaches second fingerprint to the same label.
        remember_archive_password(&store, &mut meta, "shared.zip", Some(&fp1), "same", 10).unwrap();
        let same_label =
            remember_archive_password(&store, &mut meta, "shared.zip", Some(&fp2), "same", 20)
                .unwrap();
        assert_eq!(same_label, "shared.zip");
        assert_eq!(
            meta.fingerprints_for_label("shared.zip"),
            &[fp2.clone(), fp1.clone()]
        );

        // Updating password for the same fingerprint keeps the same label.
        let updated =
            remember_archive_password(&store, &mut meta, "shared.zip", Some(&fp1), "rotated", 30)
                .unwrap();
        assert_eq!(updated, "shared.zip");
        assert_eq!(store.get("shared.zip").as_deref(), Some("rotated"));

        // Updating without a fingerprint overwrites the base label cleanly.
        let no_fp =
            remember_archive_password(&store, &mut meta, "shared.zip", None, "plain-update", 40)
                .unwrap();
        assert_eq!(no_fp, "shared.zip");

        // Disambiguating an ultra-long multibyte UTF-8 label stays within 1024 bytes.
        let long_base = "测".repeat(341); // 1023 bytes
        assert!(validate_label(&long_base));
        remember_archive_password(&store, &mut meta, &long_base, Some(&fp1), "pw1", 50).unwrap();
        let disamb =
            remember_archive_password(&store, &mut meta, &long_base, Some(&fp3), "pw3", 60)
                .unwrap();
        assert!(validate_label(&disamb));
        assert!(disamb.len() <= 1024);
        assert!(disamb.ends_with("]"));

        // Sanitization deduplicates and caps fingerprints per entry at MAX_FINGERPRINTS_PER_ENTRY.
        let mut raw = VaultMeta::default();
        raw.entries.insert(
            "many.zip".into(),
            EntryMeta {
                fingerprints: (0..12)
                    .map(|i| format!("v1:b3s:10:{i:064x}"))
                    .chain(std::iter::once("bad-fp".into()))
                    .collect(),
                updated_at: 1,
            },
        );
        let sanitized = raw.sanitized();
        assert_eq!(
            sanitized.fingerprints_for_label("many.zip").len(),
            MAX_FINGERPRINTS_PER_ENTRY
        );
        assert!(sanitized.labels_for_fingerprint("not-valid").is_empty());

        // Candidate collection edge cases: maximum == 0, try_candidates wrapper, cancelled search.
        let book = PasswordBook::new(store);
        assert!(book
            .try_candidates_for_archive_with_cancel(None, None, &meta, 0, &CancelToken::new())
            .unwrap()
            .is_empty());
        assert!(!book
            .try_candidates(Some("shared.zip"), 4)
            .unwrap()
            .is_empty());

        let unencrypted_src = dir.path().join("plain_src");
        std::fs::create_dir_all(&unencrypted_src).unwrap();
        std::fs::write(unencrypted_src.join("hi.txt"), "hello").unwrap();
        for ext in ["zip", "7z"] {
            let out = dir.path().join(format!("plain.{ext}"));
            let opts = CreateOptions {
                password: None,
                threads: 1,
                ..CreateOptions::default()
            };
            compress(
                std::slice::from_ref(&unencrypted_src),
                &out,
                OutputFormat::from_path(&out).unwrap(),
                &opts,
                &CancelToken::new(),
                &mut NoProgress,
            )
            .unwrap();
            assert_eq!(
                book.find_for_archive_with_cancel(&out, None, &meta, &CancelToken::new())
                    .unwrap(),
                None
            );
            let cancelled = CancelToken::new();
            cancelled.cancel();
            assert!(matches!(
                book.find_for_archive_with_cancel(&out, None, &meta, &cancelled),
                Err(Error::Cancelled)
            ));
        }
    }
}
