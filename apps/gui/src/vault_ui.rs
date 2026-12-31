//! Password vault import/export and BYOS WebDAV cloud sync UI and background workflows.
//!
//! All filesystem, crypto, keychain, and HTTP operations run strictly on the background
//! executor so the GUI thread never blocks.

use crate::brand::palette;
use crate::dialog::{Dialog, Tone};
use crate::view::{MainView, Notice, Overlay};
use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rz_app::settings::PasswordSyncSettings;
use rz_app::vault_crypto::{export_vault_file, import_vault_file};
use rz_app::vault_sync::{
    DEFAULT_REMOTE_VAULT_PATH, SyncError, SyncResult, VaultSyncBackend, build_webdav_urls,
    sync_vault,
};
use rz_core::{CancelToken, Error};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub type SyncBackendFactory =
    Arc<dyn Fn(&str, &str, &str, &str) -> SyncResult<Box<dyn VaultSyncBackend>> + Send + Sync>;

pub fn default_sync_backend_factory() -> SyncBackendFactory {
    Arc::new(|url, username, password, remote_path| {
        let backend = rz_services::WebDavVaultBackend::new(url, username, password, remote_path)?;
        Ok(Box::new(backend))
    })
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum VaultSyncStatus {
    #[default]
    Idle,
    Syncing,
    Synced(i64),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultTransferMode {
    Export,
    Import,
}

pub struct VaultTransferForm {
    pub mode: VaultTransferMode,
    pub passphrase: Entity<InputState>,
    pub confirm: Option<Entity<InputState>>,
    pub error: Option<String>,
}

pub struct PasswordSyncForm {
    pub enabled: bool,
    pub auto_sync: bool,
    pub url: Entity<InputState>,
    pub username: Entity<InputState>,
    pub webdav_password: Entity<InputState>,
    pub remote_path: Entity<InputState>,
    pub vault_passphrase: Entity<InputState>,
    pub testing: bool,
    pub test_ok: Option<String>,
    pub error: Option<String>,
}

impl MainView {
    pub fn save_vault_meta(&self, cx: &mut Context<Self>) {
        let Some(path) = self.vault_meta_path.clone() else {
            return;
        };
        let meta = self.vault_meta.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = meta.save(&path);
            })
            .detach();
    }

    pub fn sync_error_text(&self, error: &SyncError) -> String {
        let key = match error {
            SyncError::InvalidConfig(_) => "vault_sync_err_config",
            SyncError::AuthFailed => "vault_sync_err_auth",
            SyncError::RateLimited => "vault_sync_err_rate",
            SyncError::WrongPassphrase => "vault_sync_err_passphrase",
            SyncError::CorruptVault(_) => "vault_sync_err_corrupt",
            SyncError::TooLarge => "vault_sync_err_limit",
            SyncError::Conflict => "vault_sync_err_conflict",
            SyncError::Keychain(_) => "vault_error",
            SyncError::Network(_) => "vault_sync_err_network",
            SyncError::Cancelled => "error_cancelled",
        };
        self.tool_text(key).into()
    }

    pub fn open_vault_transfer(
        &mut self,
        mode: VaultTransferMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tools.busy {
            return;
        }
        let passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));
        let confirm = (mode == VaultTransferMode::Export)
            .then(|| cx.new(|cx| InputState::new(window, cx).masked(true)));
        self.overlay = Some(Overlay::VaultTransfer(VaultTransferForm {
            mode,
            passphrase,
            confirm,
            error: None,
        }));
        cx.notify();
    }

    pub fn submit_vault_transfer(&mut self, cx: &mut Context<Self>) {
        if self.tools.busy {
            return;
        }
        let Some(Overlay::VaultTransfer(form)) = &self.overlay else {
            return;
        };
        let mode = form.mode;
        let passphrase = Zeroizing::new(form.passphrase.read(cx).value().to_string());
        if passphrase.is_empty() {
            let msg = self.tool_text("vault_passphrase_required").to_string();
            if let Some(Overlay::VaultTransfer(f)) = &mut self.overlay {
                f.error = Some(msg);
            }
            cx.notify();
            return;
        }
        if let Some(confirm_input) = &form.confirm {
            let confirm = Zeroizing::new(confirm_input.read(cx).value().to_string());
            if confirm.as_str() != passphrase.as_str() {
                let msg = self.tool_text("vault_passphrase_mismatch").to_string();
                if let Some(Overlay::VaultTransfer(f)) = &mut self.overlay {
                    f.error = Some(msg);
                }
                cx.notify();
                return;
            }
        }

        self.tools.busy = true;
        cx.notify();
        match mode {
            VaultTransferMode::Export => {
                let dir = self
                    .settings
                    .recent_locations
                    .first()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from("."));
                let rx = cx.prompt_for_new_path(&dir, Some("rustzip-vault.rzvault"));
                cx.spawn(async move |this, cx| {
                    let target = rx.await;
                    let _ = this.update(cx, |this, cx| {
                        this.tools.busy = false;
                        if let Ok(Ok(Some(path))) = target {
                            this.export_vault_to_path(path, passphrase, cx);
                        } else {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            VaultTransferMode::Import => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(self.tool_text("vault_import_title").into()),
                });
                cx.spawn(async move |this, cx| {
                    let target = rx.await;
                    let _ = this.update(cx, |this, cx| {
                        this.tools.busy = false;
                        if let Ok(Ok(Some(paths))) = target
                            && let Some(path) = paths.into_iter().next()
                        {
                            this.import_vault_from_path(path, passphrase, cx);
                        } else {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Exports the local vault to `path` on a background thread. Exposed for tests and UI.
    pub fn export_vault_to_path(
        &mut self,
        path: PathBuf,
        passphrase: Zeroizing<String>,
        cx: &mut Context<Self>,
    ) {
        if self.tools.busy {
            return;
        }
        self.tools.busy = true;
        let vault = self.vault.clone();
        let meta = self.vault_meta.clone();
        let now = now_unix_secs();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    export_vault_file(&path, vault.as_ref(), &meta, passphrase.as_str(), now)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.tools.busy = false;
                match result {
                    Ok(count) => {
                        this.close_overlay(cx);
                        this.say(
                            Notice::Info(
                                this.tool_text("vault_export_done")
                                    .replace("{count}", &count.to_string()),
                            ),
                            cx,
                        );
                    }
                    Err(error) => {
                        let msg = this
                            .tool_text("vault_transfer_failed")
                            .replace("{detail}", &error.to_string());
                        if let Some(Overlay::VaultTransfer(f)) = &mut this.overlay {
                            f.error = Some(msg.clone());
                        }
                        this.say(Notice::Error(msg), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Imports and merges an encrypted `.rzvault` file on a background thread.
    pub fn import_vault_from_path(
        &mut self,
        path: PathBuf,
        passphrase: Zeroizing<String>,
        cx: &mut Context<Self>,
    ) {
        if self.tools.busy {
            return;
        }
        self.tools.busy = true;
        let vault = self.vault.clone();
        let mut meta = self.vault_meta.clone();
        let meta_path = self.vault_meta_path.clone();
        let now = now_unix_secs();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let report = import_vault_file(
                        &path,
                        vault.as_ref(),
                        &mut meta,
                        passphrase.as_str(),
                        now,
                    )?;
                    if let Some(mp) = &meta_path {
                        let _ = meta.save(mp);
                    }
                    Ok::<_, Error>((report, meta))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.tools.busy = false;
                match result {
                    Ok((report, updated_meta)) => {
                        this.vault_meta = updated_meta;
                        this.close_overlay(cx);
                        this.refresh_password_book(cx);
                        this.say(
                            Notice::Info(
                                this.tool_text("vault_import_done")
                                    .replace("{added}", &report.added.to_string())
                                    .replace("{updated}", &report.updated.to_string())
                                    .replace("{removed}", &report.removed.to_string()),
                            ),
                            cx,
                        );
                        this.schedule_auto_vault_sync(cx);
                    }
                    Err(Error::Password) => {
                        let msg = this.tool_text("vault_wrong_passphrase").to_string();
                        if let Some(Overlay::VaultTransfer(f)) = &mut this.overlay {
                            f.error = Some(msg.clone());
                        }
                        this.say(Notice::Error(msg), cx);
                    }
                    Err(error) => {
                        let msg = this
                            .tool_text("vault_transfer_failed")
                            .replace("{detail}", &error.to_string());
                        if let Some(Overlay::VaultTransfer(f)) = &mut this.overlay {
                            f.error = Some(msg.clone());
                        }
                        this.say(Notice::Error(msg), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn open_password_sync_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = self.settings.password_sync.clone();
        let url_placeholder = self.tool_text("vault_sync_url_placeholder");
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(url_placeholder)
                .default_value(cfg.url.clone())
        });
        let username = cx.new(|cx| InputState::new(window, cx).default_value(cfg.username.clone()));
        let webdav_password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let remote_path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(DEFAULT_REMOTE_VAULT_PATH)
                .default_value(cfg.remote_path.clone())
        });
        let vault_passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));

        let pw_input = webdav_password.clone();
        let pass_input = vault_passphrase.clone();
        let sync_secrets = self.sync_secrets.clone();

        self.overlay = Some(Overlay::PasswordSync(PasswordSyncForm {
            enabled: cfg.enabled,
            auto_sync: cfg.auto_sync,
            url,
            username,
            webdav_password,
            remote_path,
            vault_passphrase,
            testing: false,
            test_ok: None,
            error: None,
        }));

        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let dav_pw = sync_secrets.get_webdav_password()?;
                    let vault_pw = sync_secrets.get_vault_passphrase()?;
                    Ok::<_, Error>((dav_pw, vault_pw))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !matches!(this.overlay, Some(Overlay::PasswordSync(_))) {
                    return;
                }
                match loaded {
                    Ok((dav_pw, vault_pw)) => {
                        if let Some(value) = dav_pw {
                            pw_input.update(cx, |s, cx| s.set_value(value.as_str(), window, cx));
                        }
                        if let Some(value) = vault_pw {
                            pass_input.update(cx, |s, cx| s.set_value(value.as_str(), window, cx));
                        }
                    }
                    Err(_) => {
                        let msg = this.tool_text("vault_error").to_string();
                        if let Some(Overlay::PasswordSync(f)) = &mut this.overlay {
                            f.error = Some(msg);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn test_password_sync_connection(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::PasswordSync(form)) = &self.overlay else {
            return;
        };
        if form.testing {
            return;
        }
        let url = form.url.read(cx).value().trim().to_string();
        let username = form.username.read(cx).value().trim().to_string();
        let webdav_password = Zeroizing::new(form.webdav_password.read(cx).value().to_string());
        let remote_path_raw = form.remote_path.read(cx).value().trim().to_string();
        let remote_path = if remote_path_raw.is_empty() {
            DEFAULT_REMOTE_VAULT_PATH.to_string()
        } else {
            remote_path_raw
        };
        let factory = self.sync_backend_factory.clone();

        if let Some(Overlay::PasswordSync(f)) = &mut self.overlay {
            f.testing = true;
            f.error = None;
            f.test_ok = None;
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let backend = factory(&url, &username, webdav_password.as_str(), &remote_path)?;
                    backend.test_connection(&CancelToken::new())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let outcome_msg = match &result {
                    Ok(()) => Ok(this.tool_text("vault_sync_test_ok").to_string()),
                    Err(err) => Err(this.sync_error_text(err)),
                };
                if let Some(Overlay::PasswordSync(f)) = &mut this.overlay {
                    f.testing = false;
                    match outcome_msg {
                        Ok(ok) => {
                            f.test_ok = Some(ok);
                            f.error = None;
                        }
                        Err(err) => {
                            f.test_ok = None;
                            f.error = Some(err);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn save_password_sync_settings(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::PasswordSync(form)) = &self.overlay else {
            return;
        };
        if form.testing {
            return;
        }
        let enabled = form.enabled;
        let auto_sync = form.auto_sync;
        let url = form.url.read(cx).value().trim().to_string();
        let username = form.username.read(cx).value().trim().to_string();
        let webdav_password = Zeroizing::new(form.webdav_password.read(cx).value().to_string());
        let remote_path_raw = form.remote_path.read(cx).value().trim().to_string();
        let remote_path = if remote_path_raw.is_empty() {
            DEFAULT_REMOTE_VAULT_PATH.to_string()
        } else {
            remote_path_raw
        };
        let vault_passphrase = Zeroizing::new(form.vault_passphrase.read(cx).value().to_string());

        if enabled {
            let valid_url = build_webdav_urls(&url, &remote_path, false).is_ok()
                || (self.sync_allow_insecure_validation
                    && build_webdav_urls(&url, &remote_path, true).is_ok());
            if !valid_url
                || username.is_empty()
                || webdav_password.is_empty()
                || vault_passphrase.is_empty()
            {
                let msg = self.tool_text("vault_sync_err_config").to_string();
                if let Some(Overlay::PasswordSync(f)) = &mut self.overlay {
                    f.error = Some(msg);
                    f.test_ok = None;
                }
                cx.notify();
                return;
            }
        }

        let new_cfg = PasswordSyncSettings {
            enabled,
            url,
            username,
            remote_path,
            auto_sync,
        };
        let sync_secrets = self.sync_secrets.clone();
        self.tools.busy = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if !webdav_password.is_empty() {
                        sync_secrets.set_webdav_password(webdav_password.as_str())?;
                    } else if !enabled {
                        sync_secrets.delete_webdav_password()?;
                    }
                    if !vault_passphrase.is_empty() {
                        sync_secrets.set_vault_passphrase(vault_passphrase.as_str())?;
                    } else if !enabled {
                        sync_secrets.delete_vault_passphrase()?;
                    }
                    Ok::<_, Error>(())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.tools.busy = false;
                match result {
                    Ok(()) => {
                        this.settings.password_sync = new_cfg.clone();
                        this.save_settings(cx);
                        this.close_overlay(cx);
                        if !new_cfg.enabled {
                            this.vault_sync_status = VaultSyncStatus::Idle;
                        } else {
                            this.sync_password_vault(false, cx);
                        }
                    }
                    Err(_) => {
                        let msg = this.tool_text("vault_error").to_string();
                        if let Some(Overlay::PasswordSync(f)) = &mut this.overlay {
                            f.error = Some(msg);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn schedule_auto_vault_sync(&mut self, cx: &mut Context<Self>) {
        if !self.settings.password_sync.enabled || !self.settings.password_sync.auto_sync {
            return;
        }
        self.vault_sync_debounce_gen = self.vault_sync_debounce_gen.wrapping_add(1);
        let generation = self.vault_sync_debounce_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                if this.vault_sync_debounce_gen == generation
                    && this.settings.password_sync.enabled
                    && this.settings.password_sync.auto_sync
                {
                    this.sync_password_vault(true, cx);
                }
            });
        })
        .detach();
    }

    pub fn sync_password_vault(&mut self, silent: bool, cx: &mut Context<Self>) {
        if !self.settings.password_sync.enabled {
            return;
        }
        if matches!(self.vault_sync_status, VaultSyncStatus::Syncing) {
            return;
        }
        let cfg = self.settings.password_sync.clone();
        let vault = self.vault.clone();
        let sync_secrets = self.sync_secrets.clone();
        let mut meta = self.vault_meta.clone();
        let meta_path = self.vault_meta_path.clone();
        let factory = self.sync_backend_factory.clone();
        let now = now_unix_secs();
        let cancel = CancelToken::new();

        self.vault_sync_status = VaultSyncStatus::Syncing;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let dav_pw = sync_secrets
                        .get_webdav_password()
                        .map_err(|e| SyncError::Keychain(e.to_string()))?
                        .ok_or_else(|| {
                            SyncError::InvalidConfig("missing WebDAV password".into())
                        })?;
                    let vault_pw = sync_secrets
                        .get_vault_passphrase()
                        .map_err(|e| SyncError::Keychain(e.to_string()))?
                        .ok_or_else(|| {
                            SyncError::InvalidConfig("missing sync passphrase".into())
                        })?;
                    let backend =
                        factory(&cfg.url, &cfg.username, dav_pw.as_str(), &cfg.remote_path)?;
                    let report = sync_vault(
                        backend.as_ref(),
                        vault.as_ref(),
                        &mut meta,
                        vault_pw.as_str(),
                        now,
                        &cancel,
                    )?;
                    if let Some(mp) = &meta_path {
                        let _ = meta.save(mp);
                    }
                    Ok::<_, SyncError>((report, meta))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((report, updated_meta)) => {
                        this.vault_meta = updated_meta;
                        this.vault_sync_status = VaultSyncStatus::Synced(report.synced_at);
                        this.refresh_password_book(cx);
                        if !silent {
                            this.say(
                                Notice::Info(
                                    this.tool_text("vault_sync_done")
                                        .replace("{total}", &report.total_entries.to_string())
                                        .replace("{added}", &report.added_locally.to_string())
                                        .replace("{updated}", &report.updated_locally.to_string())
                                        .replace("{removed}", &report.removed_locally.to_string()),
                                ),
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        let text = this.sync_error_text(&error);
                        this.vault_sync_status = VaultSyncStatus::Failed(text.clone());
                        if !silent {
                            this.say(Notice::Error(text), cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn vault_transfer_card(&self, f: &VaultTransferForm, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let is_export = f.mode == VaultTransferMode::Export;
        let body = v_flex()
            .gap_2()
            .child(self.tool_text("vault_passphrase"))
            .child(
                Input::new(&f.passphrase)
                    .mask_toggle()
                    .disabled(self.tools.busy),
            )
            .when_some(f.confirm.as_ref(), |d, confirm| {
                d.child(self.tool_text("vault_passphrase_confirm"))
                    .child(Input::new(confirm).mask_toggle().disabled(self.tools.busy))
            })
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.fg3)
                    .child(self.tool_text("vault_passphrase_hint")),
            )
            .when_some(f.error.clone(), |d, err| {
                d.child(div().text_size(px(12.)).text_color(p.danger).child(err))
            });

        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(gpui_kit::assets::IconName::Lock),
            title: self
                .tool_text(if is_export {
                    "vault_export_title"
                } else {
                    "vault_import_title"
                })
                .into(),
            lead: Some(
                self.tool_text(if is_export {
                    "vault_export_lead"
                } else {
                    "vault_import_lead"
                })
                .into(),
            ),
            body: Some(body.into_any_element()),
            buttons: vec![
                Button::new("vault-transfer-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("cancel"))
                    .disabled(self.tools.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
                Button::new("vault-transfer-submit")
                    .primary()
                    .icon(IconName::Check)
                    .label(self.tool_text(if self.tools.busy {
                        "busy"
                    } else if is_export {
                        "vault_export"
                    } else {
                        "vault_import"
                    }))
                    .disabled(self.tools.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.submit_vault_transfer(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    pub fn password_sync_card(&self, f: &PasswordSyncForm, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let disabled = f.testing || self.tools.busy;
        let enabled = f.enabled;
        let auto_sync = f.auto_sync;
        let body = v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        v_flex()
                            .flex_1()
                            .child(div().child(self.tool_text("vault_sync_enable")))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.fg3)
                                    .child(self.tool_text("vault_sync_enable_hint")),
                            ),
                    )
                    .child(
                        Switch::new("vault-sync-enable")
                            .checked(enabled)
                            .accessibility_label(self.tool_text("vault_sync_enable"))
                            .on_change(cx.listener(|this, value: &bool, _, cx| {
                                if let Some(Overlay::PasswordSync(form)) = &mut this.overlay {
                                    form.enabled = *value;
                                    form.error = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        v_flex()
                            .flex_1()
                            .child(div().child(self.tool_text("vault_sync_auto")))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.fg3)
                                    .child(self.tool_text("vault_sync_auto_hint")),
                            ),
                    )
                    .child(
                        Switch::new("vault-sync-auto")
                            .checked(auto_sync)
                            .accessibility_label(self.tool_text("vault_sync_auto"))
                            .on_change(cx.listener(|this, value: &bool, _, cx| {
                                if let Some(Overlay::PasswordSync(form)) = &mut this.overlay {
                                    form.auto_sync = *value;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.fg2)
                            .child(self.tool_text("vault_sync_url")),
                    )
                    .child(Input::new(&f.url).disabled(disabled)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.fg2)
                            .child(self.tool_text("vault_sync_username")),
                    )
                    .child(Input::new(&f.username).disabled(disabled)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.fg2)
                            .child(self.tool_text("vault_sync_password")),
                    )
                    .child(
                        Input::new(&f.webdav_password)
                            .mask_toggle()
                            .disabled(disabled),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.fg2)
                            .child(self.tool_text("vault_sync_remote_path")),
                    )
                    .child(Input::new(&f.remote_path).disabled(disabled)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.fg2)
                            .child(self.tool_text("vault_sync_passphrase")),
                    )
                    .child(
                        Input::new(&f.vault_passphrase)
                            .mask_toggle()
                            .disabled(disabled),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.fg3)
                    .child(self.tool_text("vault_sync_credentials_hint")),
            )
            .when_some(f.test_ok.clone(), |d, ok| {
                d.child(div().text_size(px(12.)).text_color(p.accent).child(ok))
            })
            .when_some(f.error.clone(), |d, err| {
                d.child(div().text_size(px(12.)).text_color(p.danger).child(err))
            });

        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(IconName::Globe),
            title: self.tool_text("vault_sync_title").into(),
            lead: Some(self.tool_text("vault_sync_lead").into()),
            body: Some(body.into_any_element()),
            buttons: vec![
                Button::new("vault-sync-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("cancel"))
                    .disabled(disabled)
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
                Button::new("vault-sync-test")
                    .outline()
                    .icon(IconName::Globe)
                    .label(self.tool_text(if f.testing {
                        "vault_sync_testing"
                    } else {
                        "vault_sync_test"
                    }))
                    .disabled(disabled)
                    .on_click(cx.listener(|this, _, _, cx| this.test_password_sync_connection(cx)))
                    .into_any_element(),
                Button::new("vault-sync-save")
                    .primary()
                    .icon(IconName::Check)
                    .label(self.tool_text(if self.tools.busy { "busy" } else { "save" }))
                    .disabled(disabled)
                    .on_click(cx.listener(|this, _, _, cx| this.save_password_sync_settings(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }
}
