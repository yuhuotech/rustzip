//! What the window does with the outside world: update checks, the anonymous install
//! report and remembered passwords. Everything that waits on a network or the keychain
//! runs on the background executor; the window only receives the result.

use crate::view::{MainView, Notice, PasswordTarget};
use gpui_kit::base::async_util::unbounded;
use gpui_kit::{Context, Window};
use rz_app::passwords::{
    MAX_AUTO_PASSWORD_CANDIDATES, PasswordBook, archive_fingerprint,
    archive_fingerprint_with_cancel, find_password_with_cancel, remember_archive_password,
};
use rz_app::stats::{StatsState, report_if_due};
use rz_app::update::{Fetcher, Update, Updater, current_platform};
use rz_core::CancelToken;
use rz_services::{
    HttpFetcher, HttpSender, UPDATE_MANIFEST_URL, UPDATE_PUBLIC_KEY, environment, stats_url,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub enum UpdateState {
    Available(Update),
    Downloading(Update, u8),
    Installing(Update),
}

#[derive(Debug, Clone)]
pub enum ManualUpdateCheck {
    Idle,
    Checking,
    UpToDate,
    Available(Update),
    Failed(String),
}

enum UpdateDownloadEvent {
    Progress(u8),
    Finished(std::result::Result<(), String>),
}

fn download_percent(received: u64, total: u64) -> u8 {
    if total == 0 {
        0
    } else {
        (((u128::from(received.min(total)) * 100) / u128::from(total)) as u8).min(99)
    }
}

enum PasswordSearchFailure {
    Keychain,
    Archive(rz_core::Error),
}

/// The name an archive is remembered under: its file name, never its location.
pub fn password_label(archive: &Path) -> String {
    archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn today() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs() / 86_400).unwrap_or(0))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn app_bundle_from_executable(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    if macos.file_name()?.to_string_lossy() != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()?.to_string_lossy() != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    (app.extension()?.to_string_lossy() == "app").then(|| app.to_path_buf())
}

#[cfg(target_os = "macos")]
fn install_macos_update(
    path: &Path,
    version: &str,
    language: &str,
    format: &str,
    sha256: &str,
    platform: &str,
    signature: &str,
) -> std::io::Result<()> {
    let executable = std::env::current_exe()?;
    let app = app_bundle_from_executable(&executable).ok_or_else(|| {
        std::io::Error::other("RustZIP must be running from an installed macOS app bundle")
    })?;
    let helper = app.join("Contents/Helpers/RustZIPUpdateHelper");
    if !helper.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "This RustZIP version does not include the macOS update helper",
        ));
    }

    let arguments: Vec<std::ffi::OsString> = vec![
        "--app".into(),
        app.into_os_string(),
        "--archive".into(),
        path.as_os_str().to_owned(),
        "--format".into(),
        format.into(),
        "--sha256".into(),
        sha256.into(),
        "--platform".into(),
        platform.into(),
        "--signature".into(),
        signature.into(),
        "--version".into(),
        version.into(),
        "--language".into(),
        language.into(),
        "--pid".into(),
        std::process::id().to_string().into(),
        "--pid-start".into(),
        rz_app::update_runtime::current_process_started()
            .map_err(std::io::Error::other)?
            .to_string()
            .into(),
    ];
    rz_app::update_runtime::launch_macos_helper(&helper, &arguments).map_err(std::io::Error::other)
}

/// The largest file unpacked just to be opened for a look.
pub const MAX_PREVIEW_BYTES: u64 = 256 * 1024 * 1024;

/// Opens a file with the program the system uses for that kind of file.
pub fn open_file_with_system(path: &Path) {
    let program = match std::env::consts::OS {
        "macos" => "open",
        "windows" => "explorer",
        _ => "xdg-open",
    };
    let _ = Command::new(program).arg(path).spawn();
}

/// Files that run when opened. A preview must never start a program that came out of an
/// archive, so these are refused and the user is told to extract them deliberately.
pub fn is_runnable(name: &str) -> bool {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "exe"
            | "com"
            | "scr"
            | "bat"
            | "cmd"
            | "msi"
            | "msp"
            | "ps1"
            | "psm1"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "hta"
            | "cpl"
            | "lnk"
            | "reg"
            | "jar"
            | "dll"
            | "sh"
            | "bash"
            | "zsh"
            | "command"
            | "app"
            | "pkg"
            | "dmg"
            | "action"
            | "workflow"
            | "appimage"
            | "desktop"
            | "run"
            | "bin"
            | "pif"
            | "gadget"
            | "inf"
            | "url"
            | "webloc"
            | "terminal"
            | "scpt"
            | "scptd"
            | "py"
            | "pl"
            | "rb"
    ) || name.is_empty()
}

/// A file name that is safe to create inside the scratch folder.
pub fn scratch_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_matches('.').to_string();
    if clean.is_empty() {
        "preview".into()
    } else {
        clean
    }
}

/// Writes preview data into this run's scratch folder and returns the new file's path.
/// Each preview gets its own numbered folder so equal names never clash.
pub fn write_scratch(name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir()
        .join(format!("RustZIP-preview-{}", std::process::id()))
        .join(NEXT.fetch_add(1, Ordering::Relaxed).to_string());
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(scratch_name(name));
    std::fs::write(&path, data)?;
    Ok(path)
}

/// The file name a download is saved under, taken from its URL and made harmless.
fn download_name(url: &str) -> String {
    let last = url.rsplit('/').next().unwrap_or("");
    let last = last.split(['?', '#']).next().unwrap_or("");
    let clean: String = last
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if clean.is_empty() || clean.starts_with('.') {
        "RustZIP-update".into()
    } else {
        clean
    }
}

fn download_and_handoff_update<F: Fetcher>(
    updater: &Updater<'_, F>,
    update: &Update,
    dir: &Path,
    mut progress: impl FnMut(u64, u64),
    handoff: impl FnOnce(&Path, &str) -> std::io::Result<()>,
) -> Result<(), String> {
    let download_dir = rz_app::update_package::StagingDirectory::create(dir, "RustZIP-update-")
        .map_err(|e| e.to_string())?;
    let file = download_dir.path().join(download_name(&update.asset.url));
    let mut output = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&file)
        .map_err(|e| e.to_string())?;
    updater
        .download_to_file(update, &mut output, &mut progress)
        .map_err(|e| e.to_string())?;
    drop(output);
    let download_dir = download_dir.keep();
    match handoff(&file, &update.version.to_string()) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_dir_all(download_dir);
            Err(error.to_string())
        }
    }
}

impl MainView {
    /// Called once after the window is up. Neither check may delay or break startup.
    pub fn start_background_services(&mut self, cx: &mut Context<Self>) {
        if rz_app::update_runtime::startup_pending() {
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async { rz_app::update_runtime::complete_startup() })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if result.is_ok() {
                        this.start_background_services(cx);
                        cx.notify();
                    } else {
                        cx.quit();
                    }
                });
            })
            .detach();
            return;
        }
        if let Some(error) = rz_app::update_runtime::take_startup_error() {
            self.say(
                Notice::Error(self.tool_text("update_failed").replace("{error}", &error)),
                cx,
            );
        }
        cx.background_executor()
            .spawn(async {
                rz_app::update_runtime::cleanup_previous_downloads(&UPDATE_PUBLIC_KEY);
            })
            .detach();
        self.check_for_update(cx);
        self.report_install(cx);
        if self.settings.password_sync.enabled && self.settings.password_sync.auto_sync {
            self.sync_password_vault(true, cx);
        }
    }

    fn check_for_update(&mut self, cx: &mut Context<Self>) {
        if !self.settings.check_updates {
            return;
        }
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async {
                    let fetcher = HttpFetcher::new();
                    Updater::new(&fetcher, UPDATE_MANIFEST_URL, UPDATE_PUBLIC_KEY)
                        .check(env!("CARGO_PKG_VERSION"), &current_platform())
                })
                .await;
            // Offline, a missing manifest and a bad one all look the same to the user: no update.
            if let Ok(Some(update)) = found {
                let _ = this.update(cx, |this, cx| {
                    this.update = Some(UpdateState::Available(update));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Triggered explicitly from Settings -> Updates; reports up-to-date or error state.
    pub fn check_for_update_now(&mut self, cx: &mut Context<Self>) {
        if matches!(self.manual_update_check, ManualUpdateCheck::Checking) {
            return;
        }
        self.manual_update_check = ManualUpdateCheck::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async {
                    let fetcher = HttpFetcher::new();
                    Updater::new(&fetcher, UPDATE_MANIFEST_URL, UPDATE_PUBLIC_KEY)
                        .check(env!("CARGO_PKG_VERSION"), &current_platform())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match found {
                    Ok(Some(update)) => {
                        this.update = Some(UpdateState::Available(update.clone()));
                        this.manual_update_check = ManualUpdateCheck::Available(update);
                    }
                    Ok(None) => {
                        this.manual_update_check = ManualUpdateCheck::UpToDate;
                    }
                    Err(error) => {
                        this.manual_update_check = ManualUpdateCheck::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads and verifies the new version, then starts the platform update handoff.
    pub fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(UpdateState::Available(update)) = self.update.clone() else {
            return;
        };
        self.update = Some(UpdateState::Downloading(update.clone(), 0));
        cx.notify();
        let update_language = crate::text::language_choice_for(&self.settings.language)
            .tag
            .to_string();
        let (progress_tx, progress_rx) = unbounded();
        cx.spawn(async move |this, cx| {
            let job = update.clone();
            let sender = progress_tx;
            cx.background_executor()
                .spawn(async move {
                    let fetcher = HttpFetcher::new();
                    let dir = std::env::temp_dir();
                    let mut last_percent = 0;
                    let result = download_and_handoff_update(
                        &Updater::new(&fetcher, UPDATE_MANIFEST_URL, UPDATE_PUBLIC_KEY),
                        &job,
                        &dir,
                        |received, total| {
                            let percent = download_percent(received, total);
                            if percent > last_percent {
                                last_percent = percent;
                                let _ = sender.try_send(UpdateDownloadEvent::Progress(percent));
                            }
                        },
                        |path, version| {
                            #[cfg(target_os = "macos")]
                            let format = if job.asset.platform.ends_with("-zip") {
                                "zip"
                            } else {
                                "dmg"
                            };
                            #[cfg(target_os = "macos")]
                            {
                                install_macos_update(
                                    path,
                                    version,
                                    &update_language,
                                    format,
                                    &job.asset.sha256,
                                    &job.asset.platform,
                                    &job.asset.signature,
                                )
                            }
                            #[cfg(not(target_os = "macos"))]
                            {
                                let _ = (version, &update_language);
                                rz_app::update_runtime::launch_update(
                                    &job,
                                    path,
                                    &UPDATE_PUBLIC_KEY,
                                )
                                .map_err(std::io::Error::other)
                            }
                        },
                    );
                    if result.is_ok() {
                        let _ = sender.try_send(UpdateDownloadEvent::Progress(100));
                    }
                    let _ = sender.try_send(UpdateDownloadEvent::Finished(result));
                })
                .detach();

            while let Ok(event) = progress_rx.recv().await {
                match event {
                    UpdateDownloadEvent::Progress(progress) => {
                        let update = update.clone();
                        let _ = this.update(cx, |this, cx| {
                            let is_current = matches!(
                                &this.update,
                                Some(UpdateState::Downloading(current, _))
                                    if current.version == update.version
                            );
                            if is_current {
                                this.update = Some(UpdateState::Downloading(update, progress));
                                cx.notify();
                            }
                        });
                    }
                    UpdateDownloadEvent::Finished(result) => {
                        let update = update.clone();
                        let _ = this.update(cx, |this, cx| match result {
                            Ok(()) => {
                                this.update = Some(UpdateState::Installing(update.clone()));
                                cx.notify();
                                this.ensure_polling(cx);
                            }
                            Err(e) => {
                                this.update = Some(UpdateState::Available(update));
                                this.say(
                                    Notice::Error(
                                        this.tool_text("update_failed").replace("{error}", &e),
                                    ),
                                    cx,
                                );
                            }
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    /// Sends the anonymous activation or daily report when one is due.
    pub fn report_install(&mut self, cx: &mut Context<Self>) {
        // Nothing is sent before the user has seen the notice, and never against their answer.
        if !self.settings.send_install_stats || !self.settings.privacy_notice_seen {
            return;
        }
        let (Some(url), Some(dir)) = (
            stats_url(),
            self.settings_path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf),
        ) else {
            return;
        };
        cx.background_executor()
            .spawn(async move {
                let path = dir.join("stats.json");
                let mut state = StatsState::load(&path);
                let sender = HttpSender::new(&url);
                if report_if_due(&mut state, true, today(), &environment(), &sender).is_some() {
                    let _ = state.save(&path);
                }
            })
            .detach();
    }

    // ----- remembered passwords --------------------------------------------------------

    pub(crate) fn remember_password(&self, archive: &Path, secret: &str, cx: &mut Context<Self>) {
        let (vault, base_label, archive_path, secret, mut meta_snapshot) = (
            self.vault.clone(),
            password_label(archive),
            archive.to_path_buf(),
            zeroize::Zeroizing::new(secret.to_string()),
            self.vault_meta.clone(),
        );
        let now = crate::vault_ui::now_unix_secs();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let fp = archive_fingerprint(&archive_path).ok();
                    let saved_label = remember_archive_password(
                        vault.as_ref(),
                        &mut meta_snapshot,
                        &base_label,
                        fp.as_deref(),
                        secret.as_str(),
                        now,
                    )
                    .ok()?;
                    Some((saved_label, fp))
                })
                .await;
            if let Some((saved_label, fp)) = outcome {
                let _ = this.update(cx, |this, cx| {
                    this.vault_meta
                        .record_upsert(&saved_label, fp.as_deref(), now);
                    this.save_vault_meta(cx);
                    this.schedule_auto_vault_sync(cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn open_with_saved_password(
        &mut self,
        path: PathBuf,
        request_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (vault, label, lookup_path, meta) = (
            self.vault.clone(),
            password_label(&path),
            path.clone(),
            self.vault_meta.clone(),
        );
        let cancel = CancelToken::new();
        self.password_search_cancel = Some((request_id, cancel.clone()));
        cx.spawn_in(window, async move |this, cx| {
            let search = cancel.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let fp = match archive_fingerprint_with_cancel(&lookup_path, &search) {
                        Ok(fp) => Some(fp),
                        Err(rz_core::Error::Cancelled) => {
                            return Err(PasswordSearchFailure::Archive(rz_core::Error::Cancelled));
                        }
                        Err(_) => None,
                    };
                    let candidates = match PasswordBook::new(vault)
                        .try_candidates_for_archive_with_cancel(
                            fp.as_deref(),
                            Some(&label),
                            &meta,
                            MAX_AUTO_PASSWORD_CANDIDATES,
                            &search,
                        ) {
                        Ok(candidates) => candidates,
                        Err(rz_core::Error::Cancelled) => {
                            return Err(PasswordSearchFailure::Archive(rz_core::Error::Cancelled));
                        }
                        Err(_) => return Err(PasswordSearchFailure::Keychain),
                    };
                    find_password_with_cancel(&lookup_path, &candidates, &search)
                        .map_err(PasswordSearchFailure::Archive)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this
                    .password_search_cancel
                    .as_ref()
                    .is_some_and(|(id, _)| *id == request_id)
                {
                    this.password_search_cancel = None;
                }
                if !this.open_requests.is_active(request_id) {
                    return;
                }
                match result {
                    Ok(Some(password)) => {
                        this.open_path(path, Some(password.to_string()), window, cx);
                    }
                    Ok(None) => {
                        this.open_requests.finish_active(request_id);
                        this.loading = None;
                        this.ask_password(PasswordTarget::Open(path), false, window, cx);
                    }
                    Err(PasswordSearchFailure::Keychain) => {
                        this.open_requests.finish_active(request_id);
                        this.loading = None;
                        this.say(Notice::Error(this.tool_text("vault_error").into()), cx);
                        this.ask_password(PasswordTarget::Open(path), false, window, cx);
                    }
                    Err(PasswordSearchFailure::Archive(rz_core::Error::Cancelled)) => {
                        this.open_requests.finish_active(request_id);
                        this.loading = None;
                        this.ask_password(PasswordTarget::Open(path), false, window, cx);
                    }
                    Err(PasswordSearchFailure::Archive(error)) => {
                        this.open_requests.finish_active(request_id);
                        this.loading = None;
                        let message =
                            crate::text::open_error(&this.settings.language, &path, &error);
                        this.say(Notice::Error(message.into()), cx);
                        this.ask_password(PasswordTarget::Open(path), false, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Tries the password book for a task that has reached an encrypted entry.
    pub(crate) fn try_password_book_for_task(
        &mut self,
        task_id: rz_app::tasks::TaskId,
        archive: PathBuf,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.settings.remember_passwords || self.password_task_searches.contains_key(&task_id) {
            return false;
        }
        let (vault, label, lookup_path, meta) = (
            self.vault.clone(),
            password_label(&archive),
            archive.clone(),
            self.vault_meta.clone(),
        );
        let cancel = CancelToken::new();
        self.password_task_searches.insert(task_id, cancel.clone());
        cx.spawn(async move |this, cx| {
            let search = cancel.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let fp = match archive_fingerprint_with_cancel(&lookup_path, &search) {
                        Ok(fp) => Some(fp),
                        Err(rz_core::Error::Cancelled) => {
                            return Err(PasswordSearchFailure::Archive(rz_core::Error::Cancelled));
                        }
                        Err(_) => None,
                    };
                    let candidates = match PasswordBook::new(vault)
                        .try_candidates_for_archive_with_cancel(
                            fp.as_deref(),
                            Some(&label),
                            &meta,
                            MAX_AUTO_PASSWORD_CANDIDATES,
                            &search,
                        ) {
                        Ok(candidates) => candidates,
                        Err(rz_core::Error::Cancelled) => {
                            return Err(PasswordSearchFailure::Archive(rz_core::Error::Cancelled));
                        }
                        Err(_) => return Err(PasswordSearchFailure::Keychain),
                    };
                    find_password_with_cancel(&lookup_path, &candidates, &search)
                        .map_err(PasswordSearchFailure::Archive)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(active_search) = this.password_task_searches.remove(&task_id) else {
                    return;
                };
                if active_search.is_cancelled() || !this.settings.remember_passwords {
                    return;
                }
                let still_password_failure = this.tasks.get(task_id).is_some_and(|task| {
                    task.state == rz_app::tasks::TaskState::Failed
                        && task
                            .error
                            .is_some_and(|error| error.code == rz_app::tasks::ErrorCode::Password)
                });
                if !still_password_failure {
                    return;
                }
                match result {
                    Ok(Some(password)) => {
                        if this
                            .retry_task_with_password(task_id, password.as_str(), cx)
                            .is_some()
                        {
                            this.remember_password(&archive, password.as_str(), cx);
                        }
                    }
                    Ok(None) => {
                        let title = this
                            .tasks
                            .get(task_id)
                            .map_or_else(|| password_label(&archive), |task| task.title);
                        this.say(
                            Notice::Error(
                                this.tool_text("task_password_needed")
                                    .replace("{task}", &title),
                            ),
                            cx,
                        );
                    }
                    Err(PasswordSearchFailure::Keychain) => {
                        this.say(Notice::Error(this.tool_text("vault_error").into()), cx);
                    }
                    Err(PasswordSearchFailure::Archive(rz_core::Error::Cancelled)) => {}
                    Err(PasswordSearchFailure::Archive(error)) => {
                        let message =
                            crate::text::open_error(&this.settings.language, &archive, &error);
                        this.say(Notice::Error(message.into()), cx);
                    }
                }
            });
        })
        .detach();
        true
    }

    /// Removes every remembered password, for the settings page.
    pub fn forget_all_passwords(&mut self, cx: &mut Context<Self>) {
        self.cancel_password_search();
        self.cancel_all_password_task_searches();
        let vault = self.vault.clone();
        let now = crate::vault_ui::now_unix_secs();
        cx.spawn(async move |this, cx| {
            let removed = cx
                .background_executor()
                .spawn(async move {
                    let labels = vault.labels();
                    for label in &labels {
                        let _ = vault.delete(label);
                    }
                    labels
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                for label in removed {
                    this.vault_meta.record_delete(&label, now);
                }
                this.save_vault_meta(cx);
                this.refresh_password_book(cx);
                this.schedule_auto_vault_sync(cx);
            });
        })
        .detach();
        self.say(Notice::Info(self.tool_text("passwords_cleared").into()), cx);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn download_percent_is_bounded_and_reserves_full_completion_for_verification() {
        assert_eq!(download_percent(0, 100), 0);
        assert_eq!(download_percent(1, 4), 25);
        assert_eq!(download_percent(99, 100), 99);
        assert_eq!(download_percent(100, 100), 99);
        assert_eq!(download_percent(101, 100), 99);
        assert_eq!(download_percent(1, 0), 0);
    }

    #[test]
    fn programs_and_scripts_are_never_previewed() {
        for name in ["setup.EXE", "run.sh", "x.command", "a.app", "m.js", "k.lnk"] {
            assert!(is_runnable(name), "{name}");
        }
        for name in ["photo.png", "notes.txt", "report.pdf", "data.csv", "README"] {
            assert!(!is_runnable(name), "{name}");
        }
    }

    #[test]
    fn scratch_files_get_harmless_names_in_separate_folders() {
        assert_eq!(scratch_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(scratch_name("..."), "preview");
        assert_eq!(scratch_name("报告 终稿.pdf"), "报告 终稿.pdf");
        let a = write_scratch("x.txt", b"1").unwrap();
        let b = write_scratch("x.txt", b"2").unwrap();
        assert_ne!(a, b);
        assert_eq!(std::fs::read(&b).unwrap(), b"2");
        let _ = std::fs::remove_dir_all(a.parent().and_then(Path::parent).unwrap());
    }

    #[test]
    fn download_names_cannot_escape_the_folder() {
        assert_eq!(
            download_name("https://x/y/RustZIP-0.2.0.dmg"),
            "RustZIP-0.2.0.dmg"
        );
        assert_eq!(download_name("https://x/y/a.dmg?token=1#f"), "a.dmg");
        assert_eq!(download_name("https://x/y/"), "RustZIP-update");
        assert_eq!(download_name("https://x/..%2f..%2fevil"), "RustZIP-update");
        assert!(!download_name("https://x/a b/../../etc").contains('/'));
    }

    #[test]
    fn macos_app_bundle_is_derived_only_from_a_bundle_executable_path() {
        assert_eq!(
            app_bundle_from_executable(Path::new(
                "/Applications/RustZIP.app/Contents/MacOS/rustzip"
            )),
            Some(PathBuf::from("/Applications/RustZIP.app"))
        );
        assert_eq!(
            app_bundle_from_executable(Path::new("/usr/local/bin/rustzip")),
            None
        );
        assert_eq!(
            app_bundle_from_executable(Path::new("/Applications/Other.app/Contents/Resources/x")),
            None
        );
    }

    #[test]
    fn update_handoff_verifies_before_opening_and_propagates_launch_failure() {
        use ed25519_dalek::{Signer, SigningKey};
        use rz_app::update::{Asset, hex, signed_message};
        use std::cell::Cell;

        struct Bytes(Vec<u8>);
        impl Fetcher for Bytes {
            fn get(&self, _: &str, _: u64) -> rz_core::Result<Vec<u8>> {
                Ok(self.0.clone())
            }
        }
        let key = SigningKey::from_bytes(&[7; 32]);
        let version = "0.2.0";
        let platform = "macos-aarch64";
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let signature = key.sign(&signed_message(version, platform, digest));
        let update = Update {
            version: version.parse().unwrap(),
            notes: String::new(),
            asset: Asset {
                platform: platform.into(),
                url: "https://example.com/installer.dmg".into(),
                size: 3,
                sha256: digest.into(),
                signature: hex(&signature.to_bytes()),
            },
        };
        let dir = tempfile::tempdir().unwrap();
        let fetcher = Bytes(b"abc".to_vec());
        let updater = Updater::new(
            &fetcher,
            "https://example.com/update.json",
            key.verifying_key().to_bytes(),
        );
        let called = Cell::new(false);
        let result = download_and_handoff_update(
            &updater,
            &update,
            dir.path(),
            |_, _| {},
            |path, _version| {
                called.set(true);
                assert_eq!(std::fs::read(path).unwrap(), b"abc");
                Err(std::io::Error::other("launch failed"))
            },
        );
        assert!(called.get());
        assert!(result.unwrap_err().contains("launch failed"));

        called.set(false);
        assert!(
            download_and_handoff_update(
                &updater,
                &update,
                dir.path(),
                |_, _| {},
                |path, _version| {
                    called.set(true);
                    assert_eq!(std::fs::read(path).unwrap(), b"abc");
                    Ok(())
                }
            )
            .is_ok()
        );
        assert!(called.get());

        let bad = Bytes(b"bad".to_vec());
        let updater = Updater::new(
            &bad,
            "https://example.com/update.json",
            key.verifying_key().to_bytes(),
        );
        called.set(false);
        assert!(
            download_and_handoff_update(
                &updater,
                &update,
                dir.path(),
                |_, _| {},
                |_, _version| {
                    called.set(true);
                    Ok(())
                }
            )
            .is_err()
        );
        assert!(!called.get());
    }

    #[test]
    fn a_password_is_filed_under_the_archive_name_only() {
        assert_eq!(
            password_label(Path::new("/home/me/secret/Taxes 2025.7z")),
            "Taxes 2025.7z"
        );
    }
}
