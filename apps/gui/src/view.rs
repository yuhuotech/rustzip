//! The main window: tabs, toolbar, folder list, details, tasks and status.
//!
//! All decisions (what a folder contains, how a task is doing) come from `rz-app`;
//! this file decides only where things go on screen.

use crate::audio_preview::{AudioEvent, AudioKey, AudioPlayer};
use crate::brand::{self, palette};
use crate::dialog::{Dialog, Tone};
use crate::open_requests::OpenRequests;
use crate::recent::{self, RecentList, RecentSort};
use crate::rows::FileRows;
use crate::services::{ManualUpdateCheck, UpdateState};
use crate::{
    BlankAdd, ChangeArchivePassword, CloseTab, EditArchiveComment, ExtractAll, FocusSearch,
    NewArchiveDialog, OpenArchiveDialog, OpenQuickPreview, OpenSettings, RowAddHere, RowCopyPath,
    RowDelete, RowExtractHere, RowExtractNamed, RowExtractTo, RowHashEntry, RowMkdir, RowMove,
    RowOpen, RowRename, SelectAllRows, ToggleTree,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rz_app::browse::{ArchiveTree, Row, RowKind, compression_ratio, format_size};
use rz_app::passwords::{MemoryStore, SecretStore};
use rz_app::settings::{OnConflict, Settings, SymlinkSetting, Theme};
use rz_app::tasks::{ErrorCode, JobKind, JobSpec, TaskId, TaskInfo, TaskManager, TaskState};
use rz_core::{CancelToken, CompressionMethodChoice, CreateOptions, Error};
use rz_formats::OutputFormat;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Whether the tabs share the title bar row with the window buttons (macOS only).
pub const TABS_IN_TITLEBAR: bool = cfg!(target_os = "macos");
const TITLEBAR_HEIGHT: f32 = 38.;
const EMAIL_SHARE_VOLUME_SIZE: u64 = 20 << 20;

/// One archive shown in a tab.
pub struct OpenArchive {
    pub path: PathBuf,
    pub tree: Arc<ArchiveTree>,
    pub format: String,
    pub password: Option<String>,
    /// The folder being shown, `""` for the top.
    pub cwd: String,
    /// Path of the selected row.
    pub selected: Option<String>,
    /// Result of the last integrity test: `Some(true)` passed, `Some(false)` failed.
    pub verified: Option<bool>,
}

/// Heights of the file list: its title row and each row, as drawn by the table.
const LIST_HEAD: f32 = 28.;
const LIST_ROW: f32 = 28.;

/// A drag with the mouse over the list that picks every row it reaches.
#[derive(Debug, Clone, Copy)]
pub struct Marquee {
    pub start: Point<Pixels>,
    pub current: Point<Pixels>,
}

/// The table row under a vertical position, from the top of the list and how far it has
/// scrolled. `None` over the title row; positions below the last row give an index past it.
pub fn list_row_at(y: f32, list_top: f32, scrolled: f32) -> Option<usize> {
    let rel = y - list_top - LIST_HEAD + scrolled;
    (rel >= 0.).then(|| (rel / LIST_ROW) as usize)
}

/// What the area right of the left menu shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    /// The files of the open archive.
    Archive,
    /// The archives opened lately.
    Recent,
    /// A folder on disk, browsed like in a file manager.
    Folder,
    Favorites,
    Passwords,
    /// What finished lately, kept across restarts.
    History,
}

/// How a row of the left menu behaves.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Nav {
    /// The page being shown.
    Current,
    /// Works.
    Live,
}

/// The picture shown in the details panel for the selected file.
pub struct Preview {
    pub archive: PathBuf,
    /// Path of the file inside the archive.
    pub path: String,
    pub image: Option<Arc<Image>>,
    pub text: Option<String>,
    pub audio: Option<Arc<[u8]>>,
    /// Raw PDF bytes retained so multi-page quick preview can render additional pages.
    pub pdf_bytes: Option<Arc<[u8]>>,
    pub pdf_page: usize,
    pub pdf_total_pages: usize,
}

struct ExternalDragExport {
    entries: Vec<String>,
    _directory: tempfile::TempDir,
    paths: Vec<(PathBuf, bool)>,
}

#[derive(Clone, Copy)]
enum PdfPreviewStatus {
    Loading,
    Unavailable,
}

#[derive(Clone, Copy)]
enum AudioPreviewStatus {
    Loading,
    Unavailable,
}

#[derive(Clone, Copy)]
enum VideoPreviewStatus {
    Loading,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Info(String),
    Error(String),
}

#[derive(Clone, PartialEq, Eq)]
pub enum PasswordTarget {
    Open(PathBuf),
    Task(TaskId),
}

pub struct PasswordPrompt {
    pub target: PasswordTarget,
    pub input: Entity<InputState>,
    pub wrong: bool,
}

/// What the new archive is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZ,
    Tar,
    TarZst,
    TarXz,
    TarGz,
    TarBz2,
    TarLz4,
    Gz,
    Xz,
    Zst,
    Bz2,
    Lz4,
}

impl Format {
    pub const ALL: [Format; 8] = [
        Format::Zip,
        Format::SevenZ,
        Format::Tar,
        Format::TarZst,
        Format::TarXz,
        Format::TarGz,
        Format::TarBz2,
        Format::TarLz4,
    ];

    pub const SINGLE: [Format; 5] = [
        Format::Gz,
        Format::Xz,
        Format::Zst,
        Format::Bz2,
        Format::Lz4,
    ];

    pub fn from_extension(ext: &str) -> Self {
        match ext {
            "7z" => Format::SevenZ,
            "tar" => Format::Tar,
            "tar.zst" => Format::TarZst,
            "tar.xz" => Format::TarXz,
            "tar.gz" => Format::TarGz,
            "tar.bz2" => Format::TarBz2,
            "tar.lz4" => Format::TarLz4,
            "gz" => Format::Gz,
            "xz" => Format::Xz,
            "zst" => Format::Zst,
            "bz2" => Format::Bz2,
            "lz4" => Format::Lz4,
            _ => Format::Zip,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::Tar => "tar",
            Format::TarZst => "tar.zst",
            Format::TarXz => "tar.xz",
            Format::TarGz => "tar.gz",
            Format::TarBz2 => "tar.bz2",
            Format::TarLz4 => "tar.lz4",
            Format::Gz => "gz",
            Format::Xz => "xz",
            Format::Zst => "zst",
            Format::Bz2 => "bz2",
            Format::Lz4 => "lz4",
        }
    }

    pub fn is_single_file(self) -> bool {
        matches!(
            self,
            Format::Gz | Format::Xz | Format::Zst | Format::Bz2 | Format::Lz4
        )
    }

    pub fn supports_password(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ)
    }

    pub fn supports_volumes(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Fast,
    Balanced,
    Smallest,
    EmailShare,
    Portable,
}

impl Preset {
    pub fn level(self) -> u32 {
        match self {
            Preset::Fast => 1,
            Preset::Balanced => 6,
            Preset::Smallest => 9,
            Preset::EmailShare | Preset::Portable => 6,
        }
    }
}

pub struct CompressForm {
    pub sources: Vec<PathBuf>,
    pub output_dir: PathBuf,
    pub name: Entity<InputState>,
    pub password: Entity<InputState>,
    pub volume_size: Entity<InputState>,
    pub dictionary_size: Entity<InputState>,
    pub solid_block_size: Entity<InputState>,
    pub exclude_patterns: Entity<InputState>,
    pub comment: Entity<InputState>,
    pub format: Format,
    pub preset: Preset,
    pub method: CompressionMethodChoice,
    pub threads: usize,
    pub encrypt_headers: bool,
    pub scan_duplicates: bool,
    pub delete_sources_after_verify: bool,
    pub show_advanced: bool,
    pub estimated: Option<(u64, u64)>,
}

pub enum Overlay {
    Transform(crate::tools::TransformForm),
    PasswordEdit(crate::tools::PasswordForm),
    PasswordDelete(String),
    VaultTransfer(crate::vault_ui::VaultTransferForm),
    PasswordSync(crate::vault_ui::PasswordSyncForm),
    RecoveryReport(TaskId),
    ComparisonReport(TaskId),
    Password(PasswordPrompt),
    Compress(Box<CompressForm>),
    DuplicatePrompt {
        job: Box<JobSpec>,
        groups: Vec<rz_app::duplicates::DuplicateGroup>,
        scan_incomplete: bool,
    },
    ConfirmDeleteSources {
        job: Box<JobSpec>,
        sources: Vec<PathBuf>,
    },
    Settings,
    About,
    QuickPreview,
    /// Shown once, on the first start: what the anonymous statistics are.
    Privacy,
    /// Deleting these entries from the archive, waiting for the user to agree.
    ConfirmDelete(Vec<String>),
    /// A new name for an entry of the archive, or for an archive file.
    Rename(RenamePrompt),
    /// Moving an archive file to the trash, waiting for the user to agree.
    ConfirmTrash(PathBuf),
    /// Prompts for mkdir, move, ZIP comment, or changing/removing archive password.
    ArchiveInput(Box<crate::dialogs_ext::ArchiveInputPrompt>),
    /// Entry checksum calculation & expected-digest verification dialog.
    HashVerify(Box<crate::dialogs_ext::HashVerifyPrompt>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameTarget {
    /// A file or folder inside the open archive, by its path there.
    Entry(String),
    /// An archive file on disk.
    File(PathBuf),
}

pub struct RenamePrompt {
    pub target: RenameTarget,
    pub input: Entity<InputState>,
    pub error: Option<String>,
}

pub struct MainView {
    pub locations: crate::locations::LocationsState,
    pub(crate) directory_focus: FocusHandle,
    pub tools: crate::tools::ToolState,
    pub archives: Vec<OpenArchive>,
    pub active: usize,
    pub table: Entity<TableState<FileRows>>,
    pub search: Entity<InputState>,
    pub tasks: TaskManager,
    pub task_view: Vec<TaskInfo>,
    pub settings: Settings,
    settings_section: u8,
    pub(crate) settings_path: Option<PathBuf>,
    pub history: rz_app::history::History,
    pub history_path: Option<PathBuf>,
    /// Where remembered passwords live; the system keychain in the real application.
    pub vault: Arc<dyn SecretStore>,
    /// Isolated keychain slots for WebDAV password and vault encryption passphrase.
    pub sync_secrets: Arc<dyn rz_app::vault_sync::SyncSecretStore>,
    pub vault_meta_path: Option<PathBuf>,
    pub vault_meta: rz_app::passwords::VaultMeta,
    pub vault_sync_status: crate::vault_ui::VaultSyncStatus,
    pub(crate) vault_sync_debounce_gen: u64,
    pub sync_backend_factory: crate::vault_ui::SyncBackendFactory,
    pub sync_allow_insecure_validation: bool,
    pub update: Option<crate::services::UpdateState>,
    pub manual_update_check: ManualUpdateCheck,
    pub show_tree: bool,
    pub notice: Option<Notice>,
    notice_gen: u64,
    pub overlay: Option<Overlay>,
    pub loading: Option<PathBuf>,
    pub(crate) open_requests: OpenRequests,
    pub(crate) password_search_cancel: Option<(u64, rz_core::CancelToken)>,
    pub(crate) password_task_sources: HashMap<TaskId, PathBuf>,
    pub(crate) password_task_searches: HashMap<TaskId, rz_core::CancelToken>,
    pub preview: Option<Preview>,
    preview_request: u64,
    preview_cancel: Option<(u64, CancelToken)>,
    external_drag_export: Option<ExternalDragExport>,
    external_drag_key: Option<(PathBuf, Vec<String>)>,
    external_drag_cancel: Option<CancelToken>,
    external_drag_generation: u64,
    pdf_preview_status: Option<(PathBuf, String, PdfPreviewStatus)>,
    audio_preview_status: Option<(PathBuf, String, AudioPreviewStatus)>,
    audio_player: Option<AudioPlayer>,
    audio_playing: Option<AudioKey>,
    audio_progress: Option<(AudioKey, Duration, Duration, bool)>,
    audio_generation: u64,
    video_preview_status: Option<(PathBuf, String, VideoPreviewStatus)>,
    /// The statistics notice was opened from the settings, so it goes back there.
    pub privacy_from_settings: bool,
    pub page: Page,
    /// Where the file list was drawn last, to turn mouse positions into rows.
    files_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub marquee: Option<Marquee>,
    pub recent: RecentList,
    /// The folder shown on the folder page, and what is in it.
    pub folder: Option<PathBuf>,
    pub files: RecentList,
    /// Opens an unpacked file with the program the system uses for it. Replaced in tests.
    pub opener: Arc<dyn Fn(&Path) + Send + Sync>,
    polling: bool,
    /// Tasks already reported, so each result is announced once.
    announced: HashSet<TaskId>,
    /// Which archive each running integrity test belongs to.
    tests: HashMap<TaskId, PathBuf>,
    /// Which archive each running add/delete belongs to, to read it again afterwards.
    edits: HashMap<TaskId, PathBuf>,
    /// Pending archive password changes so `reload_archive` reopens with the new password.
    pub(crate) pending_password_changes: HashMap<TaskId, (PathBuf, Option<String>)>,
    /// Compression jobs waiting for their content-based duplicate scan.
    duplicate_scans: HashMap<TaskId, JobSpec>,
    /// Verified compression jobs whose sources should be moved to Trash upon success.
    trash_sources_after_compress: HashMap<TaskId, Vec<PathBuf>>,
    /// Compare task -> (left_path, right_path, left_pw, right_pw) for diff/extract actions.
    pub(crate) compare_pairs: HashMap<TaskId, (PathBuf, PathBuf, Option<String>, Option<String>)>,
    /// Active inline text diff state shown inside the comparison report dialog.
    pub(crate) compare_diff_state: Option<crate::dialogs_ext::CompareDiffState>,
    compress_estimate_gen: u64,
}

/// Reads the whole entry list of an archive. Runs off the UI thread.
pub fn load_archive(path: &Path, password: Option<&str>) -> Result<(ArchiveTree, String), Error> {
    let mut reader = rz_formats::open(path)?;
    if let Some(pw) = password {
        reader.set_password(pw)?;
    }
    let entries = reader.entries()?;
    let comment = reader.archive_comment();
    let solid = reader.is_solid();
    Ok((
        ArchiveTree::build(entries).with_metadata(comment, solid),
        reader.format_name().to_string(),
    ))
}

fn stage_external_drag_entries(
    archive: PathBuf,
    entries: Vec<String>,
    single_file: Option<rz_core::Entry>,
    cwd: String,
    password: Option<String>,
    mut options: rz_engine::ExtractOptions,
    cancel: CancelToken,
) -> Result<ExternalDragExport, Error> {
    cancel.check()?;
    if let Some(entry) = single_file {
        let mut reader = rz_formats::open(&archive)?;
        if let Some(password) = password.as_deref() {
            reader.set_password(password)?;
        }
        reader.set_read_control(cancel.clone(), options.max_total);
        reader.set_ratio_limit(options.max_ratio, options.ratio_check_above);
        reader.set_decode_config(options.threads, options.memory_budget);
        if entry.size > options.max_total {
            return Err(Error::LimitExceeded(
                "Selected file exceeds the extraction limit".into(),
            ));
        }
        let name = entry
            .path
            .rsplit('/')
            .next()
            .filter(|name| rz_app::modify::valid_name(name))
            .ok_or_else(|| Error::UnsafePath("Selected archive file name".into()))?;
        let directory = tempfile::tempdir()?;
        let output_path = rz_engine::safe_join(directory.path(), name)?;
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output_path)?;
        let mut input = reader.open(&entry)?;
        let mut bytes_written = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            cancel.check()?;
            let count = input.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            bytes_written = bytes_written
                .checked_add(count as u64)
                .ok_or_else(|| Error::LimitExceeded("Selected file size overflow".into()))?;
            if bytes_written > entry.size || bytes_written > options.max_total {
                return Err(Error::LimitExceeded(
                    "Selected file exceeded its declared size".into(),
                ));
            }
            output.write_all(&buffer[..count])?;
        }
        if bytes_written != entry.size {
            return Err(Error::Corrupt("Selected archive file was truncated".into()));
        }
        output.sync_all()?;
        cancel.check()?;
        return Ok(ExternalDragExport {
            entries,
            _directory: directory,
            paths: vec![(output_path, false)],
        });
    }

    let directory = tempfile::tempdir()?;
    let mut reader = rz_formats::open(&archive)?;
    options.only = Some(entries.clone());
    options.password = password;
    let mut no_progress = rz_core::NoProgress;
    rz_engine::extract(
        &mut *reader,
        directory.path(),
        &options,
        &cancel,
        &mut no_progress,
    )?;
    cancel.check()?;
    let base = if cwd.is_empty() {
        directory.path().to_path_buf()
    } else {
        let candidate = rz_engine::safe_join(directory.path(), &cwd)?;
        if candidate.is_dir() {
            candidate
        } else {
            directory.path().to_path_buf()
        }
    };
    let mut staged = Vec::new();
    for item in std::fs::read_dir(&base)? {
        let item = item?;
        let p = item.path();
        staged.push((p.clone(), p.is_dir()));
    }
    staged.sort_by(|a, b| a.0.cmp(&b.0));
    if staged.is_empty() {
        return Err(Error::Unsupported(
            "Selected entries produced no files to drag out".into(),
        ));
    }
    Ok(ExternalDragExport {
        entries,
        _directory: directory,
        paths: staged,
    })
}

/// `128402` as `128,402`.
fn group_digits(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn duplicate_short_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "?".into());
    path.parent()
        .and_then(Path::file_name)
        .map(|parent| format!("{}/{}", parent.to_string_lossy(), name))
        .unwrap_or(name)
}

fn format_speed(bps: u64) -> String {
    format!("{}/s", format_size(bps))
}

fn format_eta(secs: u64, language: &str) -> String {
    match secs {
        0..=59 => crate::text::tr(language, "eta_seconds").replace("{seconds}", &secs.to_string()),
        60..=3599 => crate::text::tr(language, "eta_minutes_seconds")
            .replace("{minutes}", &(secs / 60).to_string())
            .replace("{seconds}", &(secs % 60).to_string()),
        _ => crate::text::tr(language, "eta_hours_minutes")
            .replace("{hours}", &(secs / 3600).to_string())
            .replace("{minutes}", &(secs % 3600 / 60).to_string()),
    }
}

fn deliver_task_notification(message: &str) {
    #[cfg(target_os = "macos")]
    {
        static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*READY.get_or_init(|| notify_rust::set_application("com.yuhuotech.rustzip").is_ok()) {
            return;
        }
    }
    let _ = notify_rust::Notification::new()
        .summary("RustZIP")
        .body(message)
        .show();
}

pub(crate) fn kind_label(kind: JobKind, language: &str) -> &'static str {
    match kind {
        JobKind::Compress => crate::text::tr(language, "kind_compress"),
        JobKind::Extract => crate::text::tr(language, "kind_extract"),
        JobKind::Test => crate::text::tr(language, "kind_test"),
        JobKind::Compare => crate::text::tr(language, "kind_compare"),
        JobKind::Edit => crate::text::tr(language, "kind_edit"),
        JobKind::Convert => crate::text::tr(language, "convert"),
        JobKind::Repair => crate::text::tr(language, "repair"),
        JobKind::Hash => crate::text::tr(language, "hash"),
        JobKind::DuplicateScan => crate::text::tr(language, "duplicate_scan"),
    }
}

fn explain(language: &str, e: &Error) -> String {
    match e {
        Error::Password => crate::text::tr(language, "error_password").into(),
        Error::UnknownFormat => crate::text::tr(language, "error_unknown_format").into(),
        Error::Unsupported(detail) => {
            crate::text::tr(language, "error_unsupported").replace("{detail}", detail)
        }
        Error::Corrupt(detail) => {
            crate::text::tr(language, "error_corrupt").replace("{detail}", detail)
        }
        Error::UnsafePath(path) => {
            crate::text::tr(language, "error_unsafe_path").replace("{path}", path)
        }
        Error::NameConflict { .. } => {
            crate::text::task_error(language, &rz_app::tasks::TaskError::from(e))
        }
        Error::LimitExceeded(detail) => {
            crate::text::tr(language, "error_limit").replace("{detail}", detail)
        }
        Error::Io(error) => {
            crate::text::tr(language, "error_io").replace("{detail}", &error.to_string())
        }
        Error::Cancelled => crate::text::tr(language, "error_cancelled").into(),
    }
}

impl MainView {
    pub fn new(
        settings: Settings,
        settings_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = settings.sanitized();
        let table = cx.new(|cx| {
            // Modified clicks build a multi-selection in `FileRows`, not a new single row.
            TableState::new(FileRows::default(), window, cx).select_on_modifier_click(false)
        });
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::text::tr(&settings.language, "search_archive"))
        });
        cx.subscribe_in(&table, window, Self::on_table_event)
            .detach();
        cx.subscribe_in(&search, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.apply_view(cx);
            }
        })
        .detach();
        let vault_meta_path = settings_path
            .as_deref()
            .and_then(Path::parent)
            .map(|dir| dir.join("vault_meta.json"));
        let vault_meta = vault_meta_path
            .as_deref()
            .map(rz_app::passwords::VaultMeta::load)
            .unwrap_or_default();
        let vault_sync_status = vault_meta.last_sync_at.map_or(
            crate::vault_ui::VaultSyncStatus::Idle,
            crate::vault_ui::VaultSyncStatus::Synced,
        );
        Self {
            locations: crate::locations::LocationsState::default(),
            directory_focus: cx.focus_handle(),
            tools: crate::tools::ToolState::default(),
            archives: Vec::new(),
            active: 0,
            table,
            search,
            tasks: TaskManager::new(2),
            task_view: Vec::new(),
            settings,
            settings_section: 0,
            settings_path,
            vault: Arc::new(MemoryStore::default()),
            sync_secrets: Arc::new(rz_app::vault_sync::MemorySyncSecrets::default()),
            vault_meta_path,
            vault_meta,
            vault_sync_status,
            vault_sync_debounce_gen: 0,
            sync_backend_factory: crate::vault_ui::default_sync_backend_factory(),
            sync_allow_insecure_validation: false,
            update: None,
            manual_update_check: ManualUpdateCheck::Idle,
            show_tree: true,
            notice: None,
            notice_gen: 0,
            overlay: None,
            history: rz_app::history::History::default(),
            history_path: None,
            loading: None,
            open_requests: OpenRequests::default(),
            password_search_cancel: None,
            password_task_sources: HashMap::new(),
            password_task_searches: HashMap::new(),
            preview: None,
            preview_request: 0,
            preview_cancel: None,
            external_drag_export: None,
            external_drag_key: None,
            external_drag_cancel: None,
            external_drag_generation: 0,
            pdf_preview_status: None,
            audio_preview_status: None,
            audio_player: None,
            audio_playing: None,
            audio_progress: None,
            audio_generation: 0,
            video_preview_status: None,
            privacy_from_settings: false,
            page: Page::Archive,
            files_bounds: Rc::default(),
            marquee: None,
            recent: RecentList::default(),
            folder: None,
            files: RecentList::for_folder(),
            opener: Arc::new(crate::services::open_file_with_system),
            polling: false,
            announced: HashSet::new(),
            tests: HashMap::new(),
            edits: HashMap::new(),
            pending_password_changes: HashMap::new(),
            duplicate_scans: HashMap::new(),
            trash_sources_after_compress: HashMap::new(),
            compare_pairs: HashMap::new(),
            compare_diff_state: None,
            compress_estimate_gen: 0,
        }
    }

    // ----- state helpers ---------------------------------------------------------------

    pub fn current(&self) -> Option<&OpenArchive> {
        self.archives.get(self.active)
    }

    fn current_mut(&mut self) -> Option<&mut OpenArchive> {
        self.archives.get_mut(self.active)
    }

    pub fn selected_row(&self) -> Option<Row> {
        let a = self.current()?;
        a.tree.find(a.selected.as_deref()?)
    }

    fn search_text(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }

    pub(crate) fn save_settings(&self, cx: &mut Context<Self>) {
        let Some(path) = self.settings_path.clone() else {
            return;
        };
        let settings = self.settings.clone();
        let revision = self.tools.settings_revision.clone();
        let current = revision.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // Several setting changes can arrive before a previous disk write finishes.
                    static SAVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
                    let _guard = SAVE
                        .lock()
                        .map_err(|_| Error::Io(std::io::Error::other("settings busy")))?;
                    if revision.load(std::sync::atomic::Ordering::SeqCst) != current {
                        return Ok(());
                    }
                    settings.save(&path)
                })
                .await;
            if result.is_err() {
                let _ = this.update(cx, |this, cx| {
                    this.say(Notice::Error(this.tool_text("settings_error").into()), cx)
                });
            }
        })
        .detach();
    }

    /// Shows a toast for a few seconds. Errors stay a little longer.
    pub(crate) fn say(&mut self, notice: Notice, cx: &mut Context<Self>) {
        self.notice_gen += 1;
        let gen_now = self.notice_gen;
        let secs = match notice {
            Notice::Info(_) => 4,
            Notice::Error(_) => 5,
        };
        self.notice = Some(notice);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(secs))
                .await;
            let _ = this.update(cx, |this, cx| {
                // A newer message, or the user moving on, has already replaced this one.
                if this.notice_gen == gen_now && this.notice.is_some() {
                    this.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The user moved on to something else: what the last action reported no longer
    /// belongs in the status bar, which goes back to describing what is on screen.
    fn leave_notice(&mut self) {
        self.notice_gen += 1;
        self.notice = None;
    }

    /// Pushes the active archive, folder and search text into the list.
    pub fn apply_view(&mut self, cx: &mut Context<Self>) {
        let filter = self.search_text(cx);
        let (tree, cwd) = match self.current() {
            Some(a) => (Some(a.tree.clone()), a.cwd.clone()),
            None => (None, String::new()),
        };
        let editable = self.can_edit();
        let stem = self
            .current()
            .map(|a| recent::archive_stem_for_language(&a.path, &self.settings.language))
            .unwrap_or_default();
        let format = self.current().map(|a| a.format.clone()).unwrap_or_default();
        let language = self.settings.language.clone();
        self.table.update(cx, |t, cx| {
            t.delegate_mut()
                .set_menu_context(editable, &stem, &format, &language);
            t.delegate_mut().show(tree, &cwd, &filter);
            t.refresh(cx);
        });
        if self.page == Page::Archive {
            self.sync_external_drag(cx);
        } else {
            self.invalidate_external_drag(cx);
        }
        cx.notify();
    }

    // ----- opening ---------------------------------------------------------------------

    fn supersede_active_open(&mut self) {
        self.open_requests.supersede_active();
        self.cancel_password_search();
        self.loading = None;
    }

    pub(crate) fn cancel_password_search(&mut self) {
        if let Some((_, cancel)) = self.password_search_cancel.take() {
            cancel.cancel();
        }
    }

    /// Opens an archive without blocking the window.
    pub fn open_path(
        &mut self,
        path: PathBuf,
        password: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.archives.iter().position(|a| a.path == path) {
            let switched = ix != self.active;
            self.supersede_active_open();
            self.settings.remember(&path);
            self.save_settings(cx);
            if switched {
                self.cancel_preview_request();
            }
            self.active = ix;
            self.page = Page::Archive;
            self.apply_view(cx);
            if switched {
                self.load_preview(cx);
            }
            return;
        }
        let (request_id, should_start) = self.begin_open_request(&path);
        if !should_start {
            cx.notify();
            return;
        }
        self.notice = None;
        cx.notify();
        let (p, pw) = (path.clone(), password.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { load_archive(&p, pw.as_deref()) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_open(request_id, path, password, result, window, cx);
            });
        })
        .detach();
    }

    /// Reserves an open request so results from older, slower requests can be handled in the
    /// background without taking focus away from the archive the user opened most recently.
    pub fn begin_open_request(&mut self, path: &Path) -> (u64, bool) {
        let request = self.open_requests.begin(path);
        if request.1 {
            self.cancel_password_search();
        }
        self.loading = Some(path.to_path_buf());
        self.notice = None;
        request
    }

    pub fn finish_open(
        &mut self,
        request_id: u64,
        path: PathBuf,
        password: Option<String>,
        result: Result<(ArchiveTree, String), Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(is_active) = self.open_requests.complete(&path, request_id) else {
            return;
        };
        match result {
            Ok((tree, format)) => {
                self.settings.remember(&path);
                self.save_settings(cx);
                if self.settings.remember_passwords
                    && let Some(pw) = &password
                {
                    self.remember_password(&path, pw, cx);
                }
                let index = if let Some(ix) = self.archives.iter().position(|a| a.path == path) {
                    ix
                } else {
                    self.archives.push(OpenArchive {
                        path,
                        tree: Arc::new(tree),
                        format,
                        password,
                        cwd: String::new(),
                        selected: None,
                        verified: None,
                    });
                    self.archives.len() - 1
                };
                if is_active {
                    self.open_requests.finish_active(request_id);
                    self.loading = None;
                    self.cancel_preview_request();
                    self.active = index;
                    self.page = Page::Archive;
                    self.overlay = None;
                    self.apply_view(cx);
                } else {
                    cx.notify();
                }
            }
            Err(Error::Password) => {
                if !is_active {
                    return;
                }
                // A password saved earlier gets one try before the user is asked.
                if password.is_none() && self.settings.remember_passwords {
                    self.open_with_saved_password(path, request_id, window, cx);
                    return;
                }
                self.open_requests.finish_active(request_id);
                self.loading = None;
                let wrong = password.is_some();
                self.ask_password(PasswordTarget::Open(path), wrong, window, cx);
            }
            Err(e) => {
                if !is_active {
                    return;
                }
                self.open_requests.finish_active(request_id);
                self.loading = None;
                let msg = crate::text::open_error(&self.settings.language, &path, &e);
                self.say(Notice::Error(msg.into()), cx);
            }
        }
    }

    fn render_toast(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (message, dot) = match self.notice.as_ref()? {
            Notice::Info(m) => (m.clone(), palette(cx).accent),
            Notice::Error(m) => (m.clone(), palette(cx).danger),
        };
        let p = palette(cx);
        Some(
            div()
                .absolute()
                .top(px(TITLEBAR_HEIGHT + 12.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    h_flex()
                        .id("toast")
                        .max_w(px(420.))
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(px(12.))
                        .bg(p.panel)
                        .border_1()
                        .border_color(p.line)
                        .shadow_md()
                        .cursor_pointer()
                        .text_color(p.fg)
                        .child(div().size_2().flex_none().rounded_full().bg(dot))
                        .child(message)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.leave_notice();
                            cx.notify();
                        })),
                ),
        )
    }

    pub fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.archives.len() {
            let active_removed = ix == self.active;
            if active_removed {
                self.cancel_preview_request();
                self.preview = None;
            }
            self.archives.remove(ix);
            self.active = self.active.min(self.archives.len().saturating_sub(1));
            if self.archives.is_empty() {
                self.page = Page::Archive;
            }
            self.leave_notice();
            self.apply_view(cx);
            if active_removed {
                self.load_preview(cx);
            }
        }
    }

    pub fn activate_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.archives.len() {
            let switched = ix != self.active;
            self.supersede_active_open();
            if switched {
                self.cancel_preview_request();
            }
            self.active = ix;
            self.page = Page::Archive;
            self.leave_notice();
            self.apply_view(cx);
            if switched {
                self.load_preview(cx);
            }
        }
    }

    pub fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page != page {
            self.supersede_active_open();
            self.leave_notice();
            // What was on screen has been seen, so the menu badges clear on the way out.
            if self.page == Page::History && self.history.mark_all_seen() {
                self.save_history(cx);
            }
        }
        self.page = page;
        if page == Page::Recent {
            self.refresh_recent(cx);
        }
        if page == Page::Passwords {
            self.refresh_password_book(cx);
        }
        if page == Page::Favorites {
            self.refresh_locations(cx);
        }
        cx.notify();
    }

    pub fn pick_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.tool_text("dialog_open_archive").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    for p in paths {
                        this.open_path(p, None, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub fn pick_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some(self.tool_text("dialog_choose_sources").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.open_compress(paths, window, cx);
                });
            }
        })
        .detach();
    }

    /// Dropped archives open as tabs; files dropped on an editable archive are added there.
    pub fn handle_drop(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let add_target = self
            .can_edit()
            .then(|| {
                self.current()
                    .map(|archive| (archive.path.clone(), archive.cwd.clone()))
            })
            .flatten();
        cx.spawn_in(window, async move |this, cx| {
            let (archives, others): (Vec<PathBuf>, Vec<PathBuf>) = cx
                .background_executor()
                .spawn(async move {
                    paths.into_iter().partition(|path| {
                        path.is_file()
                            && rz_formats::open(path)
                                .map(|_| true)
                                .unwrap_or_else(|error| matches!(error, Error::Password))
                    })
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                for archive in &archives {
                    this.open_path(archive.clone(), None, window, cx);
                }
                if others.is_empty() {
                    return;
                }
                if archives.is_empty()
                    && let Some((archive, into)) = add_target
                    && this
                        .archives
                        .iter()
                        .find(|open| open.path == archive)
                        .is_some_and(|open| rz_app::modify::edit_format(&open.format).is_some())
                {
                    this.submit_edit_on(
                        archive,
                        rz_app::modify::Edit::Add {
                            into,
                            sources: others,
                        },
                        cx,
                    );
                } else {
                    this.open_compress(others, window, cx);
                }
            });
        })
        .detach();
    }

    // ----- browsing --------------------------------------------------------------------

    pub fn navigate(&mut self, dir: &str, cx: &mut Context<Self>) {
        if let Some(a) = self.current_mut()
            && a.tree.is_dir(dir)
        {
            a.cwd = rz_core::clean_path(dir);
            a.selected = None;
        }
        self.leave_notice();
        self.cancel_preview_request();
        self.preview = None;
        self.apply_view(cx);
    }

    pub fn go_up(&mut self, cx: &mut Context<Self>) {
        if let Some(a) = self.current() {
            let parent = rz_app::browse::parent_dir(&a.cwd);
            self.navigate(&parent, cx);
        }
    }

    /// "Back": one folder up inside the archive; at the top of the archive, out of it to
    /// the folder the archive lies in, so browsing can go on from there.
    pub fn go_up_or_out(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.current() else { return };
        if a.cwd.is_empty() {
            if let Some(dir) = a.path.parent().map(Path::to_path_buf) {
                self.show_folder(dir, cx);
            }
        } else {
            self.go_up(cx);
        }
    }

    /// Nothing is picked, but the table keeps its own highlight (for the "back" row).
    fn pick_nothing(&mut self, cx: &mut Context<Self>) {
        self.invalidate_external_drag(cx);
        if let Some(a) = self.current_mut() {
            a.selected = None;
        }
        self.cancel_preview_request();
        self.preview = None;
        self.table.update(cx, |t, _| t.delegate_mut().clear_marks());
        self.leave_notice();
        cx.notify();
    }

    // ----- browsing folders on disk ------------------------------------------------------

    /// Shows the files of a folder on disk, like a file manager, so the archive manager
    /// can be used to move around and open the next archive from.
    pub fn show_folder(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.supersede_active_open();
        self.leave_notice();
        self.cancel_preview_request();
        self.preview = None;
        self.page = Page::Folder;
        self.reset_directory_scroll();
        self.folder = Some(dir.clone());
        self.files.selected = None;
        self.files.items.clear();
        self.reload_folder(cx);
        cx.notify();
    }

    /// Reads the folder being browsed again, off the UI thread.
    pub fn reload_folder(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.folder.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let target = dir.clone();
            let result = cx
                .background_executor()
                .spawn(async move { recent::list_dir(&target) })
                .await;
            let _ = this.update(cx, |this, cx| {
                // The user may have moved on to another folder while this was read.
                if this.folder.as_ref() != Some(&dir) {
                    return;
                }
                match result {
                    Ok(items) => this.files.set_items(items),
                    Err(e) => {
                        this.files.set_items(Vec::new());
                        this.say(
                            Notice::Error(
                                this.tool_text("notice_folder_open_failed")
                                    .replace("{error}", &e.to_string()),
                            ),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// One folder up on disk.
    pub fn folder_up(&mut self, cx: &mut Context<Self>) {
        if let Some(parent) = self
            .folder
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
        {
            self.show_folder(parent, cx);
        }
    }

    /// The list of the page that is showing one (recent archives or a folder).
    fn listed(&self) -> &RecentList {
        match self.page {
            Page::Favorites => &self.locations.list,
            Page::Folder => &self.files,
            _ => &self.recent,
        }
    }

    fn listed_mut(&mut self) -> &mut RecentList {
        match self.page {
            Page::Favorites => &mut self.locations.list,
            Page::Folder => &mut self.files,
            _ => &mut self.recent,
        }
    }

    /// Reads the shown list again after something on disk changed.
    fn refresh_listed(&mut self, cx: &mut Context<Self>) {
        match self.page {
            Page::Folder => self.reload_folder(cx),
            Page::Recent => self.refresh_recent(cx),
            Page::Passwords => self.refresh_password_book(cx),
            Page::Favorites => self.refresh_locations(cx),
            Page::Archive | Page::History => {}
        }
    }

    /// A double click in a list of files: folders are entered, archives opened, anything
    /// else is handed to the program the system uses for it.
    pub fn open_listed(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_dir {
            self.show_folder(path, cx);
        } else if self.page == Page::Recent
            || recent::looks_like_archive(
                &path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )
        {
            self.open_path(path, None, window, cx);
        } else if crate::services::is_runnable(&path.to_string_lossy()) {
            self.say(Notice::Info(self.tool_text("notice_safe_run").into()), cx);
        } else {
            (self.opener)(&path);
        }
    }

    fn on_table_event(
        &mut self,
        table: &Entity<TableState<FileRows>>,
        event: &TableEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let row_at = |ix: usize, cx: &App| table.read(cx).delegate().row(ix).cloned();
        match event {
            // A right click on the empty part of the list: nothing stays picked.
            TableEvent::ClearSelection => self.clear_pick(cx),
            // Listed before the general case below, which would find no row at 0.
            TableEvent::SelectRow(0) => self.pick_nothing(cx),
            TableEvent::SelectRow(ix) => {
                if let Some(row) = row_at(*ix, cx) {
                    let path = row.path;
                    self.table
                        .update(cx, |t, _| t.delegate_mut().mark_only(&path));
                    if let Some(a) = self.current_mut() {
                        a.selected = Some(path);
                    }
                    self.leave_notice();
                    self.sync_external_drag(cx);
                    self.load_preview(cx);
                    cx.notify();
                }
            }
            // The "back" row on top: one level up, or out of the archive at the top.
            TableEvent::DoubleClickedRow(0) => self.go_up_or_out(cx),
            TableEvent::DoubleClickedRow(ix) => {
                if let Some(row) = row_at(*ix, cx) {
                    match row.kind {
                        RowKind::Dir => {
                            // Leaving a search by opening a folder also clears the search.
                            self.search.update(cx, |s, cx| s.set_value("", window, cx));
                            self.navigate(&row.path, cx);
                        }
                        // Like in a folder: a double click opens the file with its program.
                        RowKind::File => {
                            if let Some(a) = self.current_mut() {
                                a.selected = Some(row.path);
                            }
                            self.open_selected(cx);
                        }
                        RowKind::Link => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn invalidate_external_drag(&mut self, cx: &mut Context<Self>) {
        self.external_drag_generation = self.external_drag_generation.wrapping_add(1);
        if let Some(cancel) = self.external_drag_cancel.take() {
            cancel.cancel();
        }
        self.external_drag_key = None;
        self.external_drag_export = None;
        self.table.update(cx, |table, cx| {
            table.delegate_mut().clear_external_drag_paths();
            cx.notify();
        });
    }

    fn sync_external_drag(&mut self, cx: &mut Context<Self>) {
        let picked = self.picked_paths(cx);
        let Some(archive) = self.current() else {
            self.invalidate_external_drag(cx);
            return;
        };
        let drag_entries: Vec<String> = picked
            .into_iter()
            .filter(|path| {
                archive
                    .tree
                    .find(path)
                    .is_some_and(|row| matches!(row.kind, RowKind::File | RowKind::Dir))
            })
            .collect();
        if drag_entries.is_empty() {
            self.invalidate_external_drag(cx);
            return;
        }
        let single_file = if drag_entries.len() == 1 {
            archive
                .tree
                .find(&drag_entries[0])
                .filter(|row| row.kind == RowKind::File)
                .and_then(|row| {
                    row.entry
                        .and_then(|index| archive.tree.entries().get(index).cloned())
                })
        } else {
            None
        };
        let archive_path = archive.path.clone();
        let password = archive.password.clone();
        let cwd = archive.cwd.clone();
        let key = (archive_path.clone(), drag_entries.clone());
        if self.external_drag_key.as_ref() == Some(&key) {
            if let Some(export) = &self.external_drag_export {
                let staged = export.paths.clone();
                let entry_paths = export.entries.clone();
                self.table.update(cx, |table, cx| {
                    table
                        .delegate_mut()
                        .set_external_drag_batch(entry_paths, staged);
                    cx.notify();
                });
            }
            return;
        }

        self.invalidate_external_drag(cx);
        let generation = self.external_drag_generation;
        self.external_drag_key = Some(key.clone());
        let cancel = CancelToken::new();
        self.external_drag_cancel = Some(cancel.clone());
        let options = self.settings.extract_options(password.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    stage_external_drag_entries(
                        archive_path,
                        drag_entries,
                        single_file,
                        cwd,
                        password,
                        options,
                        cancel,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let still_selected = this.external_drag_generation == generation
                    && this.external_drag_key.as_ref() == Some(&key)
                    && this.current().is_some_and(|opened| opened.path == key.0);
                if !still_selected {
                    return;
                }
                this.external_drag_cancel = None;
                match result {
                    Ok(export) => {
                        this.table.update(cx, |table, cx| {
                            table.delegate_mut().set_external_drag_batch(
                                export.entries.clone(),
                                export.paths.clone(),
                            );
                            cx.notify();
                        });
                        this.external_drag_export = Some(export);
                        cx.notify();
                    }
                    Err(Error::Cancelled) => {}
                    Err(error) => {
                        this.say(Notice::Error(explain(&this.settings.language, &error)), cx);
                    }
                }
            });
        })
        .detach();
    }

    // ----- tasks -----------------------------------------------------------------------

    fn extract_options(&self, only: Option<Vec<String>>) -> rz_engine::ExtractOptions {
        let password = self.current().and_then(|a| a.password.clone());
        let mut opts = self.settings.extract_options(password);
        opts.only = only;
        opts
    }

    /// Asks where to extract, then queues the job.
    pub fn extract(&mut self, selected_only: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = self.current() else { return };
        let only = if selected_only {
            let marked = self.table.read(cx).delegate().marked();
            match (&a.selected, marked.is_empty()) {
                (_, false) => Some(marked),
                (Some(p), true) => Some(vec![p.clone()]),
                (None, true) => {
                    self.say(
                        Notice::Info(self.tool_text("notice_select_item").into()),
                        cx,
                    );
                    return;
                }
            }
        } else {
            None
        };
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.tool_text("dialog_extract_to").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(dest) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.start_extract(dest, only, cx));
            }
        })
        .detach();
    }

    /// "Extract here": next to the archive, no questions asked.
    pub fn extract_here(&mut self, archive: PathBuf, cx: &mut Context<Self>) {
        let dest = archive
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let spec = JobSpec::Extract {
            archive,
            dest,
            opts: self.settings.extract_options(None),
            smart: self.settings.smart_extract,
            encoding: self.settings.forced_encoding().map(str::to_string),
        };
        self.submit(spec, cx);
    }

    /// "Extract to <name>/": unpacks `archive` into a sibling folder named after it.
    pub fn extract_named_archive(&mut self, archive: PathBuf, cx: &mut Context<Self>) {
        let Some(dest) = recent::archive_named_folder(&archive, &self.settings.language) else {
            return;
        };
        let spec = JobSpec::Extract {
            archive,
            dest,
            opts: self.settings.extract_options(None),
            smart: false,
            encoding: self.settings.forced_encoding().map(str::to_string),
        };
        self.submit(spec, cx);
    }

    /// "Extract to…": prompts for a destination folder and extracts `archive` into it.
    pub fn extract_archive_to(
        &mut self,
        archive: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.tool_text("dialog_extract_to").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(dest) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    let spec = JobSpec::Extract {
                        archive,
                        dest,
                        opts: this.settings.extract_options(None),
                        smart: this.settings.smart_extract,
                        encoding: this.settings.forced_encoding().map(str::to_string),
                    };
                    this.submit(spec, cx);
                });
            }
        })
        .detach();
    }

    pub fn start_extract(
        &mut self,
        dest: PathBuf,
        only: Option<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(a) = self.current() else { return };
        let smart = self.settings.smart_extract && only.is_none();
        let spec = JobSpec::Extract {
            archive: a.path.clone(),
            dest,
            opts: self.extract_options(only),
            smart,
            encoding: self.settings.forced_encoding().map(str::to_string),
        };
        self.submit(spec, cx);
    }

    pub fn start_test(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.current() else { return };
        let spec = JobSpec::Test {
            archive: a.path.clone(),
            password: a.password.clone(),
            encoding: self.settings.forced_encoding().map(str::to_string),
        };
        let archive = a.path.clone();
        let id = self.submit(spec, cx);
        self.tests.insert(id, archive);
    }

    // ----- changing and previewing --------------------------------------------------

    /// What the user has picked in the list: the marked rows, else the selected one.
    pub fn picked_paths(&self, cx: &App) -> Vec<String> {
        let marked = self.table.read(cx).delegate().marked();
        match (self.current().and_then(|a| a.selected.clone()), marked) {
            (_, m) if !m.is_empty() => m,
            (Some(p), _) => vec![p],
            _ => Vec::new(),
        }
    }

    /// Whether the open archive is of a kind that can be changed.
    pub fn can_edit(&self) -> bool {
        self.current()
            .is_some_and(|a| rz_app::modify::edit_format(&a.format).is_some())
    }

    /// "Extract to…": the picked items when there are any, otherwise everything.
    pub fn extract_to(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let any = !self.picked_paths(cx).is_empty();
        self.extract(any, window, cx);
    }

    /// Extracts the picked paths, or the whole archive, into a sibling folder named after it.
    pub fn extract_to_current_folder(&mut self, cx: &mut Context<Self>) {
        let Some(archive) = self.current().map(|a| a.path.clone()) else {
            return;
        };
        let Some(dest) = recent::archive_named_folder(&archive, &self.settings.language) else {
            return;
        };
        let picked = self.picked_paths(cx);
        let only = (!picked.is_empty()).then_some(picked);
        let spec = JobSpec::Extract {
            archive,
            dest,
            opts: self.extract_options(only),
            smart: false,
            encoding: self.settings.forced_encoding().map(str::to_string),
        };
        self.submit(spec, cx);
    }

    // ----- the right-click menu of the list ------------------------------------------------

    // ----- picking with a rubber band ------------------------------------------------------

    /// Where the file list was drawn last (for tests that move the mouse over it).
    pub fn list_bounds(&self) -> Bounds<Pixels> {
        self.files_bounds.get()
    }

    /// The row index and the scrolled distance for a mouse position over the list.
    fn list_hit(&self, y: Pixels, cx: &App) -> (Option<usize>, usize) {
        let top = self.files_bounds.get().origin.y;
        let scrolled = -self
            .table
            .read(cx)
            .vertical_scroll_handle
            .0
            .borrow()
            .base_handle
            .offset()
            .y;
        let len = self.table.read(cx).delegate().table_len();
        (
            list_row_at(f32::from(y), f32::from(top), f32::from(scrolled)),
            len,
        )
    }

    /// A press on the empty part of the list starts a rubber band and lets go of what was
    /// picked, like in a file manager. A press on a row is the table's own business.
    pub fn start_marquee(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.page != Page::Archive || self.current().is_none() {
            return;
        }
        let (row, len) = self.list_hit(at.y, cx);
        if row.is_some_and(|r| r >= len) {
            self.marquee = Some(Marquee {
                start: at,
                current: at,
            });
            self.clear_pick(cx);
        }
    }

    /// While the button is down, everything the band touches is picked.
    pub fn drag_marquee(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(mut band) = self.marquee else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.end_marquee(cx);
            return;
        }
        band.current = ev.position;
        self.marquee = Some(band);
        let (top_y, bottom_y) = (
            band.start.y.min(band.current.y),
            band.start.y.max(band.current.y),
        );
        let ((first, len), (last, _)) = (self.list_hit(top_y, cx), self.list_hit(bottom_y, cx));
        self.table.update(cx, |t, cx| {
            match (first, last) {
                // The band reaches the rows: from where it starts to where it ends.
                (_, Some(last)) if len > 0 && first.is_none_or(|f| f < len) => {
                    t.delegate_mut()
                        .mark_between(first.unwrap_or(0), last.min(len - 1));
                }
                _ => t.delegate_mut().clear_marks(),
            }
            cx.notify();
        });
        cx.notify();
    }

    /// The button is up: what the band picked stays picked, and the details panel shows it.
    pub fn end_marquee(&mut self, cx: &mut Context<Self>) {
        if self.marquee.take().is_none() {
            return;
        }
        let marked = self.table.read(cx).delegate().marked();
        if let Some(a) = self.current_mut() {
            a.selected = match marked.as_slice() {
                [one] => Some(one.clone()),
                _ => None,
            };
        }
        self.sync_external_drag(cx);
        self.load_preview(cx);
        cx.notify();
    }

    /// Nothing is picked: not in the list, not for the details panel.
    pub fn clear_pick(&mut self, cx: &mut Context<Self>) {
        self.invalidate_external_drag(cx);
        if let Some(a) = self.current_mut() {
            a.selected = None;
        }
        self.cancel_preview_request();
        self.preview = None;
        self.leave_notice();
        self.table.update(cx, |t, cx| {
            t.delegate_mut().clear_marks();
            // The table keeps a row of its own highlighted; it must let go too.
            if t.selected_row().is_some() {
                t.clear_selection(cx);
            }
            cx.notify();
        });
        cx.notify();
    }

    /// Picks every row of the folder being shown (⌘A / Ctrl+A).
    pub fn select_all_rows(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            t.delegate_mut().mark_all();
            cx.notify();
        });
        self.sync_external_drag(cx);
        self.leave_notice();
        cx.notify();
    }

    /// Unpacks the picked items to `dest`, keeping their folders.
    fn extract_picked_to(&mut self, dest: PathBuf, cx: &mut Context<Self>) {
        let picked = self.picked_paths(cx);
        if picked.is_empty() {
            self.say(
                Notice::Info(self.tool_text("notice_select_item").into()),
                cx,
            );
            return;
        }
        self.start_extract(dest, Some(picked), cx);
    }

    /// Next to the archive: "extract here".
    pub fn extract_picked_here(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self
            .current()
            .and_then(|a| a.path.parent().map(Path::to_path_buf))
        else {
            return;
        };
        self.extract_picked_to(dir, cx);
    }

    /// Compares the active archive with another archive already open in a tab.
    fn compare_with(&mut self, other: usize, cx: &mut Context<Self>) {
        let Some(left) = self.current() else { return };
        let Some(right) = self.archives.get(other) else {
            return;
        };
        if left.path == right.path {
            return;
        }
        let (left_path, right_path) = (left.path.clone(), right.path.clone());
        let (left_pw, right_pw) = (left.password.clone(), right.password.clone());
        self.start_compare_paths(left_path, right_path, left_pw, right_pw, cx);
    }

    /// Prompts for another archive file on disk and compares it against the active archive.
    pub fn pick_compare_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(left) = self.current() else { return };
        let (left_path, left_pw) = (left.path.clone(), left.password.clone());
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.tool_text("compare_pick_file").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(right_path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    let right_pw = this
                        .archives
                        .iter()
                        .find(|a| a.path == right_path)
                        .and_then(|a| a.password.clone());
                    this.start_compare_paths(left_path, right_path, left_pw, right_pw, cx);
                });
            }
        })
        .detach();
    }

    fn start_compare_paths(
        &mut self,
        left_path: PathBuf,
        right_path: PathBuf,
        left_pw: Option<String>,
        right_pw: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let spec = JobSpec::Compare {
            left: left_path.clone(),
            right: right_path.clone(),
            options: rz_app::compare::CompareOptions {
                left_password: left_pw
                    .as_ref()
                    .map(|password| zeroize::Zeroizing::new(password.clone())),
                right_password: right_pw
                    .as_ref()
                    .map(|password| zeroize::Zeroizing::new(password.clone())),
                encoding: self.settings.forced_encoding().map(str::to_string),
                limits: self.settings.extract_options(None),
            },
        };
        let id = self.submit(spec, cx);
        self.compare_pairs
            .insert(id, (left_path, right_path, left_pw, right_pw));
    }

    /// Loads both text versions of a changed entry off-thread and computes an inline diff.
    pub fn load_compare_text_diff(
        &mut self,
        task_id: TaskId,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let Some((left_path, right_path, left_pw, right_pw)) =
            self.compare_pairs.get(&task_id).cloned()
        else {
            return;
        };
        let encoding = self.settings.forced_encoding().map(str::to_string);
        self.compare_diff_state = Some(crate::dialogs_ext::CompareDiffState::Loading {
            task_id,
            path: path.clone(),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let target = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let read_text =
                        |archive: &Path, pw: Option<&str>, entry_path: &str| -> Option<String> {
                            let mut reader = rz_formats::open(archive).ok()?;
                            if let Some(pw) = pw {
                                reader.set_password(pw).ok()?;
                            }
                            if let Some(enc) = encoding.as_deref() {
                                reader.set_encoding(enc).ok()?;
                            }
                            let entry = reader
                                .entries()
                                .ok()?
                                .into_iter()
                                .find(|e| rz_core::clean_path(&e.path) == entry_path)?;
                            let bytes = rz_app::preview::read_entry(
                                archive,
                                &entry,
                                pw,
                                encoding.as_deref(),
                                rz_app::preview::MAX_TEXT_BYTES,
                            )
                            .ok()?;
                            rz_app::preview::decode_text(bytes)
                        };
                    let left = read_text(&left_path, left_pw.as_deref(), &target)?;
                    let right = read_text(&right_path, right_pw.as_deref(), &target)?;
                    Some(rz_app::compare::diff_text_lines(&left, &right, 500))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.compare_diff_state = Some(match result {
                    Some(lines) => crate::dialogs_ext::CompareDiffState::Ready {
                        task_id,
                        path,
                        lines,
                    },
                    None => crate::dialogs_ext::CompareDiffState::Unavailable { task_id, path },
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Prompts for a folder and extracts all Added/Changed entries from the right archive.
    pub fn extract_compare_diffs(
        &mut self,
        task_id: TaskId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, right_path, _, right_pw)) = self.compare_pairs.get(&task_id).cloned() else {
            return;
        };
        let paths: Vec<String> = self
            .task_view
            .iter()
            .find(|t| t.id == task_id)
            .and_then(|t| t.summary.as_ref())
            .and_then(|s| s.comparison.as_ref())
            .map(|report| {
                report
                    .differences
                    .iter()
                    .filter(|d| {
                        matches!(
                            d.kind,
                            rz_app::compare::DifferenceKind::Added
                                | rz_app::compare::DifferenceKind::Changed
                        )
                    })
                    .map(|d| d.path.clone())
                    .collect()
            })
            .unwrap_or_default();
        if paths.is_empty() {
            self.say(
                Notice::Info(self.tool_text("compare_no_extractable").into()),
                cx,
            );
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.tool_text("dialog_extract_to").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(dests))) = rx.await
                && let Some(dest) = dests.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    let mut opts = this.settings.extract_options(right_pw);
                    opts.only = Some(paths);
                    this.submit(
                        JobSpec::Extract {
                            archive: right_path,
                            dest,
                            opts,
                            smart: false,
                            encoding: this.settings.forced_encoding().map(str::to_string),
                        },
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    /// Next to the archive, in a folder named after it.
    pub fn extract_picked_named(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.current() else { return };
        let Some(parent) = a.path.parent() else {
            return;
        };
        let dir = parent.join(recent::archive_stem_for_language(
            &a.path,
            &self.settings.language,
        ));
        self.extract_picked_to(dir, cx);
    }

    /// Puts the in-archive paths of the picked items on the clipboard, one per line.
    pub fn copy_picked_paths(&mut self, cx: &mut Context<Self>) {
        let picked = self.picked_paths(cx);
        if picked.is_empty() {
            return;
        }
        let n = picked.len();
        cx.write_to_clipboard(ClipboardItem::new_string(picked.join("\n")));
        self.say(
            Notice::Info(
                self.tool_text("notice_copied_paths")
                    .replace("{count}", &n.to_string()),
            ),
            cx,
        );
    }

    /// "Open" in the menu: a folder is entered, a file is opened with its program.
    pub fn open_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.picked_paths(cx);
        let [path] = picked.as_slice() else { return };
        let Some(row) = self.current().and_then(|a| a.tree.find(path)) else {
            return;
        };
        match row.kind {
            RowKind::Dir => {
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
                self.navigate(path, cx);
            }
            RowKind::File => {
                if let Some(a) = self.current_mut() {
                    a.selected = Some(path.clone());
                }
                self.open_selected(cx);
            }
            RowKind::Link => {}
        }
    }

    /// Adds files into the one folder that is picked.
    pub fn add_into_picked_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.picked_paths(cx);
        let [path] = picked.as_slice() else { return };
        if self
            .current()
            .and_then(|a| a.tree.find(path))
            .map(|r| r.kind)
            != Some(RowKind::Dir)
        {
            return;
        }
        self.pick_files_to_add_into(path.clone(), window, cx);
    }

    /// Asks which files to add, then adds them to the folder being shown.
    pub fn pick_files_to_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let into = self.current().map(|a| a.cwd.clone()).unwrap_or_default();
        self.pick_files_to_add_into(into, window, cx);
    }

    fn pick_files_to_add_into(
        &mut self,
        into: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit() {
            self.say(Notice::Info(self.tool_text("notice_read_only").into()), cx);
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some(self.tool_text("dialog_add_to_archive").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |this, cx| this.add_files_into(into, paths, cx));
            }
        })
        .detach();
    }

    /// Adds files and folders to the folder being shown. The archive is rewritten.
    pub fn add_files(&mut self, sources: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(a) = self.current() else { return };
        let into = a.cwd.clone();
        self.add_files_into(into, sources, cx);
    }

    fn add_files_into(&mut self, into: String, sources: Vec<PathBuf>, cx: &mut Context<Self>) {
        if sources.is_empty() || !self.can_edit() {
            return;
        }
        self.submit_edit(rz_app::modify::Edit::Add { into, sources }, cx);
    }

    /// Opens the "are you sure" card for deleting the picked items.
    pub fn ask_delete(&mut self, cx: &mut Context<Self>) {
        let paths = self.picked_paths(cx);
        if paths.is_empty() || !self.can_edit() {
            return;
        }
        self.overlay = Some(Overlay::ConfirmDelete(paths));
        cx.notify();
    }

    pub fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        if let Some(Overlay::ConfirmDelete(paths)) = self.overlay.take() {
            self.submit_edit(rz_app::modify::Edit::Delete(paths), cx);
        }
        cx.notify();
    }

    pub(crate) fn submit_edit(&mut self, edit: rz_app::modify::Edit, cx: &mut Context<Self>) {
        let Some(a) = self.current() else { return };
        let archive = a.path.clone();
        let _ = self.submit_edit_on_returning_id(archive, edit, cx);
    }

    /// Queues a change to an open archive, which need not be the one on screen.
    fn submit_edit_on(
        &mut self,
        archive: PathBuf,
        edit: rz_app::modify::Edit,
        cx: &mut Context<Self>,
    ) {
        let _ = self.submit_edit_on_returning_id(archive, edit, cx);
    }

    pub(crate) fn submit_edit_on_returning_id(
        &mut self,
        archive: PathBuf,
        edit: rz_app::modify::Edit,
        cx: &mut Context<Self>,
    ) -> TaskId {
        let password = self
            .archives
            .iter()
            .find(|a| a.path == archive)
            .and_then(|a| a.password.clone());
        let mut opts = self.settings.extract_options(password);
        opts.only = None;
        let spec = JobSpec::Edit {
            archive: archive.clone(),
            edit,
            opts,
            level: self.settings.default_level,
            encoding: self.settings.forced_encoding().map(str::to_string),
        };
        let id = self.submit(spec, cx);
        self.edits.insert(id, archive);
        id
    }

    // ----- renaming ---------------------------------------------------------------------

    fn open_rename(
        &mut self,
        target: RenameTarget,
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(self.tool_text("rename_placeholder"))
        });
        input.update(cx, |s, cx| s.set_value(current, window, cx));
        self.overlay = Some(Overlay::Rename(RenamePrompt {
            target,
            input,
            error: None,
        }));
        cx.notify();
    }

    /// Renames the picked file or folder inside the archive.
    pub fn ask_rename_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.picked_paths(cx);
        let [path] = picked.as_slice() else { return };
        if !self.can_edit() {
            return;
        }
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        self.open_rename(RenameTarget::Entry(path.clone()), &name, window, cx);
    }

    /// Renames the selected recent archive on disk.
    pub fn ask_rename_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.listed().selected_item().filter(|i| i.exists) else {
            return;
        };
        let (path, name) = (item.path.clone(), item.name.clone());
        self.open_rename(RenameTarget::File(path), &name, window, cx);
    }

    pub fn submit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Rename(mut prompt)) = self.overlay.take() else {
            return;
        };
        let name = prompt.input.read(cx).value().trim().to_string();
        if !rz_app::modify::valid_name(&name) {
            prompt.error = Some(self.tool_text("rename_invalid").into());
            self.overlay = Some(Overlay::Rename(prompt));
            cx.notify();
            return;
        }
        match prompt.target {
            RenameTarget::Entry(path) => {
                if path.rsplit('/').next() != Some(name.as_str()) {
                    self.submit_edit(
                        rz_app::modify::Edit::Rename {
                            path,
                            new_name: name,
                        },
                        cx,
                    );
                }
            }
            RenameTarget::File(from) => self.rename_file(from, name, window, cx),
        }
        cx.notify();
    }

    fn rename_file(
        &mut self,
        from: PathBuf,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(to) = from.parent().map(|d| d.join(&name)) else {
            return;
        };
        if to == from {
            return;
        }
        let (a, b) = (from.clone(), to.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // `rename` would silently replace an existing file on most systems.
                    if b.exists() {
                        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
                    }
                    std::fs::rename(&a, &b)
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    for r in &mut this.settings.recent {
                        if *r == from {
                            *r = to.clone();
                        }
                    }
                    for a in &mut this.archives {
                        if a.path == from {
                            a.path = to.clone();
                        }
                    }
                    this.save_settings(cx);
                    this.listed_mut().selected = Some(to);
                    this.refresh_listed(cx);
                    this.say(Notice::Info(this.tool_text("rename_complete").into()), cx);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    this.say(Notice::Error(this.tool_text("rename_exists").into()), cx)
                }
                Err(e) => this.say(
                    Notice::Error(
                        this.tool_text("rename_failed")
                            .replace("{error}", &e.to_string()),
                    ),
                    cx,
                ),
            });
        })
        .detach();
    }

    // ----- recent archives --------------------------------------------------------------

    /// Reads the sizes and dates of the recent files in the background.
    pub fn refresh_recent(&mut self, cx: &mut Context<Self>) {
        let paths = self.settings.recent.clone();
        cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move { recent::scan(&paths) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.recent.set_items(items);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select_recent(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.listed_mut().select_only(path);
        self.leave_notice();
        cx.notify();
    }

    pub fn toggle_recent_mark(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.listed_mut().toggle_mark(path);
        self.leave_notice();
        cx.notify();
    }

    /// Extracts every multi-selected archive in the active Recent/Folder list to its own sibling folder.
    pub fn extract_selected_archives_each(&mut self, cx: &mut Context<Self>) {
        let archives = self.listed().selected_archives();
        for archive in archives {
            let Some(parent) = archive.parent() else {
                continue;
            };
            let dest = parent.join(recent::archive_stem_for_language(
                &archive,
                &self.settings.language,
            ));
            let spec = JobSpec::Extract {
                archive,
                dest,
                opts: self.settings.extract_options(None),
                smart: false,
                encoding: self.settings.forced_encoding().map(str::to_string),
            };
            self.submit(spec, cx);
        }
    }

    pub fn sort_recent(&mut self, key: RecentSort, cx: &mut Context<Self>) {
        self.listed_mut().sort_by(key);
        cx.notify();
    }

    /// Takes a file off the list; the file itself stays where it is.
    pub fn forget_recent(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.settings.recent.retain(|p| p != path);
        self.save_settings(cx);
        self.recent.items.retain(|i| i.path != path);
        self.recent.selected = None;
        cx.notify();
    }

    pub fn clear_recent(&mut self, cx: &mut Context<Self>) {
        self.settings.recent.clear();
        self.save_settings(cx);
        self.recent.set_items(Vec::new());
        self.recent.selected = None;
        cx.notify();
    }

    /// Unpacks the selected recent archive next to it, optionally into a folder named
    /// after it.
    pub fn extract_recent(&mut self, into_named_folder: bool, cx: &mut Context<Self>) {
        let Some(item) = self.listed().selected_item().filter(|i| i.exists) else {
            return;
        };
        let archive = item.path.clone();
        let Some(parent) = archive.parent() else {
            return;
        };
        let dest = if into_named_folder {
            parent.join(recent::archive_stem_for_language(
                &archive,
                &self.settings.language,
            ))
        } else {
            parent.to_path_buf()
        };
        let spec = JobSpec::Extract {
            archive,
            dest,
            opts: self.settings.extract_options(None),
            smart: false,
            encoding: self.settings.forced_encoding().map(str::to_string),
        };
        self.submit(spec, cx);
    }

    pub fn ask_trash(&mut self, cx: &mut Context<Self>) {
        if let Some(item) = self.listed().selected_item().filter(|i| i.exists) {
            self.overlay = Some(Overlay::ConfirmTrash(item.path.clone()));
            cx.notify();
        }
    }

    /// Moves the archive to the system trash, so it can still be brought back.
    pub fn confirm_trash(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::ConfirmTrash(path)) = self.overlay.take() else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let target = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { rz_services::move_to_trash(&target) })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    // It is gone from disk, so it must not stay open or listed.
                    if let Some(ix) = this.archives.iter().position(|a| a.path == path) {
                        this.close_tab(ix, cx);
                    }
                    this.forget_recent(&path, cx);
                    this.files.selected = None;
                    this.refresh_listed(cx);
                    this.say(Notice::Info(this.tool_text("trash_complete").into()), cx);
                }
                Err(e) => this.say(
                    Notice::Error(
                        this.tool_text("trash_failed")
                            .replace("{error}", &e.to_string()),
                    ),
                    cx,
                ),
            });
        })
        .detach();
    }

    // ----- opening a file from inside an archive ------------------------------------------

    /// Watches a file that was unpacked for viewing. When the program that opened it saves
    /// a change, the new content goes back into the archive.
    ///
    /// The check runs every moment and only acts once the file has stopped changing, so a
    /// program that saves in several steps does not trigger several rewrites.
    fn watch_scratch(
        &mut self,
        scratch: PathBuf,
        archive: PathBuf,
        entry: String,
        cx: &mut Context<Self>,
    ) {
        fn stamp(path: &Path) -> Option<(Option<std::time::SystemTime>, u64)> {
            let m = std::fs::metadata(path).ok()?;
            Some((m.modified().ok(), m.len()))
        }
        cx.spawn(async move |this, cx| {
            let first = {
                let p = scratch.clone();
                cx.background_executor()
                    .spawn(async move { stamp(&p) })
                    .await
            };
            let (mut saved, mut waiting) = (first, None);
            let mut missing = 0u32;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(1200))
                    .await;
                let p = scratch.clone();
                let now = cx
                    .background_executor()
                    .spawn(async move { stamp(&p) })
                    .await;
                // Closing the archive, or the scratch file going away, ends the watch.
                let open = this
                    .update(cx, |this, _| {
                        this.archives.iter().any(|a| a.path == archive)
                    })
                    .unwrap_or(false);
                if !open {
                    break;
                }
                let Some(now) = now else {
                    // Some programs replace the file by deleting and recreating it.
                    missing += 1;
                    if missing > 50 {
                        break;
                    }
                    continue;
                };
                missing = 0;
                if Some(now) == saved {
                    waiting = None;
                    continue;
                }
                if waiting != Some(now) {
                    waiting = Some(now);
                    continue;
                }
                // Changed, and unchanged since the last look: save it back.
                let (scratch2, archive2, entry2) =
                    (scratch.clone(), archive.clone(), entry.clone());
                let sent = this
                    .update(cx, |this, cx| {
                        // One rewrite at a time per archive; try again on the next look.
                        if this.edits.values().any(|p| *p == archive2) {
                            return false;
                        }
                        this.submit_edit_on(
                            archive2,
                            rz_app::modify::Edit::Replace {
                                entry: entry2,
                                with: scratch2,
                            },
                            cx,
                        );
                        true
                    })
                    .unwrap_or(false);
                if sent {
                    saved = Some(now);
                    waiting = None;
                }
            }
        })
        .detach();
    }

    /// Reads the archive again after it was changed, keeping the folder being shown.
    fn reload_archive(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self
            .external_drag_key
            .as_ref()
            .is_some_and(|(archive, _)| *archive == path)
        {
            self.invalidate_external_drag(cx);
        }
        if self.current().is_some_and(|archive| archive.path == path) {
            self.cancel_preview_request();
        }
        let password = self
            .archives
            .iter()
            .find(|a| a.path == path)
            .and_then(|a| a.password.clone());
        cx.spawn(async move |this, cx| {
            let (p, pw) = (path.clone(), password);
            let result = cx
                .background_executor()
                .spawn(async move { load_archive(&p, pw.as_deref()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((tree, _)) => {
                        if let Some(a) = this.archives.iter_mut().find(|a| a.path == path) {
                            a.tree = Arc::new(tree);
                            // The folder being shown may have been deleted.
                            while !a.cwd.is_empty() && !a.tree.is_dir(&a.cwd) {
                                a.cwd = rz_app::browse::parent_dir(&a.cwd);
                            }
                            // Keep the pick when the item is still there, so saving a file
                            // from its editor does not lose the user's place.
                            if a.selected
                                .as_deref()
                                .is_some_and(|s| a.tree.find(s).is_none())
                            {
                                a.selected = None;
                            }
                            a.verified = None;
                        }
                        if this.current().is_some_and(|archive| archive.path == path) {
                            this.preview = None;
                            this.apply_view(cx);
                            this.load_preview(cx);
                        } else {
                            cx.notify();
                        }
                    }
                    Err(e) => {
                        if this.current().is_some_and(|archive| archive.path == path) {
                            this.load_preview(cx);
                        }
                        this.say(Notice::Error(explain(&this.settings.language, &e)), cx);
                    }
                };
            });
        })
        .detach();
    }

    /// Unpacks the picked file to a scratch folder and opens it with the program the
    /// system uses for that kind of file.
    pub fn open_selected(&mut self, cx: &mut Context<Self>) {
        self.invalidate_external_drag(cx);
        let Some(row) = self.selected_row() else {
            self.say(
                Notice::Info(self.tool_text("notice_select_file").into()),
                cx,
            );
            return;
        };
        let Some(a) = self.current() else { return };
        let entry = row.entry.and_then(|ix| a.tree.entries().get(ix).cloned());
        let (RowKind::File, Some(entry)) = (row.kind, entry) else {
            self.say(
                Notice::Info(self.tool_text("notice_preview_file").into()),
                cx,
            );
            return;
        };
        // Opening a program or script from an archive would run it, which is not a preview.
        if crate::services::is_runnable(&row.name) {
            self.say(Notice::Info(self.tool_text("notice_safe_run").into()), cx);
            return;
        }
        let (archive, password) = (a.path.clone(), a.password.clone());
        let encoding = self.settings.forced_encoding().map(str::to_string);
        let name = crate::services::scratch_name(&row.name);
        // Formats that can be rewritten get their changes saved back; the rest are read-only.
        let writable = rz_app::modify::edit_format(&a.format).is_some();
        let (entry_path, archive_key) = (row.path.clone(), archive.clone());
        self.say(
            Notice::Info(
                self.tool_text("notice_prepare_preview")
                    .replace("{name}", &row.name),
            ),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let data = rz_app::preview::read_entry(
                        &archive,
                        &entry,
                        password.as_deref(),
                        encoding.as_deref(),
                        crate::services::MAX_PREVIEW_BYTES,
                    )?;
                    crate::services::write_scratch(&name, &data).map_err(Error::Io)
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(path) => {
                    (this.opener)(&path);
                    if writable {
                        this.say(
                            Notice::Info(this.tool_text("notice_external_edit_writeback").into()),
                            cx,
                        );
                        this.watch_scratch(path, archive_key, entry_path, cx);
                    } else {
                        this.say(
                            Notice::Info(this.tool_text("notice_external_read_only").into()),
                            cx,
                        );
                    }
                }
                Err(Error::LimitExceeded(_)) => this.say(
                    Notice::Info(this.tool_text("notice_preview_too_large").into()),
                    cx,
                ),
                Err(e) => this.say(Notice::Error(explain(&this.settings.language, &e)), cx),
            });
        })
        .detach();
    }

    pub(crate) fn submit_job(&mut self, spec: JobSpec, cx: &mut Context<Self>) -> TaskId {
        self.submit(spec, cx)
    }

    fn submit(&mut self, spec: JobSpec, cx: &mut Context<Self>) -> TaskId {
        let password_source = match &spec {
            JobSpec::Transform { archive, .. }
            | JobSpec::Extract { archive, .. }
            | JobSpec::Test { archive, .. }
            | JobSpec::Edit { archive, .. }
            | JobSpec::HashEntry { archive, .. } => Some(archive.clone()),
            _ => None,
        };
        let id = self.tasks.submit(spec);
        if let Some(archive) = password_source {
            self.password_task_sources.insert(id, archive);
        }
        self.notice = None;
        // Callers may need to attach a test/edit record before a fast task is observed as done.
        self.task_view = self.tasks.snapshot();
        self.ensure_polling(cx);
        cx.notify();
        id
    }

    fn cancel_preview_request(&mut self) -> u64 {
        if let Some((_, cancel)) = self.preview_cancel.take() {
            cancel.cancel();
        }
        if self.audio_playing.take().is_some()
            && let Some(player) = &self.audio_player
        {
            player.stop();
        }
        self.audio_progress = None;
        self.preview_request = self.preview_request.wrapping_add(1);
        self.pdf_preview_status = None;
        self.audio_preview_status = None;
        self.video_preview_status = None;
        self.preview_request
    }

    fn toggle_audio_preview(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.preview.as_ref() else {
            return;
        };
        let Some(data) = preview.audio.clone() else {
            return;
        };
        let same_item_is_playing = self.audio_playing.as_ref().is_some_and(|playing| {
            playing.archive == preview.archive && playing.path == preview.path
        });
        if same_item_is_playing {
            if let Some(player) = &self.audio_player {
                player.stop();
            }
            self.audio_playing = None;
            self.audio_progress = None;
        } else {
            self.audio_generation = self.audio_generation.wrapping_add(1);
            let key = AudioKey {
                archive: preview.archive.clone(),
                path: preview.path.clone(),
                generation: self.audio_generation,
            };
            if self.audio_player.is_none() {
                match AudioPlayer::new() {
                    Ok(player) => self.audio_player = Some(player),
                    Err(_) => {
                        self.audio_preview_status =
                            Some((key.archive, key.path, AudioPreviewStatus::Unavailable));
                        cx.notify();
                        return;
                    }
                }
            }
            if let Some(player) = &self.audio_player {
                player.play(key.clone(), data);
                self.audio_playing = Some(key);
                self.audio_progress = None;
                self.audio_preview_status = None;
                self.ensure_polling(cx);
            }
        }
        cx.notify();
    }

    fn toggle_audio_pause(&mut self, cx: &mut Context<Self>) {
        let Some(playing) = self.audio_playing.clone() else {
            return;
        };
        let paused = self
            .audio_progress
            .as_ref()
            .filter(|(k, _, _, _)| k == &playing)
            .is_some_and(|(_, _, _, p)| *p);
        if let Some(player) = &self.audio_player {
            if paused {
                player.resume();
            } else {
                player.pause();
            }
        }
        if let Some((k, _, _, p)) = &mut self.audio_progress
            && k == &playing
        {
            *p = !paused;
        }
        cx.notify();
    }

    /// Renders a specific 1-based page of the currently loaded PDF preview off the UI thread.
    pub fn load_pdf_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let Some(pv) = self.preview.as_ref() else {
            return;
        };
        let Some(pdf_bytes) = pv.pdf_bytes.clone() else {
            return;
        };
        let total = pv.pdf_total_pages.max(1);
        let page = page.clamp(1, total);
        if page == pv.pdf_page {
            return;
        }
        let archive = pv.archive.clone();
        let path = pv.path.clone();
        let request_id = self.preview_request;
        let cancel = CancelToken::new();
        self.preview_cancel = Some((request_id, cancel.clone()));
        cx.spawn(async move |this, cx| {
            let rendered = cx
                .background_executor()
                .spawn(async move { crate::pdf_preview::render_page(&pdf_bytes, page, &cancel) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.preview_request != request_id {
                    return;
                }
                this.preview_cancel = None;
                if let Ok(rendered) = rendered
                    && let Some(pv) = &mut this.preview
                    && pv.archive == archive
                    && pv.path == path
                {
                    pv.image = Some(Arc::new(Image::from_bytes(ImageFormat::Png, rendered.png)));
                    pv.pdf_page = rendered.page;
                    pv.pdf_total_pages = rendered.total_pages;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Reads bounded previews and renders PDFs in a resource-limited helper.
    pub fn load_preview(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row() else {
            self.cancel_preview_request();
            self.preview = None;
            return;
        };
        let Some(a) = self.current() else {
            self.cancel_preview_request();
            self.preview = None;
            return;
        };
        let (archive, password) = (a.path.clone(), a.password.clone());
        if self
            .preview
            .as_ref()
            .is_some_and(|p| p.archive == archive && p.path == row.path)
        {
            return;
        }

        let image_format = rz_app::preview::image_format(&row.name);
        let text_format = rz_app::preview::is_text_format(&row.name);
        let pdf_preview = rz_app::preview::is_pdf_format(&row.name);
        let audio_preview = rz_app::preview::is_audio_format(&row.name);
        let video_preview = rz_app::preview::is_video_format(&row.name);
        let entry = row.entry.and_then(|ix| a.tree.entries().get(ix).cloned());
        let (Some(entry), RowKind::File) = (entry, row.kind) else {
            self.cancel_preview_request();
            self.preview = None;
            return;
        };
        let limit = if image_format.is_some() {
            rz_app::preview::MAX_IMAGE_BYTES
        } else if audio_preview {
            rz_app::preview::MAX_AUDIO_BYTES
        } else if video_preview {
            rz_app::preview::MAX_VIDEO_BYTES
        } else if text_format {
            rz_app::preview::MAX_TEXT_BYTES
        } else if pdf_preview {
            rz_app::preview::MAX_PDF_BYTES
        } else {
            self.cancel_preview_request();
            self.preview = None;
            return;
        };
        let request_id = self.cancel_preview_request();
        self.preview = None;
        if row.size > limit {
            if pdf_preview {
                self.pdf_preview_status = Some((archive, row.path, PdfPreviewStatus::Unavailable));
            } else if audio_preview {
                self.audio_preview_status =
                    Some((archive, row.path, AudioPreviewStatus::Unavailable));
            } else if video_preview {
                self.video_preview_status =
                    Some((archive, row.path, VideoPreviewStatus::Unavailable));
            }
            cx.notify();
            return;
        }

        let path = row.path;
        let encoding = self.settings.forced_encoding().map(str::to_string);
        let cancel = CancelToken::new();
        self.preview_cancel = Some((request_id, cancel.clone()));
        if pdf_preview {
            self.pdf_preview_status =
                Some((archive.clone(), path.clone(), PdfPreviewStatus::Loading));
            cx.notify();
        } else if audio_preview {
            self.audio_preview_status =
                Some((archive.clone(), path.clone(), AudioPreviewStatus::Loading));
            cx.notify();
        } else if video_preview {
            self.video_preview_status =
                Some((archive.clone(), path.clone(), VideoPreviewStatus::Loading));
            cx.notify();
        }

        cx.spawn(async move |this, cx| {
            let (archive_bg, encoding_bg, cancel_bg) = (archive.clone(), encoding, cancel.clone());
            let data = cx
                .background_executor()
                .spawn(async move {
                    let data = rz_app::preview::read_entry_with_cancel(
                        &archive_bg,
                        &entry,
                        password.as_deref(),
                        encoding_bg.as_deref(),
                        limit,
                        &cancel_bg,
                    )?;
                    if pdf_preview {
                        if !data.starts_with(b"%PDF-") {
                            return Err(Error::UnknownFormat);
                        }
                        let raw_pdf = Arc::<[u8]>::from(data);
                        let rendered = crate::pdf_preview::render_page(&raw_pdf, 1, &cancel_bg)?;
                        Ok((
                            rendered.png,
                            Some((raw_pdf, rendered.page, rendered.total_pages)),
                        ))
                    } else if audio_preview {
                        Ok((data, None))
                    } else if video_preview {
                        Ok((
                            crate::video_preview::render_first_frame(&data, &cancel_bg)?,
                            None,
                        ))
                    } else {
                        if image_format.is_some()
                            && !crate::image_preview::dimensions_within_limit(&data)
                        {
                            return Err(Error::LimitExceeded(
                                "image dimensions exceed the preview limit".into(),
                            ));
                        }
                        Ok((data, None))
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let still_here = this.preview_request == request_id
                    && this.current().is_some_and(|a| {
                        a.path == archive && a.selected.as_deref() == Some(path.as_str())
                    });
                if !still_here {
                    return;
                }
                this.preview_cancel = None;
                match &data {
                    Err(Error::Cancelled) => {
                        this.pdf_preview_status = None;
                        this.audio_preview_status = None;
                        this.video_preview_status = None;
                        return;
                    }
                    Err(_) if pdf_preview => {
                        this.pdf_preview_status =
                            Some((archive.clone(), path.clone(), PdfPreviewStatus::Unavailable));
                        cx.notify();
                        return;
                    }
                    Err(_) if audio_preview => {
                        this.audio_preview_status = Some((
                            archive.clone(),
                            path.clone(),
                            AudioPreviewStatus::Unavailable,
                        ));
                        cx.notify();
                        return;
                    }
                    Err(_) if video_preview => {
                        this.video_preview_status = Some((
                            archive.clone(),
                            path.clone(),
                            VideoPreviewStatus::Unavailable,
                        ));
                        cx.notify();
                        return;
                    }
                    Err(_) => return,
                    Ok(_) => {}
                }
                let Ok((data, pdf_meta)) = data else { return };
                let display_image_format = if pdf_preview || video_preview {
                    Some(rz_app::preview::ImageFormat::Png)
                } else {
                    image_format
                };
                let (image, text, audio) = if audio_preview {
                    (None, None, Some(Arc::<[u8]>::from(data)))
                } else if let Some(format) = display_image_format {
                    let format = match format {
                        rz_app::preview::ImageFormat::Png => ImageFormat::Png,
                        rz_app::preview::ImageFormat::Jpeg => ImageFormat::Jpeg,
                        rz_app::preview::ImageFormat::Gif => ImageFormat::Gif,
                        rz_app::preview::ImageFormat::Webp => ImageFormat::Webp,
                        rz_app::preview::ImageFormat::Bmp => ImageFormat::Bmp,
                    };
                    (Some(Arc::new(Image::from_bytes(format, data))), None, None)
                } else {
                    let Some(text) = rz_app::preview::decode_text(data) else {
                        return;
                    };
                    (None, Some(text), None)
                };
                let (pdf_bytes, pdf_page, pdf_total_pages) = match pdf_meta {
                    Some((bytes, page, total)) => (Some(bytes), page, total),
                    None => (None, 0, 0),
                };
                this.pdf_preview_status = None;
                this.audio_preview_status = None;
                this.video_preview_status = None;
                this.preview = Some(Preview {
                    archive,
                    path,
                    image,
                    text,
                    audio,
                    pdf_bytes,
                    pdf_page,
                    pdf_total_pages,
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-reads the task list and announces tasks that just ended.
    pub fn refresh_tasks(&mut self, cx: &mut Context<Self>) {
        let audio_events = self
            .audio_player
            .as_ref()
            .map(AudioPlayer::drain_events)
            .unwrap_or_default();
        for event in audio_events {
            match event {
                AudioEvent::Progress {
                    key,
                    elapsed,
                    total,
                    paused,
                } if self.audio_playing.as_ref() == Some(&key) => {
                    self.audio_progress = Some((key, elapsed, total, paused));
                }
                AudioEvent::Ended(key) if self.audio_playing.as_ref() == Some(&key) => {
                    self.audio_playing = None;
                    self.audio_progress = None;
                }
                AudioEvent::Failed(key) if self.audio_playing.as_ref() == Some(&key) => {
                    self.audio_playing = None;
                    self.audio_progress = None;
                    self.audio_preview_status =
                        Some((key.archive, key.path, AudioPreviewStatus::Unavailable));
                }
                AudioEvent::Progress { .. } | AudioEvent::Ended(_) | AudioEvent::Failed(_) => {}
            }
        }
        self.task_view = self.tasks.snapshot();
        for t in self.task_view.clone() {
            if !t.state.is_finished() || !self.announced.insert(t.id) {
                continue;
            }
            // A task that stopped for a missing password is retried as a new task, which
            // takes over these records, so they must survive until then.
            let needs_password = t.state == TaskState::Failed
                && t.error
                    .as_ref()
                    .is_some_and(|e| e.code == ErrorCode::Password);
            if !needs_password {
                self.cancel_password_task_search(t.id);
                self.password_task_sources.remove(&t.id);
                if let Some(path) = self.tests.remove(&t.id) {
                    let verdict = match t.state {
                        TaskState::Done => Some(true),
                        TaskState::Failed => Some(false),
                        _ => None,
                    };
                    if let Some(a) = self.archives.iter_mut().find(|a| a.path == path) {
                        a.verified = verdict;
                    }
                }
                if let Some((pw_archive, new_pw)) = self.pending_password_changes.remove(&t.id)
                    && t.state == TaskState::Done
                    && let Some(a) = self.archives.iter_mut().find(|a| a.path == pw_archive)
                {
                    a.password = new_pw;
                }
                if let Some(path) = self.edits.remove(&t.id)
                    && t.state == TaskState::Done
                {
                    self.reload_archive(path, cx);
                }
                if let Some(sources) = self.trash_sources_after_compress.remove(&t.id)
                    && t.state == TaskState::Done
                {
                    cx.spawn(async move |this, cx| {
                        let ok = cx
                            .background_executor()
                            .spawn(async move {
                                for src in sources {
                                    rz_services::move_to_trash(&src)?;
                                }
                                Ok::<_, String>(())
                            })
                            .await;
                        let _ = this.update(cx, |this, cx| match ok {
                            Ok(()) => this.say(
                                Notice::Info(this.tool_text("compress_trashed_sources").into()),
                                cx,
                            ),
                            Err(e) => this.say(
                                Notice::Error(
                                    this.tool_text("trash_failed").replace("{error}", &e),
                                ),
                                cx,
                            ),
                        });
                    })
                    .detach();
                }
            }
            match (&t.state, &t.error, &t.summary) {
                (TaskState::Done, _, Some(s)) => {
                    let what = kind_label(t.kind, &self.settings.language);
                    let msg = match t.kind {
                        JobKind::Convert => self.tool_text("converted").into(),
                        JobKind::Repair => self.tool_text("recovered").into(),
                        JobKind::Test => self
                            .tool_text("task_test_passed")
                            .replace("{task}", what)
                            .replace("{count}", &s.files.to_string()),
                        JobKind::Compare => s.comparison.as_ref().map_or_else(
                            || self.tool_text("compare_complete").to_string(),
                            |report| {
                                self.tool_text("compare_complete")
                                    .replace("{added}", &report.counts.added.to_string())
                                    .replace("{removed}", &report.counts.removed.to_string())
                                    .replace("{changed}", &report.counts.changed.to_string())
                                    .replace(
                                        "{type_changed}",
                                        &report.counts.type_changed.to_string(),
                                    )
                                    .replace(
                                        "{not_compared}",
                                        &report.counts.not_compared.to_string(),
                                    )
                            },
                        ),
                        JobKind::Edit => self
                            .tool_text("task_edit_complete")
                            .replace("{task}", what)
                            .replace("{count}", &s.files.to_string()),
                        JobKind::Hash => self.tool_text("hash_complete").to_string(),
                        JobKind::DuplicateScan if s.duplicates.is_empty() => {
                            self.tool_text("duplicate_none").to_string()
                        }
                        JobKind::DuplicateScan => {
                            let files: usize = s
                                .duplicates
                                .iter()
                                .map(rz_app::duplicates::DuplicateGroup::duplicate_count)
                                .sum();
                            let bytes = s.duplicates.iter().fold(0u64, |total, group| {
                                total.saturating_add(
                                    group.size.saturating_mul(group.duplicate_count() as u64),
                                )
                            });
                            self.tool_text("duplicate_found")
                                .replace("{groups}", &s.duplicates.len().to_string())
                                .replace("{files}", &files.to_string())
                                .replace("{size}", &format_size(bytes))
                        }
                        _ => self
                            .tool_text("task_complete_count")
                            .replace("{task}", what)
                            .replace("{count}", &s.files.to_string())
                            .replace("{size}", &format_size(s.bytes)),
                    };
                    if t.kind != JobKind::DuplicateScan {
                        self.record_task(&t, &msg, cx);
                    }
                    let toast = if t.kind == JobKind::Hash {
                        let values = s
                            .hashes
                            .iter()
                            .map(|digest| format!("{}  {}", digest.algorithm.name(), digest.hex))
                            .collect::<Vec<_>>()
                            .join("\n");
                        format!("{msg}\n{values}")
                    } else {
                        msg
                    };
                    if t.kind != JobKind::DuplicateScan || !s.duplicates.is_empty() {
                        self.say(Notice::Info(toast), cx);
                    }
                    if t.kind != JobKind::DuplicateScan {
                        self.send_task_notification("notification_done", cx);
                    }
                    if self.settings.open_folder_when_done && t.kind == JobKind::Extract {
                        cx.reveal_path(&s.reveal);
                    }
                    let pending_compression = if t.kind == JobKind::DuplicateScan {
                        self.duplicate_scans.remove(&t.id)
                    } else {
                        None
                    };
                    if let Some(job) = pending_compression {
                        if s.duplicates.is_empty() {
                            self.submit(job, cx);
                        } else {
                            self.overlay = Some(Overlay::DuplicatePrompt {
                                job: Box::new(job),
                                groups: s.duplicates.clone(),
                                scan_incomplete: false,
                            });
                        }
                    }
                }
                // Retried as a new task once the password is in, so there is nothing to record.
                (TaskState::Failed, Some(err), _) if err.code == ErrorCode::Password => {
                    let source = self.password_task_sources.get(&t.id).cloned();
                    let searching = self.settings.remember_passwords
                        && source.is_some_and(|archive| {
                            self.try_password_book_for_task(t.id, archive, cx)
                        });
                    if searching {
                        self.say(
                            Notice::Info(
                                self.tool_text("task_password_searching")
                                    .replace("{task}", &t.title),
                            ),
                            cx,
                        );
                    } else {
                        self.say(
                            Notice::Error(
                                self.tool_text("task_password_needed")
                                    .replace("{task}", &t.title),
                            ),
                            cx,
                        );
                    }
                }
                (TaskState::Failed, Some(err), _)
                    if t.kind == JobKind::DuplicateScan && err.code == ErrorCode::LimitExceeded =>
                {
                    if let Some(job) = self.duplicate_scans.remove(&t.id) {
                        self.overlay = Some(Overlay::DuplicatePrompt {
                            job: Box::new(job),
                            groups: Vec::new(),
                            scan_incomplete: true,
                        });
                        self.say(
                            Notice::Info(self.tool_text("duplicate_scan_limit").into()),
                            cx,
                        );
                        continue;
                    }
                }
                (TaskState::Failed, Some(err), _) => {
                    let why = crate::text::task_error(&self.settings.language, err);
                    self.record_task(&t, &why, cx);
                    self.say(
                        Notice::Error(
                            self.tool_text("task_failed_detail")
                                .replace("{task}", &t.title)
                                .replace("{reason}", &why),
                        ),
                        cx,
                    );
                    self.send_task_notification("notification_failed", cx);
                }
                (TaskState::Cancelled, _, _) => {
                    self.duplicate_scans.remove(&t.id);
                    self.record_task(&t, "", cx);
                }
                _ => {}
            }
        }
        cx.notify();
    }

    fn send_task_notification(&self, message_key: &str, cx: &mut Context<Self>) {
        if !self.settings.task_notifications {
            return;
        }
        let message = self.tool_text(message_key).to_string();
        cx.spawn(async move |_, cx| {
            let _ = cx
                .background_executor()
                .spawn(async move {
                    deliver_task_notification(&message);
                })
                .await;
        })
        .detach();
    }

    fn record_task(&mut self, t: &TaskInfo, detail: &str, cx: &mut Context<Self>) {
        let record = self.history_record(t, detail);
        self.history.push(record);
        self.save_history(cx);
    }

    /// Checks the queue ten times a second while anything is still running.
    pub(crate) fn ensure_polling(&mut self, cx: &mut Context<Self>) {
        if self.polling {
            return;
        }
        self.polling = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let keep = this
                    .update(cx, |this, cx| {
                        this.refresh_tasks(cx);
                        let busy = this.has_pending_work()
                            || (matches!(&this.update, Some(UpdateState::Installing(_)))
                                && crate::other_windows_busy(cx.entity_id(), cx));
                        if !busy && matches!(&this.update, Some(UpdateState::Installing(_))) {
                            this.polling = false;
                            cx.quit();
                            return false;
                        }
                        if !busy {
                            this.polling = false;
                        }
                        busy
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn has_pending_work(&self) -> bool {
        self.tasks.snapshot().iter().any(|t| !t.state.is_finished()) || self.audio_playing.is_some()
    }

    pub fn cancel_task(&mut self, id: TaskId, cx: &mut Context<Self>) {
        self.cancel_password_task_search(id);
        self.tasks.cancel(id);
        self.refresh_tasks(cx);
    }

    pub fn toggle_pause(&mut self, id: TaskId, cx: &mut Context<Self>) {
        let paused = self
            .tasks
            .get(id)
            .is_some_and(|t| t.state == TaskState::Paused);
        if paused {
            self.tasks.resume(id);
        } else {
            self.tasks.pause(id);
        }
        self.refresh_tasks(cx);
    }

    pub fn clear_finished(&mut self, cx: &mut Context<Self>) {
        let finished: Vec<_> = self
            .tasks
            .snapshot()
            .into_iter()
            .filter(|task| task.state.is_finished())
            .map(|task| task.id)
            .collect();
        for id in finished {
            self.cancel_password_task_search(id);
            self.password_task_sources.remove(&id);
        }
        self.tasks.clear_finished();
        self.refresh_tasks(cx);
    }

    pub(crate) fn cancel_password_task_search(&mut self, id: TaskId) -> bool {
        let Some(cancel) = self.password_task_searches.remove(&id) else {
            return false;
        };
        cancel.cancel();
        true
    }

    pub(crate) fn cancel_all_password_task_searches(&mut self) {
        for cancel in self
            .password_task_searches
            .drain()
            .map(|(_, cancel)| cancel)
        {
            cancel.cancel();
        }
    }

    pub(crate) fn retry_task_with_password(
        &mut self,
        id: TaskId,
        password: &str,
        cx: &mut Context<Self>,
    ) -> Option<TaskId> {
        self.cancel_password_task_search(id);
        let new = self.tasks.retry_with_password(id, password)?;
        if let Some(path) = self.edits.remove(&id) {
            self.edits.insert(new, path);
        }
        if let Some(pw_change) = self.pending_password_changes.remove(&id) {
            self.pending_password_changes.insert(new, pw_change);
        }
        if let Some(path) = self.tests.remove(&id) {
            self.tests.insert(new, path);
        }
        if let Some(path) = self.password_task_sources.remove(&id) {
            self.password_task_sources.insert(new, path);
        }
        self.refresh_tasks(cx);
        self.ensure_polling(cx);
        Some(new)
    }

    pub fn hash_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.submit(
            JobSpec::Hash {
                file: path,
                algorithms: vec![
                    rz_app::hash::HashAlgorithm::Crc32,
                    rz_app::hash::HashAlgorithm::Sha256,
                    rz_app::hash::HashAlgorithm::Blake3,
                ],
            },
            cx,
        );
    }

    // ----- password prompt ---------------------------------------------------------------

    pub fn ask_password(
        &mut self,
        target: PasswordTarget,
        wrong: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(self.tool_text("password_placeholder"))
                .masked(true)
        });
        self.overlay = Some(Overlay::Password(PasswordPrompt {
            target,
            input,
            wrong,
        }));
        cx.notify();
    }

    pub fn submit_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Password(p)) = self.overlay.take() else {
            return;
        };
        let pw = p.input.read(cx).value().to_string();
        if pw.is_empty() {
            self.overlay = Some(Overlay::Password(p));
            return;
        }
        match p.target {
            PasswordTarget::Open(path) => self.open_path(path, Some(pw), window, cx),
            PasswordTarget::Task(id) => {
                let _ = self.retry_task_with_password(id, &pw, cx);
            }
        }
        cx.notify();
    }

    // ----- compress form -----------------------------------------------------------------

    pub fn open_compress(
        &mut self,
        sources: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if sources.is_empty() {
            return;
        }
        let stem = if sources.len() == 1 {
            sources[0]
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            sources[0]
                .parent()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let stem = if stem.is_empty() {
            self.tool_text("default_archive_name").to_string()
        } else {
            stem
        };
        let output_dir = sources[0]
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let name = cx.new(|cx| InputState::new(window, cx).default_value(stem));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(self.tool_text("password_optional_placeholder"))
                .masked(true)
        });
        let volume_size = cx.new(|cx| InputState::new(window, cx));
        let dictionary_size = cx.new(|cx| InputState::new(window, cx));
        let solid_block_size = cx.new(|cx| InputState::new(window, cx));
        let exclude_patterns = cx.new(|cx| InputState::new(window, cx));
        let comment = cx.new(|cx| InputState::new(window, cx));
        let mut format = Format::from_extension(&self.settings.default_format);
        if format.is_single_file() && !(sources.len() == 1 && sources[0].is_file()) {
            format = Format::Zip;
        }
        let preset = match self.settings.default_level {
            0..=2 => Preset::Fast,
            8..=9 => Preset::Smallest,
            _ => Preset::Balanced,
        };
        let form = CompressForm {
            sources,
            output_dir,
            name,
            password,
            volume_size,
            dictionary_size,
            solid_block_size,
            exclude_patterns,
            comment,
            format,
            preset,
            method: CompressionMethodChoice::Auto,
            threads: self.settings.threads,
            encrypt_headers: true,
            scan_duplicates: self.settings.scan_duplicates,
            delete_sources_after_verify: false,
            show_advanced: false,
            estimated: None,
        };
        self.overlay = Some(Overlay::Compress(Box::new(form)));
        self.refresh_compress_estimate(cx);
        cx.notify();
    }

    fn refresh_compress_estimate(&mut self, cx: &mut Context<Self>) {
        let sources = match &self.overlay {
            Some(Overlay::Compress(f)) => f.sources.clone(),
            _ => return,
        };
        self.compress_estimate_gen = self.compress_estimate_gen.wrapping_add(1);
        let gen_now = self.compress_estimate_gen;
        cx.spawn(async move |this, cx| {
            let stats = cx
                .background_executor()
                .spawn(async move {
                    let mut files = 0u64;
                    let mut bytes = 0u64;
                    let mut stack: Vec<(PathBuf, usize)> =
                        sources.into_iter().map(|p| (p, 0)).collect();
                    let mut visited = 0usize;
                    while let Some((path, depth)) = stack.pop() {
                        if visited >= 50_000 {
                            break;
                        }
                        visited += 1;
                        let Ok(meta) = std::fs::symlink_metadata(&path) else {
                            continue;
                        };
                        if meta.is_file() {
                            files = files.saturating_add(1);
                            bytes = bytes.saturating_add(meta.len());
                        } else if meta.is_dir()
                            && depth < 32
                            && let Ok(entries) = std::fs::read_dir(&path)
                        {
                            for entry in entries.flatten() {
                                stack.push((entry.path(), depth + 1));
                            }
                        }
                    }
                    (files, bytes)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.compress_estimate_gen != gen_now {
                    return;
                }
                if let Some(Overlay::Compress(f)) = &mut this.overlay {
                    f.estimated = Some(stats);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn pick_compress_output_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.tool_text("compress_output_dir").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(dir) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    if let Some(Overlay::Compress(f)) = &mut this.overlay {
                        f.output_dir = dir;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub fn compress_add_sources(
        &mut self,
        directories: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: !directories,
            directories,
            multiple: true,
            prompt: Some(self.tool_text("dialog_choose_sources").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(Overlay::Compress(f)) = &mut this.overlay {
                        for p in paths {
                            if !f.sources.contains(&p) {
                                f.sources.push(p);
                            }
                        }
                        if f.format.is_single_file()
                            && !(f.sources.len() == 1 && f.sources[0].is_file())
                        {
                            f.format = Format::Zip;
                        }
                        f.estimated = None;
                    }
                    this.refresh_compress_estimate(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn remove_compress_source(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(Overlay::Compress(f)) = &mut self.overlay
            && f.sources.len() > 1
            && index < f.sources.len()
        {
            f.sources.remove(index);
            f.estimated = None;
            self.refresh_compress_estimate(cx);
            cx.notify();
        }
    }

    pub fn set_format(&mut self, format: Format, cx: &mut Context<Self>) {
        if let Some(Overlay::Compress(f)) = &mut self.overlay {
            f.format = format;
            if f.preset == Preset::EmailShare && !format.supports_volumes() {
                f.preset = Preset::Balanced;
            }
            if !matches!(format, Format::Zip | Format::SevenZ) {
                f.method = CompressionMethodChoice::Auto;
            }
        }
        cx.notify();
    }

    pub fn set_preset(&mut self, preset: Preset, cx: &mut Context<Self>) {
        if let Some(Overlay::Compress(f)) = &mut self.overlay {
            f.preset = preset;
        }
        cx.notify();
    }

    /// Validates the form and queues the job; shows what is wrong otherwise.
    pub fn submit_compress(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Compress(f)) = &self.overlay else {
            return;
        };
        if f.sources.is_empty() {
            return;
        }
        let name = f.name.read(cx).value().trim().to_string();
        let pw = f.password.read(cx).value().to_string();
        let volume_text = f.volume_size.read(cx).value().trim().to_string();
        let dictionary_text = f.dictionary_size.read(cx).value().trim().to_string();
        let solid_text = f.solid_block_size.read(cx).value().trim().to_string();
        let exclude_raw = f.exclude_patterns.read(cx).value().to_string();
        let comment_raw = f.comment.read(cx).value().trim().to_string();
        if name.is_empty() || name.contains(['/', '\\', ':']) || name.starts_with('.') {
            self.say(
                Notice::Error(self.tool_text("compress_name_invalid").into()),
                cx,
            );
            return;
        }
        let volume_text = if volume_text.is_empty()
            && f.preset == Preset::EmailShare
            && f.format.supports_volumes()
        {
            (EMAIL_SHARE_VOLUME_SIZE >> 20).to_string()
        } else {
            volume_text
        };
        let volume_size = if f.format.supports_volumes() && !volume_text.is_empty() {
            let bytes = volume_text
                .parse::<u64>()
                .ok()
                .filter(|mib| *mib > 0)
                .and_then(|mib| mib.checked_mul(1 << 20));
            let Some(bytes) = bytes else {
                self.say(Notice::Error(self.tool_text("volume_invalid").into()), cx);
                return;
            };
            Some(bytes)
        } else {
            None
        };
        let (dictionary_size, solid_block_size) = if f.format == Format::SevenZ {
            let dictionary_size = if dictionary_text.is_empty() {
                None
            } else {
                let bytes = dictionary_text
                    .parse::<u64>()
                    .ok()
                    .filter(|mib| (1..=64).contains(mib))
                    .and_then(|mib| mib.checked_mul(1 << 20))
                    .and_then(|bytes| u32::try_from(bytes).ok());
                let Some(bytes) = bytes else {
                    self.say(Notice::Error(self.tool_text("dict_invalid").into()), cx);
                    return;
                };
                Some(bytes)
            };
            let solid_block_size = if solid_text.is_empty() {
                None
            } else {
                let bytes = solid_text
                    .parse::<u64>()
                    .ok()
                    .and_then(|mib| mib.checked_mul(1 << 20));
                let Some(bytes) = bytes else {
                    self.say(Notice::Error(self.tool_text("solid_invalid").into()), cx);
                    return;
                };
                Some(bytes)
            };
            (dictionary_size, solid_block_size)
        } else {
            (None, None)
        };
        let output_name = if f.format.is_single_file() {
            let src_name = f.sources[0]
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| name.clone());
            format!("{src_name}.{}", f.format.extension())
        } else {
            format!("{name}.{}", f.format.extension())
        };
        // A name that is taken gets a number instead of failing.
        let output = rz_engine::unused_path(&f.output_dir.join(output_name));
        let Some(format) = OutputFormat::from_path(&output) else {
            self.say(
                Notice::Error(self.tool_text("compress_format_unknown").into()),
                cx,
            );
            return;
        };
        let password = (f.format.supports_password() && !pw.is_empty()).then_some(pw);
        let exclude_patterns: Vec<String> = exclude_raw
            .split([',', ';', '\n'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let archive_comment =
            (f.format == Format::Zip && !comment_raw.is_empty()).then_some(comment_raw);
        let sources = f.sources.clone();
        let scan_duplicates = f.scan_duplicates;
        let trash_sources = f.delete_sources_after_verify;
        let spec = JobSpec::Compress {
            sources: sources.clone(),
            output,
            format,
            opts: CreateOptions {
                level: f.preset.level(),
                password,
                threads: f.threads,
                volume_size,
                dictionary_size,
                solid_block_size,
                portable: f.preset == Preset::Portable,
                symlink_policy: self.settings.symlink_policy.into(),
                method: f.method,
                encrypt_headers: f.encrypt_headers,
                archive_comment,
                exclude_patterns,
                verify_after_create: trash_sources,
                delete_sources_after_verify: false,
                ..CreateOptions::default()
            },
        };
        if trash_sources {
            self.overlay = Some(Overlay::ConfirmDeleteSources {
                job: Box::new(spec),
                sources,
            });
            cx.notify();
            return;
        }
        self.overlay = None;
        if scan_duplicates {
            let scan_id = self.tasks.submit(JobSpec::ScanDuplicates { sources });
            self.duplicate_scans.insert(scan_id, spec);
            self.notice = None;
            self.refresh_tasks(cx);
            self.ensure_polling(cx);
            cx.notify();
        } else {
            self.submit(spec, cx);
        }
    }

    pub fn confirm_compress_delete_sources(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::ConfirmDeleteSources { job, sources }) = self.overlay.take() else {
            return;
        };
        let id = self.submit(*job, cx);
        self.trash_sources_after_compress.insert(id, sources);
    }

    pub fn continue_duplicate_compression(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::DuplicatePrompt { job, .. }) = self.overlay.take() else {
            return;
        };
        self.submit(*job, cx);
    }

    pub fn cancel_duplicate_compression(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Some(Overlay::DuplicatePrompt { .. })) {
            return;
        }
        self.overlay = None;
        self.say(
            Notice::Info(self.tool_text("duplicate_cancelled").into()),
            cx,
        );
    }

    pub fn close_overlay(&mut self, cx: &mut Context<Self>) {
        if self.tools.busy {
            return;
        }
        self.overlay = None;
        cx.notify();
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.overlay = Some(Overlay::Settings);
        cx.notify();
    }

    /// Tells a first-time user about the install statistics, once.
    pub fn show_first_run_notice(&mut self, cx: &mut Context<Self>) {
        if !self.settings.privacy_notice_seen {
            self.overlay = Some(Overlay::Privacy);
            cx.notify();
        }
    }

    /// Changes one setting, stores it, and redraws.
    pub fn change_settings(&mut self, f: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let old_language = self.settings.language.clone();
        let was_remembering_passwords = self.settings.remember_passwords;
        f(&mut self.settings);
        if was_remembering_passwords && !self.settings.remember_passwords {
            self.cancel_password_search();
            self.cancel_all_password_task_searches();
        }
        let language = self.settings.language.clone();
        self.save_settings(cx);
        if language != old_language {
            self.table.update(cx, |table, cx| {
                table.delegate_mut().set_language(&language);
                table.refresh(cx);
            });
            cx.spawn(async move |_, cx| {
                cx.update(|app| crate::set_app_language(&language, app));
            })
            .detach();
        }
        cx.notify();
    }

    pub fn set_theme(&mut self, pick: Theme, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(|s| s.theme = pick, cx);
        brand::choose(pick, window, cx);
    }

    /// Switches the accent colour everywhere at once and remembers it.
    pub fn set_accent(&mut self, spec: &str, cx: &mut Context<Self>) {
        let spec = spec.to_string();
        self.change_settings(|s| s.accent = spec.clone(), cx);
        brand::set_accent(&spec, cx);
        brand::apply(cx);
    }

    /// Shows the statistics notice again, from the settings, where it can be read and the
    /// choice made once more.
    pub fn show_privacy_notice(&mut self, cx: &mut Context<Self>) {
        self.privacy_from_settings = true;
        self.overlay = Some(Overlay::Privacy);
        cx.notify();
    }

    /// Closes the notice; `keep_stats` is the user's answer to it. Opened from the
    /// settings, it returns there.
    pub fn answer_privacy(&mut self, keep_stats: bool, cx: &mut Context<Self>) {
        self.change_settings(
            |s| {
                s.send_install_stats = keep_stats;
                s.privacy_notice_seen = true;
            },
            cx,
        );
        self.leave_privacy_notice(cx);
        // The notice has been seen now, so the first report may go out.
        self.report_install(cx);
    }

    /// Back from the notice without answering: to the settings, or away.
    pub fn leave_privacy_notice(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.privacy_from_settings) {
            self.overlay = Some(Overlay::Settings);
            cx.notify();
        } else {
            self.close_overlay(cx);
        }
    }
}

// ----- drawing ---------------------------------------------------------------------------

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let has_archive = self.current().is_some();
        if rz_app::update_runtime::startup_pending() {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .bg(p.win)
                .text_color(p.fg2)
                .child(
                    self.tool_text("status_installing")
                        .replace("{version}", env!("CARGO_PKG_VERSION")),
                )
                .into_any_element();
        }
        v_flex()
            .id("main")
            .size_full()
            .relative()
            .bg(p.win)
            .text_color(p.fg)
            .text_size(px(13.))
            .key_context("RustZip")
            .on_action(cx.listener(|this, _: &OpenArchiveDialog, window, cx| {
                this.pick_archive(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewArchiveDialog, window, cx| {
                this.pick_sources(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.search.update(cx, |s, cx| s.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &CloseTab, _, cx| {
                this.close_tab(this.active, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.open_settings(cx)))
            .on_action(cx.listener(|this, _: &crate::OpenFavorites, _, cx| {
                this.show_page(Page::Favorites, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::OpenPasswordBook, _, cx| {
                this.show_page(Page::Passwords, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::ConvertArchive, window, cx| {
                this.open_transform(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::RepairArchive, window, cx| {
                this.open_transform(true, window, cx)
            }))
            // The right-click menu of the file list.
            .on_action(cx.listener(|this, _: &RowOpen, window, cx| this.open_picked(window, cx)))
            .on_action(cx.listener(|this, _: &RowExtractTo, window, cx| {
                this.extract_to(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RowExtractHere, _, cx| {
                this.extract_picked_here(cx);
            }))
            .on_action(cx.listener(|this, _: &RowExtractNamed, _, cx| {
                this.extract_picked_named(cx);
            }))
            .on_action(cx.listener(|this, _: &RowCopyPath, _, cx| this.copy_picked_paths(cx)))
            .on_action(cx.listener(|this, _: &RowAddHere, window, cx| {
                this.add_into_picked_folder(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RowMkdir, window, cx| {
                this.ask_mkdir(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RowMove, window, cx| {
                this.ask_move_entries(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RowHashEntry, window, cx| {
                this.hash_selected_entry(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RowRename, window, cx| {
                this.ask_rename_entry(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RowDelete, _, cx| this.ask_delete(cx)))
            .on_action(cx.listener(|this, _: &EditArchiveComment, window, cx| {
                this.ask_archive_comment(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ChangeArchivePassword, window, cx| {
                this.ask_change_password(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleTree, _, cx| {
                this.show_tree = !this.show_tree;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenQuickPreview, _, cx| {
                this.open_quick_preview(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAllRows, _, cx| this.select_all_rows(cx)))
            .on_action(cx.listener(|this, _: &BlankAdd, window, cx| {
                this.pick_files_to_add(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ExtractAll, window, cx| {
                this.extract(false, window, cx);
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_drop(paths.paths().to_vec(), window, cx);
            }))
            .when(has_archive, |d| d.child(self.render_tab_strip(cx)))
            .when(!has_archive && TABS_IN_TITLEBAR, |d| {
                d.child(self.render_empty_titlebar(cx))
            })
            // The native controls occupy the transparent title bar even without tabs.
            .when(has_archive || self.page != Page::Archive, |d| {
                d.child(self.render_toolbar(cx))
            })
            .child(if has_archive || self.page != Page::Archive {
                self.render_browser(window.viewport_size().width, cx)
                    .into_any_element()
            } else {
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .when(window.viewport_size().width >= px(560.), |d| {
                        d.child(self.render_sidebar(cx))
                    })
                    .child(self.render_empty(cx))
                    .into_any_element()
            })
            .when(self.task_view.iter().any(crate::history::is_live), |d| {
                d.child(self.render_tasks(cx))
            })
            .child(self.render_status(cx))
            .when_some(self.render_overlay(window, cx), |d, o| d.child(o))
            .when_some(self.render_toast(cx), |d, t| d.child(t))
            .into_any_element()
    }
}

impl MainView {
    fn render_empty_titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        h_flex()
            .id("empty-titlebar")
            .h(px(TITLEBAR_HEIGHT))
            .items_center()
            .flex_none()
            .pl(px(84.))
            .pr_2()
            .bg(p.panel)
            .border_b_1()
            .border_color(p.line)
            .child(
                div()
                    .h_full()
                    .flex_1()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(self.language_picker(cx, "language-picker-titlebar", false))
            .child(self.settings_button(cx))
    }

    /// One tab per open archive, with a "+" to open another.
    fn render_tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        h_flex()
            .id("tabs")
            .h(px(TITLEBAR_HEIGHT))
            .px_2()
            // Leave room for the traffic lights that sit in the same row.
            .when(TABS_IN_TITLEBAR, |d| d.pl(px(84.)))
            .gap_1()
            .items_end()
            .flex_none()
            .bg(p.panel)
            .border_b_1()
            .border_color(p.line)
            .children(
                (0..self.archives.len())
                    .map(|ix| self.tab(ix, cx))
                    .collect::<Vec<_>>(),
            )
            .child(
                div().h(px(32.)).flex().items_center().child(
                    Button::new("new-tab")
                        .ghost()
                        .icon(IconName::Plus)
                        .tooltip(self.tool_text("open_archive_tooltip"))
                        .accessibility_label(self.tool_text("open_archive_tooltip"))
                        .on_click(cx.listener(|this, _, window, cx| this.pick_archive(window, cx))),
                ),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap_1()
                    .child(self.language_picker(cx, "language-picker-titlebar", false))
                    .child(self.settings_button(cx)),
            )
    }

    /// A tab for an archive that is open: click to switch, × to close.
    fn tab(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let on = ix == self.active;
        let a = &self.archives[ix];
        let name = a
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        h_flex()
            .id(("open", ix))
            .gap_1p5()
            .px_3()
            .h(px(32.))
            .max_w(px(240.))
            .rounded_t(px(8.))
            .cursor_pointer()
            .text_color(if on { p.fg } else { p.fg2 })
            .when(on, |d| d.bg(p.win))
            .hover(|d| d.bg(if on { p.win } else { p.hover }))
            .on_click(cx.listener(move |this, _, _, cx| this.activate_tab(ix, cx)))
            .child(Icon::new(IconName::Inbox).size_4().text_color(if on {
                p.accent
            } else {
                p.fg3
            }))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(name),
            )
            .when(a.password.is_some(), |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.fg3)
                        .child(self.tool_text("encrypted_badge")),
                )
            })
            .child(
                div()
                    .id(("close-open", ix))
                    .flex_none()
                    .aria_label(self.tool_text("close_tab"))
                    .text_color(p.fg3)
                    .hover(|d| d.text_color(p.fg))
                    .child(Icon::new(IconName::Close).size_3())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.close_tab(ix, cx);
                    })),
            )
            .into_any_element()
    }

    /// The buttons follow what the user is doing: files of an archive, or the list of
    /// recent archives.
    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            Page::Favorites => self.render_locations_toolbar(cx),
            Page::Passwords => self.render_tools_toolbar(cx),
            Page::History => self.render_history_toolbar(cx),
            Page::Archive => self.render_archive_toolbar(cx).into_any_element(),
            Page::Recent => self.render_recent_toolbar(cx).into_any_element(),
            Page::Folder => h_flex()
                .h(px(46.))
                .flex_none()
                .border_b_1()
                .border_color(palette(cx).line)
                .child(self.render_folder_toolbar(cx))
                .child(self.render_folder_view_switch(cx))
                .into_any_element(),
        }
    }

    fn render_archive_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let has = self.current().is_some();
        let has_sel = self.current().is_some_and(|a| a.selected.is_some())
            || !self.table.read(cx).delegate().marked().is_empty();
        let editable = self.can_edit();
        // Said when hovering a button that is off because of the format.
        let read_only = self.tool_text("archive_read_only").replace(
            "{format}",
            &self
                .current()
                .map(|a| a.format.to_uppercase())
                .unwrap_or_default(),
        );
        let one_picked = self.picked_paths(cx).len() == 1;
        // Previews open one file at a time.
        let can_preview = self.selected_row().is_some_and(|r| r.kind == RowKind::File)
            && self.table.read(cx).delegate().marked().len() <= 1;
        let compare_targets: Vec<(usize, String)> = self
            .archives
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != self.active)
            .map(|(index, archive)| (index, duplicate_short_name(&archive.path)))
            .collect();
        let compare_view = cx.entity().downgrade();
        let compare_pick_label = self.tool_text("compare_pick_file").to_string();
        let more_view = cx.entity().downgrade();
        let is_zip = self.current().is_some_and(|a| a.format == "zip");
        let supports_pw = self
            .current()
            .is_some_and(|a| matches!(a.format.as_str(), "zip" | "7z"));
        let label_mkdir = self.tool_text("action_new_folder").to_string();
        let label_move = self.tool_text("action_move_to").to_string();
        let label_comment = self.tool_text("action_archive_comment").to_string();
        let label_change_pw = self.tool_text("action_change_password").to_string();
        let label_hash_entry = self.tool_text("action_hash_entry").to_string();
        h_flex()
            .id("toolbar")
            .h(px(46.))
            .px_3()
            .gap_1()
            .items_center()
            .flex_none()
            .border_b_1()
            .border_color(p.line)
            // Extracts what is picked, or everything when nothing is.
            .child(
                Button::new("extract-all")
                    .primary()
                    .icon(gpui_kit::assets::IconName::ArrowDownToLine)
                    .label(self.tool_text("toolbar_extract"))
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, window, cx| this.extract_to(window, cx))),
            )
            .child(
                Button::new("extract-current-folder")
                    .ghost()
                    .icon(IconName::FolderOpen)
                    .label(self.tool_text("toolbar_extract_current"))
                    .tooltip(self.tool_text("toolbar_extract_current"))
                    .accessibility_label(self.tool_text("toolbar_extract_current"))
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, _, cx| this.extract_to_current_folder(cx))),
            )
            .child(
                Button::new("add")
                    .ghost()
                    .icon(IconName::Plus)
                    .label(self.tool_text("toolbar_add"))
                    .disabled(!editable)
                    .when(!editable, |b| b.tooltip(read_only.clone()))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.pick_files_to_add(window, cx)),
                    ),
            )
            .child(
                Button::new("test")
                    .ghost()
                    .icon(IconName::CircleCheck)
                    .label(self.tool_text("toolbar_test"))
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, _, cx| this.start_test(cx))),
            )
            .child(
                Button::new("compare")
                    .ghost()
                    .icon(IconName::ArrowRight)
                    .tooltip(self.tool_text("compare_archives"))
                    .accessibility_label(self.tool_text("compare_archives"))
                    .disabled(!has)
                    .dropdown_menu(move |mut menu, _, _| {
                        for (index, name) in compare_targets.iter().cloned() {
                            let view = compare_view.clone();
                            menu =
                                menu.item(PopupMenuItem::new(name).on_click(move |_, _, app| {
                                    let _ = view.update(app, |this, cx| {
                                        this.compare_with(index, cx);
                                    });
                                }));
                        }
                        if !compare_targets.is_empty() {
                            menu = menu.separator();
                        }
                        let pick_view = compare_view.clone();
                        menu.item(PopupMenuItem::new(compare_pick_label.clone()).on_click(
                            move |_, window, app| {
                                let _ = pick_view.update(app, |this, cx| {
                                    this.pick_compare_archive(window, cx);
                                });
                            },
                        ))
                    }),
            )
            .child(
                Button::new("rename")
                    .ghost()
                    .icon(IconName::Replace)
                    .label(self.tool_text("toolbar_rename"))
                    .disabled(!one_picked || !editable)
                    .when(!editable, |b| b.tooltip(read_only.clone()))
                    .on_click(cx.listener(|this, _, window, cx| this.ask_rename_entry(window, cx))),
            )
            .child(
                Button::new("delete")
                    .ghost()
                    .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                    .label(self.tool_text("toolbar_delete"))
                    .text_color(if has_sel && editable { p.danger } else { p.fg3 })
                    .disabled(!has_sel || !editable)
                    .when(!editable, |b| b.tooltip(read_only))
                    .on_click(cx.listener(|this, _, _, cx| this.ask_delete(cx))),
            )
            .child(
                Button::new("archive-more")
                    .ghost()
                    .label(self.tool_text("toolbar_more"))
                    .dropdown_caret(true)
                    .disabled(!has)
                    .dropdown_menu(move |mut menu, _, _| {
                        let v_mkdir = more_view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(label_mkdir.clone())
                                .disabled(!editable)
                                .on_click(move |_, window, app| {
                                    let _ = v_mkdir.update(app, |this, cx| {
                                        this.ask_mkdir(window, cx);
                                    });
                                }),
                        );
                        let v_move = more_view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(label_move.clone())
                                .disabled(!editable || !has_sel)
                                .on_click(move |_, window, app| {
                                    let _ = v_move.update(app, |this, cx| {
                                        this.ask_move_entries(window, cx);
                                    });
                                }),
                        );
                        menu = menu.separator();
                        let v_comment = more_view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(label_comment.clone())
                                .disabled(!is_zip)
                                .on_click(move |_, window, app| {
                                    let _ = v_comment.update(app, |this, cx| {
                                        this.ask_archive_comment(window, cx);
                                    });
                                }),
                        );
                        let v_pw = more_view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(label_change_pw.clone())
                                .disabled(!supports_pw)
                                .on_click(move |_, window, app| {
                                    let _ = v_pw.update(app, |this, cx| {
                                        this.ask_change_password(window, cx);
                                    });
                                }),
                        );
                        menu = menu.separator();
                        let v_hash = more_view.clone();
                        menu.item(
                            PopupMenuItem::new(label_hash_entry.clone())
                                .disabled(!can_preview)
                                .on_click(move |_, window, app| {
                                    let _ = v_hash.update(app, |this, cx| {
                                        this.hash_selected_entry(window, cx);
                                    });
                                }),
                        )
                    }),
            )
            .child(div().w(px(1.)).h(px(16.)).mx_1p5().bg(p.line))
            .child(
                Button::new("toggle-tree")
                    .ghost()
                    .icon(IconName::Folder)
                    .tooltip(self.tool_text("toolbar_tree"))
                    .accessibility_label(self.tool_text("toolbar_tree"))
                    .when(self.show_tree, |b| b.bg(p.accent_soft).text_color(p.accent))
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_tree = !this.show_tree;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("preview")
                    .ghost()
                    .icon(IconName::Eye)
                    .label(self.tool_text("toolbar_preview"))
                    .disabled(!can_preview)
                    .on_click(cx.listener(|this, _, _, cx| this.open_selected(cx))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .w(px(190.))
                    .child(Input::new(&self.search).id("search")),
            )
    }

    fn settings_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        Button::new("open-settings")
            .ghost()
            .icon(IconName::Settings)
            .tooltip(self.tool_text("settings_tooltip"))
            .accessibility_label(self.tool_text("settings_tooltip"))
            .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx)))
    }

    fn language_picker(
        &self,
        cx: &mut Context<Self>,
        id: &'static str,
        show_name: bool,
    ) -> impl IntoElement {
        let configured = self.settings.language.clone();
        let current = crate::text::language_choice_for(&configured);
        let is_auto = configured.eq_ignore_ascii_case("auto");
        let auto_label = self.tool_text("language_auto").to_string();
        let displayed_language = if is_auto {
            auto_label.clone()
        } else {
            current.native_name.to_string()
        };
        let view = cx.entity().downgrade();
        Button::new(id)
            .small()
            .icon(IconName::Globe)
            .when(show_name, |button| {
                button
                    .outline()
                    .dropdown_caret(true)
                    .label(displayed_language)
            })
            .when(!show_name, |button| button.ghost().label(current.short))
            .tooltip(self.tool_text("language"))
            .accessibility_label(self.tool_text("language"))
            .dropdown_menu(move |mut menu, _, _| {
                let auto_view = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(auto_label.clone())
                        .checked(is_auto)
                        .on_click(move |_, _, app| {
                            let _ = auto_view.update(app, |this, cx| {
                                this.change_settings(
                                    |settings| settings.language = "auto".into(),
                                    cx,
                                );
                            });
                        }),
                );
                for choice in crate::text::LANGUAGE_CHOICES {
                    let selected = !is_auto && configured.eq_ignore_ascii_case(choice.tag);
                    let tag = choice.tag.to_string();
                    let item_view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(choice.native_name)
                            .checked(selected)
                            .on_click(move |_, _, app| {
                                let tag = tag.clone();
                                let _ = item_view.update(app, |this, cx| {
                                    this.change_settings(|settings| settings.language = tag, cx);
                                });
                            }),
                    );
                }
                menu
            })
    }

    fn filename_encoding_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let configured = self.settings.name_encoding.clone();
        let choices = [
            ("auto", Some("encoding_auto")),
            ("UTF-8", None),
            ("GBK", None),
            ("Shift_JIS", None),
            ("EUC-KR", None),
            ("Big5", None),
            ("windows-1252", None),
        ]
        .into_iter()
        .map(|(value, key)| {
            let label = key
                .map(|key| self.tool_text(key).to_string())
                .unwrap_or_else(|| value.to_string());
            (
                value.to_string(),
                label,
                configured.eq_ignore_ascii_case(value),
            )
        })
        .collect::<Vec<_>>();
        let current = choices
            .iter()
            .find(|(value, _, _)| configured.eq_ignore_ascii_case(value))
            .map(|(_, label, _)| label.clone())
            .unwrap_or_else(|| configured.clone());
        let label = self.tool_text("settings_filename_encoding");
        let view = cx.entity().downgrade();

        Button::new("filename-encoding-picker")
            .outline()
            .small()
            .label(current)
            .tooltip(label)
            .accessibility_label(label)
            .dropdown_menu(move |mut menu, _, _| {
                for (value, choice_label, selected) in choices.iter().cloned() {
                    let item_view = view.clone();
                    menu = menu.item(PopupMenuItem::new(choice_label).checked(selected).on_click(
                        move |_, _, app| {
                            let value = value.clone();
                            let _ = item_view.update(app, |this, cx| {
                                this.change_settings(|settings| settings.name_encoding = value, cx);
                            });
                        },
                    ));
                }
                menu
            })
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        v_flex()
            .id("empty")
            .relative()
            .flex_1()
            .when(!TABS_IN_TITLEBAR, |d| {
                d.child(
                    div().absolute().top_2().right_2().child(
                        h_flex()
                            .gap_1()
                            .child(self.language_picker(cx, "language-picker-titlebar", false))
                            .child(self.settings_button(cx)),
                    ),
                )
            })
            .items_center()
            .justify_center()
            .gap_3()
            .child(img(logo()).size(px(96.)))
            .child(div().text_size(px(28.)).child("RustZIP"))
            .child(
                h_flex()
                    .gap_1p5()
                    .text_size(px(14.))
                    .text_color(p.fg2)
                    .child(Icon::new(IconName::ArrowDown).size_4())
                    .child(self.tool_text("welcome_drag")),
            )
            // Each entry point gets its own full-width row; two buttons side by side
            // looked like one cramped control in the middle of a mostly empty window.
            .child(
                v_flex()
                    .mt_3()
                    .gap_2()
                    .w(px(360.))
                    .child(
                        Button::new("empty-open")
                            .primary()
                            .h(px(44.))
                            .w_full()
                            .text_size(px(15.))
                            .icon(IconName::FolderOpen)
                            .label(self.tool_text("welcome_open_archive"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_archive(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("empty-compress")
                            .outline()
                            .h(px(44.))
                            .w_full()
                            .text_size(px(15.))
                            .icon(IconName::Plus)
                            .label(self.tool_text("welcome_new_archive"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_sources(window, cx)),
                            ),
                    ),
            )
            .when(!self.settings.recent.is_empty(), |d| {
                d.child(
                    v_flex()
                        .mt_4()
                        .gap_0p5()
                        .w(px(360.))
                        .child(
                            div()
                                .text_color(p.fg3)
                                .text_size(px(11.))
                                .child(self.tool_text("welcome_recent")),
                        )
                        .children(
                            self.settings
                                .recent
                                .iter()
                                .take(5)
                                .enumerate()
                                .map(|(ix, path)| self.recent_row(ix, path, cx)),
                        ),
                )
            })
    }

    fn recent_row(&self, ix: usize, path: &Path, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let target = path.to_path_buf();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        h_flex()
            .id(("recent", ix))
            .gap_2()
            .pl_6()
            .pr_2()
            .h(px(28.))
            .text_size(px(12.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_path(target.clone(), None, window, cx);
            }))
            .child(Icon::new(IconName::Folder).size_4().text_color(p.accent))
            .child(div().overflow_hidden().text_ellipsis().child(name))
            .into_any_element()
    }

    fn render_browser(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        // `h_flex` centres its children vertically; the three columns must fill the height.
        h_flex()
            .id("browser")
            .flex_1()
            .min_h_0()
            .items_stretch()
            // The sidebar needs room; below this width the file list wins.
            .when(width >= px(560.), |d| d.child(self.render_sidebar(cx)))
            .when(self.page == Page::Recent, |d| {
                d.child(self.render_file_list(false, cx))
            })
            .when(matches!(self.page, Page::Folder | Page::Favorites), |d| {
                d.child(self.render_locations_browser(width, cx))
            })
            .when(self.page == Page::Passwords, |d| {
                d.child(self.render_tools_page(cx))
            })
            .when(self.page == Page::History, |d| {
                d.child(self.render_history_page(cx))
            })
            .when(self.page == Page::Archive, |d| {
                d.when(
                    self.show_tree
                        && width >= px(720.)
                        && self
                            .current()
                            .is_some_and(|a| !a.tree.directories().is_empty()),
                    |d| d.child(self.render_folder_tree(cx)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(self.render_breadcrumbs(cx))
                        .child(
                            div()
                                .id("files")
                                .aria_label(self.tool_text("archive_file_list"))
                                .flex_1()
                                .min_h_0()
                                // The table only knows right clicks on rows. Before it sees
                                // one, assume the empty part (an index past the last row); a
                                // click that does land on a row replaces that.
                                .capture_any_mouse_down({
                                    let table = self.table.clone();
                                    move |ev, _, cx| {
                                        if ev.button == MouseButton::Right {
                                            let past = table.read(cx).delegate().table_len();
                                            table.update(cx, |t, cx| {
                                                t.set_right_clicked_row(Some(past), cx)
                                            });
                                        }
                                    }
                                })
                                .relative()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                        this.start_marquee(ev.position, cx);
                                    }),
                                )
                                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                    this.drag_marquee(ev, cx);
                                }))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        if this.marquee.is_some() {
                                            this.end_marquee(cx);
                                        } else {
                                            this.sync_external_drag(cx);
                                        }
                                    }),
                                )
                                .on_mouse_up_out(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| this.end_marquee(cx)),
                                )
                                // Remembers where the list is, to turn mouse positions into rows.
                                .child({
                                    let cell = self.files_bounds.clone();
                                    canvas(move |bounds, _, _| cell.set(bounds), |_, _, _, _| {})
                                        .absolute()
                                        .size_full()
                                })
                                .child(
                                    DataTable::new(&self.table)
                                        .with_size(px(28.))
                                        .bordered(false),
                                )
                                .when_some(self.marquee, |d, band| {
                                    let origin = self.files_bounds.get().origin;
                                    let (x0, x1) = (
                                        band.start.x.min(band.current.x),
                                        band.start.x.max(band.current.x),
                                    );
                                    let (y0, y1) = (
                                        band.start.y.min(band.current.y),
                                        band.start.y.max(band.current.y),
                                    );
                                    d.child(
                                        div()
                                            .absolute()
                                            .left(x0 - origin.x)
                                            .top(y0 - origin.y)
                                            .w(x1 - x0)
                                            .h(y1 - y0)
                                            .border_1()
                                            .border_color(p.accent)
                                            .bg(hsla(0., 0., 0.5, 0.12)),
                                    )
                                }),
                        ),
                )
                // Below this width the file list matters more than the details beside it.
                .when(width >= px(760.), |d| {
                    d.child(
                        v_flex()
                            .id("inspector")
                            .w(px(224.))
                            .flex_none()
                            .p_3()
                            .gap_3()
                            .border_l_1()
                            .border_color(p.line)
                            .child(self.render_inspector(cx)),
                    )
                })
            })
    }

    /// The archives opened lately, as a list like the one in a folder: one line each, with
    /// where it is, when it was made and last changed, and click-to-sort column titles.
    ///
    /// The same list serves the folder page (`folder_mode`), where folders are listed too
    /// and a "back" row stays on top.
    fn render_file_list(&self, folder_mode: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let mono = cx.theme().mono_font_family.clone();
        let list = self.listed();
        let time = |t: Option<i64>| t.map_or_else(|| "—".to_string(), crate::local_time);
        // Column widths; name and place share what is left.
        const W_TIME: f32 = 136.;
        const W_SIZE: f32 = 76.;

        let title = |id: &'static str, label: &'static str, key: RecentSort, right: bool| {
            let on = list.sort == key;
            h_flex()
                .id(id)
                .gap_1()
                .h_full()
                .cursor_pointer()
                .when(right, |d| d.justify_end())
                .text_color(if on { p.fg } else { p.fg3 })
                .hover(|d| d.text_color(p.fg))
                .on_click(cx.listener(move |this, _, _, cx| this.sort_recent(key, cx)))
                .child(label)
                .when(on, |d| {
                    d.child(
                        Icon::new(if list.ascending {
                            IconName::ArrowUp
                        } else {
                            IconName::ArrowDown
                        })
                        .size_3(),
                    )
                })
        };
        let header = h_flex()
            .h(px(32.))
            .px_3()
            .gap_3()
            .flex_none()
            .text_size(px(12.))
            .border_b_1()
            .border_color(p.line)
            .child(
                title(
                    "recent-th-name",
                    self.tool_text("recent_column_name"),
                    RecentSort::Name,
                    false,
                )
                .flex_1()
                .min_w_0(),
            )
            // The size is one of the first things to look for, so it sits next to the name.
            .child(
                title(
                    "recent-th-size",
                    self.tool_text("recent_column_size"),
                    RecentSort::Size,
                    true,
                )
                .w(px(W_SIZE)),
            )
            // In a folder listing every item is in the same place.
            .when(!folder_mode, |d| {
                d.child(
                    title(
                        "recent-th-folder",
                        self.tool_text("recent_column_location"),
                        RecentSort::Folder,
                        false,
                    )
                    .flex_1()
                    .min_w_0()
                    .pl_3(),
                )
            })
            .child(
                title(
                    "recent-th-created",
                    self.tool_text("recent_column_created"),
                    RecentSort::Created,
                    false,
                )
                .w(px(W_TIME)),
            )
            .child(
                title(
                    "recent-th-modified",
                    self.tool_text("recent_column_modified"),
                    RecentSort::Modified,
                    false,
                )
                .w(px(W_TIME)),
            );

        let rows = list
            .items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let on =
                    list.selected.as_ref() == Some(&item.path) || list.marked.contains(&item.path);
                let open = self.archives.iter().any(|a| a.path == item.path);
                let (single, double) = (item.path.clone(), item.path.clone());
                let is_dir = item.is_dir;
                let dim = if item.exists { p.fg } else { p.fg3 };
                h_flex()
                    .id(("recent", ix))
                    .h(px(36.))
                    .px_3()
                    .gap_3()
                    .flex_none()
                    .cursor_pointer()
                    .text_color(dim)
                    .when(on, |d| d.bg(p.accent_soft))
                    .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        if ev.modifiers().secondary() {
                            this.toggle_recent_mark(single.clone(), cx);
                        } else {
                            this.select_recent(single.clone(), cx);
                            if ev.click_count() >= 2 {
                                this.open_listed(double.clone(), is_dir, window, cx);
                            }
                        }
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(
                                if item.is_dir {
                                    Icon::new(IconName::Folder)
                                } else {
                                    Icon::new(gpui_kit::assets::IconName::FileArchive)
                                }
                                .size_4()
                                .text_color(if on || item.is_dir { p.accent } else { p.fg3 }),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(item.name.clone()),
                            )
                            .when(open && !item.is_dir, |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(p.fg3)
                                        .child(self.tool_text("recent_item_open")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w(px(W_SIZE))
                            .text_right()
                            .text_size(px(12.))
                            .font_family(mono.clone())
                            .child(match (item.exists, item.size) {
                                (true, Some(n)) => format_size(n),
                                (true, None) => "—".to_string(),
                                _ => self.tool_text("recent_item_missing").to_string(),
                            }),
                    )
                    .when(!folder_mode, |d| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .pl_3()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(12.))
                                .text_color(p.fg3)
                                .child(item.folder.clone()),
                        )
                    })
                    .child(
                        div()
                            .w(px(W_TIME))
                            .text_size(px(12.))
                            .font_family(mono.clone())
                            .child(time(item.created)),
                    )
                    .child(
                        div()
                            .w(px(W_TIME))
                            .text_size(px(12.))
                            .font_family(mono.clone())
                            .child(time(item.modified)),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        v_flex()
            .id("recent-page")
            .flex_1()
            .min_w_0()
            .child(header)
            // Always on top, whatever the order: one folder up, like `../`.
            .when(folder_mode, |d| {
                let has_parent = self.folder.as_deref().and_then(Path::parent).is_some();
                d.child(
                    h_flex()
                        .id("folder-up")
                        .h(px(36.))
                        .px_3()
                        .gap_2()
                        .flex_none()
                        .items_center()
                        .text_color(p.fg)
                        .when(has_parent, |d| {
                            d.cursor_pointer()
                                .hover(|d| d.bg(p.hover))
                                .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                                    if ev.click_count() >= 2 {
                                        this.folder_up(cx);
                                    }
                                }))
                        })
                        // The same icon and look as the other folders below it.
                        .child(Icon::new(IconName::Folder).size_4().text_color(p.accent))
                        .child("../"),
                )
            })
            .when(rows.is_empty(), |d| {
                d.child(div().p_6().text_color(p.fg3).child(if folder_mode {
                    self.tool_text("recent_empty_folder")
                } else {
                    self.tool_text("recent_empty_list")
                }))
            })
            .child(
                v_flex()
                    .id("recent-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
    }

    /// Toolbar of the recent page: what can be done with the archive picked in the list,
    /// which depends on the archive.
    fn render_recent_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let bar = h_flex()
            .id("toolbar")
            .h(px(46.))
            .px_3()
            .gap_1()
            .items_center()
            .flex_none()
            .border_b_1()
            .border_color(p.line);
        let divider = || div().w(px(1.)).h(px(16.)).mx_1p5().bg(p.line);
        let multi_archives = self.recent.selected_archives();
        if multi_archives.len() >= 2 {
            return bar
                .child(
                    Button::new("recent-extract-each")
                        .primary()
                        .icon(gpui_kit::assets::IconName::ArrowDownToLine)
                        .label(
                            self.tool_text("action_extract_each")
                                .replace("{count}", &multi_archives.len().to_string()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.extract_selected_archives_each(cx);
                        })),
                )
                .child(divider())
                .child(
                    Button::new("recent-clear")
                        .ghost()
                        .icon(IconName::Delete)
                        .label(self.tool_text("recent_clear"))
                        .disabled(self.settings.recent.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.clear_recent(cx))),
                );
        }
        let Some(item) = self.recent.selected_item() else {
            // Nothing picked: the list itself is what there is to work with.
            return bar
                .child(
                    Button::new("recent-open-other")
                        .primary()
                        .icon(IconName::FolderOpen)
                        .label(self.tool_text("welcome_open_archive"))
                        .on_click(cx.listener(|this, _, window, cx| this.pick_archive(window, cx))),
                )
                .child(
                    Button::new("recent-new")
                        .ghost()
                        .icon(IconName::Plus)
                        .label(self.tool_text("welcome_new_archive"))
                        .on_click(cx.listener(|this, _, window, cx| this.pick_sources(window, cx))),
                )
                .child(divider())
                .child(
                    Button::new("recent-clear")
                        .ghost()
                        .icon(IconName::Delete)
                        .label(self.tool_text("recent_clear"))
                        .disabled(self.settings.recent.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.clear_recent(cx))),
                );
        };
        let (path, exists) = (item.path.clone(), item.exists);
        // A file that is gone can only be taken off the list.
        // A single-file format (.gz and the like) has no folder of files to speak of.
        let several = !matches!(
            rz_formats::OutputFormat::from_path(&path),
            Some(rz_formats::OutputFormat::Single(_))
        );
        let forget = path.clone();
        bar.when(exists, |d| {
            d.child(
                Button::new("recent-open")
                    .primary()
                    .icon(IconName::FolderOpen)
                    .label(self.tool_text("open"))
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, window, cx| this.open_path(path.clone(), None, window, cx)
                    })),
            )
            .child(
                Button::new("recent-extract-here")
                    .ghost()
                    .icon(gpui_kit::assets::IconName::ArrowDownToLine)
                    .label(self.tool_text("action_extract_here"))
                    .on_click(cx.listener(|this, _, _, cx| this.extract_recent(false, cx))),
            )
            .when(several, |d| {
                d.child(
                    Button::new("recent-extract-named")
                        .ghost()
                        .icon(IconName::Folder)
                        .label(self.tool_text("action_extract_named"))
                        .on_click(cx.listener(|this, _, _, cx| this.extract_recent(true, cx))),
                )
            })
            .child(
                Button::new("recent-hash")
                    .ghost()
                    .icon(Icon::new(gpui_kit::assets::IconName::ShieldCheck))
                    .label(self.tool_text("hash"))
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, _, cx| this.hash_file(path.clone(), cx)
                    })),
            )
            .child(divider())
            .child(
                Button::new("recent-reveal")
                    .ghost()
                    .icon(IconName::ExternalLink)
                    .label(self.tool_text("action_reveal"))
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |_, _, _, cx| cx.reveal_path(&path)
                    })),
            )
            .child(
                Button::new("recent-rename")
                    .ghost()
                    .icon(IconName::Replace)
                    .label(self.tool_text("action_rename"))
                    .on_click(cx.listener(|this, _, window, cx| this.ask_rename_file(window, cx))),
            )
            .child(
                Button::new("recent-trash")
                    .ghost()
                    .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                    .label(self.tool_text("delete"))
                    .text_color(p.danger)
                    .on_click(cx.listener(|this, _, _, cx| this.ask_trash(cx))),
            )
            .child(divider())
        })
        .child(
            Button::new("recent-forget")
                .ghost()
                .icon(IconName::Close)
                .label(self.tool_text("action_remove_from_list"))
                .on_click(cx.listener(move |this, _, _, cx| this.forget_recent(&forget, cx))),
        )
    }

    /// Toolbar of the folder page: what can be done with the file or folder picked in the
    /// list, which depends on what it is.
    fn render_folder_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let bar = h_flex()
            .id("toolbar")
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .h(px(46.))
            .px_3()
            .gap_1()
            .items_center()
            .border_color(p.line);
        let divider = || div().w(px(1.)).h(px(16.)).mx_1p5().bg(p.line);
        let multi_archives = self.files.selected_archives();
        if multi_archives.len() >= 2 {
            return bar
                .child(
                    Button::new("folder-extract-each")
                        .primary()
                        .icon(gpui_kit::assets::IconName::ArrowDownToLine)
                        .label(
                            self.tool_text("action_extract_each")
                                .replace("{count}", &multi_archives.len().to_string()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.extract_selected_archives_each(cx);
                        })),
                )
                .child(
                    Button::new("folder-compress-batch")
                        .ghost()
                        .icon(IconName::Plus)
                        .label(self.tool_text("action_compress"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let selected: Vec<PathBuf> =
                                this.files.marked.iter().cloned().collect();
                            this.open_compress(selected, window, cx);
                        })),
                );
        }
        let Some(item) = self.files.selected_item() else {
            return bar
                .child(
                    Button::new("folder-open-other")
                        .primary()
                        .icon(IconName::FolderOpen)
                        .label(self.tool_text("welcome_open_archive"))
                        .on_click(cx.listener(|this, _, window, cx| this.pick_archive(window, cx))),
                )
                .child(
                    Button::new("folder-new")
                        .ghost()
                        .icon(IconName::Plus)
                        .label(self.tool_text("welcome_new_archive"))
                        .on_click(cx.listener(|this, _, window, cx| this.pick_sources(window, cx))),
                );
        };
        let (path, is_dir) = (item.path.clone(), item.is_dir);
        let is_archive = !is_dir && recent::looks_like_archive(&item.name);
        let several = !matches!(
            rz_formats::OutputFormat::from_path(&path),
            Some(rz_formats::OutputFormat::Single(_))
        );
        bar.child(
            Button::new("folder-open")
                .primary()
                .icon(IconName::FolderOpen)
                .label(if is_dir {
                    self.tool_text("action_enter")
                } else {
                    self.tool_text("open")
                })
                .on_click(cx.listener({
                    let path = path.clone();
                    move |this, _, window, cx| this.open_listed(path.clone(), is_dir, window, cx)
                })),
        )
        .when(is_archive, |d| {
            d.child(
                Button::new("folder-extract-here")
                    .ghost()
                    .icon(gpui_kit::assets::IconName::ArrowDownToLine)
                    .label(self.tool_text("action_extract_here"))
                    .on_click(cx.listener(|this, _, _, cx| this.extract_recent(false, cx))),
            )
            .when(several, |d| {
                d.child(
                    Button::new("folder-extract-named")
                        .ghost()
                        .icon(IconName::Folder)
                        .label(self.tool_text("action_extract_named"))
                        .on_click(cx.listener(|this, _, _, cx| this.extract_recent(true, cx))),
                )
            })
        })
        .when(!is_dir, |d| {
            d.child(
                Button::new("folder-hash")
                    .ghost()
                    .icon(Icon::new(gpui_kit::assets::IconName::ShieldCheck))
                    .label(self.tool_text("hash"))
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, _, cx| this.hash_file(path.clone(), cx)
                    })),
            )
        })
        .child(
            Button::new("folder-compress")
                .ghost()
                .icon(IconName::Plus)
                .label(self.tool_text("action_compress"))
                .on_click(cx.listener({
                    let path = path.clone();
                    move |this, _, window, cx| this.open_compress(vec![path.clone()], window, cx)
                })),
        )
        .child(divider())
        .child(
            Button::new("folder-reveal")
                .ghost()
                .icon(IconName::ExternalLink)
                .label(self.tool_text("action_reveal"))
                .on_click(cx.listener({
                    let path = path.clone();
                    move |_, _, _, cx| cx.reveal_path(&path)
                })),
        )
        .child(
            Button::new("folder-rename")
                .ghost()
                .icon(IconName::Replace)
                .label(self.tool_text("action_rename"))
                .on_click(cx.listener(|this, _, window, cx| this.ask_rename_file(window, cx))),
        )
        .child(
            Button::new("folder-trash")
                .ghost()
                .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                .label(self.tool_text("delete"))
                .text_color(p.danger)
                .on_click(cx.listener(|this, _, _, cx| this.ask_trash(cx))),
        )
    }

    fn rename_card(&self, prompt: &RenamePrompt, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let (title, lead) = match prompt.target {
            RenameTarget::Entry(_) => (
                self.tool_text("rename_entry_title"),
                self.tool_text("rename_entry_hint"),
            ),
            RenameTarget::File(_) => (
                self.tool_text("rename_archive_title"),
                self.tool_text("rename_archive_hint"),
            ),
        };
        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(IconName::Replace),
            title: title.into(),
            lead: Some(lead.into()),
            body: Some(
                v_flex()
                    .gap_2()
                    .child(Input::new(&prompt.input))
                    .when_some(prompt.error.clone(), |d, e| {
                        d.child(div().text_color(p.danger).child(e))
                    })
                    .into_any_element(),
            ),
            buttons: vec![
                Button::new("rename-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
                Button::new("rename-ok")
                    .primary()
                    .icon(IconName::Check)
                    .label(self.tool_text("action_rename"))
                    .on_click(cx.listener(|this, _, window, cx| this.submit_rename(window, cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    fn trash_card(&self, path: &Path, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Dialog {
            tone: Tone::Danger,
            icon: Icon::new(gpui_kit::assets::IconName::Trash),
            title: if path.is_dir() {
                self.tool_text("trash_folder_title").into()
            } else {
                self.tool_text("trash_file_title").into()
            },
            lead: Some(self.tool_text("trash_hint").into()),
            body: Some(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .bg(p.panel)
                    .border_1()
                    .border_color(p.line)
                    .text_size(px(13.))
                    .text_color(p.fg)
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(name)
                    .into_any_element(),
            ),
            buttons: vec![
                Button::new("trash-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
                Button::new("trash-ok")
                    .danger()
                    .bg(p.danger)
                    .text_color(hsla(0., 0., 1., 1.))
                    .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                    .label(self.tool_text("delete"))
                    .on_click(cx.listener(|this, _, _, cx| this.confirm_trash(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let has_archive = self.current().is_some();
        let primary_label = self.tool_text(if has_archive {
            "sidebar_current_archive"
        } else {
            "sidebar_home"
        });
        let primary_accessible_label = self.tool_text(if has_archive {
            "current_archive"
        } else {
            "home"
        });
        let heading = |text: &'static str| {
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .px_2()
                .pt_2()
                .pb_1()
                .text_size(px(11.))
                .text_color(p.fg3)
                .child(text)
        };
        // One row: icon, label and, on the right, a count or "coming soon".
        let mono = cx.theme().mono_font_family.clone();
        let on_recent = self.page == Page::Recent;
        let nav = |icon: Icon,
                   label: &'static str,
                   full_label: &'static str,
                   count: Option<String>,
                   state: Nav| {
            let (fg, icon_fg) = match state {
                Nav::Current => (p.accent, p.accent),
                Nav::Live => (p.fg, p.fg2),
            };
            h_flex()
                .gap_2p5()
                .px_2()
                .h(px(32.))
                .rounded(px(8.))
                .text_color(fg)
                .when(state == Nav::Current, |d| d.bg(p.accent_soft))
                .child(icon.size_4().text_color(icon_fg))
                .child(
                    div()
                        .id(label)
                        .test_support()
                        .aria_label(full_label)
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(label),
                )
                .when_some(count, |d, n| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.fg3)
                            .font_family(mono.clone())
                            .child(n),
                    )
                })
        };
        v_flex()
            .id("sidebar")
            .test_support()
            .w(px(168.))
            .flex_none()
            .p_2()
            .gap_0p5()
            .bg(p.panel)
            .border_r_1()
            .border_color(p.line)
            .child(heading(self.tool_text("sidebar_locations")))
            .child(
                nav(
                    if has_archive {
                        Icon::new(IconName::Inbox)
                    } else {
                        Icon::new(gpui_kit::assets::IconName::House)
                    },
                    primary_label,
                    primary_accessible_label,
                    None,
                    if self.page == Page::Archive {
                        Nav::Current
                    } else {
                        Nav::Live
                    },
                )
                .id("nav-current")
                .aria_label(primary_accessible_label)
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.show_page(Page::Archive, cx)))
                .test_support(),
            )
            // A page of its own on the right, not a list squeezed into the menu.
            .child(
                nav(
                    Icon::new(gpui_kit::assets::IconName::Clock),
                    self.tool_text("sidebar_recent"),
                    self.tool_text("welcome_recent"),
                    Some(self.settings.recent.len().to_string()),
                    if on_recent { Nav::Current } else { Nav::Live },
                )
                .id("nav-recent")
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.show_page(Page::Recent, cx))),
            )
            .child(
                nav(
                    Icon::new(IconName::Star),
                    self.tool_text("sidebar_favorites"),
                    self.tool_text("favorites"),
                    None,
                    if self.page == Page::Favorites {
                        Nav::Current
                    } else {
                        Nav::Live
                    },
                )
                .id("nav-favorites")
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.show_page(Page::Favorites, cx))),
            )
            .child(heading(self.tool_text("sidebar_quick_actions")))
            .child(
                nav(
                    Icon::new(gpui_kit::assets::IconName::ArrowLeftRight),
                    self.tool_text("sidebar_convert"),
                    self.tool_text("convert"),
                    None,
                    Nav::Live,
                )
                .id("nav-convert")
                .cursor_pointer()
                .on_click(
                    cx.listener(|this, _, window, cx| this.open_transform(false, window, cx)),
                ),
            )
            .child(
                nav(
                    Icon::new(gpui_kit::assets::IconName::Wrench),
                    self.tool_text("sidebar_repair"),
                    self.tool_text("repair"),
                    None,
                    Nav::Live,
                )
                .id("nav-repair")
                .cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| this.open_transform(true, window, cx))),
            )
            .child(
                nav(
                    Icon::new(gpui_kit::assets::IconName::KeyRound),
                    self.tool_text("sidebar_passwords"),
                    self.tool_text("passwords"),
                    None,
                    if self.page == Page::Passwords {
                        Nav::Current
                    } else {
                        Nav::Live
                    },
                )
                .id("nav-passwords")
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.show_page(Page::Passwords, cx))),
            )
            .child(
                nav(
                    Icon::new(gpui_kit::assets::IconName::ListChecks),
                    self.tool_text("sidebar_history"),
                    self.tool_text("history"),
                    None,
                    if self.page == Page::History {
                        Nav::Current
                    } else {
                        Nav::Live
                    },
                )
                .child(self.history_badges_view(cx))
                .id("nav-history")
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.show_page(Page::History, cx))),
            )
    }

    fn render_folder_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let Some(a) = self.current() else {
            return div().into_any_element();
        };
        let dirs = a.tree.directories();
        let cwd = a.cwd.clone();
        v_flex()
            .id("folder-tree")
            .w(px(184.))
            .flex_none()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .gap_0p5()
            .bg(p.panel)
            .border_r_1()
            .border_color(p.line)
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .text_size(px(11.))
                    .text_color(p.fg3)
                    .child(self.tool_text("toolbar_tree")),
            )
            .child(
                h_flex()
                    .id("tree-root")
                    .h(px(28.))
                    .px_2()
                    .gap_1p5()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(if cwd.is_empty() { p.accent } else { p.fg })
                    .when(cwd.is_empty(), |d| d.bg(p.accent_soft))
                    .when(!cwd.is_empty(), |d| d.hover(|d| d.bg(p.hover)))
                    .child(Icon::new(IconName::FolderOpen).size_3())
                    .child(self.tool_text("tree_root"))
                    .on_click(cx.listener(|this, _, _, cx| this.navigate("", cx))),
            )
            .children(dirs.into_iter().take(400).enumerate().map(|(ix, dir)| {
                let depth = dir.matches('/').count() + 1;
                let name = dir.rsplit('/').next().unwrap_or(&dir).to_string();
                let active = cwd == dir;
                let indent = px((8 + depth.min(6) * 12) as f32);
                h_flex()
                    .id(("tree-dir", ix))
                    .h(px(26.))
                    .pl(indent)
                    .pr_2()
                    .gap_1p5()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(if active { p.accent } else { p.fg2 })
                    .when(active, |d| d.bg(p.accent_soft))
                    .when(!active, |d| d.hover(|d| d.bg(p.hover)))
                    .child(Icon::new(IconName::Folder).size_3())
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(name),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(&dir, cx)))
            }))
            .into_any_element()
    }

    fn render_breadcrumbs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let Some(a) = self.current() else {
            return div().into_any_element();
        };
        let crumbs = a.tree.breadcrumbs(&a.cwd);
        let archive_name = a
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        h_flex()
            .id("breadcrumbs")
            .h(px(36.))
            .px_3()
            .gap_1()
            .items_center()
            .flex_none()
            .border_b_1()
            .border_color(p.line)
            .text_color(p.fg2)
            .child(
                Button::new("up")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowUp)
                    .tooltip(self.tool_text("go_up"))
                    .accessibility_label(self.tool_text("go_up"))
                    .disabled(a.cwd.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.go_up_or_out(cx))),
            )
            .children(
                crumbs
                    .into_iter()
                    .enumerate()
                    .flat_map(|(ix, (label, path))| {
                        let last = path == a.cwd;
                        let text = if ix == 0 { archive_name.clone() } else { label };
                        let crumb = div()
                            .id(("crumb", ix))
                            .px_1()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|d| d.bg(p.hover))
                            .when(last, |d| d.text_color(p.fg))
                            .child(text)
                            .on_click(cx.listener(move |this, _, _, cx| this.navigate(&path, cx)))
                            .into_any_element();
                        let sep = (ix > 0).then(|| {
                            Icon::new(IconName::ChevronRight)
                                .size_3()
                                .text_color(p.fg3)
                                .into_any_element()
                        });
                        sep.into_iter().chain(Some(crumb))
                    }),
            )
            .into_any_element()
    }

    fn render_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let Some(a) = self.current() else {
            return div().into_any_element();
        };
        let kv = |label: &str, value: String| {
            h_flex()
                .justify_between()
                .gap_3()
                .child(div().text_color(p.fg3).child(label.to_string()))
                .child(
                    div()
                        .text_right()
                        .text_size(px(12.))
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(value),
                )
        };
        let picked = self.table.read(cx).delegate().marked();
        if picked.len() > 1 {
            return v_flex()
                .gap_1()
                .child(
                    div().text_size(px(14.)).child(
                        self.tool_text("selection_count")
                            .replace("{count}", &picked.len().to_string()),
                    ),
                )
                .child(
                    div()
                        .text_color(p.fg3)
                        .child(self.tool_text("selection_extract_hint")),
                )
                .into_any_element();
        }
        match self.selected_row() {
            Some(row) => {
                let kind = match row.kind {
                    RowKind::Dir => self.tool_text("entry_folder").to_string(),
                    RowKind::File => rz_app::preview::type_name(&row.name),
                    RowKind::Link => self.tool_text("entry_link").to_string(),
                };
                let picture = self
                    .preview
                    .as_ref()
                    .filter(|pv| pv.archive == a.path && pv.path == row.path)
                    .and_then(|pv| pv.image.clone());
                let text_preview = self
                    .preview
                    .as_ref()
                    .filter(|pv| pv.archive == a.path && pv.path == row.path)
                    .and_then(|pv| pv.text.clone());
                let pdf_status = self
                    .pdf_preview_status
                    .as_ref()
                    .filter(|(archive, path, _)| archive == &a.path && path == &row.path)
                    .map(|(_, _, status)| *status);
                let audio_preview = self
                    .preview
                    .as_ref()
                    .filter(|pv| pv.archive == a.path && pv.path == row.path)
                    .and_then(|pv| pv.audio.clone());
                let audio_status = self
                    .audio_preview_status
                    .as_ref()
                    .filter(|(archive, path, _)| archive == &a.path && path == &row.path)
                    .map(|(_, _, status)| *status);
                let video_status = self
                    .video_preview_status
                    .as_ref()
                    .filter(|(archive, path, _)| archive == &a.path && path == &row.path)
                    .map(|(_, _, status)| *status);
                let audio_is_playing = self
                    .audio_playing
                    .as_ref()
                    .is_some_and(|playing| playing.archive == a.path && playing.path == row.path);
                let audio_state = self.audio_progress.as_ref().and_then(|(k, e, t, paused)| {
                    (k.archive == a.path && k.path == row.path).then_some((*e, *t, *paused))
                });
                let pdf_pages = self
                    .preview
                    .as_ref()
                    .filter(|pv| {
                        pv.archive == a.path && pv.path == row.path && pv.pdf_total_pages > 1
                    })
                    .map(|pv| (pv.pdf_page, pv.pdf_total_pages));
                let can_expand = picture.is_some() || text_preview.is_some();
                let (tile_bg, tile_fg) = crate::rows::badge_colors(&row, cx);
                let fmt_mmss = |d: Duration| -> String {
                    let s = d.as_secs();
                    format!("{:02}:{:02}", s / 60, s % 60)
                };
                v_flex()
                    .gap_4()
                    // The picture itself for images, otherwise a tile in the file type's colour.
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .id("preview")
                                    .h(px(140.))
                                    .w_full()
                                    .rounded(px(12.))
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(tile_bg)
                                    .when(can_expand, |d| {
                                        d.cursor_pointer().on_click(cx.listener(
                                            |this, _, _, cx| {
                                                this.open_quick_preview(cx);
                                            },
                                        ))
                                    })
                                    .when_some(picture, |d, image| {
                                        d.child(img(image).max_w_full().max_h_full())
                                    })
                                    .when_some(text_preview, |d, text| {
                                        d.child(
                                            div()
                                                .id("preview-text-content")
                                                .w_full()
                                                .h_full()
                                                .overflow_y_scroll()
                                                .p_2()
                                                .text_left()
                                                .text_size(px(11.))
                                                .line_height(px(15.))
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_color(p.fg)
                                                .child(text),
                                        )
                                    })
                                    .when_some(pdf_status, |d, status| {
                                        let label = match status {
                                            PdfPreviewStatus::Loading => "detail_pdf_rendering",
                                            PdfPreviewStatus::Unavailable => {
                                                "detail_pdf_unavailable"
                                            }
                                        };
                                        d.child(
                                            div()
                                                .px_3()
                                                .text_size(px(11.))
                                                .text_color(p.fg3)
                                                .text_center()
                                                .child(self.tool_text(label)),
                                        )
                                    })
                                    .when_some(audio_preview, |d, _| {
                                        let (elapsed, total, paused) = audio_state.unwrap_or((
                                            Duration::ZERO,
                                            Duration::ZERO,
                                            false,
                                        ));
                                        let pct = if total.as_millis() > 0 {
                                            (elapsed.as_millis() as f32 * 100.0
                                                / total.as_millis() as f32)
                                                .clamp(0.0, 100.0)
                                        } else {
                                            0.0
                                        };
                                        d.child(
                                            v_flex()
                                                .w_full()
                                                .px_3()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    h_flex()
                                                        .gap_1()
                                                        .child(
                                                            Button::new("audio-toggle")
                                                                .ghost()
                                                                .small()
                                                                .label(self.tool_text(
                                                                    if audio_is_playing {
                                                                        "audio_stop"
                                                                    } else {
                                                                        "audio_play"
                                                                    },
                                                                ))
                                                                .accessibility_label(
                                                                    self.tool_text(
                                                                        if audio_is_playing {
                                                                            "audio_stop"
                                                                        } else {
                                                                            "audio_play"
                                                                        },
                                                                    ),
                                                                )
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        this.toggle_audio_preview(
                                                                            cx,
                                                                        )
                                                                    },
                                                                )),
                                                        )
                                                        .when(audio_is_playing, |row| {
                                                            row.child(
                                                                Button::new("audio-pause")
                                                                    .outline()
                                                                    .small()
                                                                    .label(self.tool_text(
                                                                        if paused {
                                                                            "audio_resume"
                                                                        } else {
                                                                            "audio_pause"
                                                                        },
                                                                    ))
                                                                    .on_click(cx.listener(
                                                                        |this, _, _, cx| {
                                                                            this.toggle_audio_pause(
                                                                                cx,
                                                                            )
                                                                        },
                                                                    )),
                                                            )
                                                        }),
                                                )
                                                .when(audio_is_playing, |box_el| {
                                                    box_el
                                                        .child(
                                                            Progress::new("audio-progress")
                                                                .value(pct),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(11.))
                                                                .font_family(
                                                                    cx.theme()
                                                                        .mono_font_family
                                                                        .clone(),
                                                                )
                                                                .text_color(p.fg2)
                                                                .child(format!(
                                                                    "{} / {}",
                                                                    fmt_mmss(elapsed),
                                                                    fmt_mmss(total)
                                                                )),
                                                        )
                                                }),
                                        )
                                    })
                                    .when_some(audio_status, |d, status| {
                                        let label = match status {
                                            AudioPreviewStatus::Loading => "detail_audio_loading",
                                            AudioPreviewStatus::Unavailable => {
                                                "detail_audio_unavailable"
                                            }
                                        };
                                        d.child(
                                            div()
                                                .px_3()
                                                .text_size(px(11.))
                                                .text_color(p.fg3)
                                                .text_center()
                                                .child(self.tool_text(label)),
                                        )
                                    })
                                    .when_some(video_status, |d, status| {
                                        let label = match status {
                                            VideoPreviewStatus::Loading => "detail_video_rendering",
                                            VideoPreviewStatus::Unavailable => {
                                                "detail_video_unavailable"
                                            }
                                        };
                                        d.child(
                                            div()
                                                .px_3()
                                                .text_size(px(11.))
                                                .text_color(p.fg3)
                                                .text_center()
                                                .child(self.tool_text(label)),
                                        )
                                    })
                                    .when(
                                        self.preview_is_missing(&row) && pdf_status.is_none(),
                                        |d| {
                                            d.child(
                                                div()
                                                    .size(px(56.))
                                                    .rounded(px(14.))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .bg(p.win)
                                                    .text_color(tile_fg)
                                                    .text_size(px(15.))
                                                    .child(rz_app::browse::badge_label(
                                                        &row.name, row.kind,
                                                    )),
                                            )
                                        },
                                    ),
                            )
                            .when(can_expand, |d| {
                                d.child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .when_some(pdf_pages, |bar, (page, total)| {
                                            bar.child(
                                                div().text_size(px(11.)).text_color(p.fg3).child(
                                                    self.tool_text("preview_page")
                                                        .replace("{page}", &page.to_string())
                                                        .replace("{total}", &total.to_string()),
                                                ),
                                            )
                                        })
                                        .child(
                                            Button::new("preview-expand")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Eye)
                                                .label(self.tool_text("preview_expand"))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.open_quick_preview(cx);
                                                })),
                                        ),
                                )
                            }),
                    )
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(row.name.clone()),
                            )
                            .child(div().text_color(p.fg3).child(kind)),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(kv(
                                self.tool_text("detail_original_size"),
                                format_size(row.size),
                            ))
                            // Folders have no packed size of their own.
                            .when_some(
                                row.packed.filter(|_| row.kind != RowKind::Dir),
                                |d, packed| {
                                    d.child(kv(
                                        self.tool_text("detail_packed_size"),
                                        format_size(packed),
                                    ))
                                },
                            )
                            .when_some(
                                compression_ratio(row.size, row.packed)
                                    .filter(|_| row.kind != RowKind::Dir),
                                |d, r| d.child(kv(self.tool_text("detail_saved"), r)),
                            )
                            .when_some(row.method.clone(), |d, method| {
                                d.child(kv(self.tool_text("detail_method"), method))
                            })
                            .when_some(row.crc32, |d, crc| {
                                d.child(kv(self.tool_text("detail_crc32"), format!("{crc:08X}")))
                            })
                            .when_some(row.link_target.clone(), |d, target| {
                                d.child(kv(self.tool_text("detail_link_target"), target))
                            })
                            .when_some(row.modified, |d, t| {
                                d.child(kv(self.tool_text("detail_modified"), crate::local_time(t)))
                            })
                            .when(row.kind == RowKind::Dir, |d| {
                                d.child(kv(
                                    self.tool_text("detail_file_count"),
                                    row.items.to_string(),
                                ))
                            })
                            .when(row.encrypted, |d| {
                                d.child(kv(
                                    self.tool_text("detail_encrypted"),
                                    self.tool_text("common_yes").into(),
                                ))
                            }),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                Button::new("extract-this")
                                    .primary()
                                    .w_full()
                                    .h(px(36.))
                                    .icon(gpui_kit::assets::IconName::ArrowDownToLine)
                                    .label(self.tool_text("detail_extract_item"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.extract(true, window, cx)
                                    })),
                            )
                            .when(row.kind == RowKind::File, |d| {
                                d.child(
                                    Button::new("hash-this")
                                        .outline()
                                        .w_full()
                                        .small()
                                        .icon(Icon::new(gpui_kit::assets::IconName::ShieldCheck))
                                        .label(self.tool_text("action_hash_entry"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.hash_selected_entry(window, cx)
                                        })),
                                )
                            }),
                    )
                    .into_any_element()
            }
            // Nothing picked: describe the archive itself.
            None => v_flex()
                .gap_4()
                .child(
                    div()
                        .h(px(140.))
                        .w_full()
                        .rounded(px(12.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(p.accent_soft)
                        .text_color(p.accent)
                        .child(Icon::new(gpui_kit::assets::IconName::FileArchive).size(px(56.))),
                )
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(px(15.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(
                                    a.path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default(),
                                ),
                        )
                        .child(
                            div().text_color(p.fg3).child(
                                self.tool_text("detail_archive_type")
                                    .replace("{format}", &a.format.to_uppercase()),
                            ),
                        ),
                )
                .child(
                    v_flex()
                        .gap_2()
                        .child(kv(
                            self.tool_text("detail_file_count"),
                            group_digits(a.tree.total_files() as u64),
                        ))
                        .child(kv(
                            self.tool_text("detail_original_size"),
                            format_size(a.tree.total_size()),
                        ))
                        .when_some(a.tree.total_packed(), |d, packed| {
                            d.child(kv(
                                self.tool_text("detail_packed_size"),
                                format_size(packed),
                            ))
                        })
                        .when_some(
                            compression_ratio(a.tree.total_size(), a.tree.total_packed()),
                            |d, r| d.child(kv(self.tool_text("detail_saved"), r)),
                        )
                        .when_some(a.tree.primary_method(), |d, method| {
                            d.child(kv(self.tool_text("detail_method"), method.to_string()))
                        })
                        .when(a.tree.is_solid(), |d| {
                            d.child(kv(
                                self.tool_text("detail_solid"),
                                self.tool_text("common_yes").into(),
                            ))
                        })
                        .when_some(a.tree.comment(), |d, comment| {
                            d.child(
                                v_flex()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_color(p.fg3)
                                            .child(self.tool_text("detail_comment")),
                                    )
                                    .child(
                                        div()
                                            .p_2()
                                            .rounded(px(6.))
                                            .bg(p.panel)
                                            .border_1()
                                            .border_color(p.line)
                                            .text_size(px(11.))
                                            .text_color(p.fg2)
                                            .child(comment.to_string()),
                                    ),
                            )
                        }),
                )
                .child(
                    Button::new("extract-all-side")
                        .primary()
                        .w_full()
                        .h(px(36.))
                        .icon(gpui_kit::assets::IconName::ArrowDownToLine)
                        .label(self.tool_text("detail_extract_all"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.extract(false, window, cx)),
                        ),
                )
                .into_any_element(),
        }
    }

    /// Whether the selected file still needs its type tile, i.e. no picture is ready for it.
    fn preview_is_missing(&self, row: &Row) -> bool {
        if self
            .pdf_preview_status
            .as_ref()
            .is_some_and(|(archive, path, _)| {
                path == &row.path
                    && self
                        .current()
                        .is_some_and(|current| current.path == *archive)
            })
        {
            return false;
        }
        !self.preview.as_ref().is_some_and(|pv| {
            pv.path == row.path && self.current().is_some_and(|a| a.path == pv.archive)
        })
    }

    fn render_tasks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        v_flex()
            .id("tasks")
            .flex_none()
            .max_h(px(220.))
            .p_3()
            .gap_2()
            .border_t_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(
                div()
                    .text_color(p.fg3)
                    .text_size(px(11.))
                    .child(self.tool_text("status_task")),
            )
            .children(
                self.task_view
                    .iter()
                    .rev()
                    .filter(|t| crate::history::is_live(t))
                    .take(4)
                    .map(|t| self.render_task(t, cx)),
            )
    }

    fn render_task(&self, t: &TaskInfo, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let id = t.id;
        let pct = if t.progress.bytes_total > 0 {
            100.0 * t.progress.bytes_done as f32 / t.progress.bytes_total as f32
        } else if t.state == TaskState::Done {
            100.0
        } else {
            0.0
        };
        let detail = match t.state {
            TaskState::Queued => self.tool_text("task_queued").to_string(),
            TaskState::Paused => self.tool_text("task_paused").to_string(),
            TaskState::Running => {
                let mut s = if t.progress.bytes_total == 0 {
                    self.tool_text("processed")
                        .replace("{bytes}", &format_size(t.progress.bytes_done))
                } else {
                    format!(
                        "{} / {}",
                        format_size(t.progress.bytes_done),
                        format_size(t.progress.bytes_total)
                    )
                };
                if t.speed_bps > 0 {
                    s.push_str(&format!(" · {}", format_speed(t.speed_bps)));
                }
                if let Some(eta) = t.eta_secs {
                    s.push_str(&format!(
                        " · {}",
                        crate::text::tr(&self.settings.language, "task_remaining")
                            .replace("{time}", &format_eta(eta, &self.settings.language))
                    ));
                }
                s
            }
            TaskState::Done => self.tool_text("task_done").to_string(),
            TaskState::Cancelled => self.tool_text("task_cancelled").to_string(),
            TaskState::Failed => t.error.as_ref().map_or_else(
                || self.tool_text("task_failed").to_string(),
                |e| crate::text::task_error(&self.settings.language, e),
            ),
        };
        let needs_password = t
            .error
            .as_ref()
            .is_some_and(|e| e.code == ErrorCode::Password)
            && t.state == TaskState::Failed;
        let password_searching = self.password_task_searches.contains_key(&id);
        v_flex()
            .id(("task", id as usize))
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_color(p.fg2)
                            .child(kind_label(t.kind, &self.settings.language)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(t.title.clone()),
                    )
                    .when(needs_password, |d| {
                        d.child(
                            Button::new(("task-pw", id as usize))
                                .primary()
                                .xsmall()
                                .label(self.tool_text("task_enter_password"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.cancel_password_task_search(id);
                                    this.ask_password(PasswordTarget::Task(id), false, window, cx);
                                })),
                        )
                    })
                    .when(password_searching, |d| {
                        d.child(
                            Button::new(("task-password-stop", id as usize))
                                .outline()
                                .xsmall()
                                .label(self.tool_text("task_password_stop"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cancel_password_task_search(id);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(
                        t.summary.as_ref().is_some_and(|s| s.recovery.is_some()),
                        |d| {
                            d.child(
                                Button::new(("recovery-report", id as usize))
                                    .outline()
                                    .xsmall()
                                    .label(self.tool_text("report_button"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.overlay = Some(Overlay::RecoveryReport(id));
                                        cx.notify();
                                    })),
                            )
                        },
                    )
                    .when(
                        t.summary.as_ref().is_some_and(|s| s.comparison.is_some()),
                        |d| {
                            d.child(
                                Button::new(("comparison-report", id as usize))
                                    .outline()
                                    .xsmall()
                                    .label(self.tool_text("compare_view"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.overlay = Some(Overlay::ComparisonReport(id));
                                        cx.notify();
                                    })),
                            )
                        },
                    )
                    .when(!t.state.is_finished(), |d| {
                        d.child(
                            Button::new(("task-pause", id as usize))
                                .ghost()
                                .xsmall()
                                .label(if t.state == TaskState::Paused {
                                    self.tool_text("task_continue")
                                } else {
                                    self.tool_text("task_pause")
                                })
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.toggle_pause(id, cx)),
                                ),
                        )
                        .child(
                            Button::new(("task-cancel", id as usize))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip(self.tool_text("task_cancel"))
                                .accessibility_label(self.tool_text("task_cancel"))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.cancel_task(id, cx)),
                                ),
                        )
                    }),
            )
            .when(!t.state.is_finished(), |d| {
                d.child(
                    Progress::new(("progress", id as usize))
                        .value(pct)
                        .accessibility_label(
                            self.tool_text("task_progress").replace("{task}", &t.title),
                        ),
                )
            })
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(if t.state == TaskState::Failed {
                        p.danger
                    } else {
                        p.fg3
                    })
                    .child(detail),
            )
            .into_any_element()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let left = match (&self.loading, self.current()) {
            (Some(path), _) => div().text_color(p.fg2).child(
                self.tool_text("status_opening").replace(
                    "{name}",
                    &path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                ),
            ),
            // The list of recent archives has its own description, not the open archive's.
            (None, _) if matches!(self.page, Page::Favorites | Page::Passwords) => {
                let n = if self.page == Page::Favorites {
                    self.locations.list.items.len()
                } else {
                    self.tools.labels.len()
                };
                div().text_color(p.fg2).child(format!(
                    "{} · {n}",
                    self.tool_text(if self.page == Page::Favorites {
                        "favorites"
                    } else {
                        "passwords"
                    })
                ))
            }
            (None, _) if self.page == Page::Recent => {
                let total = self.recent.items.len();
                let missing = self.recent.items.iter().filter(|i| !i.exists).count();
                div().text_color(p.fg2).child(if missing > 0 {
                    self.tool_text("status_recent_missing")
                        .replace("{total}", &total.to_string())
                        .replace("{missing}", &missing.to_string())
                } else {
                    self.tool_text("status_recent_count")
                        .replace("{total}", &total.to_string())
                })
            }
            (None, _) if self.page == Page::Folder => {
                let n = self.files.items.len();
                let name = self
                    .folder
                    .as_deref()
                    .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| "/".into());
                div().text_color(p.fg2).child(
                    self.tool_text("status_folder_count")
                        .replace("{name}", &name)
                        .replace("{count}", &n.to_string()),
                )
            }
            (None, Some(a)) => {
                let t = &a.tree;
                let mono = cx.theme().mono_font_family.clone();
                // Packed size as a share of the original: 34% means it shrank to a third.
                let share = t
                    .total_packed()
                    .filter(|_| t.total_size() > 0)
                    .map(|packed| packed as f64 * 100. / t.total_size() as f64);
                h_flex()
                    .gap_4()
                    .text_color(p.fg2)
                    .when_some(a.verified, |d, ok| {
                        d.child(
                            h_flex()
                                .gap_1p5()
                                .text_color(if ok { p.accent } else { p.danger })
                                .child(
                                    if ok {
                                        Icon::new(gpui_kit::assets::IconName::ShieldCheck)
                                    } else {
                                        Icon::new(IconName::CircleX)
                                    }
                                    .size_4(),
                                )
                                .child(if ok {
                                    self.tool_text("status_check_passed")
                                } else {
                                    self.tool_text("status_check_failed")
                                }),
                        )
                    })
                    .child(
                        div().font_family(mono.clone()).child(
                            self.tool_text("status_entry_count")
                                .replace("{count}", &group_digits(t.total_files() as u64)),
                        ),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .child(match t.total_packed() {
                                Some(packed) => format!(
                                    "{} → {}",
                                    format_size(t.total_size()),
                                    format_size(packed)
                                ),
                                None => format_size(t.total_size()),
                            }),
                    )
                    .when_some(share, |d, n| {
                        d.child(
                            div()
                                .px_2()
                                .rounded_full()
                                .bg(p.accent_soft)
                                .text_color(p.accent)
                                .font_family(mono)
                                .child(if n < 10. {
                                    self.tool_text("status_compression_ratio")
                                        .replace("{ratio}", &format!("{n:.1}"))
                                } else {
                                    self.tool_text("status_compression_ratio")
                                        .replace("{ratio}", &format!("{n:.0}"))
                                }),
                        )
                    })
            }
            (None, None) => div()
                .text_color(p.fg3)
                .child(self.tool_text("status_ready")),
        };
        h_flex()
            .id("status")
            .h(px(34.))
            .px_4()
            .gap_4()
            .items_center()
            .flex_none()
            .bg(p.panel)
            .border_t_1()
            .border_color(p.line)
            .text_size(px(12.))
            .child(left.flex_1().overflow_hidden().text_ellipsis())
            .when_some(self.update.clone(), |d, state| match state {
                UpdateState::Available(u) => d.child(
                    Button::new("install-update")
                        .ghost()
                        .small()
                        .icon(IconName::ArrowDown)
                        .text_color(p.accent)
                        .label(
                            self.tool_text("status_new_version")
                                .replace("{version}", &u.version.to_string()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.install_update(cx))),
                ),
                UpdateState::Downloading(u, progress) => d.child(
                    div().text_color(p.fg2).child(
                        self.tool_text("status_downloading")
                            .replace("{version}", &u.version.to_string())
                            .replace("{progress}", &progress.to_string()),
                    ),
                ),
                UpdateState::Installing(u) => d.child(
                    div().text_color(p.fg2).child(
                        self.tool_text("status_installing")
                            .replace("{version}", &u.version.to_string()),
                    ),
                ),
            })
            .when_some(
                self.current().filter(|_| self.page == Page::Archive),
                |d, a| {
                    let encrypted = a.tree.entries().iter().any(|e| e.encrypted);
                    let method = a.tree.primary_method().map(str::to_string);
                    let solid = a.tree.is_solid();
                    d.child(
                        h_flex()
                            .gap_1p5()
                            .text_color(p.fg3)
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(a.format.to_uppercase())
                            .when_some(method, |d, m| d.child("·").child(m))
                            .when(solid, |d| {
                                d.child("·").child(self.tool_text("detail_solid"))
                            })
                            .when(encrypted, |d| {
                                d.child("·")
                                    .child(Icon::new(gpui_kit::assets::IconName::Lock).size_3())
                                    .child(self.tool_text("encrypted_badge"))
                            }),
                    )
                },
            )
    }

    fn render_overlay(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette(cx);
        // Every dialog is built with `dialog::Dialog`: heading, content, button strip.
        let card = match self.overlay.as_ref()? {
            Overlay::Transform(f) => self.transform_card(f, cx),
            Overlay::PasswordEdit(f) => self.password_edit_card(f, cx),
            Overlay::PasswordDelete(label) => self.password_delete_card(label, cx),
            Overlay::VaultTransfer(f) => self.vault_transfer_card(f, cx),
            Overlay::PasswordSync(f) => self.password_sync_card(f, cx),
            Overlay::RecoveryReport(id) => self.recovery_card(*id, cx),
            Overlay::ComparisonReport(id) => self.compare_card(*id, cx),
            Overlay::Password(prompt) => self.password_card(prompt, cx),
            Overlay::Compress(form) => self.compress_card(form, cx),
            Overlay::DuplicatePrompt {
                job,
                groups,
                scan_incomplete,
            } => self.duplicate_prompt_card(job, groups, *scan_incomplete, cx),
            Overlay::ConfirmDeleteSources { job, sources } => {
                self.confirm_delete_sources_card(job, sources, cx)
            }
            Overlay::Settings => self.settings_card(cx),
            Overlay::About => self.about_card(cx),
            Overlay::QuickPreview => self.quick_preview_card(cx),
            Overlay::Privacy => self.privacy_card(cx),
            Overlay::ConfirmDelete(paths) => self.delete_card(paths, cx),
            Overlay::Rename(prompt) => self.rename_card(prompt, cx),
            Overlay::ConfirmTrash(path) => self.trash_card(path, cx),
            Overlay::ArchiveInput(prompt) => self.archive_input_card(prompt, cx),
            Overlay::HashVerify(prompt) => self.hash_verify_card(prompt, cx),
        };
        let card_width = match self.overlay.as_ref()? {
            Overlay::QuickPreview => 720.,
            Overlay::Settings | Overlay::ComparisonReport(_) => 640.,
            Overlay::Compress(_) | Overlay::HashVerify(_) | Overlay::PasswordSync(_) => 540.,
            _ => 440.,
        };
        // A tall dialog (settings on a small window) scrolls its content, not the frame.
        let max_height = window.viewport_size().height - px(48.);
        Some(
            div()
                .id("overlay")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.35))
                .occlude()
                .child(
                    v_flex()
                        .w(px(card_width))
                        .when(matches!(self.overlay, Some(Overlay::Settings)), |d| {
                            d.h(px(480.))
                        })
                        .max_w_full()
                        .max_h(max_height)
                        .rounded(px(12.))
                        .overflow_hidden()
                        .bg(p.win)
                        .border_1()
                        .border_color(p.line)
                        .shadow_lg()
                        .child(card),
                )
                .into_any_element(),
        )
    }

    fn password_card(&self, prompt: &PasswordPrompt, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(gpui_kit::assets::IconName::Lock),
            title: self.tool_text("password_dialog_title").into(),
            lead: Some(self.tool_text("password_dialog_lead").into()),
            body: Some(
                v_flex()
                    .gap_2()
                    .when(prompt.wrong, |d| {
                        d.child(
                            div()
                                .text_color(p.danger)
                                .child(self.tool_text("password_wrong")),
                        )
                    })
                    .child(
                        Input::new(&prompt.input)
                            .mask_toggle()
                            .aria_label(self.tool_text("password_placeholder")),
                    )
                    .into_any_element(),
            ),
            buttons: vec![
                Button::new("pw-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
                Button::new("pw-ok")
                    .primary()
                    .icon(IconName::Check)
                    .label(self.tool_text("button_confirm"))
                    .on_click(cx.listener(|this, _, window, cx| this.submit_password(window, cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    fn delete_card(&self, paths: &[String], cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let kind_of = |path: &str| {
            self.current()
                .and_then(|a| a.tree.find(path))
                .map(|r| r.kind)
        };
        // What is being deleted, in words, and the names under it.
        let title = match paths {
            [one] if kind_of(one) == Some(RowKind::Dir) => {
                self.tool_text("delete_archive_folder").to_string()
            }
            [_] => self.tool_text("delete_archive_file").to_string(),
            many => self
                .tool_text("delete_archive_many")
                .replace("{count}", &many.len().to_string()),
        };
        let shown = paths.iter().take(3).map(|path| {
            div()
                .overflow_hidden()
                .text_ellipsis()
                .child(path.rsplit('/').next().unwrap_or(path).to_string())
        });
        let more = paths.len().saturating_sub(3);
        let names = v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(p.panel)
            .border_1()
            .border_color(p.line)
            .text_size(px(13.))
            .text_color(p.fg)
            .children(shown)
            .when(more > 0, |d| {
                d.child(
                    div().text_color(p.fg3).child(
                        self.tool_text("delete_archive_more")
                            .replace("{count}", &more.to_string()),
                    ),
                )
            });
        let note = div()
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(p.fg3)
            .child(self.tool_text("delete_archive_safe"));
        Dialog {
            tone: Tone::Danger,
            icon: Icon::new(gpui_kit::assets::IconName::Trash),
            title,
            lead: Some(self.tool_text("delete_archive_lead").into()),
            body: Some(v_flex().gap_3().child(names).child(note).into_any_element()),
            buttons: vec![
                Button::new("delete-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
                Button::new("delete-ok")
                    .danger()
                    .bg(p.danger)
                    .text_color(hsla(0., 0., 1., 1.))
                    .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                    .label(self.tool_text("delete"))
                    .on_click(cx.listener(|this, _, _, cx| this.confirm_delete(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    fn settings_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let s = &self.settings;
        let segment = |id: &'static str, label: &'static str, on: bool| {
            let b = Button::new(id).label(label).small();
            if on { b.primary() } else { b.outline() }
        };
        let group = |title: &'static str, body: AnyElement| {
            v_flex()
                .gap_1()
                .child(div().text_color(p.fg3).text_size(px(12.)).child(title))
                .child(body)
        };
        // One switch per row, with a line that says what turning it on does.
        let toggle = |id: &'static str,
                      row_id: &'static str,
                      title: &'static str,
                      hint: &'static str,
                      on: bool,
                      set: fn(&mut Settings, bool),
                      cx: &mut Context<Self>| {
            h_flex()
                .id(row_id)
                .test_support()
                .gap_3()
                .items_center()
                .child(
                    v_flex()
                        .flex_1()
                        .child(div().child(title))
                        .child(div().text_size(px(12.)).text_color(p.fg3).child(hint)),
                )
                .child(
                    Switch::new(id)
                        .checked(on)
                        .accessibility_label(title)
                        .on_change(cx.listener(move |this, value: &bool, _, cx| {
                            this.change_settings(|settings| set(settings, *value), cx);
                            cx.stop_propagation();
                        })),
                )
        };
        let (theme, conflict) = (s.theme, s.on_conflict);
        let body = h_flex()
            .items_start()
            .h_full()
            .min_h_0()
            .child(
                v_flex()
                    .w(px(140.))
                    .h_full()
                    .flex_none()
                    .gap_1()
                    .p_2()
                    .bg(p.panel)
                    .border_r_1()
                    .border_color(p.line)
                    .children(
                        [
                            (
                                "settings-section-appearance",
                                "settings_section_general",
                                Icon::new(IconName::Settings),
                            ),
                            (
                                "settings-section-archive",
                                "settings_section_archive",
                                Icon::new(gpui_kit::assets::IconName::FileArchive),
                            ),
                            (
                                "settings-section-privacy",
                                "settings_section_privacy",
                                Icon::new(gpui_kit::assets::IconName::ShieldCheck),
                            ),
                            (
                                "settings-section-updates",
                                "settings_section_updates",
                                Icon::new(gpui_kit::assets::IconName::ArrowDownToLine),
                            ),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(index, (id, key, icon))| {
                            Button::new(id)
                                .ghost()
                                .small()
                                .icon(icon)
                                .label(self.tool_text(key))
                                .when(self.settings_section == index as u8, |button| {
                                    button.bg(p.accent_soft).text_color(p.accent)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.settings_section = index as u8;
                                    cx.notify();
                                }))
                        }),
                    ),
            )
            .child(
                div()
                    .id("settings-content")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .overflow_y_scroll()
                    .p_4()
                    .child(
                        v_flex()
                            .gap_4()
                            .when(self.settings_section == 0, |body| {
                                body.child(group(
                                    self.tool_text("language"),
                                    h_flex()
                                        .child(self.language_picker(
                                            cx,
                                            "language-picker-settings",
                                            true,
                                        ))
                                        .into_any_element(),
                                ))
                                .child(group(
                                    self.tool_text("settings_appearance"),
                                    h_flex()
                                        .gap_1()
                                        .children(
                                            [
                                                (
                                                    "theme-system",
                                                    self.tool_text("theme_system"),
                                                    Theme::System,
                                                ),
                                                (
                                                    "theme-light",
                                                    self.tool_text("theme_light"),
                                                    Theme::Light,
                                                ),
                                                (
                                                    "theme-dark",
                                                    self.tool_text("theme_dark"),
                                                    Theme::Dark,
                                                ),
                                            ]
                                            .map(
                                                |(id, label, t)| {
                                                    segment(id, label, theme == t).on_click(
                                                        cx.listener(move |this, _, window, cx| {
                                                            this.set_theme(t, window, cx)
                                                        }),
                                                    )
                                                },
                                            ),
                                        )
                                        .into_any_element(),
                                ))
                                .child(group(
                                    self.tool_text("settings_accent"),
                                    h_flex()
                                        .gap_2()
                                        .children(
                                            brand::accents(p.win.l < 0.5, &s.language)
                                                .into_iter()
                                                .enumerate()
                                                .map(|(ix, (id, label, colour))| {
                                                    let on = s.accent == id;
                                                    Button::new(("accent", ix))
                                                        .ghost()
                                                        .xsmall()
                                                        .w(px(28.))
                                                        .h(px(28.))
                                                        .rounded_full()
                                                        .border_2()
                                                        .border_color(if on { p.fg } else { p.win })
                                                        .bg(colour)
                                                        .accessibility_label(label)
                                                        .toggled(on)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.set_accent(id, cx);
                                                            },
                                                        ))
                                                })
                                                .collect::<Vec<_>>(),
                                        )
                                        .into_any_element(),
                                ))
                            })
                            .when(self.settings_section == 1, |body| {
                                body.child(group(
                                    self.tool_text("settings_conflict"),
                                    h_flex()
                                        .gap_1()
                                        .children(
                                            [
                                                (
                                                    "conflict-rename",
                                                    "settings_keep_both",
                                                    OnConflict::Rename,
                                                ),
                                                (
                                                    "conflict-skip",
                                                    "settings_skip",
                                                    OnConflict::Skip,
                                                ),
                                                (
                                                    "conflict-replace",
                                                    "settings_replace",
                                                    OnConflict::Replace,
                                                ),
                                            ]
                                            .map(
                                                |(id, key, c)| {
                                                    segment(id, self.tool_text(key), conflict == c)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.change_settings(
                                                                    |s| s.on_conflict = c,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            ),
                                        )
                                        .into_any_element(),
                                ))
                                .child(group(
                                    self.tool_text("settings_filename_encoding"),
                                    v_flex()
                                        .gap_2()
                                        .items_start()
                                        .child(div().text_size(px(12.)).text_color(p.fg3).child(
                                            self.tool_text("settings_filename_encoding_hint"),
                                        ))
                                        .child(self.filename_encoding_picker(cx))
                                        .into_any_element(),
                                ))
                                .child(
                                    v_flex()
                                        .gap_3()
                                        .child(
                                            toggle(
                                                "set-smart",
                                                "row-smart",
                                                self.tool_text("settings_smart_extract"),
                                                self.tool_text("settings_smart_extract_hint"),
                                                s.smart_extract,
                                                |settings, value| settings.smart_extract = value,
                                                cx,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.change_settings(
                                                        |s| s.smart_extract = !s.smart_extract,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                        .child(
                                            toggle(
                                                "set-open-after-extract",
                                                "row-open-after-extract",
                                                self.tool_text("open_after_extract"),
                                                self.tool_text("open_after_extract_hint"),
                                                s.open_folder_when_done,
                                                |settings, value| {
                                                    settings.open_folder_when_done = value
                                                },
                                                cx,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.change_settings(
                                                        |s| {
                                                            s.open_folder_when_done =
                                                                !s.open_folder_when_done
                                                        },
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                        .child(
                                            toggle(
                                                "set-task-notifications",
                                                "row-task-notifications",
                                                self.tool_text("task_notifications"),
                                                self.tool_text("task_notifications_hint"),
                                                s.task_notifications,
                                                |settings, value| {
                                                    settings.task_notifications = value
                                                },
                                                cx,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.change_settings(
                                                        |s| {
                                                            s.task_notifications =
                                                                !s.task_notifications
                                                        },
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                        .child(
                                            toggle(
                                                "set-scan-duplicates",
                                                "row-scan-duplicates",
                                                self.tool_text("settings_scan_duplicates"),
                                                self.tool_text("settings_scan_duplicates_hint"),
                                                s.scan_duplicates,
                                                |settings, value| settings.scan_duplicates = value,
                                                cx,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.change_settings(
                                                        |s| s.scan_duplicates = !s.scan_duplicates,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        ),
                                )
                                .child(group(
                                    self.tool_text("settings_default_format"),
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(
                                            [
                                                ("set-fmt-zip", "zip"),
                                                ("set-fmt-7z", "7z"),
                                                ("set-fmt-tar", "tar"),
                                                ("set-fmt-tar-zst", "tar.zst"),
                                                ("set-fmt-tar-xz", "tar.xz"),
                                                ("set-fmt-tar-gz", "tar.gz"),
                                                ("set-fmt-tar-bz2", "tar.bz2"),
                                                ("set-fmt-tar-lz4", "tar.lz4"),
                                            ]
                                            .map(
                                                |(id, ext)| {
                                                    segment(id, ext, s.default_format == ext)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.change_settings(
                                                                    |s| {
                                                                        s.default_format =
                                                                            ext.into()
                                                                    },
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            ),
                                        )
                                        .into_any_element(),
                                ))
                                .child(group(
                                    self.tool_text("settings_default_level"),
                                    h_flex()
                                        .gap_1()
                                        .children(
                                            [
                                                ("set-lvl-0", "0", 0u32),
                                                ("set-lvl-1", "1", 1),
                                                ("set-lvl-3", "3", 3),
                                                ("set-lvl-6", "6", 6),
                                                ("set-lvl-9", "9", 9),
                                            ]
                                            .map(
                                                |(id, label, level)| {
                                                    segment(id, label, s.default_level == level)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.change_settings(
                                                                    |s| s.default_level = level,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            ),
                                        )
                                        .into_any_element(),
                                ))
                                .child(group(
                                    self.tool_text("settings_threads"),
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(
                                            [
                                                (
                                                    "set-thr-0",
                                                    self.tool_text("settings_threads_auto"),
                                                    0usize,
                                                ),
                                                ("set-thr-1", "1", 1),
                                                ("set-thr-2", "2", 2),
                                                ("set-thr-4", "4", 4),
                                                ("set-thr-8", "8", 8),
                                                ("set-thr-16", "16", 16),
                                            ]
                                            .map(
                                                |(id, label, threads)| {
                                                    segment(id, label, s.threads == threads)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.change_settings(
                                                                    |s| s.threads = threads,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            ),
                                        )
                                        .into_any_element(),
                                ))
                                .child(group(
                                    self.tool_text("settings_symlinks"),
                                    h_flex()
                                        .gap_1()
                                        .children(
                                            [
                                                (
                                                    "set-sym-skip",
                                                    "settings_symlinks_skip",
                                                    SymlinkSetting::Skip,
                                                ),
                                                (
                                                    "set-sym-preserve",
                                                    "settings_symlinks_preserve",
                                                    SymlinkSetting::Preserve,
                                                ),
                                                (
                                                    "set-sym-follow",
                                                    "settings_symlinks_follow",
                                                    SymlinkSetting::Follow,
                                                ),
                                            ]
                                            .map(
                                                |(id, key, policy)| {
                                                    segment(
                                                        id,
                                                        self.tool_text(key),
                                                        s.symlink_policy == policy,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.change_settings(
                                                            |s| s.symlink_policy = policy,
                                                            cx,
                                                        );
                                                    }))
                                                },
                                            ),
                                        )
                                        .into_any_element(),
                                ))
                            })
                            .when(self.settings_section == 2, |body| {
                                body.child(
                                    v_flex()
                                        .gap_3()
                                        .child(
                                            toggle(
                                                "set-passwords",
                                                "row-passwords",
                                                self.tool_text("settings_remember_passwords"),
                                                self.tool_text("settings_remember_passwords_hint"),
                                                s.remember_passwords,
                                                |settings, value| {
                                                    settings.remember_passwords = value
                                                },
                                                cx,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.change_settings(
                                                        |s| {
                                                            s.remember_passwords =
                                                                !s.remember_passwords
                                                        },
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .flex_wrap()
                                                .when(s.remember_passwords, |d| {
                                                    d.child(
                                                        Button::new("forget-passwords")
                                                            .outline()
                                                            .small()
                                                            .label(self.tool_text(
                                                                "settings_forget_passwords",
                                                            ))
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.forget_all_passwords(cx);
                                                                },
                                                            )),
                                                    )
                                                })
                                                .child(
                                                    Button::new("settings-password-sync")
                                                        .outline()
                                                        .small()
                                                        .icon(IconName::Globe)
                                                        .label(
                                                            self.tool_text(
                                                                "settings_password_sync",
                                                            ),
                                                        )
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.open_password_sync_settings(
                                                                    window, cx,
                                                                );
                                                            },
                                                        )),
                                                ),
                                        )
                                        .child(
                                            toggle(
                                                "set-stats",
                                                "row-stats",
                                                self.tool_text("settings_install_stats"),
                                                self.tool_text("settings_install_stats_hint"),
                                                s.send_install_stats,
                                                |settings, value| {
                                                    settings.send_install_stats = value
                                                },
                                                cx,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.change_settings(
                                                        |s| {
                                                            s.send_install_stats =
                                                                !s.send_install_stats
                                                        },
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                        // To read what is sent, and to answer the question once more.
                                        .child(
                                            Button::new("show-privacy")
                                                .ghost()
                                                .small()
                                                .icon(Icon::new(
                                                    gpui_kit::assets::IconName::ShieldCheck,
                                                ))
                                                .label(
                                                    self.tool_text("settings_show_stats_privacy"),
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.show_privacy_notice(cx);
                                                })),
                                        ),
                                )
                                .child(group(
                                    self.tool_text("settings_bomb_limits"),
                                    v_flex()
                                        .gap_2()
                                        .child(
                                            h_flex()
                                                .justify_between()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(p.fg2)
                                                        .child(
                                                            self.tool_text("settings_max_ratio"),
                                                        ),
                                                )
                                                .child(
                                                    h_flex().gap_1().children(
                                                        [
                                                            ("bomb-r-500", "500x", 500u64),
                                                            ("bomb-r-1000", "1000x", 1000),
                                                            ("bomb-r-2000", "2000x", 2000),
                                                            ("bomb-r-5000", "5000x", 5000),
                                                        ]
                                                        .map(|(id, label, v)| {
                                                            segment(id, label, s.max_ratio == v)
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.change_settings(
                                                                            |s| s.max_ratio = v,
                                                                            cx,
                                                                        );
                                                                    },
                                                                ))
                                                        }),
                                                    ),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .justify_between()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(p.fg2)
                                                        .child(
                                                            self.tool_text("settings_ratio_above"),
                                                        ),
                                                )
                                                .child(
                                                    h_flex().gap_1().children(
                                                        [
                                                            ("bomb-a-64", "64 MiB", 64u64),
                                                            ("bomb-a-256", "256 MiB", 256),
                                                            ("bomb-a-512", "512 MiB", 512),
                                                            ("bomb-a-1024", "1 GiB", 1024),
                                                        ]
                                                        .map(|(id, label, v)| {
                                                            segment(
                                                                id,
                                                                label,
                                                                s.ratio_check_above_mb == v,
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.change_settings(
                                                                        |s| {
                                                                            s.ratio_check_above_mb =
                                                                                v
                                                                        },
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                        }),
                                                    ),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .justify_between()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(p.fg2)
                                                        .child(
                                                            self.tool_text("settings_max_total"),
                                                        ),
                                                )
                                                .child(
                                                    h_flex().gap_1().children(
                                                        [
                                                            ("bomb-t-16", "16 GiB", 16u64),
                                                            ("bomb-t-64", "64 GiB", 64),
                                                            ("bomb-t-256", "256 GiB", 256),
                                                            ("bomb-t-1024", "1 TiB", 1024),
                                                        ]
                                                        .map(|(id, label, v)| {
                                                            segment(id, label, s.max_total_gb == v)
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.change_settings(
                                                                            |s| s.max_total_gb = v,
                                                                            cx,
                                                                        );
                                                                    },
                                                                ))
                                                        }),
                                                    ),
                                                ),
                                        )
                                        .into_any_element(),
                                ))
                            })
                            .when(self.settings_section == 3, |body| {
                                let version_text = self
                                    .tool_text("settings_current_version")
                                    .replace("{version}", env!("CARGO_PKG_VERSION"));
                                let checking =
                                    matches!(self.manual_update_check, ManualUpdateCheck::Checking);
                                let status_block = match &self.manual_update_check {
                                    ManualUpdateCheck::Idle => None,
                                    ManualUpdateCheck::Checking => Some(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(p.fg2)
                                            .child(self.tool_text("update_checking"))
                                            .into_any_element(),
                                    ),
                                    ManualUpdateCheck::UpToDate => Some(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(p.accent)
                                            .child(self.tool_text("update_up_to_date"))
                                            .into_any_element(),
                                    ),
                                    ManualUpdateCheck::Failed(err) => Some(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(p.danger)
                                            .child(
                                                self.tool_text("update_failed")
                                                    .replace("{error}", err),
                                            )
                                            .into_any_element(),
                                    ),
                                    ManualUpdateCheck::Available(update) => Some(
                                        v_flex()
                                            .gap_2()
                                            .p_3()
                                            .rounded(px(8.))
                                            .bg(p.panel)
                                            .border_1()
                                            .border_color(p.line)
                                            .child(div().text_color(p.accent).child(
                                                self.tool_text("update_available_detail").replace(
                                                    "{version}",
                                                    &update.version.to_string(),
                                                ),
                                            ))
                                            .when(!update.notes.trim().is_empty(), |d| {
                                                d.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(p.fg3)
                                                        .child(self.tool_text("update_notes")),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(p.fg2)
                                                        .child(update.notes.clone()),
                                                )
                                            })
                                            .child(
                                                h_flex().child(
                                                    Button::new("settings-install-update")
                                                        .primary()
                                                        .small()
                                                        .icon(IconName::ArrowDown)
                                                        .label(self.tool_text("update_install_now"))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.install_update(cx);
                                                        })),
                                                ),
                                            )
                                            .into_any_element(),
                                    ),
                                };
                                body.child(
                                    toggle(
                                        "set-updates",
                                        "row-updates",
                                        self.tool_text("settings_check_updates"),
                                        self.tool_text("settings_check_updates_hint"),
                                        s.check_updates,
                                        |settings, value| settings.check_updates = value,
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.change_settings(
                                                |s| s.check_updates = !s.check_updates,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_color(p.fg2)
                                                .child(version_text),
                                        )
                                        .child(
                                            Button::new("check-updates-now")
                                                .outline()
                                                .small()
                                                .icon(IconName::RotateCw)
                                                .label(self.tool_text("update_check_now"))
                                                .disabled(checking)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.check_for_update_now(cx);
                                                })),
                                        ),
                                )
                                .when_some(status_block, |d, block| d.child(block))
                                .child(
                                    h_flex().child(
                                        Button::new("open-about")
                                            .ghost()
                                            .small()
                                            .icon(Icon::new(
                                                gpui_kit::assets::IconName::FileArchive,
                                            ))
                                            .label(self.tool_text("about_button"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.open_about(cx);
                                            })),
                                    ),
                                )
                            }),
                    ),
            );
        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(IconName::Settings),
            title: self.tool_text("settings_title").into(),
            lead: None,
            body: Some(body.into_any_element()),
            buttons: vec![
                Button::new("settings-close")
                    .primary()
                    .icon(IconName::Check)
                    .label(self.tool_text("settings_done"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
            ],
        }
        .render_settings(&p)
    }

    fn privacy_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let again = self.privacy_from_settings;
        // One block of the explanation: what it is about, then the facts.
        let block = |title: &'static str, text: &'static str| {
            v_flex()
                .gap_1()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .bg(p.panel)
                .border_1()
                .border_color(p.line)
                .child(div().text_size(px(12.)).text_color(p.fg3).child(title))
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(p.fg)
                        .child(text),
                )
        };
        let body = v_flex()
            .gap_3()
            .child(block(
                self.tool_text("privacy_sent_title"),
                self.tool_text("privacy_sent_fields"),
            ))
            .child(block(
                self.tool_text("privacy_never_title"),
                self.tool_text("privacy_never_fields"),
            ))
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(p.fg3)
                    .child(self.tool_text("privacy_timing")),
            )
            // Opened again from the settings: say what is chosen now.
            .when(again, |d| {
                d.child(div().text_size(px(13.)).text_color(p.accent).child(
                    if self.settings.send_install_stats {
                        self.tool_text("privacy_choice_joined")
                    } else {
                        self.tool_text("privacy_choice_left")
                    },
                ))
            });
        let mut buttons = Vec::new();
        if again {
            // Reading it again must not force an answer.
            buttons.push(
                Button::new("privacy-back")
                    .outline()
                    .icon(IconName::ArrowLeft)
                    .label(self.tool_text("privacy_return"))
                    .on_click(cx.listener(|this, _, _, cx| this.leave_privacy_notice(cx)))
                    .into_any_element(),
            );
        }
        buttons.push(
            Button::new("privacy-off")
                .outline()
                .icon(IconName::Close)
                .label(self.tool_text("privacy_decline"))
                .on_click(cx.listener(|this, _, _, cx| this.answer_privacy(false, cx)))
                .into_any_element(),
        );
        buttons.push(
            Button::new("privacy-on")
                .primary()
                .icon(IconName::CircleCheck)
                .label(self.tool_text(if again {
                    "privacy_participate"
                } else {
                    "privacy_ok"
                }))
                .on_click(cx.listener(|this, _, _, cx| this.answer_privacy(true, cx)))
                .into_any_element(),
        );
        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(gpui_kit::assets::IconName::ShieldCheck),
            title: self.tool_text("privacy_title").into(),
            lead: Some(self.tool_text("privacy_intro").into()),
            body: Some(body.into_any_element()),
            buttons,
        }
        .render(&p)
    }

    fn duplicate_prompt_card(
        &self,
        _job: &JobSpec,
        groups: &[rz_app::duplicates::DuplicateGroup],
        scan_incomplete: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let (title, lead) = if scan_incomplete {
            (
                self.tool_text("duplicate_scan_limit_title"),
                self.tool_text("duplicate_scan_limit_hint"),
            )
        } else {
            (
                self.tool_text("duplicate_prompt_title"),
                self.tool_text("duplicate_prompt_lead"),
            )
        };
        let rows = groups.iter().take(8).map(|group| {
            let names = group.paths.iter().take(4).map(|path| {
                div()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(duplicate_short_name(path))
            });
            let body = v_flex()
                .gap_1()
                .children(names)
                .when(group.paths.len() > 4, |d| {
                    d.child(
                        div().text_size(px(11.)).text_color(p.fg3).child(
                            self.tool_text("duplicate_file_more")
                                .replace("{count}", &(group.paths.len() - 4).to_string()),
                        ),
                    )
                });
            v_flex()
                .gap_2()
                .p_2()
                .rounded(px(8.))
                .bg(p.panel)
                .border_1()
                .border_color(p.line)
                .child(
                    h_flex()
                        .justify_between()
                        .text_size(px(12.))
                        .text_color(p.fg2)
                        .child(
                            self.tool_text("duplicate_group_files")
                                .replace("{count}", &group.paths.len().to_string()),
                        )
                        .child(format_size(group.size)),
                )
                .child(body)
        });
        let extra_groups = groups.len().saturating_sub(8);
        let body = if scan_incomplete {
            v_flex().into_any_element()
        } else {
            v_flex()
                .gap_2()
                .children(rows)
                .when(extra_groups > 0, |d| {
                    d.child(
                        div().text_size(px(12.)).text_color(p.fg3).child(
                            self.tool_text("duplicate_more")
                                .replace("{count}", &extra_groups.to_string()),
                        ),
                    )
                })
                .into_any_element()
        };
        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(IconName::Search),
            title: title.into(),
            lead: Some(lead.into()),
            body: Some(body),
            buttons: vec![
                Button::new("duplicate-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("duplicate_cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_duplicate_compression(cx)))
                    .into_any_element(),
                Button::new("duplicate-continue")
                    .primary()
                    .icon(IconName::Check)
                    .label(self.tool_text("duplicate_continue"))
                    .on_click(cx.listener(|this, _, _, cx| this.continue_duplicate_compression(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }

    fn compress_card(&self, form: &CompressForm, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let mono = cx.theme().mono_font_family.clone();
        let names: Vec<String> = form
            .sources
            .iter()
            .map(|s| {
                s.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        let segment = |id: &'static str, label: &'static str, on: bool| {
            let b = Button::new(id).label(label).small();
            if on { b.primary() } else { b.outline() }
        };
        let lead = self
            .tool_text("compress_selection")
            .replace("{count}", &names.len().to_string())
            .replace("{names}", &names.join(self.tool_text("list_separator")));
        let single_file_ok = form.sources.len() == 1 && form.sources[0].is_file();
        let can_remove_source = form.sources.len() > 1;
        let estimate_text = form.estimated.map(|(files, bytes)| {
            let factor = match (form.format, form.preset) {
                (Format::Tar, _) => 100u64,
                (_, Preset::Fast) => 75,
                (_, Preset::Smallest) => 45,
                _ => 60,
            };
            let est = bytes.saturating_mul(factor) / 100;
            self.tool_text("compress_estimate")
                .replace("{size}", &format_size(bytes))
                .replace("{files}", &group_digits(files))
                .replace("{est}", &format_size(est))
        });
        let format_button_id = |f: Format| -> &'static str {
            match f {
                Format::Zip => "fmt-zip",
                Format::SevenZ => "fmt-7z",
                Format::Tar => "fmt-tar",
                Format::TarZst => "fmt-tar-zst",
                Format::TarXz => "fmt-tar-xz",
                Format::TarGz => "fmt-tar-gz",
                Format::TarBz2 => "fmt-tar-bz2",
                Format::TarLz4 => "fmt-tar-lz4",
                Format::Gz => "fmt-gz",
                Format::Xz => "fmt-xz",
                Format::Zst => "fmt-zst",
                Format::Bz2 => "fmt-bz2",
                Format::Lz4 => "fmt-lz4",
            }
        };
        let method_choices: Vec<(&'static str, &'static str, CompressionMethodChoice)> =
            match form.format {
                Format::Zip => vec![
                    (
                        "method-auto",
                        self.tool_text("compress_method_auto"),
                        CompressionMethodChoice::Auto,
                    ),
                    ("method-store", "Store", CompressionMethodChoice::Store),
                    (
                        "method-deflate",
                        "Deflate",
                        CompressionMethodChoice::Deflate,
                    ),
                    ("method-bzip2", "BZip2", CompressionMethodChoice::Bzip2),
                    ("method-zstd", "Zstd", CompressionMethodChoice::Zstd),
                ],
                Format::SevenZ => vec![
                    (
                        "method-auto",
                        self.tool_text("compress_method_auto"),
                        CompressionMethodChoice::Auto,
                    ),
                    ("method-store", "Store", CompressionMethodChoice::Store),
                    ("method-lzma2", "LZMA2", CompressionMethodChoice::Lzma2),
                    ("method-zstd", "Zstd", CompressionMethodChoice::Zstd),
                    ("method-bzip2", "BZip2", CompressionMethodChoice::Bzip2),
                    (
                        "method-deflate",
                        "Deflate",
                        CompressionMethodChoice::Deflate,
                    ),
                ],
                _ => Vec::new(),
            };
        let body = v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_color(p.fg3)
                            .text_size(px(12.))
                            .child(self.tool_text("compress_name_label")),
                    )
                    .child(
                        Input::new(&form.name).aria_label(self.tool_text("compress_name_label")),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_color(p.fg3)
                            .text_size(px(12.))
                            .child(self.tool_text("compress_output_dir")),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .px_2()
                            .h(px(34.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(p.line)
                            .bg(p.panel)
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(12.))
                                    .font_family(mono.clone())
                                    .text_color(p.fg2)
                                    .child(form.output_dir.to_string_lossy().into_owned()),
                            )
                            .child(
                                Button::new("compress-change-dir")
                                    .ghost()
                                    .xsmall()
                                    .label(self.tool_text("compress_change_dir"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pick_compress_output_dir(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div().text_color(p.fg3).text_size(px(12.)).child(
                                    self.tool_text("compress_sources_label")
                                        .replace("{count}", &form.sources.len().to_string()),
                                ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("compress-add-files")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Plus)
                                            .label(self.tool_text("compress_add_files"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.compress_add_sources(false, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("compress-add-folder")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Folder)
                                            .label(self.tool_text("compress_add_folder"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.compress_add_sources(true, window, cx);
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_0p5()
                            .max_h(px(96.))
                            .id("compress-sources-list")
                            .overflow_y_scroll()
                            .p_1()
                            .rounded(px(8.))
                            .bg(p.panel)
                            .border_1()
                            .border_color(p.line)
                            .children(names.iter().enumerate().map(|(ix, label)| {
                                h_flex()
                                    .h(px(24.))
                                    .px_1p5()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .text_size(px(12.))
                                            .font_family(mono.clone())
                                            .child(label.clone()),
                                    )
                                    .when(can_remove_source, |row| {
                                        row.child(
                                            Button::new(("compress-rm-src", ix))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Close)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.remove_compress_source(ix, cx);
                                                })),
                                        )
                                    })
                            })),
                    )
                    .when_some(estimate_text, |d, text| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .font_family(mono.clone())
                                .text_color(p.fg3)
                                .child(text),
                        )
                    }),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_color(p.fg3)
                            .text_size(px(12.))
                            .child(self.tool_text("compress_format_label")),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .children(Format::ALL.into_iter().map(|f| {
                                segment(format_button_id(f), f.extension(), form.format == f)
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.set_format(f, cx)),
                                    )
                            }))
                            .when(single_file_ok, |row| {
                                row.children(Format::SINGLE.into_iter().map(|f| {
                                    segment(format_button_id(f), f.extension(), form.format == f)
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.set_format(f, cx)
                                            }),
                                        )
                                }))
                            }),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_color(p.fg3)
                            .text_size(px(12.))
                            .child(self.tool_text("compress_preset_label")),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .children(
                                [
                                    ("preset-fast", "preset_fast", Preset::Fast),
                                    ("preset-balanced", "preset_balanced", Preset::Balanced),
                                    ("preset-smallest", "preset_smallest", Preset::Smallest),
                                ]
                                .into_iter()
                                .map(|(id, key, preset)| {
                                    segment(id, self.tool_text(key), form.preset == preset)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_preset(preset, cx)
                                        }))
                                }),
                            )
                            .when(form.format.supports_volumes(), |row| {
                                row.child(
                                    segment(
                                        "preset-email-share",
                                        self.tool_text("preset_email_share"),
                                        form.preset == Preset::EmailShare,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| this.set_preset(Preset::EmailShare, cx),
                                    )),
                                )
                            })
                            .child(
                                segment(
                                    "preset-portable",
                                    self.tool_text("preset_portable"),
                                    form.preset == Preset::Portable,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| this.set_preset(Preset::Portable, cx),
                                )),
                            ),
                    ),
            )
            .when(form.format.supports_password(), |d| {
                d.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_color(p.fg3)
                                .text_size(px(12.))
                                .child(self.tool_text("compress_password_label")),
                        )
                        .child(
                            Input::new(&form.password)
                                .mask_toggle()
                                .aria_label(self.tool_text("compress_password_label")),
                        ),
                )
            })
            .child(
                h_flex().child(
                    Button::new("compress-toggle-advanced")
                        .ghost()
                        .small()
                        .icon(if form.show_advanced {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .label(self.tool_text("compress_advanced"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(Overlay::Compress(f)) = &mut this.overlay {
                                f.show_advanced = !f.show_advanced;
                            }
                            cx.notify();
                        })),
                ),
            )
            .when(form.show_advanced, |d| {
                d.child(
                    v_flex()
                        .gap_3()
                        .p_3()
                        .rounded(px(8.))
                        .bg(p.panel)
                        .border_1()
                        .border_color(p.line)
                        .when(!method_choices.is_empty(), |box_el| {
                            box_el.child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_color(p.fg3)
                                            .text_size(px(12.))
                                            .child(self.tool_text("compress_method")),
                                    )
                                    .child(h_flex().flex_wrap().gap_1().children(
                                        method_choices.into_iter().map(|(id, label, choice)| {
                                            segment(id, label, form.method == choice).on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(Overlay::Compress(f)) =
                                                        &mut this.overlay
                                                    {
                                                        f.method = choice;
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                        }),
                                    )),
                            )
                        })
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_color(p.fg3)
                                        .text_size(px(12.))
                                        .child(self.tool_text("settings_threads")),
                                )
                                .child(
                                    h_flex().flex_wrap().gap_1().children(
                                        [
                                            (
                                                "cthr-0",
                                                self.tool_text("settings_threads_auto"),
                                                0usize,
                                            ),
                                            ("cthr-1", "1", 1),
                                            ("cthr-2", "2", 2),
                                            ("cthr-4", "4", 4),
                                            ("cthr-8", "8", 8),
                                            ("cthr-16", "16", 16),
                                        ]
                                        .into_iter()
                                        .map(
                                            |(id, label, count)| {
                                                segment(id, label, form.threads == count).on_click(
                                                    cx.listener(move |this, _, _, cx| {
                                                        if let Some(Overlay::Compress(f)) =
                                                            &mut this.overlay
                                                        {
                                                            f.threads = count;
                                                        }
                                                        cx.notify();
                                                    }),
                                                )
                                            },
                                        ),
                                    ),
                                ),
                        )
                        .when(form.format.supports_volumes(), |box_el| {
                            box_el.child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_color(p.fg3)
                                            .text_size(px(12.))
                                            .child(self.tool_text("volume_size")),
                                    )
                                    .child(
                                        Input::new(&form.volume_size)
                                            .aria_label(self.tool_text("volume_size")),
                                    ),
                            )
                        })
                        .when(form.format == Format::SevenZ, |box_el| {
                            box_el
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_color(p.fg3)
                                                        .text_size(px(12.))
                                                        .child(self.tool_text("dict_size")),
                                                )
                                                .child(
                                                    Input::new(&form.dictionary_size)
                                                        .aria_label(self.tool_text("dict_size")),
                                                ),
                                        )
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_color(p.fg3)
                                                        .text_size(px(12.))
                                                        .child(self.tool_text("solid_size")),
                                                )
                                                .child(
                                                    Input::new(&form.solid_block_size)
                                                        .aria_label(self.tool_text("solid_size")),
                                                ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .child(self.tool_text("compress_encrypt_headers")),
                                        )
                                        .child(
                                            Switch::new("compress-encrypt-headers")
                                                .checked(form.encrypt_headers)
                                                .on_change(cx.listener(
                                                    |this, val: &bool, _, cx| {
                                                        if let Some(Overlay::Compress(f)) =
                                                            &mut this.overlay
                                                        {
                                                            f.encrypt_headers = *val;
                                                        }
                                                        cx.notify();
                                                    },
                                                )),
                                        ),
                                )
                        })
                        .when(form.format == Format::Zip, |box_el| {
                            box_el.child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_color(p.fg3)
                                            .text_size(px(12.))
                                            .child(self.tool_text("compress_comment_label")),
                                    )
                                    .child(Input::new(&form.comment)),
                            )
                        })
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_color(p.fg3)
                                        .text_size(px(12.))
                                        .child(self.tool_text("compress_exclude_label")),
                                )
                                .child(Input::new(&form.exclude_patterns)),
                        )
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .child(self.tool_text("compress_skip_duplicates")),
                                )
                                .child(
                                    Switch::new("compress-skip-duplicates")
                                        .checked(!form.scan_duplicates)
                                        .on_change(cx.listener(|this, skip: &bool, _, cx| {
                                            if let Some(Overlay::Compress(f)) = &mut this.overlay {
                                                f.scan_duplicates = !*skip;
                                            }
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .child(self.tool_text("compress_delete_sources")),
                                        )
                                        .child(
                                            Switch::new("compress-delete-sources")
                                                .checked(form.delete_sources_after_verify)
                                                .on_change(cx.listener(
                                                    |this, val: &bool, _, cx| {
                                                        if let Some(Overlay::Compress(f)) =
                                                            &mut this.overlay
                                                        {
                                                            f.delete_sources_after_verify = *val;
                                                        }
                                                        cx.notify();
                                                    },
                                                )),
                                        ),
                                )
                                .when(form.delete_sources_after_verify, |w| {
                                    w.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(p.warn)
                                            .child(self.tool_text("compress_delete_sources_warn")),
                                    )
                                }),
                        ),
                )
            });
        Dialog {
            tone: Tone::Neutral,
            icon: Icon::new(gpui_kit::assets::IconName::FileArchive),
            title: self.tool_text("compress_title").into(),
            lead: Some(lead),
            body: Some(body.into_any_element()),
            buttons: vec![
                Button::new("compress-cancel")
                    .outline()
                    .icon(IconName::Close)
                    .label(self.tool_text("compress_cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx)))
                    .into_any_element(),
                Button::new("compress-go")
                    .primary()
                    .icon(IconName::Check)
                    .label(self.tool_text("compress_start"))
                    .on_click(cx.listener(|this, _, _, cx| this.submit_compress(cx)))
                    .into_any_element(),
            ],
        }
        .render(&p)
    }
}

/// Starts following the system theme; call once per window.
/// The app icon, decoded once. It is drawn at 96 px, so the 256 px image stays sharp
/// on high-density screens.
fn logo() -> Arc<Image> {
    static LOGO: std::sync::OnceLock<Arc<Image>> = std::sync::OnceLock::new();
    LOGO.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../../packaging/icons/hicolor/256.png").to_vec(),
        ))
    })
    .clone()
}

pub fn init_window(window: &mut Window, cx: &mut App) {
    brand::follow_system(window, cx);
}
