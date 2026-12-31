//! The RustZIP desktop application.
//!
//! Everything that is not drawing lives in `rz-app`; this crate only turns that
//! into windows. Colours come from `brand`, never from the views.

pub mod assets;
mod audio_preview;
pub mod brand;
pub mod dialog;
pub mod dialogs_ext;
pub mod history;
mod image_preview;
pub mod launch;
pub mod location_state;
pub mod locations;
pub mod open_requests;
mod pdf_preview;
pub mod recent;
pub mod rows;
pub mod services;
pub mod text;
pub mod tools;
pub mod vault_ui;
mod video_preview;
pub mod view;

use gpui_kit::component::Root;
use gpui_kit::*;
use rz_app::settings::{Settings, config_dir};
use std::path::PathBuf;
use view::MainView;

actions!(
    rustzip,
    [
        Quit,
        OpenArchiveDialog,
        NewArchiveDialog,
        FocusSearch,
        CloseTab,
        ExtractAll,
        OpenSettings,
        OpenFavorites,
        OpenPasswordBook,
        ConvertArchive,
        RepairArchive,
        // The right-click menu of the file list, and select-all.
        RowOpen,
        RowExtractTo,
        RowExtractHere,
        RowExtractNamed,
        RowCopyPath,
        RowAddHere,
        RowMkdir,
        RowMove,
        RowHashEntry,
        RowRename,
        RowDelete,
        EditArchiveComment,
        ChangeArchivePassword,
        ToggleTree,
        OpenQuickPreview,
        SelectAllRows,
        // Right click on the empty part of the list.
        BlankAdd
    ]
);

/// Key bindings and the menu bar. `secondary` is Cmd on macOS and Ctrl elsewhere.
pub fn install_app_actions(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([
        KeyBinding::new("secondary-q", Quit, None),
        KeyBinding::new("secondary-o", OpenArchiveDialog, None),
        KeyBinding::new("secondary-n", NewArchiveDialog, None),
        KeyBinding::new("secondary-f", FocusSearch, None),
        KeyBinding::new("secondary-w", CloseTab, None),
        KeyBinding::new("secondary-e", ExtractAll, None),
        KeyBinding::new("secondary-,", OpenSettings, None),
        KeyBinding::new("secondary-shift-b", OpenFavorites, None),
        KeyBinding::new("secondary-shift-p", OpenPasswordBook, None),
        KeyBinding::new("secondary-shift-c", ConvertArchive, None),
        KeyBinding::new("secondary-shift-r", RepairArchive, None),
        // In the window's own context, so a text box keeps its own select-all.
        KeyBinding::new("secondary-a", SelectAllRows, Some("RustZip")),
        KeyBinding::new("space", OpenQuickPreview, Some("RustZip")),
    ]);
    set_app_language("auto", cx);
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
}

/// Refreshes native application menu labels after a language selection changes.
pub fn set_app_language(language: &str, cx: &mut App) {
    let tr = |key| text::tr(language, key);
    cx.set_menus(vec![
        Menu {
            name: tr("menu_app").into(),
            items: vec![
                MenuItem::action(tr("menu_settings"), OpenSettings),
                MenuItem::separator(),
                MenuItem::action(tr("menu_quit"), Quit),
            ],
            disabled: false,
        },
        Menu {
            name: tr("menu_file").into(),
            items: vec![
                MenuItem::action(tr("menu_open_archive"), OpenArchiveDialog),
                MenuItem::action(tr("menu_new_archive"), NewArchiveDialog),
                MenuItem::separator(),
                MenuItem::action(tr("menu_extract_all"), ExtractAll),
                MenuItem::action(tr("menu_search_archive"), FocusSearch),
                MenuItem::separator(),
                MenuItem::action(tr("menu_close_tab"), CloseTab),
            ],
            disabled: false,
        },
        Menu {
            name: tr("menu_tools").into(),
            items: vec![
                MenuItem::action(tr("favorites"), OpenFavorites),
                MenuItem::action(tr("passwords"), OpenPasswordBook),
                MenuItem::separator(),
                MenuItem::action(tr("convert"), ConvertArchive),
                MenuItem::action(tr("repair"), RepairArchive),
            ],
            disabled: false,
        },
    ]);
}

/// A modification time as the user's clock would show it.
pub fn local_time(unix: i64) -> String {
    use chrono::{Local, Offset, TimeZone};
    let offset = Local
        .timestamp_opt(unix, 0)
        .single()
        .map_or(0, |t| t.offset().fix().local_minus_utc());
    rz_app::browse::format_time_at(unix, offset)
}

/// Where the settings file lives, when the system has a config directory.
pub fn settings_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("settings.json"))
}

/// The running main window, so later requests (a second launch, Finder's "Open With")
/// can be handed to it.
#[derive(Clone)]
struct MainRef {
    window: AnyWindowHandle,
    view: WeakEntity<MainView>,
}

impl Global for MainRef {}

#[derive(Default)]
struct MainWindows(Vec<WeakEntity<MainView>>);
impl Global for MainWindows {}

pub(crate) fn other_windows_busy(current: EntityId, cx: &App) -> bool {
    cx.try_global::<MainWindows>().is_some_and(|windows| {
        windows
            .0
            .iter()
            .filter(|view| view.entity_id() != current)
            .filter_map(WeakEntity::upgrade)
            .any(|view| view.read(cx).has_pending_work())
    })
}

/// Hands a launch action to the window that is already open; false when there is none yet.
pub fn open_in_running_window(paths: Vec<PathBuf>, cx: &mut App) -> bool {
    open_launch_in_running_window(
        &launch::Launch {
            open: paths,
            ..Default::default()
        },
        cx,
    )
}

pub fn open_launch_in_running_window(launch: &launch::Launch, cx: &mut App) -> bool {
    let Some(main) = cx.try_global::<MainRef>().cloned() else {
        return false;
    };
    let _ = main.window.update(cx, |_, window, cx| {
        if let Some(view) = main.view.upgrade() {
            view.update(cx, |m, cx| {
                for p in launch.open.iter().cloned() {
                    m.open_path(p, None, window, cx);
                }
                for p in launch.extract_here.iter().cloned() {
                    m.extract_here(p, cx);
                }
                for p in launch.extract_named.iter().cloned() {
                    m.extract_named_archive(p, cx);
                }
                for p in launch.extract_to.iter().cloned() {
                    m.extract_archive_to(p, window, cx);
                }
                if !launch.compress.is_empty() {
                    // If the compress dialog is already open, merge burst selections into it.
                    if let Some(view::Overlay::Compress(form)) = &mut m.overlay {
                        for p in launch.compress.iter().cloned() {
                            if !form.sources.contains(&p) {
                                form.sources.push(p);
                            }
                        }
                        cx.notify();
                    } else {
                        m.open_compress(launch.compress.clone(), window, cx);
                    }
                }
            });
        }
        window.activate_window();
    });
    true
}

/// Forwards local file opens and Finder actions to the main window.
pub fn listen_for_open_urls(
    app: &Application,
) -> (
    std::sync::mpsc::Sender<launch::Launch>,
    std::sync::mpsc::Receiver<launch::Launch>,
) {
    let (tx, rx) = std::sync::mpsc::channel::<launch::Launch>();
    let url_tx = tx.clone();
    app.on_open_urls(move |urls| {
        let mut request = launch::Launch::default();
        for parsed in urls.iter().filter_map(|url| launch::parse_system_url(url)) {
            request.extend(parsed);
        }
        if !request.is_empty() {
            let _ = url_tx.send(request);
        }
    });
    (tx, rx)
}

/// Dispatches system URL and single-instance IPC actions on the app thread.
///
/// Multi-selection context menu launches on Windows fire one process per selected item
/// within tens of milliseconds; incoming `--compress` bursts are debounced over a short
/// window (~250ms) so they open a single combined compress dialog.
pub fn forward_open_urls(rx: std::sync::mpsc::Receiver<launch::Launch>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut pending_compress = launch::Launch::default();
        let mut last_compress_at: Option<std::time::Instant> = None;
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(80))
                .await;
            if rz_app::update_runtime::startup_pending() {
                continue;
            }
            let mut immediate = launch::Launch::default();
            let mut saw_any = false;
            while let Ok(request) = rx.try_recv() {
                saw_any = true;
                if !request.compress.is_empty() {
                    pending_compress.extend(launch::Launch {
                        compress: request.compress,
                        ..Default::default()
                    });
                    last_compress_at = Some(std::time::Instant::now());
                }
                immediate.extend(launch::Launch {
                    open: request.open,
                    extract_here: request.extract_here,
                    extract_named: request.extract_named,
                    extract_to: request.extract_to,
                    compress: Vec::new(),
                });
            }
            if saw_any && !immediate.is_empty() {
                let dispatch = immediate;
                cx.update(|cx| {
                    if !open_launch_in_running_window(&dispatch, cx) {
                        open_main_window(dispatch, cx);
                    }
                });
            } else if saw_any && pending_compress.is_empty() {
                // Bare activation request from a second launch with no paths.
                let empty = launch::Launch::default();
                cx.update(|cx| {
                    if !open_launch_in_running_window(&empty, cx) {
                        open_main_window(empty, cx);
                    }
                });
            }
            if let Some(at) = last_compress_at
                && at.elapsed() >= std::time::Duration::from_millis(250)
            {
                let dispatch = std::mem::take(&mut pending_compress);
                last_compress_at = None;
                if !dispatch.is_empty() {
                    cx.update(|cx| {
                        if !open_launch_in_running_window(&dispatch, cx) {
                            open_main_window(dispatch, cx);
                        }
                    });
                }
            }
        }
    })
    .detach();
}

/// Opens the main window and does what the launch asked for.
pub fn open_main_window(launch: launch::Launch, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(900.), px(580.)),
            cx,
        ))),
        window_min_size: Some(size(px(640.), px(420.))),
        titlebar: Some(TitlebarOptions {
            title: Some("RustZIP".into()),
            // On macOS the tab strip sits in the title bar next to the window buttons.
            // Windows and Linux are unverified, so they keep the system title bar.
            appears_transparent: view::TABS_IN_TITLEBAR,
            traffic_light_position: view::TABS_IN_TITLEBAR.then(|| point(px(14.), px(13.))),
        }),
        ..WindowOptions::default()
    };
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        view::init_window(window, cx);
        let path = settings_path();
        let settings = path.as_deref().map(Settings::load).unwrap_or_default();
        let main = cx.new(|cx| MainView::new(settings, path, window, cx));
        if !cx.has_global::<MainWindows>() {
            cx.set_global(MainWindows::default());
        }
        cx.global_mut::<MainWindows>()
            .0
            .retain(|view| view.upgrade().is_some());
        cx.global_mut::<MainWindows>().0.push(main.downgrade());
        main.update(cx, |m, _| {
            m.history_path = history::history_path();
            if let Some(p) = &m.history_path {
                m.history = rz_app::history::History::load(p);
            }
        });
        cx.set_global(MainRef {
            window: window.window_handle(),
            view: main.downgrade(),
        });
        main.update(cx, |m, cx| {
            let pick = m.settings.theme;
            brand::set_accent(&m.settings.accent, cx);
            brand::choose(pick, window, cx);
            // Passwords go to the system keychain when it works; if not, nothing is kept.
            if rz_services::KeychainStore::available() {
                m.vault = std::sync::Arc::new(rz_services::KeychainStore);
                m.sync_secrets = std::sync::Arc::new(rz_services::KeychainSyncSecrets);
            }
            m.show_first_run_notice(cx);
            m.start_background_services(cx);
        });
        for p in launch.open {
            main.update(cx, |m, cx| m.open_path(p, None, window, cx));
        }
        for p in launch.extract_here {
            main.update(cx, |m, cx| m.extract_here(p, cx));
        }
        for p in launch.extract_named {
            main.update(cx, |m, cx| m.extract_named_archive(p, cx));
        }
        for p in launch.extract_to {
            main.update(cx, |m, cx| m.extract_archive_to(p, window, cx));
        }
        if !launch.compress.is_empty() {
            main.update(cx, |m, cx| m.open_compress(launch.compress, window, cx));
        }
        cx.new(|cx| Root::new(main, window, cx))
    });
    if let Err(e) = opened {
        eprintln!("RustZIP could not open its window: {e}");
        cx.quit();
    }
}
