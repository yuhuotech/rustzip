//! Synchronous archive operations for front ends that provide their own event loop.

use crate::modify::{edit_archive, Edit, EditReport};
use crate::settings::{OnConflict, Settings};
use crate::smart::extraction_dir;
use rz_core::{
    clean_path, is_within, pattern_matches_exclude, pattern_matches_include, CancelToken,
    CompressionMethodChoice, CreateOptions, Entry, EntryKind, Error, Progress, ProgressSink,
    Result, SymlinkPolicy,
};
use rz_engine::TransformOptions;
use rz_engine::{compress, extract};
use rz_formats::OutputFormat;
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

#[derive(Debug)]
pub struct ArchiveListing {
    pub format: String,
    pub solid: bool,
    pub comment: Option<String>,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveOperationReport {
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    pub skipped: u64,
    pub bytes: u64,
}

#[derive(Default)]
pub struct CliExtractOptions {
    pub password: Option<String>,
    pub encoding: Option<String>,
    pub threads: usize,
    pub conflict: OnConflict,
    pub only: Option<Vec<String>>,
    pub include_patterns: Vec<String>,
    pub exclude_patterns: Vec<String>,
    pub flatten: bool,
    pub smart: bool,
    pub symlink_policy: SymlinkPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveTestReport {
    pub entries: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ArchiveTransformReport {
    pub files: u64,
    pub bytes: u64,
    pub skipped: u64,
    pub issues: Vec<String>,
}

pub struct CliTransformOptions {
    pub input_password: Option<Zeroizing<String>>,
    pub output_password: Option<Zeroizing<String>>,
    pub encoding: Option<String>,
    pub threads: usize,
    pub level: u32,
    pub volume_size: Option<u64>,
    pub dictionary_size: Option<u32>,
    pub solid_block_size: Option<u64>,
    pub method: CompressionMethodChoice,
    pub encrypt_headers: bool,
    pub archive_comment: Option<String>,
    pub portable: bool,
}

#[derive(Serialize)]
struct JsonListing<'a> {
    format: &'a str,
    solid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment: Option<&'a str>,
    entries: Vec<JsonEntry<'a>>,
}

#[derive(Serialize)]
struct JsonEntry<'a> {
    path: &'a str,
    kind: &'static str,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    packed_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    modified: Option<i64>,
    encrypted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    crc32: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    link_target: Option<&'a str>,
}

/// Serializes an [`ArchiveListing`] as formatted JSON for `rz l --json`.
pub fn format_listing_json(listing: &ArchiveListing) -> Result<String> {
    let payload = JsonListing {
        format: &listing.format,
        solid: listing.solid,
        comment: listing.comment.as_deref(),
        entries: listing
            .entries
            .iter()
            .map(|e| JsonEntry {
                path: e.path.as_str(),
                kind: match e.kind {
                    EntryKind::File => "file",
                    EntryKind::Dir => "dir",
                    EntryKind::Symlink => "symlink",
                },
                size: e.size,
                packed_size: e.packed_size,
                modified: e.modified,
                encrypted: e.encrypted,
                method: e.method.as_deref(),
                crc32: e.crc32.map(|c| format!("{c:08x}")),
                link_target: e.link_target.as_deref(),
            })
            .collect(),
    };
    serde_json::to_string_pretty(&payload)
        .map_err(|err| Error::Io(std::io::Error::other(err.to_string())))
}

/// Creates an archive while keeping format selection and engine access in `rz-app`.
pub fn create_archive(
    sources: &[PathBuf],
    output: &Path,
    opts: &CreateOptions,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<ArchiveOperationReport> {
    let format = OutputFormat::from_path(output).ok_or_else(|| {
        Error::Unsupported(
            "cannot create this format; use .zip, .7z, .tar, .tar.gz, .tar.xz, .tar.zst, .tar.bz2, .tar.lz4, .gz, .xz, .zst, .bz2 or .lz4".into(),
        )
    })?;
    let report = compress(sources, output, format, opts, cancel, progress)?;
    Ok(ArchiveOperationReport {
        files: report.files,
        dirs: report.dirs,
        symlinks: report.symlinks,
        skipped: report.skipped,
        bytes: report.bytes,
    })
}

/// Lists an archive after applying optional password and filename-encoding hints.
pub fn list_archive(
    archive: &Path,
    password: Option<&str>,
    encoding: Option<&str>,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<ArchiveListing> {
    let mut reader = rz_formats::open(archive)?;
    reader.set_read_control(cancel.clone(), u64::MAX);
    if let Some(encoding) = encoding {
        reader.set_encoding(encoding)?;
    }
    if let Some(password) = password {
        reader.set_password(password)?;
    }
    let entries = reader.entries_with_progress(cancel, progress)?;
    cancel.check()?;
    let bytes_done = entries
        .iter()
        .fold(0u64, |total, entry| total.saturating_add(entry.size));
    progress.update(Progress {
        files_done: entries.len() as u64,
        files_total: entries.len() as u64,
        bytes_done,
        bytes_total: 0,
    });
    Ok(ArchiveListing {
        format: reader.format_name().to_string(),
        solid: reader.is_solid(),
        comment: reader.archive_comment(),
        entries,
    })
}

/// Extracts an archive with user-facing conflict, filter, smart-folder, and resource settings.
pub fn extract_archive(
    archive: &Path,
    dest: &Path,
    cli_options: CliExtractOptions,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<ArchiveOperationReport> {
    let settings = Settings {
        threads: cli_options.threads,
        on_conflict: cli_options.conflict,
        ..Settings::default()
    };
    let mut opts = settings.extract_options(cli_options.password);
    opts.only = cli_options.only;
    opts.include_patterns = cli_options.include_patterns;
    opts.exclude_patterns = cli_options.exclude_patterns;
    opts.flatten = cli_options.flatten;
    opts.symlink_policy = cli_options.symlink_policy;
    opts.origin_tag = rz_platform::read_origin_tag(archive);
    let mut reader = rz_formats::open(archive)?;
    if let Some(encoding) = cli_options.encoding.as_deref() {
        reader.set_encoding(encoding)?;
    }
    if let Some(password) = opts.password.as_deref() {
        reader.set_password(password)?;
    }
    let target = if cli_options.smart && !opts.flatten {
        reader.set_read_control(cancel.clone(), opts.max_total);
        extraction_dir(&reader.entries()?, archive, dest)
    } else {
        dest.to_path_buf()
    };
    let report = extract(&mut *reader, &target, &opts, cancel, progress)?;
    Ok(ArchiveOperationReport {
        files: report.files,
        dirs: report.dirs,
        symlinks: report.symlinks,
        skipped: report.skipped,
        bytes: report.bytes,
    })
}

/// Streams selected file entries from an archive directly into `writer` (`rz x --stdout`).
#[allow(clippy::too_many_arguments)]
pub fn extract_to_writer<W: Write>(
    archive: &Path,
    only: Option<&[String]>,
    include_patterns: &[String],
    exclude_patterns: &[String],
    password: Option<&str>,
    encoding: Option<&str>,
    writer: &mut W,
    cancel: &CancelToken,
) -> Result<u64> {
    let limits = Settings::default().extract_options(None);
    let mut reader = rz_formats::open(archive)?;
    reader.set_read_control(cancel.clone(), limits.max_total);
    reader.set_ratio_limit(limits.max_ratio, limits.ratio_check_above);
    if let Some(encoding) = encoding {
        reader.set_encoding(encoding)?;
    }
    if let Some(password) = password {
        reader.set_password(password)?;
    }
    let only_clean: Option<Vec<String>> =
        only.map(|items| items.iter().map(|p| clean_path(p)).collect());
    let entries = reader.entries()?;
    let selected: Vec<usize> = entries
        .iter()
        .filter(|e| e.kind == EntryKind::File)
        .filter(|e| {
            let path = clean_path(&e.path);
            let in_only = only_clean
                .as_ref()
                .is_none_or(|list| list.iter().any(|s| is_within(&path, s)));
            let not_excluded = !exclude_patterns
                .iter()
                .any(|pat| pattern_matches_exclude(pat, &path));
            let in_include = include_patterns.is_empty()
                || include_patterns
                    .iter()
                    .any(|pat| pattern_matches_include(pat, &path));
            in_only && not_excluded && in_include
        })
        .map(|e| e.index)
        .collect();
    if selected.is_empty() {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no matching file entry in archive",
        )));
    }
    let mut total = 0u64;
    let mut buf = vec![0u8; 256 * 1024];
    reader.for_each_selected(Some(&selected), &mut |entry, data| {
        cancel.check()?;
        if entry.kind != EntryKind::File {
            return Ok(());
        }
        if let Some(packed) = entry.packed_size {
            let allowed = packed.max(1).saturating_mul(limits.max_ratio);
            if entry.size > limits.ratio_check_above && entry.size > allowed {
                return Err(Error::LimitExceeded(format!(
                    "{}: compression ratio too high",
                    entry.path
                )));
            }
        }
        let mut seen = 0u64;
        loop {
            cancel.check()?;
            let n = data.read(&mut buf).map_err(|err| {
                if cancel.is_cancelled() {
                    Error::Cancelled
                } else {
                    Error::Corrupt(format!("{}: {err}", entry.path))
                }
            })?;
            if n == 0 {
                break;
            }
            seen = seen.saturating_add(n as u64);
            total = total.saturating_add(n as u64);
            if seen > entry.size || total > limits.max_total {
                return Err(Error::LimitExceeded(format!(
                    "{}: extracted data exceeds safety limit",
                    entry.path
                )));
            }
            writer.write_all(&buf[..n])?;
        }
        Ok(())
    })?;
    writer.flush()?;
    Ok(total)
}

/// Applies an in-place archive edit (`rz u`, `rz d`, `rz rn`, `rz mkdir`).
#[allow(clippy::too_many_arguments)]
pub fn edit_archive_cli(
    archive: &Path,
    edit: &Edit,
    password: Option<String>,
    encoding: Option<&str>,
    level: u32,
    threads: usize,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<EditReport> {
    let settings = Settings {
        threads,
        ..Settings::default()
    };
    let opts = settings.extract_options(password);
    edit_archive(archive, edit, &opts, level, encoding, cancel, progress)
}

/// Reads every archive entry and verifies the checksums provided by its format.
pub fn test_archive(
    archive: &Path,
    password: Option<&str>,
    encoding: Option<&str>,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<ArchiveTestReport> {
    let mut reader = rz_formats::open(archive)?;
    if let Some(encoding) = encoding {
        reader.set_encoding(encoding)?;
    }
    if let Some(password) = password {
        reader.set_password(password)?;
    }
    reader.set_read_control(cancel.clone(), u64::MAX);
    let entries = reader.entries()?;
    let total_entries = entries.len() as u64;
    let bytes_total = entries
        .iter()
        .filter(|entry| entry.kind == EntryKind::File)
        .fold(0u64, |total, entry| total.saturating_add(entry.size));
    reader.set_read_control(cancel.clone(), bytes_total);
    let mut buffer = vec![0u8; 256 * 1024];
    let (mut entries_done, mut bytes_done) = (0u64, 0u64);
    reader.for_each(&mut |entry, data| {
        cancel.check()?;
        if entry.kind == EntryKind::File {
            loop {
                cancel.check()?;
                let count = data.read(&mut buffer).map_err(|error| {
                    if cancel.is_cancelled() {
                        Error::Cancelled
                    } else {
                        Error::Corrupt(format!("{}: {error}", entry.path))
                    }
                })?;
                if count == 0 {
                    break;
                }
                bytes_done = bytes_done.saturating_add(count as u64);
                progress.update(Progress {
                    files_done: entries_done,
                    files_total: total_entries,
                    bytes_done,
                    bytes_total,
                });
            }
        }
        entries_done = entries_done.saturating_add(1);
        Ok(())
    })?;
    reader.verify_integrity(
        cancel,
        progress,
        Settings::default().extract_options(None).max_total,
    )?;
    progress.update(Progress {
        files_done: entries_done,
        files_total: total_entries,
        bytes_done,
        bytes_total,
    });
    Ok(ArchiveTestReport {
        entries: entries_done,
        bytes: bytes_done,
    })
}

/// Converts or repairs an archive using the same bounded streaming engine as the GUI.
/// Repair mode keeps readable entries and reports entries it had to skip.
pub fn transform_archive(
    source: &Path,
    output: &Path,
    options: CliTransformOptions,
    recover: bool,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<ArchiveTransformReport> {
    let format = OutputFormat::from_path(output)
        .ok_or_else(|| Error::Unsupported("unsupported output archive extension".into()))?;
    if matches!(format, OutputFormat::Single(_)) {
        return Err(Error::Unsupported(
            "conversion and repair require a ZIP, 7z or tar archive output".into(),
        ));
    }
    let settings = Settings {
        threads: options.threads,
        ..Settings::default()
    };
    let transform_options = TransformOptions {
        format,
        create: CreateOptions {
            level: options.level,
            threads: options.threads,
            password: options
                .output_password
                .as_ref()
                .map(|password| password.as_str().to_owned()),
            volume_size: options.volume_size,
            dictionary_size: options.dictionary_size,
            solid_block_size: options.solid_block_size,
            method: options.method,
            encrypt_headers: options.encrypt_headers,
            archive_comment: options.archive_comment,
            portable: options.portable,
            ..CreateOptions::default()
        },
        limits: settings.extract_options(
            options
                .input_password
                .as_ref()
                .map(|password| password.as_str().to_owned()),
        ),
        encoding: options.encoding,
    };
    let report = rz_engine::transform(
        source,
        output,
        &transform_options,
        recover,
        cancel,
        progress,
    )?;
    Ok(ArchiveTransformReport {
        files: report.files,
        bytes: report.bytes,
        skipped: report.skipped,
        issues: report.issues,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn make_zip(path: &Path) {
        let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, contents) in [("one.txt", b"one".as_slice()), ("two.txt", b"second")] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(contents).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn archive_listing_reports_metadata_progress() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("list.zip");
        make_zip(&archive);
        let mut updates = Vec::new();

        let listing = list_archive(
            &archive,
            None,
            None,
            &CancelToken::new(),
            &mut |progress: Progress| updates.push(progress),
        )
        .unwrap();

        assert_eq!(listing.entries.len(), 2);
        let final_update = updates.last().unwrap();
        assert_eq!(final_update.files_done, 2);
        assert_eq!(final_update.files_total, 2);
        assert_eq!(final_update.bytes_done, 9);
    }

    #[test]
    fn archive_listing_can_be_cancelled_during_metadata_scan() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("list.zip");
        make_zip(&archive);
        let cancel = CancelToken::new();
        let during_progress = cancel.clone();

        let result = list_archive(&archive, None, None, &cancel, &mut move |_: Progress| {
            during_progress.cancel()
        });

        assert!(matches!(result, Err(Error::Cancelled)));
    }

    #[test]
    fn streaming_archive_listing_can_be_cancelled_while_skipping_entry_data() {
        let temp = tempfile::tempdir().unwrap();
        let large = temp.path().join("large.bin");
        let small = temp.path().join("small.txt");
        let contents: Vec<u8> = (0..8 * 1024 * 1024)
            .map(|index| ((index * 73 + index / 19) % 251) as u8)
            .collect();
        fs::write(&large, contents).unwrap();
        fs::write(&small, b"last").unwrap();
        let archive = temp.path().join("stream.tar.gz");
        let mut create_progress = rz_core::NoProgress;
        create_archive(
            &[large, small],
            &archive,
            &CreateOptions::default(),
            &CancelToken::new(),
            &mut create_progress,
        )
        .unwrap();

        let cancel = CancelToken::new();
        let callback_cancel = cancel.clone();
        let mut cancelled = false;
        let result = list_archive(&archive, None, None, &cancel, &mut move |_: Progress| {
            if !cancelled {
                cancelled = true;
                callback_cancel.cancel();
            }
        });

        assert!(matches!(result, Err(Error::Cancelled)));
    }

    #[test]
    fn single_stream_listing_can_be_cancelled_while_counting_unpacked_size() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("large.txt");
        let contents: Vec<u8> = (0..4 * 1024 * 1024)
            .map(|index| ((index * 41 + index / 7) % 251) as u8)
            .collect();
        fs::write(&source, contents).unwrap();
        let archive = temp.path().join("large.txt.gz");
        let mut create_progress = rz_core::NoProgress;
        create_archive(
            &[source],
            &archive,
            &CreateOptions::default(),
            &CancelToken::new(),
            &mut create_progress,
        )
        .unwrap();

        let cancel = CancelToken::new();
        let callback_cancel = cancel.clone();
        let mut cancelled = false;
        let result = list_archive(&archive, None, None, &cancel, &mut move |_: Progress| {
            if !cancelled {
                cancelled = true;
                callback_cancel.cancel();
            }
        });

        assert!(matches!(result, Err(Error::Cancelled)));
    }
}
