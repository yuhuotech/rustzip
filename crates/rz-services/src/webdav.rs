//! HTTPS-only WebDAV transport for encrypted password vault sync.
//!
//! Designed for standard WebDAV endpoints including Jianguoyun (坚果云), Nextcloud,
//! Synology NAS, Alist, and self-hosted WebDAV gateways. Redirects are disabled so
//! Basic Auth credentials are never forwarded to another host.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use rz_app::vault_crypto::MAX_VAULT_BYTES;
use rz_app::vault_sync::{
    build_webdav_urls, PutOutcome, RemoteVault, SyncError, SyncResult, VaultSyncBackend,
    WebDavPaths,
};
use rz_core::CancelToken;
use std::fmt;
use std::io::Read;
use std::time::Duration;
use ureq::Agent;
use zeroize::Zeroizing;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const READ_CHUNK_BYTES: usize = 64 * 1024;

/// WebDAV backend storing a single end-to-end encrypted `.rzvault` file.
pub struct WebDavVaultBackend {
    agent: Agent,
    paths: WebDavPaths,
    auth_header: Zeroizing<String>,
}

impl fmt::Debug for WebDavVaultBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebDavVaultBackend")
            .field("file_url", &self.paths.file_url)
            .field("auth_header", &"<redacted>")
            .finish()
    }
}

impl WebDavVaultBackend {
    /// Creates an HTTPS-only WebDAV sync client.
    pub fn new(
        base_url: &str,
        username: &str,
        password: &str,
        remote_path: &str,
    ) -> SyncResult<Self> {
        Self::build(base_url, username, password, remote_path, false)
    }

    /// Allows plain `http://` on loopback addresses only, for automated tests.
    pub fn insecure_for_tests(
        base_url: &str,
        username: &str,
        password: &str,
        remote_path: &str,
    ) -> SyncResult<Self> {
        Self::build(base_url, username, password, remote_path, true)
    }

    fn build(
        base_url: &str,
        username: &str,
        password: &str,
        remote_path: &str,
        allow_insecure_http: bool,
    ) -> SyncResult<Self> {
        let user = username.trim();
        if user.is_empty() || password.is_empty() {
            return Err(SyncError::InvalidConfig(
                "WebDAV username and password are required".into(),
            ));
        }
        if user.contains(':') || user.chars().any(char::is_control) {
            return Err(SyncError::InvalidConfig(
                "WebDAV username contains invalid characters".into(),
            ));
        }
        let paths = build_webdav_urls(base_url, remote_path, allow_insecure_http)?;
        let raw_creds = Zeroizing::new(format!("{user}:{password}"));
        let encoded = Zeroizing::new(BASE64.encode(raw_creds.as_bytes()));
        let auth_header = Zeroizing::new(format!("Basic {}", encoded.as_str()));

        let agent: Agent = Agent::config_builder()
            .timeout_global(Some(REQUEST_TIMEOUT))
            .https_only(!allow_insecure_http)
            .max_redirects(0)
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .user_agent(concat!("RustZIP/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();

        Ok(Self {
            agent,
            paths,
            auth_header,
        })
    }

    fn ensure_collections(&self, cancel: &CancelToken) -> SyncResult<()> {
        for collection_url in &self.paths.collection_urls {
            if cancel.is_cancelled() {
                return Err(SyncError::Cancelled);
            }
            let req = ureq::http::Request::builder()
                .method("MKCOL")
                .uri(collection_url.as_str())
                .header("Authorization", self.auth_header.as_str())
                .body(())
                .map_err(|e| SyncError::Network(e.to_string()))?;
            let resp = self
                .agent
                .run(req)
                .map_err(|e| SyncError::Network(e.to_string()))?;
            let status = resp.status().as_u16();
            match status {
                200 | 201 | 204 | 301 | 405 => {}
                401 | 403 => return Err(SyncError::AuthFailed),
                429 | 503 => return Err(SyncError::RateLimited),
                other => {
                    return Err(SyncError::Network(format!(
                        "MKCOL failed with HTTP status {other}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn put_once(
        &self,
        bytes: &[u8],
        expected_etag: Option<&str>,
        use_if_none_match: bool,
    ) -> SyncResult<PutResponse> {
        let mut req = self
            .agent
            .put(&self.paths.file_url)
            .header("Authorization", self.auth_header.as_str())
            .header("Content-Type", "application/octet-stream");
        if let Some(etag) = expected_etag {
            req = req.header("If-Match", etag);
        } else if use_if_none_match {
            req = req.header("If-None-Match", "*");
        }
        let resp = req
            .send(bytes)
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        let etag = extract_etag(&resp);
        Ok(PutResponse { status, etag })
    }
}

struct PutResponse {
    status: u16,
    etag: Option<String>,
}

fn extract_etag(resp: &ureq::http::Response<ureq::Body>) -> Option<String> {
    resp.headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 256)
        .map(str::to_string)
}

impl VaultSyncBackend for WebDavVaultBackend {
    fn test_connection(&self, cancel: &CancelToken) -> SyncResult<()> {
        if cancel.is_cancelled() {
            return Err(SyncError::Cancelled);
        }
        let req = ureq::http::Request::builder()
            .method("OPTIONS")
            .uri(self.paths.probe_url.as_str())
            .header("Authorization", self.auth_header.as_str())
            .body(())
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let resp = self
            .agent
            .run(req)
            .map_err(|e| SyncError::Network(e.to_string()))?;
        match resp.status().as_u16() {
            200..=299 => Ok(()),
            401 | 403 => Err(SyncError::AuthFailed),
            429 | 503 => Err(SyncError::RateLimited),
            405 => {
                if cancel.is_cancelled() {
                    return Err(SyncError::Cancelled);
                }
                let head = self
                    .agent
                    .head(&self.paths.file_url)
                    .header("Authorization", self.auth_header.as_str())
                    .call()
                    .map_err(|e| SyncError::Network(e.to_string()))?;
                match head.status().as_u16() {
                    200..=299 | 404 => Ok(()),
                    401 | 403 => Err(SyncError::AuthFailed),
                    429 | 503 => Err(SyncError::RateLimited),
                    other => Err(SyncError::Network(format!("HTTP status {other}"))),
                }
            }
            other => Err(SyncError::Network(format!("HTTP status {other}"))),
        }
    }

    fn pull(&self, cancel: &CancelToken) -> SyncResult<Option<RemoteVault>> {
        if cancel.is_cancelled() {
            return Err(SyncError::Cancelled);
        }
        let mut resp = self
            .agent
            .get(&self.paths.file_url)
            .header("Authorization", self.auth_header.as_str())
            .call()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        match status {
            404 => return Ok(None),
            401 | 403 => return Err(SyncError::AuthFailed),
            429 | 503 => return Err(SyncError::RateLimited),
            200 => {}
            other => return Err(SyncError::Network(format!("GET failed: HTTP {other}"))),
        }
        let etag = extract_etag(&resp);
        let mut reader = resp
            .body_mut()
            .with_config()
            .limit((MAX_VAULT_BYTES + 1) as u64)
            .reader();
        let mut bytes = Vec::new();
        let mut chunk = [0u8; READ_CHUNK_BYTES];
        loop {
            if cancel.is_cancelled() {
                return Err(SyncError::Cancelled);
            }
            let count = reader
                .read(&mut chunk)
                .map_err(|e| SyncError::Network(e.to_string()))?;
            if count == 0 {
                break;
            }
            if bytes.len().saturating_add(count) > MAX_VAULT_BYTES {
                return Err(SyncError::TooLarge);
            }
            bytes.extend_from_slice(&chunk[..count]);
        }
        Ok(Some(RemoteVault { bytes, etag }))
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
        if bytes.len() > MAX_VAULT_BYTES {
            return Err(SyncError::TooLarge);
        }
        if expected_etag.is_none() && !self.paths.collection_urls.is_empty() {
            self.ensure_collections(cancel)?;
        }

        let mut res = self.put_once(bytes, expected_etag, expected_etag.is_none())?;
        // Some minimal WebDAV servers reject `If-None-Match: *` with 400 or 501.
        if expected_etag.is_none() && matches!(res.status, 400 | 501) {
            res = self.put_once(bytes, None, false)?;
        }
        // If parent directory vanished remotely, recreate collections once and retry PUT.
        if matches!(res.status, 404 | 409) && !self.paths.collection_urls.is_empty() {
            self.ensure_collections(cancel)?;
            res = self.put_once(bytes, expected_etag, false)?;
        }

        match res.status {
            200 | 201 | 204 => Ok(PutOutcome::Stored { etag: res.etag }),
            412 => Ok(PutOutcome::Conflict),
            401 | 403 => Err(SyncError::AuthFailed),
            429 | 503 => Err(SyncError::RateLimited),
            other => Err(SyncError::Network(format!("PUT failed: HTTP {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use rz_app::passwords::{remember_archive_password, MemoryStore, SecretStore, VaultMeta};
    use rz_app::vault_sync::sync_vault;
    use std::collections::{HashMap, HashSet};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    struct MockWebDav {
        addr: String,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
        force_status: Arc<Mutex<Option<u16>>>,
    }

    impl MockWebDav {
        fn start(expected_user: &str, expected_pass: &str) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = format!("http://{}/dav", listener.local_addr().unwrap());
            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = stop.clone();
            let expected_auth = format!(
                "Basic {}",
                BASE64.encode(format!("{expected_user}:{expected_pass}"))
            );
            let force_status: Arc<Mutex<Option<u16>>> = Arc::new(Mutex::new(None));
            let forced = force_status.clone();

            let handle = thread::spawn(move || {
                let mut collections: HashSet<String> = HashSet::from(["/dav/".to_string()]);
                let mut files: HashMap<String, (Vec<u8>, String)> = HashMap::new();
                let mut etag_seq = 0u64;

                while !stop_flag.load(Ordering::Relaxed) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    stream.set_nonblocking(false).unwrap();
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut request_line = String::new();
                    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_string();
                    let path = parts.next().unwrap_or_default().to_string();
                    let mut headers = HashMap::new();
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0
                            || line == "\r\n"
                            || line == "\n"
                        {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                        }
                    }
                    let content_len: usize = headers
                        .get("content-length")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let mut body = vec![0u8; content_len];
                    if content_len > 0 {
                        let _ = reader.read_exact(&mut body);
                    }

                    if let Some(code) = *forced.lock().unwrap() {
                        let resp = format!(
                            "HTTP/1.1 {code} Forced\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        continue;
                    }

                    if headers.get("authorization").map(String::as_str)
                        != Some(expected_auth.as_str())
                    {
                        let _ = stream.write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        continue;
                    }

                    match method.as_str() {
                        "OPTIONS" => {
                            let _ = stream.write_all(
                                b"HTTP/1.1 200 OK\r\nAllow: OPTIONS, GET, PUT, MKCOL, HEAD\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                        "MKCOL" => {
                            let normalized = if path.ends_with('/') {
                                path.clone()
                            } else {
                                format!("{path}/")
                            };
                            if collections.contains(&normalized) {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                            } else {
                                collections.insert(normalized);
                                let _ = stream.write_all(
                                    b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                            }
                        }
                        "GET" => {
                            if let Some((data, etag)) = files.get(&path) {
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    data.len()
                                );
                                let _ = stream.write_all(hdr.as_bytes());
                                let _ = stream.write_all(data);
                            } else {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                            }
                        }
                        "PUT" => {
                            let parent = path
                                .rsplit_once('/')
                                .map(|(dir, _)| format!("{dir}/"))
                                .unwrap_or_else(|| "/".into());
                            if !collections.contains(&parent) {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                continue;
                            }
                            if let Some(if_match) = headers.get("if-match") {
                                let cur = files.get(&path).map(|(_, e)| e.as_str());
                                if cur != Some(if_match.as_str()) {
                                    let _ = stream.write_all(
                                        b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    );
                                    continue;
                                }
                            } else if headers.get("if-none-match").map(String::as_str) == Some("*")
                                && files.contains_key(&path)
                            {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                continue;
                            }
                            etag_seq += 1;
                            let etag = format!("\"etag-{etag_seq}\"");
                            files.insert(path, (body, etag.clone()));
                            let hdr = format!(
                                "HTTP/1.1 201 Created\r\nETag: {etag}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                        }
                        _ => {
                            let _ = stream.write_all(
                                b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    }
                }
            });

            Self {
                addr,
                stop,
                handle: Some(handle),
                force_status,
            }
        }
    }

    impl Drop for MockWebDav {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    #[test]
    fn webdav_end_to_end_sync_with_real_http_server_and_error_classification() {
        let server = MockWebDav::start("alice@example.com", "app-secret");
        let cancel = CancelToken::new();

        // Production constructor refuses plain HTTP.
        assert!(matches!(
            WebDavVaultBackend::new(
                &server.addr,
                "alice@example.com",
                "app-secret",
                "RustZIP/vault.rzvault"
            ),
            Err(SyncError::InvalidConfig(_))
        ));

        let backend = WebDavVaultBackend::insecure_for_tests(
            &server.addr,
            "alice@example.com",
            "app-secret",
            "RustZIP/vault.rzvault",
        )
        .unwrap();
        assert!(!format!("{backend:?}").contains("app-secret"));
        backend.test_connection(&cancel).unwrap();

        // Wrong credentials -> AuthFailed.
        let bad_auth = WebDavVaultBackend::insecure_for_tests(
            &server.addr,
            "alice@example.com",
            "wrong",
            "RustZIP/vault.rzvault",
        )
        .unwrap();
        assert_eq!(
            bad_auth.test_connection(&cancel),
            Err(SyncError::AuthFailed)
        );

        // Real full end-to-end sync across two stores over HTTP WebDAV.
        let store_a = MemoryStore::default();
        let mut meta_a = VaultMeta::default();
        let fp = format!("v1:b3s:1024:{}", "9".repeat(64));
        remember_archive_password(
            &store_a,
            &mut meta_a,
            "work.7z",
            Some(&fp),
            "top-secret",
            100,
        )
        .unwrap();
        let rep_a = sync_vault(
            &backend,
            &store_a,
            &mut meta_a,
            "vault-master",
            100,
            &cancel,
        )
        .unwrap();
        assert!(rep_a.pushed);
        assert!(meta_a.last_etag.is_some());

        // Stale ETag gets HTTP 412 Conflict.
        assert_eq!(
            backend.push(b"stale", Some("\"old\""), &cancel).unwrap(),
            PutOutcome::Conflict
        );

        let store_b = MemoryStore::default();
        let mut meta_b = VaultMeta::default();
        let rep_b = sync_vault(
            &backend,
            &store_b,
            &mut meta_b,
            "vault-master",
            120,
            &cancel,
        )
        .unwrap();
        assert!(rep_b.pulled);
        assert!(!rep_b.pushed);
        assert_eq!(store_b.get("work.7z").as_deref(), Some("top-secret"));
        assert_eq!(meta_b.labels_for_fingerprint(&fp), vec!["work.7z"]);

        // Jianguoyun-style 503 rate limit is classified cleanly.
        *server.force_status.lock().unwrap() = Some(503);
        assert_eq!(backend.pull(&cancel), Err(SyncError::RateLimited));
        assert_eq!(
            backend.test_connection(&cancel),
            Err(SyncError::RateLimited)
        );
        assert_eq!(
            backend.push(b"data", None, &cancel),
            Err(SyncError::RateLimited)
        );
        *server.force_status.lock().unwrap() = None;

        // Oversized upload is rejected before hitting the network.
        assert_eq!(
            backend.push(&vec![0u8; MAX_VAULT_BYTES + 1], None, &cancel),
            Err(SyncError::TooLarge)
        );

        // Input validation & cancellation.
        assert!(matches!(
            WebDavVaultBackend::insecure_for_tests(&server.addr, "", "pw", "v.rzvault"),
            Err(SyncError::InvalidConfig(_))
        ));
        assert!(matches!(
            WebDavVaultBackend::insecure_for_tests(&server.addr, "bad:user", "pw", "v.rzvault"),
            Err(SyncError::InvalidConfig(_))
        ));
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert_eq!(
            backend.test_connection(&cancelled),
            Err(SyncError::Cancelled)
        );
        assert_eq!(backend.pull(&cancelled), Err(SyncError::Cancelled));
        assert_eq!(
            backend.push(b"x", None, &cancelled),
            Err(SyncError::Cancelled)
        );

        // OPTIONS -> 405 falls back to HEAD; 404 on HEAD counts as reachable.
        *server.force_status.lock().unwrap() = Some(405);
        assert!(matches!(
            backend.test_connection(&cancel),
            Err(SyncError::Network(_))
        ));
        *server.force_status.lock().unwrap() = None;
    }

    #[test]
    fn webdav_handles_options_405_fallback_if_none_match_501_and_oversized_get() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}/dav", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            // 1. OPTIONS -> 405, 2. HEAD -> 404 (connection OK)
            // 3. PUT with If-None-Match: * -> 501, 4. fallback PUT without If-None-Match -> 201
            // 5. GET -> body larger than MAX_VAULT_BYTES
            for step in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                match step {
                    0 => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    1 => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    2 => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 501 Not Implemented\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    3 => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 201 Created\r\nETag: \"v1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    _ => {
                        let big_len = MAX_VAULT_BYTES + 16;
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {big_len}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&vec![b'z'; big_len]);
                    }
                }
            }
        });

        let backend =
            WebDavVaultBackend::insecure_for_tests(&addr, "u", "p", "vault.rzvault").unwrap();
        let cancel = CancelToken::new();
        backend.test_connection(&cancel).unwrap();
        assert_eq!(
            backend.push(b"abc", None, &cancel).unwrap(),
            PutOutcome::Stored {
                etag: Some("\"v1\"".into())
            }
        );
        assert_eq!(backend.pull(&cancel), Err(SyncError::TooLarge));
        handle.join().unwrap();
    }

    /// Runs a live end-to-end sync against a real HTTPS WebDAV server specified by a
    /// 3-line file (`url`, `username`, `password`) in `RZ_WEBDAV_TEST_FILE`.
    /// Never runs in normal CI; invoke explicitly with:
    /// `RZ_WEBDAV_TEST_FILE=/tmp/webdav.txt cargo test -p rz-services --lib live_webdav -- --ignored --nocapture`
    #[test]
    #[ignore = "connects to a real WebDAV server specified by RZ_WEBDAV_TEST_FILE"]
    fn live_webdav_roundtrip_and_cleanup() {
        let cred_path = std::env::var("RZ_WEBDAV_TEST_FILE")
            .expect("set RZ_WEBDAV_TEST_FILE to a 3-line file (url, username, password)");
        let raw = Zeroizing::new(std::fs::read_to_string(&cred_path).expect("read cred file"));
        let mut lines = raw.lines().map(str::trim).filter(|l| !l.is_empty());
        let base_url = lines.next().expect("line 1: WebDAV URL").to_string();
        let username = lines.next().expect("line 2: username").to_string();
        let password = Zeroizing::new(lines.next().expect("line 3: password").to_string());

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let remote_dir = format!("rustzip-e2e-test-{}-{nonce}", std::process::id());
        let remote_path = format!("{remote_dir}/vault.rzvault");

        let backend =
            WebDavVaultBackend::new(&base_url, &username, password.as_str(), &remote_path)
                .expect("build WebDavVaultBackend");

        struct Cleanup<'a>(&'a WebDavVaultBackend);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let delete_url = |url: &str| {
                    let _ = self
                        .0
                        .agent
                        .delete(url)
                        .header("Authorization", self.0.auth_header.as_str())
                        .call();
                };
                delete_url(&self.0.paths.file_url);
                for col in self.0.paths.collection_urls.iter().rev() {
                    delete_url(col);
                }
            }
        }
        let _cleanup = Cleanup(&backend);

        let cancel = CancelToken::new();

        // 1. Test connection (OPTIONS or HEAD fallback).
        backend
            .test_connection(&cancel)
            .expect("1. test_connection failed");
        println!("[OK] 1. test_connection succeeded");

        // 2. Pull on brand-new path must return Ok(None).
        let initial = backend.pull(&cancel).expect("2. initial pull failed");
        assert!(initial.is_none(), "expected 404/None for fresh remote path");
        println!("[OK] 2. initial pull returned None (404)");

        // 3. Device A stores password + content fingerprint and syncs (MKCOL + PUT).
        let store_a = MemoryStore::default();
        let mut meta_a = VaultMeta::default();
        let fp = format!("v1:b3s:4096:{}", "a".repeat(64));
        remember_archive_password(
            &store_a,
            &mut meta_a,
            "live-test.7z",
            Some(&fp),
            "live-secret-pw",
            1_700_000_100,
        )
        .unwrap();
        let rep_a = sync_vault(
            &backend,
            &store_a,
            &mut meta_a,
            "live-e2ee-master-pass",
            1_700_000_100,
            &cancel,
        )
        .expect("3. Device A initial sync_vault failed");
        assert!(rep_a.pushed);
        assert!(!rep_a.pulled);
        println!(
            "[OK] 3. Device A pushed encrypted vault (etag={:?})",
            meta_a.last_etag
        );

        // 4. Raw remote blob is encrypted RZV1 and leaks no plaintext.
        let raw_remote = backend
            .pull(&cancel)
            .expect("4. raw pull failed")
            .expect("4. expected remote blob");
        assert!(raw_remote.bytes.starts_with(b"RZV1"));
        assert!(!raw_remote.bytes.windows(14).any(|w| w == b"live-secret-pw"));
        assert!(!raw_remote.bytes.windows(12).any(|w| w == b"live-test.7z"));
        println!(
            "[OK] 4. remote blob verified encrypted ({} bytes, etag={:?})",
            raw_remote.bytes.len(),
            raw_remote.etag
        );

        // 5. Device B pulls & decrypts password + fingerprint.
        let store_b = MemoryStore::default();
        let mut meta_b = VaultMeta::default();
        let rep_b = sync_vault(
            &backend,
            &store_b,
            &mut meta_b,
            "live-e2ee-master-pass",
            1_700_000_120,
            &cancel,
        )
        .expect("5. Device B pull sync_vault failed");
        assert!(rep_b.pulled);
        assert!(!rep_b.pushed);
        assert_eq!(
            store_b.get("live-test.7z").as_deref(),
            Some("live-secret-pw")
        );
        assert_eq!(meta_b.labels_for_fingerprint(&fp), vec!["live-test.7z"]);
        println!("[OK] 5. Device B pulled and decrypted entry + fingerprint");

        // 6. Device B adds a second entry and deletes the first -> conditional PUT (If-Match).
        remember_archive_password(
            &store_b,
            &mut meta_b,
            "second.zip",
            None,
            "second-pw",
            1_700_000_200,
        )
        .unwrap();
        store_b.delete("live-test.7z").unwrap();
        meta_b.record_delete("live-test.7z", 1_700_000_210);
        let rep_b2 = sync_vault(
            &backend,
            &store_b,
            &mut meta_b,
            "live-e2ee-master-pass",
            1_700_000_220,
            &cancel,
        )
        .expect("6. Device B conditional update sync_vault failed");
        assert!(rep_b2.pushed);
        println!(
            "[OK] 6. Device B updated & deleted with If-Match (new etag={:?})",
            meta_b.last_etag
        );

        // 7. Device A pulls updates, converges, and repeat sync does not push redundantly.
        let rep_a2 = sync_vault(
            &backend,
            &store_a,
            &mut meta_a,
            "live-e2ee-master-pass",
            1_700_000_230,
            &cancel,
        )
        .expect("7. Device A convergence sync_vault failed");
        assert!(rep_a2.pulled);
        assert!(!rep_a2.pushed);
        assert_eq!(store_a.get("live-test.7z"), None);
        assert_eq!(store_a.get("second.zip").as_deref(), Some("second-pw"));

        let rep_a3 = sync_vault(
            &backend,
            &store_a,
            &mut meta_a,
            "live-e2ee-master-pass",
            1_700_000_240,
            &cancel,
        )
        .expect("7b. idempotent sync_vault failed");
        assert!(!rep_a3.pushed);
        println!("[OK] 7. Device A converged and repeat sync was idempotent");

        // 8. Wrong passphrase is rejected cleanly.
        let store_c = MemoryStore::default();
        let mut meta_c = VaultMeta::default();
        let err = sync_vault(
            &backend,
            &store_c,
            &mut meta_c,
            "wrong-passphrase",
            1_700_000_250,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err, SyncError::WrongPassphrase);
        println!("[OK] 8. wrong passphrase cleanly returned SyncError::WrongPassphrase");
    }
}
