//! Bring-Your-Own-Storage (BYOS) encrypted password vault synchronization.
//!
//! `rz-app` owns the sync state machine, URL/path safety validation, conflict merge loop,
//! and secret-slot traits without performing any network I/O itself. Real transports
//! (such as WebDAV over HTTPS) live in `rz-services`.

use crate::passwords::{SecretStore, VaultMeta};
use crate::vault_crypto::{
    apply_snapshot, export_snapshot, merge_snapshots, open_vault_with_min_iterations,
    seal_vault_with_iterations, DEFAULT_KDF_ITERATIONS, MAX_VAULT_BYTES, MIN_KDF_ITERATIONS,
};
use rz_core::{CancelToken, Error};
use std::fmt;
use std::sync::{Arc, Mutex};
use url::Url;
use zeroize::Zeroizing;

/// Default relative path under the user's WebDAV endpoint.
pub const DEFAULT_REMOTE_VAULT_PATH: &str = "RustZIP/vault.rzvault";
const MAX_CONFLICT_RETRIES: usize = 3;

/// Structured error categories for encrypted vault sync so front ends can show
/// actionable messages (e.g. Jianguoyun app-password or rate-limit guidance).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncError {
    InvalidConfig(String),
    AuthFailed,
    RateLimited,
    WrongPassphrase,
    CorruptVault(String),
    TooLarge,
    Conflict,
    Keychain(String),
    Network(String),
    Cancelled,
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(detail) => write!(f, "invalid sync configuration: {detail}"),
            Self::AuthFailed => write!(f, "WebDAV authentication failed"),
            Self::RateLimited => write!(f, "WebDAV server rate limit reached"),
            Self::WrongPassphrase => write!(f, "vault sync passphrase is incorrect"),
            Self::CorruptVault(detail) => write!(f, "remote vault is damaged: {detail}"),
            Self::TooLarge => write!(f, "remote vault exceeds the 4 MiB safety limit"),
            Self::Conflict => write!(f, "remote vault changed concurrently; retry sync"),
            Self::Keychain(detail) => write!(f, "local password store error: {detail}"),
            Self::Network(detail) => write!(f, "network error: {detail}"),
            Self::Cancelled => write!(f, "sync cancelled"),
        }
    }
}

impl std::error::Error for SyncError {}

pub type SyncResult<T> = std::result::Result<T, SyncError>;

/// Isolated secret slots for cloud sync credentials (never mixed into the archive password list).
pub trait SyncSecretStore: Send + Sync {
    fn get_webdav_password(&self) -> rz_core::Result<Option<Zeroizing<String>>>;
    fn set_webdav_password(&self, secret: &str) -> rz_core::Result<()>;
    fn delete_webdav_password(&self) -> rz_core::Result<()>;

    fn get_vault_passphrase(&self) -> rz_core::Result<Option<Zeroizing<String>>>;
    fn set_vault_passphrase(&self, secret: &str) -> rz_core::Result<()>;
    fn delete_vault_passphrase(&self) -> rz_core::Result<()>;
}

impl<T: SyncSecretStore + ?Sized> SyncSecretStore for Arc<T> {
    fn get_webdav_password(&self) -> rz_core::Result<Option<Zeroizing<String>>> {
        (**self).get_webdav_password()
    }
    fn set_webdav_password(&self, secret: &str) -> rz_core::Result<()> {
        (**self).set_webdav_password(secret)
    }
    fn delete_webdav_password(&self) -> rz_core::Result<()> {
        (**self).delete_webdav_password()
    }
    fn get_vault_passphrase(&self) -> rz_core::Result<Option<Zeroizing<String>>> {
        (**self).get_vault_passphrase()
    }
    fn set_vault_passphrase(&self, secret: &str) -> rz_core::Result<()> {
        (**self).set_vault_passphrase(secret)
    }
    fn delete_vault_passphrase(&self) -> rz_core::Result<()> {
        (**self).delete_vault_passphrase()
    }
}

/// In-memory sync credential store for tests and headless environments without a keychain.
#[derive(Default)]
pub struct MemorySyncSecrets {
    webdav_password: Mutex<Option<Zeroizing<String>>>,
    vault_passphrase: Mutex<Option<Zeroizing<String>>>,
}

impl SyncSecretStore for MemorySyncSecrets {
    fn get_webdav_password(&self) -> rz_core::Result<Option<Zeroizing<String>>> {
        self.webdav_password
            .lock()
            .map(|guard| guard.clone())
            .map_err(|_| Error::Corrupt("sync secret store poisoned".into()))
    }

    fn set_webdav_password(&self, secret: &str) -> rz_core::Result<()> {
        *self
            .webdav_password
            .lock()
            .map_err(|_| Error::Corrupt("sync secret store poisoned".into()))? =
            Some(Zeroizing::new(secret.to_string()));
        Ok(())
    }

    fn delete_webdav_password(&self) -> rz_core::Result<()> {
        *self
            .webdav_password
            .lock()
            .map_err(|_| Error::Corrupt("sync secret store poisoned".into()))? = None;
        Ok(())
    }

    fn get_vault_passphrase(&self) -> rz_core::Result<Option<Zeroizing<String>>> {
        self.vault_passphrase
            .lock()
            .map(|guard| guard.clone())
            .map_err(|_| Error::Corrupt("sync secret store poisoned".into()))
    }

    fn set_vault_passphrase(&self, secret: &str) -> rz_core::Result<()> {
        *self
            .vault_passphrase
            .lock()
            .map_err(|_| Error::Corrupt("sync secret store poisoned".into()))? =
            Some(Zeroizing::new(secret.to_string()));
        Ok(())
    }

    fn delete_vault_passphrase(&self) -> rz_core::Result<()> {
        *self
            .vault_passphrase
            .lock()
            .map_err(|_| Error::Corrupt("sync secret store poisoned".into()))? = None;
        Ok(())
    }
}

/// Encrypted remote vault blob and optional server-provided ETag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteVault {
    pub bytes: Vec<u8>,
    pub etag: Option<String>,
}

/// Outcome of an optimistic-concurrency upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutOutcome {
    Stored { etag: Option<String> },
    Conflict,
}

/// Abstract remote storage backend for one encrypted password vault file.
pub trait VaultSyncBackend: Send + Sync {
    /// Checks connectivity and credentials without modifying remote data.
    fn test_connection(&self, cancel: &CancelToken) -> SyncResult<()>;

    /// Downloads the remote encrypted vault, or `Ok(None)` when not created yet.
    fn pull(&self, cancel: &CancelToken) -> SyncResult<Option<RemoteVault>>;

    /// Uploads the encrypted vault using `expected_etag` for optimistic concurrency.
    fn push(
        &self,
        bytes: &[u8],
        expected_etag: Option<&str>,
        cancel: &CancelToken,
    ) -> SyncResult<PutOutcome>;
}

/// Normalized WebDAV endpoint URLs derived from user settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebDavPaths {
    pub probe_url: String,
    pub collection_urls: Vec<String>,
    pub file_url: String,
}

/// Validates and joins a WebDAV base URL with a relative vault path.
///
/// Production calls must set `allow_insecure_http = false` (HTTPS only). Embedded
/// credentials, query strings, fragments, and `..` path segments are always rejected.
pub fn build_webdav_urls(
    base_url: &str,
    remote_path: &str,
    allow_insecure_http: bool,
) -> SyncResult<WebDavPaths> {
    let base_trimmed = base_url.trim();
    if base_trimmed.is_empty() {
        return Err(SyncError::InvalidConfig("WebDAV URL is empty".into()));
    }
    let mut base = Url::parse(base_trimmed)
        .map_err(|_| SyncError::InvalidConfig("WebDAV URL is not valid".into()))?;
    match base.scheme() {
        "https" => {}
        "http" if allow_insecure_http && is_loopback_host(&base) => {}
        _ => {
            return Err(SyncError::InvalidConfig(
                "WebDAV URL must use https://".into(),
            ));
        }
    }
    if base.host_str().is_none() {
        return Err(SyncError::InvalidConfig(
            "WebDAV URL must include a host".into(),
        ));
    }
    if !base.username().is_empty() || base.password().is_some() {
        return Err(SyncError::InvalidConfig(
            "do not embed credentials inside the WebDAV URL".into(),
        ));
    }
    if base.query().is_some() || base.fragment().is_some() {
        return Err(SyncError::InvalidConfig(
            "WebDAV URL must not include a query string or fragment".into(),
        ));
    }

    let segments = parse_remote_segments(remote_path)?;
    // Ensure base path ends cleanly without empty trailing segments before appending.
    let mut existing: Vec<String> = base
        .path_segments()
        .map(|segs| segs.filter(|s| !s.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();

    let mut probe = base.clone();
    {
        let mut p = probe
            .path_segments_mut()
            .map_err(|_| SyncError::InvalidConfig("WebDAV URL cannot hold a path".into()))?;
        p.clear();
        for seg in &existing {
            p.push(seg);
        }
        p.push("");
    }

    let mut collection_urls = Vec::new();
    for dir_seg in &segments[..segments.len() - 1] {
        existing.push(dir_seg.clone());
        let mut col = base.clone();
        {
            let mut p = col
                .path_segments_mut()
                .map_err(|_| SyncError::InvalidConfig("WebDAV URL cannot hold a path".into()))?;
            p.clear();
            for seg in &existing {
                p.push(seg);
            }
            p.push("");
        }
        collection_urls.push(col.to_string());
    }

    existing.push(segments[segments.len() - 1].clone());
    {
        let mut p = base
            .path_segments_mut()
            .map_err(|_| SyncError::InvalidConfig("WebDAV URL cannot hold a path".into()))?;
        p.clear();
        for seg in &existing {
            p.push(seg);
        }
    }

    Ok(WebDavPaths {
        probe_url: probe.to_string(),
        collection_urls,
        file_url: base.to_string(),
    })
}

fn is_loopback_host(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    )
}

fn parse_remote_segments(remote_path: &str) -> SyncResult<Vec<String>> {
    let trimmed = remote_path.trim();
    if trimmed.is_empty() {
        return Err(SyncError::InvalidConfig("remote path is empty".into()));
    }
    if trimmed.contains('\\') || trimmed.chars().any(char::is_control) {
        return Err(SyncError::InvalidConfig(
            "remote path contains invalid characters".into(),
        ));
    }
    let mut segments = Vec::new();
    for raw in trimmed.split('/') {
        if raw.is_empty() {
            continue;
        }
        if raw == "." || raw == ".." || raw.len() > 255 {
            return Err(SyncError::InvalidConfig(
                "remote path must not contain '.' or '..' segments".into(),
            ));
        }
        segments.push(raw.to_string());
    }
    if segments.is_empty() {
        return Err(SyncError::InvalidConfig(
            "remote path must name a vault file".into(),
        ));
    }
    Ok(segments)
}

/// Result summary returned after a successful vault synchronization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub added_locally: usize,
    pub updated_locally: usize,
    pub removed_locally: usize,
    pub pulled: bool,
    pub pushed: bool,
    pub total_entries: usize,
    pub synced_at: i64,
}

/// Runs one end-to-end encrypted pull → merge → conditional push cycle.
pub fn sync_vault(
    backend: &dyn VaultSyncBackend,
    store: &dyn SecretStore,
    meta: &mut VaultMeta,
    passphrase: &str,
    now: i64,
    cancel: &CancelToken,
) -> SyncResult<SyncReport> {
    sync_vault_with_kdf(
        backend,
        store,
        meta,
        passphrase,
        now,
        cancel,
        DEFAULT_KDF_ITERATIONS,
        MIN_KDF_ITERATIONS,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_vault_with_kdf(
    backend: &dyn VaultSyncBackend,
    store: &dyn SecretStore,
    meta: &mut VaultMeta,
    passphrase: &str,
    now: i64,
    cancel: &CancelToken,
    seal_iterations: u32,
    min_open_iterations: u32,
) -> SyncResult<SyncReport> {
    if passphrase.is_empty() {
        return Err(SyncError::InvalidConfig(
            "vault sync passphrase is empty".into(),
        ));
    }

    let mut total_added = 0usize;
    let mut total_updated = 0usize;
    let mut total_removed = 0usize;

    for _attempt in 0..MAX_CONFLICT_RETRIES {
        if cancel.is_cancelled() {
            return Err(SyncError::Cancelled);
        }

        let remote = backend.pull(cancel)?;
        let (remote_snapshot, remote_etag, pulled) = match remote {
            Some(rv) => {
                if rv.bytes.len() > MAX_VAULT_BYTES {
                    return Err(SyncError::TooLarge);
                }
                let snap =
                    open_vault_with_min_iterations(&rv.bytes, passphrase, min_open_iterations)
                        .map_err(map_vault_error)?;
                (Some(snap), rv.etag, true)
            }
            None => (None, None, false),
        };

        if cancel.is_cancelled() {
            return Err(SyncError::Cancelled);
        }

        let local_snapshot =
            export_snapshot(store, meta, now).map_err(|e| SyncError::Keychain(e.to_string()))?;

        let (merged, local_changed, remote_changed, added, updated, removed) = match remote_snapshot
        {
            Some(remote_snap) => {
                let res =
                    merge_snapshots(&local_snapshot, &remote_snap, now).map_err(map_vault_error)?;
                (
                    res.merged,
                    res.local_changed,
                    res.remote_changed,
                    res.added_locally,
                    res.updated_locally,
                    res.removed_locally,
                )
            }
            None => {
                let needs_push = !local_snapshot.is_empty();
                (local_snapshot, false, needs_push, 0, 0, 0)
            }
        };

        if local_changed {
            apply_snapshot(store, meta, &merged).map_err(|e| SyncError::Keychain(e.to_string()))?;
            total_added += added;
            total_updated += updated;
            total_removed += removed;
        }

        if !remote_changed {
            meta.last_etag = remote_etag;
            meta.last_sync_at = Some(now);
            return Ok(SyncReport {
                added_locally: total_added,
                updated_locally: total_updated,
                removed_locally: total_removed,
                pulled,
                pushed: false,
                total_entries: merged.entries.len(),
                synced_at: now,
            });
        }

        if cancel.is_cancelled() {
            return Err(SyncError::Cancelled);
        }

        let sealed = seal_vault_with_iterations(&merged, passphrase, seal_iterations)
            .map_err(map_vault_error)?;
        match backend.push(&sealed, remote_etag.as_deref(), cancel)? {
            PutOutcome::Stored { etag } => {
                meta.last_etag = etag;
                meta.last_sync_at = Some(now);
                return Ok(SyncReport {
                    added_locally: total_added,
                    updated_locally: total_updated,
                    removed_locally: total_removed,
                    pulled,
                    pushed: true,
                    total_entries: merged.entries.len(),
                    synced_at: now,
                });
            }
            PutOutcome::Conflict => {
                // Another device pushed first; re-pull and merge cleanly on next attempt.
                continue;
            }
        }
    }

    Err(SyncError::Conflict)
}

fn map_vault_error(error: Error) -> SyncError {
    match error {
        Error::Password => SyncError::WrongPassphrase,
        Error::LimitExceeded(_) => SyncError::TooLarge,
        Error::Cancelled => SyncError::Cancelled,
        Error::Corrupt(detail) | Error::Unsupported(detail) => SyncError::CorruptVault(detail),
        Error::Io(err) => SyncError::Network(err.to_string()),
        other => SyncError::CorruptVault(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passwords::{remember_archive_password, MemoryStore};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeBackend {
        state: Mutex<Option<RemoteVault>>,
        etag_counter: AtomicUsize,
        fail_next_puts: AtomicUsize,
        concurrent_inject: Mutex<Option<Vec<u8>>>,
    }

    impl FakeBackend {
        fn empty() -> Self {
            Self {
                state: Mutex::new(None),
                etag_counter: AtomicUsize::new(0),
                fail_next_puts: AtomicUsize::new(0),
                concurrent_inject: Mutex::new(None),
            }
        }

        fn current_bytes(&self) -> Option<Vec<u8>> {
            self.state.lock().unwrap().as_ref().map(|r| r.bytes.clone())
        }
    }

    impl VaultSyncBackend for FakeBackend {
        fn test_connection(&self, cancel: &CancelToken) -> SyncResult<()> {
            if cancel.is_cancelled() {
                return Err(SyncError::Cancelled);
            }
            Ok(())
        }

        fn pull(&self, cancel: &CancelToken) -> SyncResult<Option<RemoteVault>> {
            if cancel.is_cancelled() {
                return Err(SyncError::Cancelled);
            }
            Ok(self.state.lock().unwrap().clone())
        }

        fn push(
            &self,
            bytes: &[u8],
            expected_etag: Option<&str>,
            cancel: &CancelToken,
        ) -> SyncResult<PutOutcome> {
            if cancel.is_cancelled() {
                return Err(SyncError::Cancelled);
            }
            if self.fail_next_puts.load(Ordering::SeqCst) > 0 {
                self.fail_next_puts.fetch_sub(1, Ordering::SeqCst);
                if let Some(injected) = self.concurrent_inject.lock().unwrap().take() {
                    let seq = self.etag_counter.fetch_add(1, Ordering::SeqCst) + 1;
                    *self.state.lock().unwrap() = Some(RemoteVault {
                        bytes: injected,
                        etag: Some(format!("\"v{seq}\"")),
                    });
                }
                return Ok(PutOutcome::Conflict);
            }
            let mut guard = self.state.lock().unwrap();
            let current_etag = guard.as_ref().and_then(|r| r.etag.as_deref());
            if current_etag != expected_etag {
                return Ok(PutOutcome::Conflict);
            }
            let seq = self.etag_counter.fetch_add(1, Ordering::SeqCst) + 1;
            let etag = Some(format!("\"v{seq}\""));
            *guard = Some(RemoteVault {
                bytes: bytes.to_vec(),
                etag: etag.clone(),
            });
            Ok(PutOutcome::Stored { etag })
        }
    }

    fn fp(ch: char) -> String {
        format!("v1:b3s:2048:{}", ch.to_string().repeat(64))
    }

    #[test]
    fn webdav_url_builder_validates_https_escapes_segments_and_blocks_traversal() {
        let paths = build_webdav_urls(
            "https://dav.jianguoyun.com/dav",
            "RustZIP/my vault/vault.rzvault",
            false,
        )
        .unwrap();
        assert_eq!(paths.probe_url, "https://dav.jianguoyun.com/dav/");
        assert_eq!(
            paths.collection_urls,
            vec![
                "https://dav.jianguoyun.com/dav/RustZIP/",
                "https://dav.jianguoyun.com/dav/RustZIP/my%20vault/",
            ]
        );
        assert_eq!(
            paths.file_url,
            "https://dav.jianguoyun.com/dav/RustZIP/my%20vault/vault.rzvault"
        );

        assert!(matches!(
            build_webdav_urls("http://dav.jianguoyun.com/dav", "vault.rzvault", false),
            Err(SyncError::InvalidConfig(_))
        ));
        assert!(matches!(
            build_webdav_urls("https://user:pw@dav.jianguoyun.com/dav", "v.rzvault", false),
            Err(SyncError::InvalidConfig(_))
        ));
        assert!(matches!(
            build_webdav_urls("https://dav.jianguoyun.com/dav?x=1", "v.rzvault", false),
            Err(SyncError::InvalidConfig(_))
        ));
        assert!(matches!(
            build_webdav_urls("https://dav.jianguoyun.com/dav", "../escape.rzvault", false),
            Err(SyncError::InvalidConfig(_))
        ));
        assert!(build_webdav_urls("http://127.0.0.1:8080/dav", "a/b.rzvault", true).is_ok());
        assert!(build_webdav_urls("http://example.com/dav", "a/b.rzvault", true).is_err());
    }

    #[test]
    fn two_devices_sync_fingerprints_deletions_and_converge_without_redundant_pushes() {
        let backend = FakeBackend::empty();
        let cancel = CancelToken::new();

        // Device A saves an archive password with its content fingerprint and syncs.
        let store_a = MemoryStore::default();
        let mut meta_a = VaultMeta::default();
        let fp_a = fp('a');
        remember_archive_password(
            &store_a,
            &mut meta_a,
            "project.7z",
            Some(&fp_a),
            "pw-1",
            100,
        )
        .unwrap();

        let report_a = sync_vault_with_kdf(
            &backend,
            &store_a,
            &mut meta_a,
            "sync-master",
            100,
            &cancel,
            1_000,
            1_000,
        )
        .unwrap();
        assert!(report_a.pushed);
        assert!(!report_a.pulled);
        assert_eq!(report_a.total_entries, 1);

        // Device B pulls on startup and immediately gets both the password and its fingerprint.
        let store_b = MemoryStore::default();
        let mut meta_b = VaultMeta::default();
        let report_b = sync_vault_with_kdf(
            &backend,
            &store_b,
            &mut meta_b,
            "sync-master",
            110,
            &cancel,
            1_000,
            1_000,
        )
        .unwrap();
        assert!(report_b.pulled);
        assert!(!report_b.pushed);
        assert_eq!(report_b.added_locally, 1);
        assert_eq!(store_b.get("project.7z").as_deref(), Some("pw-1"));
        assert_eq!(meta_b.labels_for_fingerprint(&fp_a), vec!["project.7z"]);

        // Device B adds a new entry and deletes project.7z; Device A syncs and observes both.
        let fp_b = fp('b');
        remember_archive_password(
            &store_b,
            &mut meta_b,
            "photos.zip",
            Some(&fp_b),
            "pw-2",
            200,
        )
        .unwrap();
        store_b.delete("project.7z").unwrap();
        meta_b.record_delete("project.7z", 210);

        let report_b2 = sync_vault_with_kdf(
            &backend,
            &store_b,
            &mut meta_b,
            "sync-master",
            220,
            &cancel,
            1_000,
            1_000,
        )
        .unwrap();
        assert!(report_b2.pushed);

        let report_a2 = sync_vault_with_kdf(
            &backend,
            &store_a,
            &mut meta_a,
            "sync-master",
            230,
            &cancel,
            1_000,
            1_000,
        )
        .unwrap();
        assert!(report_a2.pulled);
        assert!(!report_a2.pushed);
        assert_eq!(report_a2.added_locally, 1);
        assert_eq!(report_a2.removed_locally, 1);
        assert_eq!(store_a.get("project.7z"), None);
        assert_eq!(store_a.get("photos.zip").as_deref(), Some("pw-2"));
        assert_eq!(meta_a.labels_for_fingerprint(&fp_b), vec!["photos.zip"]);
    }

    #[test]
    fn concurrent_put_conflict_repulls_merges_and_retries() {
        let backend = FakeBackend::empty();
        let cancel = CancelToken::new();

        // Prepare a remote update from Device B that arrives mid-flight while Device A pushes.
        let store_b = MemoryStore::default();
        let mut meta_b = VaultMeta::default();
        remember_archive_password(&store_b, &mut meta_b, "from-b.zip", None, "pw-b", 120).unwrap();
        let snap_b = export_snapshot(&store_b, &meta_b, 120).unwrap();
        let sealed_b = seal_vault_with_iterations(&snap_b, "pass", 1_000).unwrap();

        *backend.concurrent_inject.lock().unwrap() = Some(sealed_b);
        backend.fail_next_puts.store(1, Ordering::SeqCst);

        let store_a = MemoryStore::default();
        let mut meta_a = VaultMeta::default();
        remember_archive_password(&store_a, &mut meta_a, "from-a.zip", None, "pw-a", 110).unwrap();

        let report = sync_vault_with_kdf(
            &backend,
            &store_a,
            &mut meta_a,
            "pass",
            130,
            &cancel,
            1_000,
            1_000,
        )
        .unwrap();
        assert!(report.pushed);
        assert_eq!(report.added_locally, 1);
        assert_eq!(report.total_entries, 2);
        assert_eq!(store_a.get("from-a.zip").as_deref(), Some("pw-a"));
        assert_eq!(store_a.get("from-b.zip").as_deref(), Some("pw-b"));

        // Verify remote now holds both merged entries.
        let remote_bytes = backend.current_bytes().unwrap();
        let remote_snap = open_vault_with_min_iterations(&remote_bytes, "pass", 1_000).unwrap();
        assert_eq!(remote_snap.entries.len(), 2);
    }

    #[test]
    fn wrong_passphrase_and_cancellation_and_memory_secrets_behave_cleanly() {
        let backend = FakeBackend::empty();
        let store = MemoryStore::default();
        let mut meta = VaultMeta::default();
        remember_archive_password(&store, &mut meta, "a.zip", None, "pw", 10).unwrap();

        let cancel = CancelToken::new();
        sync_vault_with_kdf(
            &backend,
            &store,
            &mut meta,
            "right-pass",
            10,
            &cancel,
            1_000,
            1_000,
        )
        .unwrap();

        let store2 = MemoryStore::default();
        let mut meta2 = VaultMeta::default();
        let err = sync_vault_with_kdf(
            &backend,
            &store2,
            &mut meta2,
            "wrong-pass",
            20,
            &cancel,
            1_000,
            1_000,
        )
        .unwrap_err();
        assert_eq!(err, SyncError::WrongPassphrase);

        cancel.cancel();
        let err = sync_vault_with_kdf(
            &backend,
            &store2,
            &mut meta2,
            "right-pass",
            20,
            &cancel,
            1_000,
            1_000,
        )
        .unwrap_err();
        assert_eq!(err, SyncError::Cancelled);

        let secrets = MemorySyncSecrets::default();
        assert!(secrets.get_webdav_password().unwrap().is_none());
        secrets.set_webdav_password("app-pw").unwrap();
        secrets.set_vault_passphrase("vault-pw").unwrap();
        assert_eq!(
            secrets
                .get_webdav_password()
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("app-pw")
        );
        assert_eq!(
            secrets
                .get_vault_passphrase()
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("vault-pw")
        );
        secrets.delete_webdav_password().unwrap();
        secrets.delete_vault_passphrase().unwrap();
        assert!(secrets.get_webdav_password().unwrap().is_none());
        assert!(secrets.get_vault_passphrase().unwrap().is_none());
    }

    #[test]
    fn sync_handles_empty_vault_exhausted_conflicts_corrupt_remote_and_url_edge_cases() {
        // URL builder boundary cases.
        assert!(build_webdav_urls("", "vault.rzvault", false).is_err());
        assert!(build_webdav_urls("not a url", "vault.rzvault", false).is_err());
        assert!(build_webdav_urls("file:///tmp/dav", "vault.rzvault", true).is_err());
        assert!(build_webdav_urls("https://dav.example.com/dav", "", false).is_err());
        assert!(build_webdav_urls("https://dav.example.com/dav", "///", false).is_err());
        assert!(build_webdav_urls("https://dav.example.com/dav", "a\\b.rzvault", false).is_err());
        assert!(build_webdav_urls("https://dav.example.com/dav", "./a.rzvault", false).is_err());
        assert!(build_webdav_urls("https://dav.example.com/dav", "a/\x01.rzvault", false).is_err());
        let root_file =
            build_webdav_urls("https://dav.example.com/dav/", "vault.rzvault", false).unwrap();
        assert!(root_file.collection_urls.is_empty());
        assert_eq!(
            root_file.file_url,
            "https://dav.example.com/dav/vault.rzvault"
        );
        assert!(build_webdav_urls("http://localhost:8080/dav", "v.rzvault", true).is_ok());

        // Display strings for every SyncError variant.
        for err in [
            SyncError::InvalidConfig("x".into()),
            SyncError::AuthFailed,
            SyncError::RateLimited,
            SyncError::WrongPassphrase,
            SyncError::CorruptVault("x".into()),
            SyncError::TooLarge,
            SyncError::Conflict,
            SyncError::Keychain("x".into()),
            SyncError::Network("x".into()),
            SyncError::Cancelled,
        ] {
            assert!(!err.to_string().is_empty());
        }

        // Empty local + empty remote succeeds without pushing.
        let backend = FakeBackend::empty();
        let store = MemoryStore::default();
        let mut meta = VaultMeta::default();
        let cancel = CancelToken::new();
        let empty_rep = sync_vault_with_kdf(
            &backend, &store, &mut meta, "pass", 50, &cancel, 1_000, 1_000,
        )
        .unwrap();
        assert!(!empty_rep.pulled);
        assert!(!empty_rep.pushed);
        assert_eq!(meta.last_sync_at, Some(50));

        // Empty passphrase rejected.
        assert!(matches!(
            sync_vault_with_kdf(&backend, &store, &mut meta, "", 50, &cancel, 1_000, 1_000),
            Err(SyncError::InvalidConfig(_))
        ));

        // Oversized remote blob -> TooLarge.
        *backend.state.lock().unwrap() = Some(RemoteVault {
            bytes: vec![0u8; MAX_VAULT_BYTES + 1],
            etag: Some("\"big\"".into()),
        });
        assert_eq!(
            sync_vault_with_kdf(&backend, &store, &mut meta, "pass", 60, &cancel, 1_000, 1_000),
            Err(SyncError::TooLarge)
        );

        // Corrupt remote blob -> CorruptVault.
        *backend.state.lock().unwrap() = Some(RemoteVault {
            bytes: b"not-a-vault".to_vec(),
            etag: Some("\"bad\"".into()),
        });
        assert!(matches!(
            sync_vault_with_kdf(&backend, &store, &mut meta, "pass", 60, &cancel, 1_000, 1_000),
            Err(SyncError::CorruptVault(_))
        ));

        // Exhausted conflicts (3 consecutive 412s) -> SyncError::Conflict.
        *backend.state.lock().unwrap() = None;
        backend
            .fail_next_puts
            .store(MAX_CONFLICT_RETRIES, Ordering::SeqCst);
        remember_archive_password(&store, &mut meta, "x.zip", None, "pw", 70).unwrap();
        assert_eq!(
            sync_vault_with_kdf(&backend, &store, &mut meta, "pass", 70, &cancel, 1_000, 1_000),
            Err(SyncError::Conflict)
        );

        // Arc<MemorySyncSecrets> delegates all trait methods.
        let arc_secrets: Arc<dyn SyncSecretStore> = Arc::new(MemorySyncSecrets::default());
        arc_secrets.set_webdav_password("dav").unwrap();
        arc_secrets.set_vault_passphrase("master").unwrap();
        assert_eq!(
            arc_secrets
                .get_webdav_password()
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("dav")
        );
        assert_eq!(
            arc_secrets
                .get_vault_passphrase()
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("master")
        );
        arc_secrets.delete_webdav_password().unwrap();
        arc_secrets.delete_vault_passphrase().unwrap();
        assert!(arc_secrets.get_webdav_password().unwrap().is_none());
        assert!(arc_secrets.get_vault_passphrase().unwrap().is_none());
    }
}
