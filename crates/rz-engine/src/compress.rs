use crate::progress::Tracker;
use crate::safe_path::safe_symlink_target;
use rz_core::{
    clean_path, is_within, pattern_matches_exclude, pattern_matches_include, ArchiveWriter,
    CancelToken, CreateOptions, Error, FileSource, NewEntry, Progress, ProgressSink, Result,
    SymlinkPolicy,
};
use rz_formats::OutputFormat;
use rz_platform::{file_identity, mode_of, mtime_of, same_file};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct CompressReport {
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    /// Symlinks and other non-regular files that were left out.
    pub skipped: u64,
    pub bytes: u64,
}

enum ItemKind {
    Dir,
    File,
    Symlink(String),
}

struct Item {
    abs: PathBuf,
    meta: NewEntry,
    kind: ItemKind,
}

#[derive(Default)]
struct WalkState {
    visited_ids: HashSet<(u64, u64)>,
    visited_paths: HashSet<PathBuf>,
}

impl WalkState {
    fn enter_dir(&mut self, path: &Path, meta: &fs::Metadata) -> bool {
        if let Some(id) = file_identity(meta) {
            return self.visited_ids.insert(id);
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.visited_paths.insert(canonical)
    }
}

/// Compresses `sources` into `output`.
///
/// `output` is never overwritten: an existing file is refused up front and the
/// finished archive is published with a no-replace rename, so another writer
/// cannot be silently clobbered either. Each run writes to its own uniquely
/// named temporary sibling (`.name.rz-*.part`), so two runs targeting the same
/// file never share or truncate each other's temporary data.
pub fn compress(
    sources: &[PathBuf],
    output: &Path,
    format: OutputFormat,
    opts: &CreateOptions,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<CompressReport> {
    let io = CompressionIo {
        source_opener: &FileSourceOpener,
        writer_factory: &FormatWriterFactory,
    };
    compress_with_io(sources, output, format, opts, cancel, progress, &io)
}

trait SourceOpener: Sync {
    fn open(&self, path: &Path) -> std::io::Result<Box<dyn Read + Send>>;
}

struct FileSourceOpener;

impl SourceOpener for FileSourceOpener {
    fn open(&self, path: &Path) -> std::io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(File::open(path)?))
    }
}

trait ArchiveWriterFactory: Sync {
    fn create(
        &self,
        path: &Path,
        format: OutputFormat,
        opts: &CreateOptions,
    ) -> Result<Box<dyn ArchiveWriter>>;
}

struct FormatWriterFactory;

impl ArchiveWriterFactory for FormatWriterFactory {
    fn create(
        &self,
        path: &Path,
        format: OutputFormat,
        opts: &CreateOptions,
    ) -> Result<Box<dyn ArchiveWriter>> {
        rz_formats::create(path, format, opts)
    }
}

struct CompressionIo<'a> {
    source_opener: &'a dyn SourceOpener,
    writer_factory: &'a dyn ArchiveWriterFactory,
}

struct WriteContext<'a> {
    format: OutputFormat,
    opts: &'a CreateOptions,
    cancel: &'a CancelToken,
    progress: &'a mut dyn ProgressSink,
    report: &'a mut CompressReport,
    source_opener: &'a dyn SourceOpener,
    writer_factory: &'a dyn ArchiveWriterFactory,
}

struct PhaseProgress<'a> {
    inner: &'a mut dyn ProgressSink,
    phase: u64,
    phases: u64,
    work_unit: u64,
    file_unit: u64,
}

struct SplitRequest<'a> {
    source: &'a Path,
    output: &'a Path,
    format: OutputFormat,
    volume_size: u64,
    password: Option<&'a str>,
    cancel: &'a CancelToken,
    report: &'a CompressReport,
}

impl<'a> PhaseProgress<'a> {
    fn new(
        inner: &'a mut dyn ProgressSink,
        phase: u64,
        phases: u64,
        source_bytes: u64,
        source_files: u64,
    ) -> Self {
        Self {
            inner,
            phase,
            phases,
            work_unit: source_bytes.max(1),
            file_unit: source_files.max(1),
        }
    }

    fn complete(&mut self) {
        self.inner.update(Progress {
            files_done: self.file_unit * self.phases,
            files_total: self.file_unit * self.phases,
            bytes_done: self.work_unit * self.phases,
            bytes_total: self.work_unit * self.phases,
        });
    }
}

impl ProgressSink for PhaseProgress<'_> {
    fn update(&mut self, progress: Progress) {
        let local_bytes = if progress.bytes_total > 0 {
            u128::from(progress.bytes_done) * u128::from(self.work_unit)
                / u128::from(progress.bytes_total)
        } else if progress.files_total > 0 {
            u128::from(progress.files_done) * u128::from(self.work_unit)
                / u128::from(progress.files_total)
        } else {
            0
        }
        .min(u128::from(self.work_unit)) as u64;
        let local_files = if progress.files_total > 0 {
            u128::from(progress.files_done) * u128::from(self.file_unit)
                / u128::from(progress.files_total)
        } else {
            0
        }
        .min(u128::from(self.file_unit)) as u64;
        self.inner.update(Progress {
            files_done: self.phase * self.file_unit + local_files,
            files_total: self.file_unit * self.phases,
            bytes_done: self.phase * self.work_unit + local_bytes,
            bytes_total: self.work_unit * self.phases,
        });
    }
}

fn compress_with_io(
    sources: &[PathBuf],
    output: &Path,
    format: OutputFormat,
    opts: &CreateOptions,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
    io: &CompressionIo<'_>,
) -> Result<CompressReport> {
    if let Some(size) = opts.volume_size {
        if !matches!(format, OutputFormat::Zip | OutputFormat::SevenZ) {
            return Err(Error::Unsupported(
                "volumes are supported for ZIP and 7z only".into(),
            ));
        }
        if size < 64 * 1024 {
            return Err(Error::Unsupported(
                "volume size must be at least 64 KiB".into(),
            ));
        }
        if matches!(format, OutputFormat::Zip) && size > u64::from(u32::MAX) {
            return Err(Error::Unsupported(
                "ZIP volume size must be below 4 GiB".into(),
            ));
        }
    }
    if format != OutputFormat::SevenZ
        && (opts.dictionary_size.is_some() || opts.solid_block_size.is_some())
    {
        return Err(Error::Unsupported(
            "dictionary size and solid block settings are supported for 7z only".into(),
        ));
    }
    if output.symlink_metadata().is_ok() {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!(
                "'{}' already exists; RustZIP never overwrites an existing archive",
                output.display()
            ),
        )));
    }
    let mut report = CompressReport::default();
    let mut items = Vec::new();
    let mut walk_state = WalkState::default();
    for src in sources {
        let name = src
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::UnsafePath(src.display().to_string()))?
            .to_string();
        walk(
            src,
            &name,
            output,
            format,
            opts,
            &mut walk_state,
            &mut items,
            &mut report,
            cancel,
        )?;
    }

    if !opts.include_patterns.is_empty() {
        apply_include_filter(&mut items, &opts.include_patterns, &mut report);
    }

    let must_verify = opts.verify_after_create || opts.delete_sources_after_verify;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp = tempfile::Builder::new()
        .prefix(&temp_prefix(output))
        .suffix(".part")
        .tempfile_in(parent)?;
    let source_bytes: u64 = items.iter().map(|item| item.meta.size).sum();
    let source_files = items.len() as u64;
    let phases = if opts.volume_size.is_some() {
        3
    } else if must_verify {
        2
    } else {
        1
    };
    let mut compressed_progress =
        PhaseProgress::new(progress, 0, phases, source_bytes, source_files);
    let result = write_all(
        &items,
        tmp.path(),
        WriteContext {
            format,
            opts,
            cancel,
            progress: &mut compressed_progress,
            report: &mut report,
            source_opener: io.source_opener,
            writer_factory: io.writer_factory,
        },
    );
    match result {
        Ok(()) => {
            if let Some(volume_size) = opts.volume_size {
                compressed_progress.phase = 1;
                if split_and_publish(
                    SplitRequest {
                        source: tmp.path(),
                        output,
                        format,
                        volume_size,
                        password: opts.password.as_deref(),
                        cancel,
                        report: &report,
                    },
                    &mut compressed_progress,
                )? {
                    if opts.delete_sources_after_verify {
                        cancel.check()?;
                        delete_archived_sources(&items, output)?;
                    }
                    return Ok(report);
                }
            }
            if must_verify {
                compressed_progress.phase = phases - 1;
                verify_single_archive(
                    tmp.path(),
                    format,
                    opts.password.as_deref(),
                    cancel,
                    &mut compressed_progress,
                    &report,
                )?;
            }
            cancel.check()?;
            match tmp.persist_noclobber(output) {
                Ok(_) => {
                    if phases > 1 {
                        compressed_progress.complete();
                    }
                    if opts.delete_sources_after_verify {
                        delete_archived_sources(&items, output)?;
                    }
                    Ok(report)
                }
                Err(e) => Err(Error::Io(e.error)),
            }
        }
        Err(e) => Err(e), // dropping `tmp` removes the half-written file
    }
}

/// Prefix shared by every temporary file of this output, so leftovers from a
/// crashed run are recognizable and are never packed into a new archive.
fn temp_prefix(output: &Path) -> String {
    let name = output
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!(".{name}.rz-")
}

/// Splits an already-created temporary ZIP or 7z archive into verified volumes and
/// publishes them without overwriting existing files. Returns `Ok(true)` if the archive
/// was split into multiple volumes, or `Ok(false)` if it fit inside a single volume.
#[allow(clippy::too_many_arguments)]
pub(crate) fn split_archive_file(
    source: &Path,
    output: &Path,
    format: OutputFormat,
    volume_size: u64,
    password: Option<&str>,
    files: u64,
    dirs: u64,
    symlinks: u64,
    bytes: u64,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<bool> {
    let report = CompressReport {
        files,
        dirs,
        symlinks,
        skipped: 0,
        bytes,
    };
    let mut phased = PhaseProgress::new(progress, 0, 2, bytes, files + dirs + symlinks);
    split_and_publish(
        SplitRequest {
            source,
            output,
            format,
            volume_size,
            password,
            cancel,
            report: &report,
        },
        &mut phased,
    )
}

fn split_and_publish(request: SplitRequest<'_>, progress: &mut PhaseProgress<'_>) -> Result<bool> {
    let SplitRequest {
        source,
        output,
        format,
        volume_size,
        password,
        cancel,
        report,
    } = request;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let make_part = || tempfile::NamedTempFile::new_in(parent).map_err(Error::Io);
    let parts = match format {
        OutputFormat::Zip => {
            rz_formats::volumes::split_zip(source, volume_size, cancel, progress, make_part)?
        }
        OutputFormat::SevenZ => {
            rz_formats::volumes::split_sevenz(source, volume_size, cancel, progress, make_part)?
        }
        _ => {
            return Err(Error::Unsupported(
                "volumes are supported for ZIP and 7z only".into(),
            ))
        }
    };
    if parts.is_empty() {
        return Ok(false);
    }
    for part in &parts {
        part.as_file().sync_all()?;
    }
    let staged_paths: Vec<PathBuf> = parts.iter().map(|part| part.path().to_path_buf()).collect();
    progress.phase = 2;
    verify_volume_set(format, &staged_paths, password, cancel, progress, report)?;
    let targets = volume_targets(output, format, parts.len())?;
    for target in &targets {
        if target.symlink_metadata().is_ok() {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "one or more archive volumes already exist; RustZIP never overwrites them",
            )));
        }
    }

    publish_volume_parts(parts, &targets, format)?;
    progress.complete();
    Ok(true)
}

fn publish_volume_parts(
    parts: Vec<tempfile::NamedTempFile>,
    targets: &[PathBuf],
    format: OutputFormat,
) -> Result<()> {
    publish_volume_parts_with(parts, targets, format, |_| {})
}

fn publish_volume_parts_with(
    parts: Vec<tempfile::NamedTempFile>,
    targets: &[PathBuf],
    format: OutputFormat,
    mut after_publish: impl FnMut(usize),
) -> Result<()> {
    if parts.len() != targets.len() {
        return Err(Error::Corrupt(
            "staged volume count does not match its targets".into(),
        ));
    }
    let mut staged: Vec<Option<tempfile::NamedTempFile>> = parts.into_iter().map(Some).collect();
    let order: Vec<usize> = if matches!(format, OutputFormat::SevenZ) {
        (0..targets.len()).rev().collect()
    } else {
        (0..targets.len()).collect()
    };
    let mut published: Vec<usize> = Vec::with_capacity(order.len());
    for index in order {
        let Some(part) = staged[index].take() else {
            rollback_volumes(&staged, &published, targets);
            return Err(Error::Corrupt(
                "staged volume disappeared before publishing".into(),
            ));
        };
        match fs::hard_link(part.path(), &targets[index]) {
            Ok(()) => {
                staged[index] = Some(part);
                published.push(index);
                after_publish(index);
            }
            Err(error) => {
                staged[index] = Some(part);
                rollback_volumes(&staged, &published, targets);
                return Err(Error::Io(error));
            }
        }
    }
    drop(staged);
    Ok(())
}

fn rollback_volumes(
    staged: &[Option<tempfile::NamedTempFile>],
    published: &[usize],
    targets: &[PathBuf],
) {
    for index in published.iter().rev().copied() {
        if staged[index]
            .as_ref()
            .is_some_and(|part| same_file_object(part.path(), &targets[index]))
        {
            let _ = fs::remove_file(&targets[index]);
        }
    }
}

fn same_file_object(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (fs::metadata(a), fs::metadata(b)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
            _ => false,
        }
    }
    #[cfg(windows)]
    {
        same_file::is_same_file(a, b).unwrap_or(false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (a, b);
        false
    }
}

fn volume_targets(output: &Path, format: OutputFormat, count: usize) -> Result<Vec<PathBuf>> {
    if count < 2 {
        return Err(Error::Corrupt(
            "split output must contain at least two volumes".into(),
        ));
    }
    let mut targets = Vec::with_capacity(count);
    match format {
        OutputFormat::Zip => {
            let stem = output
                .file_stem()
                .ok_or_else(|| Error::UnsafePath(output.display().to_string()))?;
            for index in 0..count {
                if index + 1 == count {
                    targets.push(output.to_path_buf());
                } else {
                    let mut name = stem.to_os_string();
                    name.push(format!(".z{:02}", index + 1));
                    targets.push(output.with_file_name(name));
                }
            }
        }
        OutputFormat::SevenZ => {
            let name = output
                .file_name()
                .ok_or_else(|| Error::UnsafePath(output.display().to_string()))?;
            for index in 0..count {
                let mut part = name.to_os_string();
                part.push(format!(".{:03}", index + 1));
                targets.push(output.with_file_name(part));
            }
        }
        _ => {
            return Err(Error::Unsupported(
                "volumes are supported for ZIP and 7z only".into(),
            ))
        }
    }
    Ok(targets)
}

fn verify_volume_set(
    format: OutputFormat,
    paths: &[PathBuf],
    password: Option<&str>,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
    report: &CompressReport,
) -> Result<()> {
    let mut reader = match format {
        OutputFormat::Zip => rz_formats::open_zip_volumes(paths)?,
        OutputFormat::SevenZ => rz_formats::open_sevenz_volumes(paths.to_vec())?,
        _ => {
            return Err(Error::Unsupported(
                "volumes are supported for ZIP and 7z only".into(),
            ))
        }
    };
    if let Some(password) = password {
        reader.set_password(password)?;
    }
    let entries = reader.entries()?;
    let files = entries
        .iter()
        .filter(|entry| entry.kind == rz_core::EntryKind::File)
        .count() as u64;
    let dirs = entries
        .iter()
        .filter(|entry| entry.kind == rz_core::EntryKind::Dir)
        .count() as u64;
    let symlinks = entries
        .iter()
        .filter(|entry| entry.kind == rz_core::EntryKind::Symlink)
        .count() as u64;
    if files != report.files || dirs != report.dirs || symlinks != report.symlinks {
        return Err(Error::Corrupt(
            "split archive entry count did not match its source".into(),
        ));
    }
    let mut buffer = vec![0; 256 * 1024];
    let mut bytes_done = 0u64;
    let mut files_done = 0u64;
    reader.for_each(&mut |entry, data| {
        cancel.check()?;
        if entry.kind == rz_core::EntryKind::File {
            loop {
                cancel.check()?;
                let n = data.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                bytes_done = bytes_done.saturating_add(n as u64);
                progress.update(Progress {
                    files_done,
                    files_total: report.files + report.dirs + report.symlinks,
                    bytes_done,
                    bytes_total: report.bytes,
                });
            }
            files_done += 1;
        } else {
            files_done += 1;
        }
        Ok(())
    })?;
    if bytes_done != report.bytes {
        return Err(Error::Corrupt(
            "split archive byte count did not match its source".into(),
        ));
    }
    Ok(())
}

fn verify_single_archive(
    path: &Path,
    format: OutputFormat,
    password: Option<&str>,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
    report: &CompressReport,
) -> Result<()> {
    cancel.check()?;
    // A 0-entry plain tar has only zero terminator blocks and no ustar header.
    if format == OutputFormat::Tar(rz_formats::Compression::None)
        && report.files == 0
        && report.dirs == 0
        && report.symlinks == 0
    {
        if fs::metadata(path)?.len() < 1024 {
            return Err(Error::Corrupt(
                "created empty tar archive is truncated".into(),
            ));
        }
        return Ok(());
    }
    let mut reader = rz_formats::open(path)?;
    reader.set_read_control(cancel.clone(), report.bytes.max(1));
    if let Some(password) = password.filter(|p| !p.is_empty()) {
        reader.set_password(password)?;
    }
    let entries = reader.entries()?;
    let files = entries
        .iter()
        .filter(|entry| entry.kind == rz_core::EntryKind::File)
        .count() as u64;
    let dirs = entries
        .iter()
        .filter(|entry| entry.kind == rz_core::EntryKind::Dir)
        .count() as u64;
    let symlinks = entries
        .iter()
        .filter(|entry| entry.kind == rz_core::EntryKind::Symlink)
        .count() as u64;
    let counts_ok = match format {
        OutputFormat::Single(_) => files == report.files,
        _ => files == report.files && dirs == report.dirs && symlinks == report.symlinks,
    };
    if !counts_ok {
        return Err(Error::Corrupt(
            "verified archive entry count did not match its source".into(),
        ));
    }
    let mut buffer = vec![0u8; 256 * 1024];
    let mut bytes_done = 0u64;
    let mut files_done = 0u64;
    let files_total = report.files + report.dirs + report.symlinks;
    reader.for_each(&mut |entry, data| {
        cancel.check()?;
        if entry.kind == rz_core::EntryKind::File {
            loop {
                cancel.check()?;
                let n = data.read(&mut buffer).map_err(|err| {
                    if cancel.is_cancelled() {
                        Error::Cancelled
                    } else {
                        Error::Corrupt(format!("{}: {err}", entry.path))
                    }
                })?;
                if n == 0 {
                    break;
                }
                bytes_done = bytes_done.saturating_add(n as u64);
                progress.update(Progress {
                    files_done,
                    files_total,
                    bytes_done,
                    bytes_total: report.bytes,
                });
            }
        }
        files_done += 1;
        Ok(())
    })?;
    if bytes_done != report.bytes {
        return Err(Error::Corrupt(
            "verified archive byte count did not match its source".into(),
        ));
    }
    reader.verify_integrity(cancel, progress, report.bytes.max(1))?;
    Ok(())
}

/// Removes only sources that were actually packed into the verified archive.
/// Directories are removed deepest-first with `remove_dir`, so any excluded or skipped
/// file inside a directory is never silently destroyed.
fn delete_archived_sources(items: &[Item], output: &Path) -> Result<()> {
    for item in items {
        if matches!(item.kind, ItemKind::File | ItemKind::Symlink(_))
            && !same_file(&item.abs, output)
        {
            match fs::remove_file(&item.abs) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(Error::Io(err)),
            }
        }
    }
    for item in items.iter().rev() {
        if matches!(item.kind, ItemKind::Dir) && !same_file(&item.abs, output) {
            match fs::remove_dir(&item.abs) {
                Ok(()) => {}
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                    ) => {}
                Err(err) => return Err(Error::Io(err)),
            }
        }
    }
    Ok(())
}

fn apply_include_filter(items: &mut Vec<Item>, include: &[String], report: &mut CompressReport) {
    let mut kept_leaf_paths: Vec<String> = Vec::new();
    let mut keep_flags = vec![false; items.len()];
    for (index, item) in items.iter().enumerate() {
        let clean = clean_path(&item.meta.name);
        if matches!(item.kind, ItemKind::File | ItemKind::Symlink(_))
            && include
                .iter()
                .any(|pat| pattern_matches_include(pat, &clean))
        {
            keep_flags[index] = true;
            kept_leaf_paths.push(clean);
        }
    }
    for (index, item) in items.iter().enumerate() {
        if matches!(item.kind, ItemKind::Dir) {
            let clean = clean_path(&item.meta.name);
            let matched_self = include
                .iter()
                .any(|pat| pattern_matches_include(pat, &clean));
            let has_descendant = kept_leaf_paths.iter().any(|leaf| is_within(leaf, &clean));
            if matched_self || has_descendant {
                keep_flags[index] = true;
            }
        }
    }
    let before = items.len();
    let mut idx = 0usize;
    items.retain(|_| {
        let keep = keep_flags[idx];
        idx += 1;
        keep
    });
    report.skipped = report.skipped.saturating_add((before - items.len()) as u64);
}

/// Whether `path` is a temporary file belonging to a run compressing to `output`.
fn is_our_temp(path: &Path, output: &Path) -> bool {
    path.parent() == output.parent()
        && path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(&temp_prefix(output)))
}

#[allow(clippy::too_many_arguments)]
fn walk(
    path: &Path,
    name: &str,
    output: &Path,
    format: OutputFormat,
    opts: &CreateOptions,
    state: &mut WalkState,
    items: &mut Vec<Item>,
    report: &mut CompressReport,
    cancel: &CancelToken,
) -> Result<()> {
    cancel.check()?;
    if !opts.exclude_patterns.is_empty()
        && opts
            .exclude_patterns
            .iter()
            .any(|pat| pattern_matches_exclude(pat, name))
    {
        report.skipped += 1;
        return Ok(());
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        match opts.symlink_policy {
            SymlinkPolicy::Skip => {
                report.skipped += 1;
                return Ok(());
            }
            SymlinkPolicy::Preserve => {
                if matches!(format, OutputFormat::Single(_)) {
                    report.skipped += 1;
                    return Ok(());
                }
                let Ok(raw_target) = fs::read_link(path) else {
                    report.skipped += 1;
                    return Ok(());
                };
                let Some(target_str) = raw_target.to_str() else {
                    report.skipped += 1;
                    return Ok(());
                };
                let Some((safe_target, _)) = safe_symlink_target(name, target_str) else {
                    report.skipped += 1;
                    return Ok(());
                };
                items.push(Item {
                    abs: path.to_path_buf(),
                    meta: NewEntry {
                        name: name.to_string(),
                        size: 0,
                        unix_mode: Some(0o120777),
                        modified: mtime_of(&meta),
                    },
                    kind: ItemKind::Symlink(safe_target),
                });
                return Ok(());
            }
            SymlinkPolicy::Follow => {
                let Ok(followed) = fs::metadata(path) else {
                    report.skipped += 1;
                    return Ok(());
                };
                return walk_resolved(
                    path, name, output, format, opts, &followed, state, items, report, cancel,
                );
            }
        }
    }
    walk_resolved(
        path, name, output, format, opts, &meta, state, items, report, cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn walk_resolved(
    path: &Path,
    name: &str,
    output: &Path,
    format: OutputFormat,
    opts: &CreateOptions,
    meta: &fs::Metadata,
    state: &mut WalkState,
    items: &mut Vec<Item>,
    report: &mut CompressReport,
    cancel: &CancelToken,
) -> Result<()> {
    // Never put the archive being written into itself.
    if meta.is_file() && (same_file(path, output) || is_our_temp(path, output)) {
        report.skipped += 1;
        return Ok(());
    }
    let new = NewEntry {
        name: name.to_string(),
        size: if meta.is_file() { meta.len() } else { 0 },
        unix_mode: mode_of(meta),
        modified: mtime_of(meta),
    };
    if meta.is_dir() {
        if !state.enter_dir(path, meta) {
            report.skipped += 1;
            return Ok(());
        }
        items.push(Item {
            abs: path.to_path_buf(),
            meta: new,
            kind: ItemKind::Dir,
        });
        let mut children: Vec<_> = fs::read_dir(path)?.collect::<std::io::Result<_>>()?;
        children.sort_by_key(|c| c.file_name());
        for child in children {
            let child_name = child.file_name().to_string_lossy().into_owned();
            walk(
                &child.path(),
                &format!("{name}/{child_name}"),
                output,
                format,
                opts,
                state,
                items,
                report,
                cancel,
            )?;
        }
    } else if meta.is_file() {
        items.push(Item {
            abs: path.to_path_buf(),
            meta: new,
            kind: ItemKind::File,
        });
    } else {
        report.skipped += 1;
    }
    Ok(())
}

/// A source file that is opened on first read and closed at its end, so a
/// backend holding thousands of pending sources does not run out of descriptors.
struct SourceFile<'a> {
    path: &'a Path,
    file: Option<Box<dyn Read + Send>>,
    opener: &'a dyn SourceOpener,
    done: bool,
    tracker: &'a Tracker<'a>,
}

impl Read for SourceFile<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        // Blocks while the task is paused; fails once it is cancelled.
        if self.tracker.check().is_err() {
            // `std::io::copy` retries Interrupted errors, so cancellation must
            // use an error kind that the copy loop returns to the caller.
            return Err(std::io::Error::other("cancelled"));
        }
        if self.file.is_none() {
            self.file = Some(self.opener.open(self.path)?);
        }
        let n = match self.file.as_mut() {
            Some(f) => f.read(buf)?,
            None => 0,
        };
        if n == 0 {
            self.file = None;
            self.done = true;
            self.tracker.file_done();
        } else {
            self.tracker.add_bytes(n as u64);
        }
        Ok(n)
    }
}

fn write_all(items: &[Item], tmp: &Path, context: WriteContext<'_>) -> Result<()> {
    let WriteContext {
        format,
        opts,
        cancel,
        progress,
        report,
        source_opener,
        writer_factory,
    } = context;
    let bytes_total = items.iter().map(|i| i.meta.size).sum();
    let tracker = Tracker::new(progress, cancel, items.len() as u64, bytes_total);
    let mut writer = writer_factory.create(tmp, format, opts)?;

    // Directories first: extractors then create parents before their contents.
    for item in items.iter().filter(|i| matches!(i.kind, ItemKind::Dir)) {
        cancel.check()?;
        writer.add_dir(&item.meta)?;
        report.dirs += 1;
        tracker.file_done();
    }

    for item in items {
        if let ItemKind::Symlink(target) = &item.kind {
            cancel.check()?;
            writer.add_symlink(&item.meta, target)?;
            report.symlinks += 1;
            tracker.file_done();
        }
    }

    let tracker_ref = &tracker;
    let mut files = items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::File))
        .map(|item| {
            let src: Box<dyn Read + Send + '_> = Box::new(SourceFile {
                path: &item.abs,
                file: None,
                opener: source_opener,
                done: false,
                tracker: tracker_ref,
            });
            let pair: Result<FileSource<'_>> = Ok((item.meta.clone(), src));
            pair
        });
    if let Err(e) = writer.add_files(&mut files) {
        // A cancelled read surfaces as an I/O error from the format backend.
        return Err(if cancel.is_cancelled() {
            Error::Cancelled
        } else {
            e
        });
    }
    cancel.check()?;
    writer.finish()?;
    report.files = items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::File))
        .count() as u64;
    report.bytes = bytes_total;
    tracker.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use rz_core::NoProgress;
    use std::io::Write;

    struct FailAfterPrefix {
        fail_name: String,
    }

    struct PrefixThenError {
        inner: File,
        remaining: usize,
    }

    impl Read for PrefixThenError {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.remaining == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected source read failure",
                ));
            }
            let available = buf.len().min(self.remaining);
            let n = self.inner.read(&mut buf[..available])?;
            self.remaining -= n;
            Ok(n)
        }
    }

    impl SourceOpener for FailAfterPrefix {
        fn open(&self, path: &Path) -> std::io::Result<Box<dyn Read + Send>> {
            let file = File::open(path)?;
            if path
                .file_name()
                .is_some_and(|n| n == self.fail_name.as_str())
            {
                Ok(Box::new(PrefixThenError {
                    inner: file,
                    remaining: 4096,
                }))
            } else {
                Ok(Box::new(file))
            }
        }
    }

    #[test]
    fn cancelled_source_read_returns_an_error_that_copy_will_not_retry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input");
        fs::write(&path, b"data").unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        let mut progress = NoProgress;
        let tracker = Tracker::new(&mut progress, &cancel, 1, 4);
        let opener = FileSourceOpener;
        let mut source = SourceFile {
            path: &path,
            file: None,
            opener: &opener,
            done: false,
            tracker: &tracker,
        };

        let error = source.read(&mut [0; 1]).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
    }

    #[derive(Clone, Copy)]
    enum WriteFailure {
        Entry,
        Finish,
    }

    struct FailingWriterFactory(WriteFailure);

    struct FailingWriter(WriteFailure);

    impl ArchiveWriterFactory for FailingWriterFactory {
        fn create(
            &self,
            path: &Path,
            _: OutputFormat,
            _: &CreateOptions,
        ) -> Result<Box<dyn ArchiveWriter>> {
            fs::write(path, b"partial archive bytes")?;
            Ok(Box::new(FailingWriter(self.0)))
        }
    }

    impl ArchiveWriter for FailingWriter {
        fn add_dir(&mut self, _: &NewEntry) -> Result<()> {
            Ok(())
        }
        fn add_file(&mut self, _: &NewEntry, src: &mut dyn Read) -> Result<()> {
            if matches!(self.0, WriteFailure::Entry) {
                let mut prefix = [0; 32];
                let _ = src.read(&mut prefix)?;
                return Err(Error::Io(std::io::Error::other("injected writer failure")));
            }
            std::io::copy(src, &mut std::io::sink())?;
            Ok(())
        }
        fn finish(self: Box<Self>) -> Result<()> {
            if matches!(self.0, WriteFailure::Finish) {
                Err(Error::Io(std::io::Error::other("injected finish failure")))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn a_midstream_source_error_removes_the_partial_archive_and_preserves_sources() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("input");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.txt"), b"a valid first file").unwrap();
        fs::write(src.join("b.bin"), vec![7; 32 * 1024]).unwrap();
        let before_a = fs::read(src.join("a.txt")).unwrap();
        let before_b = fs::read(src.join("b.bin")).unwrap();
        let output = dir.path().join("partial.zip");
        let source_opener = FailAfterPrefix {
            fail_name: "b.bin".into(),
        };
        let io = CompressionIo {
            source_opener: &source_opener,
            writer_factory: &FormatWriterFactory,
        };
        let result = compress_with_io(
            std::slice::from_ref(&src),
            &output,
            OutputFormat::Zip,
            &CreateOptions {
                threads: 1,
                ..CreateOptions::default()
            },
            &CancelToken::new(),
            &mut NoProgress,
            &io,
        );
        assert!(
            matches!(result, Err(Error::Io(ref e)) if e.kind() == std::io::ErrorKind::PermissionDenied)
        );
        assert!(!output.exists());
        assert!(fs::read_dir(dir.path()).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".partial.zip.rz-")));
        assert_eq!(fs::read(src.join("a.txt")).unwrap(), before_a);
        assert_eq!(fs::read(src.join("b.bin")).unwrap(), before_b);
    }

    #[test]
    fn writer_and_finish_errors_never_publish_or_leave_partial_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("input");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("file.bin"), vec![9; 64 * 1024]).unwrap();
        for (name, phase) in [
            ("entry.zip", WriteFailure::Entry),
            ("finish.zip", WriteFailure::Finish),
        ] {
            let output = dir.path().join(name);
            let writer_factory = FailingWriterFactory(phase);
            let io = CompressionIo {
                source_opener: &FileSourceOpener,
                writer_factory: &writer_factory,
            };
            let result = compress_with_io(
                std::slice::from_ref(&src),
                &output,
                OutputFormat::Zip,
                &CreateOptions::default(),
                &CancelToken::new(),
                &mut NoProgress,
                &io,
            );
            assert!(matches!(result, Err(Error::Io(_))), "{name}: {result:?}");
            assert!(!output.exists(), "{name} was published");
            assert!(
                fs::read_dir(dir.path()).unwrap().all(|e| !e
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!(".{name}.rz-"))),
                "{name} left a temp file"
            );
        }
    }

    #[test]
    fn a_volume_publish_race_rolls_back_our_parts_and_preserves_replacements() {
        for (name, format) in [
            ("race.zip", OutputFormat::Zip),
            ("race.7z", OutputFormat::SevenZ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let output = dir.path().join(name);
            let targets = volume_targets(&output, format, 3).unwrap();
            let order: Vec<usize> = if matches!(format, OutputFormat::SevenZ) {
                (0..targets.len()).rev().collect()
            } else {
                (0..targets.len()).collect()
            };
            let parts = (0..targets.len())
                .map(|index| {
                    let mut part = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
                    writeln!(part, "staged part {index}").unwrap();
                    part
                })
                .collect();
            let mut published = Vec::new();

            let result = publish_volume_parts_with(parts, &targets, format, |index| {
                published.push(index);
                if published.len() == 1 {
                    fs::remove_file(&targets[index]).unwrap();
                    fs::write(&targets[index], b"replaced concurrently").unwrap();
                } else if published.len() == 2 {
                    fs::write(&targets[order[2]], b"created concurrently").unwrap();
                }
            });

            assert!(matches!(
                result,
                Err(Error::Io(ref error)) if error.kind() == std::io::ErrorKind::AlreadyExists
            ));
            assert_eq!(published.as_slice(), &order[..2]);
            assert_eq!(
                fs::read(&targets[order[0]]).unwrap(),
                b"replaced concurrently"
            );
            assert!(
                !targets[order[1]].exists(),
                "an owned published volume remained"
            );
            assert_eq!(
                fs::read(&targets[order[2]]).unwrap(),
                b"created concurrently"
            );
            assert_eq!(
                fs::read_dir(dir.path()).unwrap().count(),
                2,
                "staged volumes remained"
            );
        }
    }
}
