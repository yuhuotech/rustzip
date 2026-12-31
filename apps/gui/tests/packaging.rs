#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

const WINDOWS: &str = include_str!("../../../packaging/windows/rustzip.iss");
const LINUX_DESKTOP: &str = include_str!("../../../packaging/linux/rustzip.desktop");
const LINUX_NEMO: &str = include_str!("../../../packaging/linux/rustzip-extract.nemo_action");
const LINUX_DOLPHIN: &str = include_str!("../../../packaging/linux/rustzip-servicemenu.desktop");
const WINDOWS_INSTALLER: &str = include_str!("../../../packaging/windows/rustzip.iss");
const MACOS_INFO: &str = include_str!("../../../packaging/macos/Info.plist.in");
const MACOS_BUILD: &str = include_str!("../../../packaging/macos/build-app.sh");
const MACOS_BUNDLE_LIBRARIES: &str =
    include_str!("../../../packaging/macos/bundle-homebrew-libraries.sh");
const MACOS_VERIFY_LIBRARIES: &str =
    include_str!("../../../packaging/macos/verify-portable-libraries.sh");
const MACOS_LIBRARY_BUNDLE_TEST: &str =
    include_str!("../../../packaging/macos/test-homebrew-library-bundling.sh");
const MACOS_CI: &str = include_str!("../../../.github/workflows/ci.yml");
const MACOS_FINDER_EXTENSION: &str = include_str!("../../../packaging/macos/finder-sync.swift");
const MACOS_FINDER_INFO: &str = include_str!("../../../packaging/macos/finder-sync-Info.plist.in");
const MACOS_FINDER_ENTITLEMENTS: &str =
    include_str!("../../../packaging/macos/finder-sync.entitlements");
const MACOS_QUICKLOOK: &str = include_str!("../../../packaging/macos/quicklook-preview.swift");
const MACOS_QUICKLOOK_INFO: &str = include_str!("../../../packaging/macos/quicklook-Info.plist.in");
const MACOS_QUICKLOOK_TEST: &str = include_str!("../../../packaging/macos/test-quicklook.sh");
const LINUX_TARBALL: &str = include_str!("../../../packaging/linux/build-tarball.sh");
const LINUX_INSTALL: &str = include_str!("../../../packaging/linux/install.sh");
const LINUX_MANAGED_INSTALL: &str = include_str!("../../../crates/rz-app/src/update_install.rs");
const UPDATE_PACKAGE: &str = include_str!("../../../crates/rz-app/src/update_package.rs");

#[test]
fn windows_open_with_and_extract_support_the_same_archive_extensions() {
    let mut open = BTreeSet::new();
    let mut extract = BTreeSet::new();
    let mut rar_enabled = false;
    let mut rar_entries = 0;
    for line in WINDOWS.lines() {
        if line.trim() == "#ifdef RarEnabled" {
            rar_enabled = true;
        } else if line.trim() == "#endif" {
            rar_enabled = false;
        }
        let marker = if line.contains("OpenWithProgids") {
            Some(("Software\\Classes\\.", &mut open))
        } else if line.contains("SystemFileAssociations") {
            Some(("SystemFileAssociations\\.", &mut extract))
        } else {
            None
        };
        if let Some((prefix, formats)) = marker {
            let extension = line
                .split_once(prefix)
                .unwrap()
                .1
                .split('\\')
                .next()
                .unwrap();
            if extension == "rar" {
                assert!(rar_enabled, "RAR registration must be conditional");
                rar_entries += 1;
            }
            formats.insert(extension);
        }
    }
    assert_eq!(open, extract);
    assert_eq!(rar_entries, 7);
    assert!(WINDOWS.contains("--extract-here"));
    assert!(WINDOWS.contains("--extract-named"));
    assert!(WINDOWS.contains("--extract-to"));
    for extension in [
        "zip", "7z", "rar", "lz4", "iso", "cab", "cpio", "deb", "rpm", "chm", "wim", "dmg",
    ] {
        assert!(open.contains(extension), "{extension} is missing");
    }
}

#[test]
fn linux_deb_appimage_and_win11_shell_ext_artifacts_are_present() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let deb = std::fs::read_to_string(root.join("packaging/linux/build-deb.sh")).unwrap();
    let appimage = std::fs::read_to_string(root.join("packaging/linux/build-appimage.sh")).unwrap();
    for script in [&deb, &appimage] {
        assert!(script.contains("RZ_WITH_RAR"));
        assert!(script.contains("rz-pdf-renderer"));
        assert!(script.contains("rz-video-renderer"));
        assert!(script.contains("unrar.txt"));
    }
    let manifest =
        std::fs::read_to_string(root.join("apps/shell-ext/windows/AppxManifest.xml")).unwrap();
    let cpp =
        std::fs::read_to_string(root.join("apps/shell-ext/windows/explorer_command.cpp")).unwrap();
    assert!(manifest.contains("FileExplorerContextMenus"));
    assert!(manifest.contains("8C4199D7-7A6E-4D62-A173-74E71B44A901"));
    assert!(cpp.contains("IExplorerCommand"));
    assert!(cpp.contains("--extract-named"));
    assert!(cpp.contains("--extract-to"));
}

#[test]
fn optional_rar_is_not_advertised_in_default_linux_descriptors() {
    for descriptor in [LINUX_DESKTOP, LINUX_NEMO] {
        assert!(!descriptor.contains("application/vnd.rar"));
        assert!(!descriptor.contains("application/x-rar"));
        assert!(descriptor.contains("application/zip"));
    }
}

#[test]
fn chm_is_advertised_in_linux_descriptors() {
    for descriptor in [LINUX_DESKTOP, LINUX_NEMO] {
        assert!(descriptor.contains("application/vnd.ms-htmlhelp"));
    }
}

#[test]
fn linux_installer_targets_modern_and_legacy_dolphin_service_menu_paths() {
    assert!(LINUX_TARBALL.contains("cp packaging/linux/install.sh \"$stage/install.sh\""));
    assert!(LINUX_INSTALL.contains("rz-updater\" --install"));
    assert!(LINUX_MANAGED_INSTALL.contains("kio/servicemenus"));
    assert!(LINUX_MANAGED_INSTALL.contains("kservices5/ServiceMenus"));
    assert!(LINUX_MANAGED_INSTALL.contains("rustzip-servicemenu.desktop"));
    assert!(LINUX_DOLPHIN.contains("ServiceTypes=KonqPopupMenu/Plugin"));
}

#[test]
fn chm_is_listed_as_a_read_only_macos_document_type() {
    assert!(MACOS_INFO.contains("<string>chm</string>"));
    assert!(MACOS_INFO.contains("<key>CFBundleTypeRole</key><string>Viewer</string>"));
    assert!(MACOS_BUILD.contains("packaging/licenses/libchm.txt"));
    assert!(LINUX_TARBALL.contains("packaging/licenses/libchm.txt"));
    assert!(LINUX_TARBALL.contains("libchm-license.txt"));
}

#[test]
fn macos_finder_actions_are_packaged_and_routed_through_the_app() {
    assert!(MACOS_INFO.contains("<string>rustzip</string>"));
    assert!(MACOS_BUILD.contains("RustZIPFinderSync.appex"));
    assert!(MACOS_BUILD.contains("finder-sync-locales"));
    assert!(MACOS_BUILD.contains("finder-sync.entitlements"));
    assert!(MACOS_BUILD.contains("set -- -D RUSTZIP_WITH_RAR"));
    assert!(MACOS_FINDER_INFO.contains("com.apple.FinderSync"));
    assert!(MACOS_FINDER_ENTITLEMENTS.contains("com.apple.security.app-sandbox"));
    assert!(MACOS_FINDER_EXTENSION.contains("finder.compress"));
    assert!(MACOS_FINDER_EXTENSION.contains("finder.extractHere"));
    assert!(MACOS_FINDER_EXTENSION.contains("#if RUSTZIP_WITH_RAR"));
    assert!(MACOS_FINDER_EXTENSION.contains("controller.selectedItemURLs()"));
}

#[test]
fn macos_homebrew_libraries_are_bundled_rewritten_and_resigned() {
    assert!(MACOS_BUILD.contains("bundle-homebrew-libraries.sh"));
    assert!(MACOS_BUILD.contains("verify-portable-libraries.sh"));
    assert!(MACOS_BUNDLE_LIBRARIES.contains("install_name_tool -change"));
    assert!(MACOS_BUNDLE_LIBRARIES.contains("@rpath/$name"));
    assert!(MACOS_BUNDLE_LIBRARIES.contains("libb2-license.txt"));
    assert!(MACOS_BUNDLE_LIBRARIES.contains("lz4-license.txt"));
    assert!(MACOS_BUNDLE_LIBRARIES.contains("codesign --force"));
    assert!(MACOS_VERIFY_LIBRARIES.contains("Non-portable absolute library dependency"));
    assert!(MACOS_VERIFY_LIBRARIES.contains("TeamIdentifier"));
    assert!(MACOS_CI.contains("test-homebrew-library-bundling.sh"));
    assert!(MACOS_LIBRARY_BUNDLE_TEST.contains("Contents/MacOS/probe"));
    assert!(MACOS_LIBRARY_BUNDLE_TEST.contains("verify-portable-libraries.sh"));
}

#[test]
fn macos_quicklook_is_bounded_and_only_advertises_zip() {
    assert!(MACOS_BUILD.contains("RustZIPQuickLook.appex"));
    assert!(MACOS_BUILD.contains("quicklook-locales"));
    assert!(MACOS_QUICKLOOK_INFO.contains("com.apple.quicklook.preview"));
    assert!(MACOS_QUICKLOOK_INFO.contains("PreviewController"));
    assert!(MACOS_QUICKLOOK_INFO.contains("public.zip-archive"));
    assert!(!MACOS_QUICKLOOK_INFO.contains("public.pdf"));
    assert!(MACOS_BUILD.contains("quicklook-preview.swift"));
    assert!(MACOS_CI.contains("packaging/macos/test-quicklook.sh"));
    assert!(MACOS_QUICKLOOK_TEST.contains("quicklook-smoke.swift"));
    assert!(MACOS_QUICKLOOK_TEST.contains("encrypted.zip"));
    assert!(MACOS_QUICKLOOK.contains("maxCentralDirectoryBytes"));
    assert!(MACOS_QUICKLOOK.contains("maxEntries"));
    assert!(MACOS_QUICKLOOK.contains("NSViewController"));
    assert!(MACOS_QUICKLOOK.contains("NSTableView"));
    assert!(MACOS_QUICKLOOK.contains("tableView.reloadData()"));
    assert!(MACOS_QUICKLOOK.contains("startAccessingSecurityScopedResource"));
    assert!(!MACOS_QUICKLOOK.contains("WebKit"));
    assert!(!MACOS_BUILD.contains("-framework WebKit"));
    assert!(!MACOS_QUICKLOOK_TEST.contains("-framework WebKit"));
}

#[test]
fn parallel_bzip_decoder_licenses_are_in_every_desktop_package() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in ["pbz2.txt", "pbz2-notice.txt"] {
        assert!(root.join("../../packaging/licenses").join(file).is_file());
    }
    assert!(MACOS_BUILD.contains("packaging/licenses/pbz2.txt"));
    assert!(MACOS_BUILD.contains("packaging/licenses/pbz2-notice.txt"));
    assert!(LINUX_TARBALL.contains("packaging/licenses/pbz2.txt"));
    assert!(LINUX_TARBALL.contains("packaging/licenses/pbz2-notice.txt"));
    assert!(WINDOWS_INSTALLER.contains(r#"DestName: "pbz2.txt""#));
    assert!(WINDOWS_INSTALLER.contains(r#"DestName: "pbz2-notice.txt""#));
}

#[test]
fn audio_playback_licenses_are_in_every_desktop_package() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in [
        "audio-playback.txt",
        "rodio-mit.txt",
        "rodio-apache-2.0.txt",
        "cpal-apache-2.0.txt",
        "symphonia-mpl-2.0.txt",
    ] {
        assert!(root.join("../../packaging/licenses").join(file).is_file());
        assert!(MACOS_BUILD.contains(&format!("packaging/licenses/{file}")));
        assert!(LINUX_TARBALL.contains(&format!("packaging/licenses/{file}")));
        assert!(WINDOWS_INSTALLER.contains(file));
        let installed_name = if file == "audio-playback.txt" {
            "audio-playback-licenses.txt"
        } else {
            file
        };
        assert!(LINUX_TARBALL.contains(installed_name));
        assert!(LINUX_MANAGED_INSTALL.contains("share/doc/rustzip"));
    }
}

#[test]
fn video_preview_helper_and_licenses_are_in_every_desktop_package() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in [
        "video-preview.txt",
        "mp4-mit.txt",
        "rust-h264-mit.txt",
        "rust-h264-apache-2.0.txt",
    ] {
        assert!(root.join("../../packaging/licenses").join(file).is_file());
        assert!(MACOS_BUILD.contains("rz-video-renderer"));
        assert!(MACOS_BUILD.contains(&format!("packaging/licenses/{file}")));
        assert!(LINUX_TARBALL.contains("rz-video-renderer"));
        assert!(LINUX_TARBALL.contains(&format!("packaging/licenses/{file}")));
        assert!(WINDOWS_INSTALLER.contains("rz-video-renderer.exe"));
        assert!(WINDOWS_INSTALLER.contains(file));
    }
    assert!(UPDATE_PACKAGE.contains("rz-video-renderer"));
}

#[test]
fn windows_installer_uses_the_bundled_simplified_chinese_language_file() {
    let language = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packaging/windows/ChineseSimplified.isl");
    assert!(language.is_file());
    assert!(WINDOWS_INSTALLER.contains(r#"MessagesFile: "ChineseSimplified.isl""#));
    assert!(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/licenses/inno-chinese-translation.txt")
            .is_file()
    );
}

#[test]
fn windows_installer_includes_the_pdf_renderer_and_all_reader_licenses() {
    assert!(WINDOWS_INSTALLER.contains("rz-pdf-renderer.exe"));
    assert!(WINDOWS_INSTALLER.contains(r#"DestName: "pdf-renderer.txt""#));
    assert!(WINDOWS_INSTALLER.contains(r#"DestName: "libchm.txt""#));
    assert!(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/licenses/pdf-renderer.txt")
            .is_file()
    );
    assert!(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/licenses/libchm.txt")
            .is_file()
    );
    for name in [
        "format-readers.txt",
        "audio-playback.txt",
        "rodio-mit.txt",
        "rodio-apache-2.0.txt",
        "cpal-apache-2.0.txt",
        "symphonia-mpl-2.0.txt",
    ] {
        assert!(WINDOWS_INSTALLER.contains(name));
        assert!(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../packaging/licenses")
                .join(name)
                .is_file()
        );
    }
    for name in [
        "video-preview.txt",
        "mp4-mit.txt",
        "rust-h264-mit.txt",
        "rust-h264-apache-2.0.txt",
    ] {
        assert!(WINDOWS_INSTALLER.contains(name));
        assert!(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../packaging/licenses")
                .join(name)
                .is_file()
        );
    }
}

#[cfg(not(feature = "rar"))]
#[test]
fn default_gui_build_reports_rar_as_unsupported() {
    let archive = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/rz-formats/tests/fixtures/container.rar");
    assert!(matches!(
        rustzip_gui::view::load_archive(&archive, None),
        Err(rz_core::Error::Unsupported(_))
    ));
}

#[cfg(unix)]
#[test]
fn linux_packaging_keeps_rar_features_and_descriptors_in_sync() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;

    fn copy_files(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
            }
        }
    }

    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    copy_files(
        &project.join("packaging/linux"),
        &root.join("packaging/linux"),
    );
    copy_files(
        &project.join("packaging/icons/hicolor"),
        &root.join("packaging/icons/hicolor"),
    );
    copy_files(
        &project.join("packaging/licenses"),
        &root.join("packaging/licenses"),
    );
    fs::write(
        root.join("Cargo.toml"),
        format!("version = \"{}\"\n", env!("CARGO_PKG_VERSION")),
    )
    .unwrap();
    fs::create_dir_all(root.join("build-output/release")).unwrap();
    fs::write(root.join("build-output/release/rustzip"), "fixture").unwrap();
    fs::write(root.join("build-output/release/rz-updater"), "fixture").unwrap();
    fs::write(root.join("build-output/release/rz-pdf-renderer"), "fixture").unwrap();
    fs::write(
        root.join("build-output/release/rz-video-renderer"),
        "fixture",
    )
    .unwrap();
    fs::create_dir_all(root.join("fake-bin")).unwrap();
    let cargo = root.join("fake-bin/cargo");
    fs::write(
        &cargo,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$RZ_FAKE_CARGO_ARGS\"\n",
    )
    .unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        root.join("fake-bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let invalid_output = root.join("invalid-out");
    let invalid = Command::new("bash")
        .arg(root.join("packaging/linux/build-tarball.sh"))
        .arg(&invalid_output)
        .env("PATH", &path)
        .env("RZ_WITH_RAR", "true")
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(!invalid_output.exists());
    for enabled in [false, true] {
        let output = root.join(if enabled { "rar-out" } else { "default-out" });
        let args = root.join(if enabled { "rar-args" } else { "default-args" });
        let result = Command::new("bash")
            .arg(root.join("packaging/linux/build-tarball.sh"))
            .arg(&output)
            .env("PATH", &path)
            .env("RZ_FAKE_CARGO_ARGS", &args)
            .env("CARGO_TARGET_DIR", root.join("build-output"))
            .env("RZ_WITH_RAR", if enabled { "1" } else { "0" })
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let arguments = fs::read_to_string(args).unwrap();
        assert_eq!(
            arguments.lines().any(|arg| arg == "rustzip-gui/rar"),
            enabled
        );
        assert!(arguments.lines().any(|arg| arg == "rz-pdf-renderer"));
        assert!(arguments.lines().any(|arg| arg == "rz-video-renderer"));
        assert!(arguments.lines().any(|arg| arg == "rz-updater"));
        let archive = fs::read_dir(&output)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let extract = root.join(if enabled {
            "rar-extract"
        } else {
            "default-extract"
        });
        fs::create_dir(&extract).unwrap();
        assert!(
            Command::new("tar")
                .args(["-xzf"])
                .arg(&archive)
                .arg("-C")
                .arg(&extract)
                .status()
                .unwrap()
                .success()
        );
        let package = fs::read_dir(&extract)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(package.join("install.sh").is_file());
        assert!(package.join("rz-updater").is_file());
        assert!(package.join("updater-licenses.txt").is_file());
        assert!(package.join("rz-pdf-renderer").is_file());
        assert!(package.join("rz-video-renderer").is_file());
        assert!(package.join("pdf-renderer-licenses.txt").is_file());
        assert!(package.join("audio-playback-licenses.txt").is_file());
        assert!(package.join("symphonia-mpl-2.0.txt").is_file());
        assert!(package.join("video-preview-licenses.txt").is_file());
        assert!(package.join("mp4-mit.txt").is_file());
        assert!(package.join("rust-h264-mit.txt").is_file());
        assert!(package.join("rust-h264-apache-2.0.txt").is_file());
        for name in ["rustzip.desktop", "rustzip-extract.nemo_action"] {
            let descriptor = fs::read_to_string(package.join(name)).unwrap();
            assert_eq!(
                descriptor.contains("application/vnd.rar"),
                enabled,
                "{name}"
            );
        }
        assert_eq!(package.join("unrar-license.txt").exists(), enabled);

        #[cfg(target_os = "linux")]
        {
            let prefix = root.join(if enabled {
                "rar-install-prefix"
            } else {
                "default-install-prefix"
            });
            let xdg = root.join(if enabled {
                "rar-install-xdg"
            } else {
                "default-install-xdg"
            });
            rz_app::update_install::install_linux(&package, &prefix, &xdg, false).unwrap();
            let installed = [
                xdg.join("kio/servicemenus/rustzip-servicemenu.desktop"),
                xdg.join("kservices5/ServiceMenus/rustzip-servicemenu.desktop"),
                xdg.join("nemo/actions/rustzip-compress.nemo_action"),
                xdg.join("nemo/actions/rustzip-extract.nemo_action"),
            ];
            for path in &installed {
                assert!(path.is_file(), "{} was not installed", path.display());
            }
            assert!(prefix.join("bin/rz-pdf-renderer").is_file());
            assert!(prefix.join("bin/rz-video-renderer").is_file());
            assert!(
                prefix
                    .join("share/doc/rustzip/pdf-renderer-licenses.txt")
                    .is_file()
            );
            assert!(
                prefix
                    .join("share/doc/rustzip/audio-playback-licenses.txt")
                    .is_file()
            );
            assert!(
                prefix
                    .join("share/doc/rustzip/symphonia-mpl-2.0.txt")
                    .is_file()
            );
            assert!(
                prefix
                    .join("share/doc/rustzip/video-preview-licenses.txt")
                    .is_file()
            );
            assert!(prefix.join("share/doc/rustzip/mp4-mit.txt").is_file());
            assert!(prefix.join("share/doc/rustzip/rust-h264-mit.txt").is_file());
            assert!(
                prefix
                    .join("share/doc/rustzip/rust-h264-apache-2.0.txt")
                    .is_file()
            );

            rz_app::update_install::install_linux(&package, &prefix, &xdg, true).unwrap();
            for path in installed {
                assert!(
                    !path.exists(),
                    "{} remained after uninstall",
                    path.display()
                );
            }
            assert!(!prefix.join("bin/rz-pdf-renderer").exists());
        }
    }
}
