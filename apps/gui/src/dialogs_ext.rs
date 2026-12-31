//! Extended archive-operation dialogs, entry checksum verification, quick preview,
//! and the About / licenses card.

use crate::brand::palette;
use crate::dialog::{Dialog, Tone};
use crate::view::{MainView, Notice, Overlay, Page};
use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rz_app::browse::RowKind;
use rz_app::hash::{HashAlgorithm, matches_expected_hex};
use rz_app::tasks::{JobSpec, TaskId, TaskState};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveInputKind {
    Mkdir,
    Move { paths: Vec<String> },
    Comment,
    ChangePassword,
}

pub struct ArchiveInputPrompt {
    pub kind: ArchiveInputKind,
    pub input: Entity<InputState>,
    pub error: Option<String>,
}

pub struct HashVerifyPrompt {
    pub entry_name: String,
    pub task_id: TaskId,
    pub expected: Entity<InputState>,
}

pub enum CompareDiffState {
    Loading {
        task_id: TaskId,
        path: String,
    },
    Ready {
        task_id: TaskId,
        path: String,
        lines: Vec<rz_app::compare::DiffLine>,
    },
    Unavailable {
        task_id: TaskId,
        path: String,
    },
}

fn valid_relative_folder(raw: &str, allow_empty: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return allow_empty.then(String::new);
    }
    let clean = rz_core::clean_path(trimmed);
    if clean.is_empty() {
        return None;
    }
    if clean.split('/').all(rz_app::modify::valid_name) {
        Some(clean)
    } else {
        None
    }
}

impl MainView {
    pub fn open_about(&mut self, cx: &mut Context<Self>) {
        self.overlay = Some(Overlay::About);
        cx.notify();
    }

    pub fn open_quick_preview(&mut self, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::QuickPreview)) {
            self.overlay = None;
            cx.notify();
            return;
        }
        if self.page != Page::Archive || self.overlay.is_some() {
            return;
        }
        let has_preview = self.preview.as_ref().is_some_and(|pv| {
            self.current().is_some_and(|a| {
                a.path == pv.archive && a.selected.as_deref() == Some(pv.path.as_str())
            }) && (pv.image.is_some() || pv.text.is_some())
        });
        if has_preview {
            self.overlay = Some(Overlay::QuickPreview);
            cx.notify();
        }
    }

    pub fn ask_mkdir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit() {
            self.say(Notice::Info(self.tool_text("notice_read_only").into()), cx);
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx));
        self.overlay = Some(Overlay::ArchiveInput(Box::new(ArchiveInputPrompt {
            kind: ArchiveInputKind::Mkdir,
            input,
            error: None,
        })));
        cx.notify();
    }

    pub fn ask_move_entries(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.picked_paths(cx);
        if paths.is_empty() || !self.can_edit() {
            return;
        }
        let default_dir = self.current().map(|a| a.cwd.clone()).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(default_dir));
        self.overlay = Some(Overlay::ArchiveInput(Box::new(ArchiveInputPrompt {
            kind: ArchiveInputKind::Move { paths },
            input,
            error: None,
        })));
        cx.notify();
    }

    pub fn ask_archive_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(archive) = self.current() else {
            return;
        };
        if archive.format != "zip" {
            self.say(Notice::Info(self.tool_text("notice_read_only").into()), cx);
            return;
        }
        let current = archive.tree.comment().unwrap_or("").to_string();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        self.overlay = Some(Overlay::ArchiveInput(Box::new(ArchiveInputPrompt {
            kind: ArchiveInputKind::Comment,
            input,
            error: None,
        })));
        cx.notify();
    }

    pub fn ask_change_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(archive) = self.current() else {
            return;
        };
        if !matches!(archive.format.as_str(), "zip" | "7z") {
            self.say(Notice::Info(self.tool_text("notice_read_only").into()), cx);
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(self.tool_text("password_optional_placeholder"))
                .masked(true)
        });
        self.overlay = Some(Overlay::ArchiveInput(Box::new(ArchiveInputPrompt {
            kind: ArchiveInputKind::ChangePassword,
            input,
            error: None,
        })));
        cx.notify();
    }

    pub fn submit_archive_input(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::ArchiveInput(mut prompt)) = self.overlay.take() else {
            return;
        };
        let raw = prompt.input.read(cx).value().to_string();
        match &prompt.kind {
            ArchiveInputKind::Mkdir => {
                let Some(rel) = valid_relative_folder(&raw, false) else {
                    prompt.error = Some(self.tool_text("rename_invalid").into());
                    self.overlay = Some(Overlay::ArchiveInput(prompt));
                    cx.notify();
                    return;
                };
                let cwd = self.current().map(|a| a.cwd.clone()).unwrap_or_default();
                let full = if cwd.is_empty() {
                    rel
                } else {
                    format!("{cwd}/{rel}")
                };
                self.submit_edit(rz_app::modify::Edit::Mkdir(full), cx);
            }
            ArchiveInputKind::Move { paths } => {
                let Some(into) = valid_relative_folder(&raw, true) else {
                    prompt.error = Some(self.tool_text("rename_invalid").into());
                    self.overlay = Some(Overlay::ArchiveInput(prompt));
                    cx.notify();
                    return;
                };
                self.submit_edit(
                    rz_app::modify::Edit::Move {
                        paths: paths.clone(),
                        into,
                    },
                    cx,
                );
            }
            ArchiveInputKind::Comment => {
                self.submit_edit(rz_app::modify::Edit::SetComment(raw), cx);
            }
            ArchiveInputKind::ChangePassword => {
                let new_password = (!raw.is_empty()).then_some(raw);
                if let Some(archive_path) = self.current().map(|a| a.path.clone()) {
                    let id = self.submit_edit_on_returning_id(
                        archive_path.clone(),
                        rz_app::modify::Edit::ChangePassword {
                            new_password: new_password.clone(),
                        },
                        cx,
                    );
                    self.pending_password_changes
                        .insert(id, (archive_path, new_password));
                }
            }
        }
        cx.notify();
    }

    pub fn hash_selected_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row() else {
            self.say(
                Notice::Info(self.tool_text("notice_select_file").into()),
                cx,
            );
            return;
        };
        let Some(archive) = self.current() else {
            return;
        };
        let entry = row
            .entry
            .and_then(|ix| archive.tree.entries().get(ix).cloned());
        let (RowKind::File, Some(entry)) = (row.kind, entry) else {
            self.say(
                Notice::Info(self.tool_text("notice_select_file").into()),
                cx,
            );
            return;
        };
        let task_id = self.submit_job(
            JobSpec::HashEntry {
                archive: archive.path.clone(),
                entry,
                password: archive.password.clone(),
                encoding: self.settings.forced_encoding().map(str::to_string),
                algorithms: vec![
                    HashAlgorithm::Crc32,
                    HashAlgorithm::Sha256,
                    HashAlgorithm::Blake3,
                ],
                max_bytes: self.settings.max_total_gb.saturating_mul(1 << 30),
            },
            cx,
        );
        let expected = cx.new(|cx| {
            InputState::new(window, cx).placeholder(self.tool_text("hash_verify_placeholder"))
        });
        cx.subscribe_in(&expected, window, |_, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.overlay = Some(Overlay::HashVerify(Box::new(HashVerifyPrompt {
            entry_name: row.name,
            task_id,
            expected,
        })));
        cx.notify();
    }

    pub fn archive_input_card(
        &self,
        prompt: &ArchiveInputPrompt,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let (icon, title, lead) = match &prompt.kind {
            ArchiveInputKind::Mkdir => (
                Icon::new(IconName::Folder),
                self.tool_text("dialog_mkdir_title"),
                self.tool_text("dialog_mkdir_hint"),
            ),
            ArchiveInputKind::Move { .. } => (
                Icon::new(IconName::FolderOpen),
                self.tool_text("dialog_move_title"),
                self.tool_text("dialog_move_hint"),
            ),
            ArchiveInputKind::Comment => (
                Icon::new(gpui_kit::assets::IconName::FileArchive),
                self.tool_text("dialog_comment_title"),
                self.tool_text("dialog_comment_hint"),
            ),
            ArchiveInputKind::ChangePassword => (
                Icon::new(gpui_kit::assets::IconName::Lock),
                self.tool_text("dialog_change_pw_title"),
                self.tool_text("dialog_change_pw_hint"),
            ),
        };
        let is_password = matches!(prompt.kind, ArchiveInputKind::ChangePassword);
        let existing_dirs: Vec<String> = if matches!(prompt.kind, ArchiveInputKind::Move { .. }) {
            self.current()
                .map(|a| a.tree.directories().into_iter().take(12).collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let input_entity = prompt.input.clone();
        let body = v_flex()
            .gap_2()
            .child(if is_password {
                Input::new(&prompt.input).mask_toggle()
            } else {
                Input::new(&prompt.input)
            })
            .when(matches!(prompt.kind, ArchiveInputKind::Move { .. }), |d| {
                let root_input = input_entity.clone();
                d.child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            Button::new("move-target-root")
                                .outline()
                                .xsmall()
                                .label(self.tool_text("tree_root"))
                                .on_click(cx.listener(move |_, _, window, cx| {
                                    root_input.update(cx, |s, cx| s.set_value("", window, cx));
                                    cx.notify();
                                })),
                        )
                        .children(existing_dirs.into_iter().enumerate().map(|(ix, dir)| {
                            let target_input = input_entity.clone();
                            let value = dir.clone();
                            Button::new(("move-target", ix))
                                .outline()
                                .xsmall()
                                .label(dir)
                                .on_click(cx.listener(move |_, _, window, cx| {
                                    target_input
                                        .update(cx, |s, cx| s.set_value(&value, window, cx));
                                    cx.notify();
                                }))
                        })),
                )
            })
            .when_some(prompt.error.clone(), |d, err| {
                d.child(div().text_color(p.danger).child(err))
            });
        Dialog {
            tone: Tone::Neutral,
            icon,
            title: title.into(),
            lead: Some(lead.into()),
            body: Some(body.into_any_element()),
            buttons: vec![
                Button::new("archive-input-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
                Button::new("archive-input-ok")
                    .primary()
                    .icon(IconName::Check)
                    .label(self.tool_text("button_confirm"))
                    .on_click(cx.listener(|this, _, _, cx| this.submit_archive_input(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    pub fn hash_verify_card(
        &self,
        prompt: &HashVerifyPrompt,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let mono = cx.theme().mono_font_family.clone();
        let task = self.task_view.iter().find(|t| t.id == prompt.task_id);
        let hashes = task
            .and_then(|t| t.summary.as_ref())
            .map(|s| s.hashes.as_slice())
            .unwrap_or(&[]);
        let expected = prompt.expected.read(cx).value().trim().to_string();
        let verdict = if expected.is_empty() || hashes.is_empty() {
            None
        } else {
            Some(matches_expected_hex(hashes, &expected))
        };
        let body = v_flex()
            .gap_3()
            .when(
                task.is_some_and(|t| !t.state.is_finished())
                    || (task.is_none() && hashes.is_empty()),
                |d| d.child(div().text_color(p.fg2).child(self.tool_text("busy"))),
            )
            .when_some(
                task.filter(|t| t.state == TaskState::Failed)
                    .and_then(|t| t.error.as_ref()),
                |d, err| {
                    d.child(
                        div()
                            .text_color(p.danger)
                            .child(crate::text::task_error(&self.settings.language, err)),
                    )
                },
            )
            .when(!hashes.is_empty(), |d| {
                d.child(
                    v_flex()
                        .gap_2()
                        .p_2()
                        .rounded(px(8.))
                        .bg(p.panel)
                        .border_1()
                        .border_color(p.line)
                        .children(hashes.iter().enumerate().map(|(ix, h)| {
                            let hex_copy = h.hex.clone();
                            v_flex()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(p.fg3)
                                                .child(h.algorithm.name()),
                                        )
                                        .child(
                                            Button::new(("copy-hash", ix))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Copy)
                                                .on_click(cx.listener(move |_, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(hex_copy.clone()),
                                                    );
                                                })),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family(mono.clone())
                                        .text_size(px(11.))
                                        .text_color(p.fg)
                                        .child(h.hex.clone()),
                                )
                        })),
                )
            })
            .child(Input::new(&prompt.expected))
            .when_some(verdict, |d, matched| match matched {
                Some(algo) => d.child(
                    h_flex()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .bg(p.accent_soft)
                        .text_color(p.accent)
                        .child(Icon::new(IconName::CircleCheck).size_4())
                        .child(
                            self.tool_text("hash_verify_match")
                                .replace("{algo}", algo.name()),
                        ),
                ),
                None => d.child(
                    h_flex()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .bg(p.danger.opacity(0.12))
                        .text_color(p.danger)
                        .child(Icon::new(IconName::CircleX).size_4())
                        .child(self.tool_text("hash_verify_mismatch")),
                ),
            });
        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(gpui_kit::assets::IconName::ShieldCheck),
            title: self.tool_text("hash_verify_title").into(),
            lead: Some(prompt.entry_name.clone()),
            body: Some(body.into_any_element()),
            buttons: vec![
                Button::new("hash-verify-close")
                    .primary()
                    .label(self.tool_text("close"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    pub fn about_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let subtitle = self
            .tool_text("about_subtitle")
            .replace("{version}", env!("CARGO_PKG_VERSION"));
        let body = v_flex().gap_3().child(
            div()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .bg(p.panel)
                .border_1()
                .border_color(p.line)
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(p.fg2)
                .child(self.tool_text("about_components")),
        );
        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(gpui_kit::assets::IconName::FileArchive),
            title: self.tool_text("about_title").into(),
            lead: Some(subtitle),
            body: Some(body.into_any_element()),
            buttons: vec![
                Button::new("about-close")
                    .primary()
                    .label(self.tool_text("close"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    pub fn quick_preview_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let mono = cx.theme().mono_font_family.clone();
        let pv = self.preview.as_ref();
        let title = pv
            .map(|pv| pv.path.rsplit('/').next().unwrap_or(&pv.path).to_string())
            .unwrap_or_else(|| self.tool_text("toolbar_preview").to_string());
        let pdf_pager = pv.and_then(|pv| {
            (pv.pdf_bytes.is_some() && pv.pdf_total_pages > 1)
                .then_some((pv.pdf_page, pv.pdf_total_pages))
        });
        let body = v_flex()
            .gap_3()
            .when_some(pv.and_then(|pv| pv.image.clone()), |d, image| {
                d.child(
                    div()
                        .w_full()
                        .h(px(460.))
                        .rounded(px(8.))
                        .bg(p.panel)
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .child(img(image).max_w_full().max_h_full()),
                )
            })
            .when_some(pv.and_then(|pv| pv.text.clone()), |d, text| {
                d.child(
                    div()
                        .id("quick-preview-text")
                        .w_full()
                        .h(px(460.))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded(px(8.))
                        .bg(p.panel)
                        .border_1()
                        .border_color(p.line)
                        .font_family(mono)
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(p.fg)
                        .child(text),
                )
            })
            .when_some(pdf_pager, |d, (page, total)| {
                let page_label = self
                    .tool_text("preview_page")
                    .replace("{page}", &page.to_string())
                    .replace("{total}", &total.to_string());
                d.child(
                    h_flex()
                        .justify_center()
                        .items_center()
                        .gap_3()
                        .child(
                            Button::new("pdf-prev-page")
                                .outline()
                                .small()
                                .label(self.tool_text("preview_prev_page"))
                                .disabled(page <= 1)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.load_pdf_page(page.saturating_sub(1), cx);
                                })),
                        )
                        .child(div().text_size(px(12.)).text_color(p.fg2).child(page_label))
                        .child(
                            Button::new("pdf-next-page")
                                .outline()
                                .small()
                                .label(self.tool_text("preview_next_page"))
                                .disabled(page >= total)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.load_pdf_page(page + 1, cx);
                                })),
                        ),
                )
            });
        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(IconName::Eye),
            title,
            lead: pv.map(|pv| pv.path.clone()),
            body: Some(body.into_any_element()),
            buttons: vec![
                Button::new("quick-preview-close")
                    .primary()
                    .label(self.tool_text("close"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    pub fn confirm_delete_sources_card(
        &self,
        job: &JobSpec,
        sources: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let _ = job;
        let lead = self
            .tool_text("compress_delete_confirm_lead")
            .replace("{count}", &sources.len().to_string());
        let body = v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(p.panel)
            .border_1()
            .border_color(p.line)
            .children(sources.iter().take(5).map(|path| {
                div()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(12.))
                    .child(
                        path.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.to_string_lossy().into_owned()),
                    )
            }))
            .when(sources.len() > 5, |d| {
                d.child(
                    div().text_size(px(11.)).text_color(p.fg3).child(
                        self.tool_text("delete_archive_more")
                            .replace("{count}", &(sources.len() - 5).to_string()),
                    ),
                )
            });
        Dialog {
            tone: Tone::Danger,
            icon: Icon::new(gpui_kit::assets::IconName::Trash),
            title: self.tool_text("compress_delete_confirm_title").into(),
            lead: Some(lead),
            body: Some(body.into_any_element()),
            buttons: vec![
                Button::new("delete-sources-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
                Button::new("delete-sources-ok")
                    .danger()
                    .bg(p.danger)
                    .text_color(hsla(0., 0., 1., 1.))
                    .icon(Icon::new(IconName::Check))
                    .label(self.tool_text("compress_start"))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.confirm_compress_delete_sources(cx)),
                    )
                    .into_any_element(),
            ],
        }
        .render(&p)
    }
}
