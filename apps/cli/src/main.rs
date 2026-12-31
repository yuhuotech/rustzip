//! `rz` command line. Mirrors the 7z verbs and adds edit, compare, convert, repair and hash.

use rz_app::browse::format_time;
use rz_app::cli as archive_ops;
use rz_app::hash::HashAlgorithm;
use rz_app::modify::Edit;
use rz_app::settings::OnConflict;
use rz_core::{
    CancelToken, CompressionMethodChoice, CreateOptions, EntryKind, Error, Progress, ProgressSink,
    Result, SymlinkPolicy,
};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::OnceLock;
use std::time::Instant;
use zeroize::Zeroizing;

const USAGE: &str = "RustZIP\n\n\
Usage:\n  \
rz --version | -V                                                 show version\n  \
rz a <archive> <path>... [-l 0-9] [-m method] [-p -|@file] [-t threads] [-v size] [-d size] [-s size|off]\n       [--portable] [--verify] [--delete-sources] [--no-encrypt-headers] [--comment text]\n       [-i glob]... [-x glob]... [--symlinks skip|preserve|follow]\n                                                                  create archive\n  \
rz l <archive> [-p -|@file] [-e charset] [-v|--verbose] [--json]  list contents\n  \
rz x <archive> [entry-or-glob...] [-o dir] [--smart] [--stdout] [-i glob]... [-x glob]...\n       [--symlinks skip|preserve|follow] [-p -|@file] [-t threads] [-e charset] [-y|-n]\n                                                                  extract with paths\n  \
rz e <archive> [entry-or-glob...] [-o dir] [--stdout] [-i glob]... [-x glob]...\n       [-p -|@file] [-t threads] [-e charset] [-y|-n]             extract flat (ignore folders)\n  \
rz t <archive> [-p -|@file] [-e charset]                          test integrity\n  \
rz u <archive> <path>... [--into dir] [-l 0-9] [-p -|@file] [-e charset] [-t threads]\n                                                                  add/update files in archive\n  \
rz d <archive> <entry>... [-l 0-9] [-p -|@file] [-e charset] [-t threads]\n                                                                  delete entries from archive\n  \
rz rn <archive> <old> <new> [-l 0-9] [-p -|@file] [-e charset] [-t threads]\n                                                                  rename entry in archive\n  \
rz mkdir <archive> <dir> [-l 0-9] [-p -|@file] [-e charset] [-t threads]\n                                                                  create folder in archive\n  \
rz diff <left> <right> [-p -|@file] [--left-password -|@file] [--right-password -|@file] [-e charset]\n                                                                  compare archive paths and file contents\n  \
rz c|convert <archive> <output> [-p -|@file] [-q -|@file] [-e charset] [-l 0-9] [-m method]\n       [-t threads] [-v size] [-d size] [-s size|off] [--portable] [--no-encrypt-headers] [--comment text]\n                                                                  convert to output format\n  \
rz r|repair <archive> <output> [-p -|@file] [-q -|@file] [-e charset] [-l 0-9] [-m method]\n       [-t threads] [-v size] [-d size] [-s size|off]             repair ZIP / 7z into a new archive\n  \
rz h <file>... [-a crc32|sha256|blake3]                           calculate hashes\n\n\
-e names the character set of old zip file names (gbk, shift_jis, euc-kr, ...); it is guessed by default.\n\
-a selects CRC32, SHA-256 or BLAKE3; omitting it prints all three.\n\
-m selects store, deflate, bzip2, zstd or lzma2 (auto picks the format default).\n\
-i / -x include or exclude glob patterns (*, ?, **); may be repeated.\n\
-p - prompts for a password without echoing it; -p @file reads its first line from a file.\n\
-p is the source password for c / r; -q is the output password for c / r.\n\
-p applies to both archives in diff; side-specific options override one archive.\n\
-v sets the maximum volume size (e.g. 700M or 2G) on a/c/r, or enables verbose columns on l.\n\
-d sets the LZMA2 dictionary size, e.g. 8M (7z only; bounded by the memory budget).\n\
-s sets the maximum 7z solid block size, e.g. 256M; use 0 or off for non-solid blocks.\n\n\
Create formats: .zip .7z .tar .tar.gz .tar.xz .tar.zst .tar.bz2 .tar.lz4\n\
                (also .tgz .txz .tzst .tbz2)\n\
                .gz .xz .zst .bz2 .lz4 (one file)\n\
Read formats:   all of the above (including .z01/.zip, .zip.001, .7z.001, .tar.*.001 volumes),\n\
                plus .iso .cab .cpio .ar .lha .lzh .xar .rpm .chm (.deb uses AR)\n\
                WIM stored/XPRESS/LZX/LZMS, DMG raw/zlib HFS+/APFS,\n\
                NSIS Copy/Deflate/LZMA/bzip2 (format restrictions apply)\n\
                .rar is available only when built with the optional `rar` feature\n";

#[derive(Default)]
struct Args {
    positional: Vec<String>,
    out: Option<PathBuf>,
    into: Option<String>,
    password: Option<Zeroizing<String>>,
    password_source: Option<PasswordSource>,
    left_password_source: Option<PasswordSource>,
    right_password_source: Option<PasswordSource>,
    output_password: Option<Zeroizing<String>>,
    output_password_source: Option<PasswordSource>,
    level: Option<u32>,
    threads: Option<usize>,
    encoding: Option<String>,
    overwrite: Option<OnConflict>,
    volume_size: Option<u64>,
    dictionary_size: Option<u32>,
    solid_block_size: Option<u64>,
    hash_algorithm: Option<HashAlgorithm>,
    method: Option<CompressionMethodChoice>,
    symlinks: Option<SymlinkPolicy>,
    include_patterns: Vec<String>,
    exclude_patterns: Vec<String>,
    comment: Option<String>,
    portable: bool,
    verify: bool,
    delete_sources: bool,
    no_encrypt_headers: bool,
    smart: bool,
    stdout: bool,
    verbose: bool,
    json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PasswordSource {
    Prompt,
    File(PathBuf),
}

fn resolve_password(
    source: Option<PasswordSource>,
    prompt: &str,
) -> std::result::Result<Option<Zeroizing<String>>, String> {
    let Some(source) = source else {
        return Ok(None);
    };
    let password = match source {
        PasswordSource::Prompt => Zeroizing::new(
            rpassword::prompt_password(prompt)
                .map_err(|error| format!("could not read password: {error}"))?,
        ),
        PasswordSource::File(path) => {
            let file = std::fs::File::open(path)
                .map_err(|_| "could not read password file".to_string())?;
            let mut password = Zeroizing::new(String::new());
            file.take(4097)
                .read_to_string(&mut password)
                .map_err(|_| "password file is not valid UTF-8".to_string())?;
            if password.len() > 4096 {
                return Err("password file exceeds 4 KiB".into());
            }
            if password.ends_with('\n') {
                password.pop();
                if password.ends_with('\r') {
                    password.pop();
                }
            }
            password
        }
    };
    Ok(Some(password))
}

fn cancel_token() -> std::result::Result<CancelToken, String> {
    static TOKEN: OnceLock<std::result::Result<CancelToken, String>> = OnceLock::new();
    TOKEN
        .get_or_init(|| {
            let token = CancelToken::new();
            let signal_token = token.clone();
            ctrlc::set_handler(move || signal_token.cancel())
                .map_err(|error| format!("cannot install Ctrl+C handler: {error}"))?;
            Ok(token)
        })
        .clone()
}

#[derive(Default)]
struct TerminalProgress {
    last_update: Option<Instant>,
    line_open: bool,
}

impl ProgressSink for TerminalProgress {
    fn update(&mut self, progress: Progress) {
        let now = Instant::now();
        let complete = (progress.bytes_total > 0 && progress.bytes_done >= progress.bytes_total)
            || (progress.files_total > 0 && progress.files_done >= progress.files_total);
        if self
            .last_update
            .is_some_and(|last| now.duration_since(last).as_millis() < 150)
            && !complete
        {
            return;
        }
        self.last_update = Some(now);
        if progress.bytes_total > 0 {
            let percent =
                (u128::from(progress.bytes_done) * 100 / u128::from(progress.bytes_total)).min(100);
            eprint!(
                "\r{percent:>3}%  {} / {} bytes",
                progress.bytes_done, progress.bytes_total
            );
            self.line_open = true;
            if progress.bytes_done >= progress.bytes_total {
                eprintln!();
                self.line_open = false;
            }
        } else {
            eprint!(
                "\r{} items, {} bytes",
                progress.files_done, progress.bytes_done
            );
            self.line_open = true;
            if progress.files_total > 0 && progress.files_done >= progress.files_total {
                eprintln!();
                self.line_open = false;
            }
        }
    }
}

impl Drop for TerminalProgress {
    fn drop(&mut self) {
        if self.line_open {
            eprintln!();
        }
    }
}

fn parse(cmd: &str, args: &[String]) -> std::result::Result<Args, String> {
    let mut a = Args::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match arg.as_str() {
            "-o" => a.out = Some(PathBuf::from(value("-o")?)),
            "--into" => a.into = Some(value("--into")?),
            "-p" => {
                let value = value("-p")?;
                a.password_source = Some(parse_password_source(&value, "-p")?);
            }
            "--left-password" => {
                let value = value("--left-password")?;
                a.left_password_source = Some(parse_password_source(&value, "--left-password")?);
            }
            "--right-password" => {
                let value = value("--right-password")?;
                a.right_password_source = Some(parse_password_source(&value, "--right-password")?);
            }
            "-q" => {
                let value = value("-q")?;
                a.output_password_source = Some(parse_password_source(&value, "-q")?);
            }
            "-e" => a.encoding = Some(value("-e")?),
            "-l" => {
                let v = value("-l")?;
                a.level = Some(
                    v.parse::<u32>()
                        .ok()
                        .filter(|l| *l <= 9)
                        .ok_or_else(|| format!("-l expects 0-9, got {v}"))?,
                );
            }
            "-m" | "--method" => {
                let v = value(arg)?;
                a.method = Some(match v.to_ascii_lowercase().as_str() {
                    "auto" => CompressionMethodChoice::Auto,
                    "store" | "copy" => CompressionMethodChoice::Store,
                    "deflate" => CompressionMethodChoice::Deflate,
                    "bzip2" | "bz2" => CompressionMethodChoice::Bzip2,
                    "zstd" | "zst" => CompressionMethodChoice::Zstd,
                    "lzma2" => CompressionMethodChoice::Lzma2,
                    other => {
                        return Err(format!(
                            "{arg} expects auto, store, deflate, bzip2, zstd or lzma2, got {other}"
                        ))
                    }
                });
            }
            "-t" => {
                let v = value("-t")?;
                a.threads = Some(
                    v.parse::<usize>()
                        .ok()
                        .filter(|t| (1..=256).contains(t))
                        .ok_or_else(|| format!("-t expects 1-256, got {v}"))?,
                );
            }
            "-v" if cmd == "l" => a.verbose = true,
            "--verbose" => a.verbose = true,
            "-v" => a.volume_size = Some(parse_size("-v", &value("-v")?)?),
            "--json" => a.json = true,
            "-d" => {
                let bytes = parse_size("-d", &value("-d")?)?;
                a.dictionary_size =
                    Some(u32::try_from(bytes).map_err(|_| "-d size is out of range".to_string())?);
            }
            "-s" => {
                let size = value("-s")?;
                a.solid_block_size = Some(if size.eq_ignore_ascii_case("off") || size == "0" {
                    0
                } else {
                    parse_size("-s", &size)?
                });
            }
            "-a" => {
                a.hash_algorithm = Some(match value("-a")?.to_ascii_lowercase().as_str() {
                    "crc32" | "crc-32" => HashAlgorithm::Crc32,
                    "sha256" | "sha-256" => HashAlgorithm::Sha256,
                    "blake3" => HashAlgorithm::Blake3,
                    other => {
                        return Err(format!("-a expects crc32, sha256 or blake3, got {other}"))
                    }
                })
            }
            "-i" | "--include" => a.include_patterns.push(value(arg)?),
            "-x" | "--exclude" => a.exclude_patterns.push(value(arg)?),
            "--symlinks" => {
                let v = value("--symlinks")?;
                a.symlinks = Some(match v.to_ascii_lowercase().as_str() {
                    "skip" => SymlinkPolicy::Skip,
                    "preserve" => SymlinkPolicy::Preserve,
                    "follow" => SymlinkPolicy::Follow,
                    other => {
                        return Err(format!(
                            "--symlinks expects skip, preserve or follow, got {other}"
                        ))
                    }
                });
            }
            "--comment" => a.comment = Some(value("--comment")?),
            "--portable" => a.portable = true,
            "--verify" => a.verify = true,
            "--delete-sources" => a.delete_sources = true,
            "--no-encrypt-headers" => a.no_encrypt_headers = true,
            "--smart" => a.smart = true,
            "--stdout" | "-so" => a.stdout = true,
            "-y" => a.overwrite = Some(OnConflict::Replace),
            "-n" => a.overwrite = Some(OnConflict::Skip),
            f if f.starts_with('-') && f.len() > 1 => return Err(format!("unknown option {f}")),
            _ => a.positional.push(arg.clone()),
        }
    }
    Ok(a)
}

fn parse_password_source(value: &str, flag: &str) -> std::result::Result<PasswordSource, String> {
    if value == "-" {
        Ok(PasswordSource::Prompt)
    } else if let Some(path) = value.strip_prefix('@').filter(|path| !path.is_empty()) {
        Ok(PasswordSource::File(PathBuf::from(path)))
    } else {
        Err(format!(
            "{flag} accepts '-' for a hidden prompt or '@file' for a password file; literal passwords are not accepted"
        ))
    }
}

fn parse_size(flag: &str, value: &str) -> std::result::Result<u64, String> {
    let split = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    let (digits, suffix) = value.split_at(split);
    let number = digits
        .parse::<u64>()
        .map_err(|_| format!("{flag} expects a positive byte size, got {value}"))?;
    let multiplier = match suffix.to_ascii_lowercase().as_str() {
        "" => 1,
        "k" | "kb" => 1u64 << 10,
        "m" | "mb" => 1u64 << 20,
        "g" | "gb" => 1u64 << 30,
        _ => return Err(format!("{flag} suffix must be K, M, or G, got {value}")),
    };
    number
        .checked_mul(multiplier)
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("{flag} size is out of range: {value}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("rz: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> std::result::Result<(), String> {
    let Some((cmd, rest)) = args.split_first() else {
        print!("{USAGE}");
        return Ok(());
    };
    if matches!(cmd.as_str(), "-h" | "--help" | "help") {
        print!("{USAGE}");
        return Ok(());
    }
    if matches!(cmd.as_str(), "-V" | "--version" | "version") {
        println!("RustZIP {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let mut a = parse(cmd, rest)?;
    if cmd == "h" {
        if a.password_source.is_some()
            || a.left_password_source.is_some()
            || a.right_password_source.is_some()
            || a.output_password_source.is_some()
        {
            return Err("hashing does not use an archive password".into());
        }
        return hash_cmd(&a);
    }
    if cmd == "diff" {
        return compare_cmd(&mut a);
    }
    if a.left_password_source.is_some() || a.right_password_source.is_some() {
        return Err("side-specific passwords are only used by diff".into());
    }
    let recover = match cmd.as_str() {
        "c" | "convert" => Some(false),
        "r" | "repair" => Some(true),
        _ => None,
    };
    if let Some(recover) = recover {
        if a.out.is_some() || a.overwrite.is_some() {
            return Err("-o, -y and -n do not apply to conversion or repair".into());
        }
        if a.positional.len() != 2 {
            return Err(format!(
                "{} requires a source archive and a new output path\n\n{USAGE}",
                if recover { "repair" } else { "convert" }
            ));
        }
        a.password = resolve_password(a.password_source.take(), "Source password: ")?;
        a.output_password = resolve_password(a.output_password_source.take(), "Output password: ")?;
        return transform_cmd(&a, recover).map_err(|error| error.to_string());
    }
    if a.output_password_source.is_some() {
        return Err("-q is only used by convert and repair".into());
    }
    if !matches!(
        cmd.as_str(),
        "a" | "l" | "x" | "e" | "t" | "u" | "d" | "rn" | "mkdir"
    ) {
        return Err(format!("unknown command {cmd}\n\n{USAGE}"));
    }
    let Some(archive) = a.positional.first().map(PathBuf::from) else {
        return Err(format!("{cmd}: missing archive path\n\n{USAGE}"));
    };
    if cmd == "a" && a.positional.len() == 1 {
        return Err(Error::Unsupported("nothing to add".into()).to_string());
    }
    a.password = resolve_password(a.password_source.take(), "Password: ")?;
    let result = match cmd.as_str() {
        "a" => add(&archive, &a),
        "l" => list(&archive, &a),
        "x" => extract_cmd(&archive, &a, false),
        "e" => extract_cmd(&archive, &a, true),
        "t" => test(&archive, &a),
        "u" => update_cmd(&archive, &a),
        "d" => delete_cmd(&archive, &a),
        "rn" => rename_cmd(&archive, &a),
        "mkdir" => mkdir_cmd(&archive, &a),
        _ => Err(Error::Unsupported(format!("unknown command {cmd}"))),
    };
    result.map_err(|e| e.to_string())
}

fn compare_cmd(args: &mut Args) -> std::result::Result<(), String> {
    if args.out.is_some()
        || args.output_password_source.is_some()
        || args.level.is_some()
        || args.threads.is_some()
        || args.volume_size.is_some()
        || args.dictionary_size.is_some()
        || args.solid_block_size.is_some()
        || args.overwrite.is_some()
    {
        return Err("diff accepts only password and encoding options".into());
    }
    if args.positional.len() != 2 {
        return Err(format!("diff requires two archive paths\n\n{USAGE}"));
    }
    let has_specific_password =
        args.left_password_source.is_some() || args.right_password_source.is_some();
    let (left_password, right_password) = if has_specific_password {
        let shared = args.password_source.take();
        let left_source = args.left_password_source.take().or_else(|| shared.clone());
        let right_source = args.right_password_source.take().or(shared);
        (
            resolve_password(left_source, "Left archive password: ")?,
            resolve_password(right_source, "Right archive password: ")?,
        )
    } else {
        let left = resolve_password(args.password_source.take(), "Archive password: ")?;
        let right = left
            .as_ref()
            .map(|password| Zeroizing::new(password.as_str().to_owned()));
        (left, right)
    };
    let cancel = cancel_token()?;
    let mut progress = TerminalProgress::default();
    let report = rz_app::compare::compare_archives(
        Path::new(&args.positional[0]),
        Path::new(&args.positional[1]),
        rz_app::compare::CompareOptions {
            left_password,
            right_password,
            encoding: args.encoding.clone(),
            limits: rz_app::Settings::default().extract_options(None),
        },
        &cancel,
        &mut progress,
    )
    .map_err(|error| error.to_string())?;
    for difference in &report.differences {
        let status = match difference.kind {
            rz_app::compare::DifferenceKind::Added => "ADDED",
            rz_app::compare::DifferenceKind::Removed => "REMOVED",
            rz_app::compare::DifferenceKind::Changed => "CHANGED",
            rz_app::compare::DifferenceKind::TypeChanged => "TYPE CHANGED",
            rz_app::compare::DifferenceKind::NotCompared => "NOT COMPARED",
        };
        println!("{status}  {}", difference.path);
    }
    println!(
        "Compared {} with {}: {} added, {} removed, {} changed, {} type changes, {} not compared; {} bytes hashed",
        report.left_format,
        report.right_format,
        report.counts.added,
        report.counts.removed,
        report.counts.changed,
        report.counts.type_changed,
        report.counts.not_compared,
        report.bytes_hashed
    );
    Ok(())
}

fn hash_cmd(args: &Args) -> std::result::Result<(), String> {
    if args.positional.is_empty() {
        return Err(format!("h: missing file path\n\n{USAGE}"));
    }
    let algorithms = args.hash_algorithm.map_or_else(
        || {
            vec![
                HashAlgorithm::Crc32,
                HashAlgorithm::Sha256,
                HashAlgorithm::Blake3,
            ]
        },
        |algorithm| vec![algorithm],
    );
    let cancel = cancel_token()?;
    let mut progress = TerminalProgress::default();
    for item in &args.positional {
        let path = PathBuf::from(item);
        let results = rz_app::hash::hash_file(&path, &algorithms, &cancel, &mut progress)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        for result in results {
            println!("{}  {}  {}", result.algorithm.name(), result.hex, item);
        }
    }
    Ok(())
}

fn add(archive: &Path, a: &Args) -> Result<()> {
    let sources: Vec<PathBuf> = a.positional[1..].iter().map(PathBuf::from).collect();
    if sources.is_empty() {
        return Err(Error::Unsupported("nothing to add".into()));
    }
    let opts = CreateOptions {
        level: a.level.unwrap_or(6),
        password: a
            .password
            .as_ref()
            .map(|password| password.as_str().to_owned()),
        threads: a.threads.unwrap_or(0),
        volume_size: a.volume_size,
        dictionary_size: a.dictionary_size,
        solid_block_size: a.solid_block_size,
        portable: a.portable,
        symlink_policy: a.symlinks.unwrap_or_default(),
        method: a.method.unwrap_or_default(),
        encrypt_headers: !a.no_encrypt_headers,
        archive_comment: a.comment.clone(),
        include_patterns: a.include_patterns.clone(),
        exclude_patterns: a.exclude_patterns.clone(),
        verify_after_create: a.verify,
        delete_sources_after_verify: a.delete_sources,
        ..CreateOptions::default()
    };
    let cancel = cancel_token().map_err(|error| Error::Io(std::io::Error::other(error)))?;
    let mut progress = TerminalProgress::default();
    let rep = archive_ops::create_archive(&sources, archive, &opts, &cancel, &mut progress)?;
    println!(
        "{}: {} files, {} dirs, {} bytes ({} skipped)",
        archive.display(),
        rep.files,
        rep.dirs,
        rep.bytes,
        rep.skipped
    );
    Ok(())
}

fn list(path: &Path, a: &Args) -> Result<()> {
    let cancel = cancel_token().map_err(|error| Error::Io(std::io::Error::other(error)))?;
    let mut progress = TerminalProgress::default();
    let listing = archive_ops::list_archive(
        path,
        a.password.as_ref().map(|password| password.as_str()),
        a.encoding.as_deref(),
        &cancel,
        &mut progress,
    )?;
    if a.json {
        println!("{}", archive_ops::format_listing_json(&listing)?);
        return Ok(());
    }
    let mut total = 0u64;
    if a.verbose {
        println!(
            "{:>12}  {:>12}  {:8}  {:8}  {:16}  Name",
            "Size", "Packed", "Method", "CRC32", "Modified"
        );
        for e in &listing.entries {
            total = total.saturating_add(e.size);
            let packed = e
                .packed_size
                .map_or_else(|| "-".to_string(), |n| n.to_string());
            let method = e.method.as_deref().unwrap_or("-");
            let crc = e
                .crc32
                .map_or_else(|| "-".to_string(), |c| format!("{c:08x}"));
            let mtime = e.modified.map_or_else(|| "-".to_string(), format_time);
            let lock = if e.encrypted { " *" } else { "" };
            let slash = if e.kind == EntryKind::Dir { "/" } else { "" };
            let link = e
                .link_target
                .as_deref()
                .map_or_else(String::new, |t| format!(" -> {t}"));
            println!(
                "{:>12}  {:>12}  {:8}  {:8}  {:16}  {}{slash}{link}{lock}",
                e.size,
                packed,
                method,
                crc,
                mtime,
                e.path.trim_end_matches('/')
            );
        }
        if let Some(comment) = listing.comment.as_deref() {
            println!("Comment: {comment}");
        }
        let solid = if listing.solid { ", solid" } else { "" };
        println!(
            "{:>12}  {} entries ({}{solid})",
            total,
            listing.entries.len(),
            listing.format
        );
    } else {
        println!("{:>12}  Name", "Size");
        for e in &listing.entries {
            total = total.saturating_add(e.size);
            let lock = if e.encrypted { " *" } else { "" };
            let slash = if e.kind == EntryKind::Dir { "/" } else { "" };
            println!(
                "{:>12}  {}{slash}{lock}",
                e.size,
                e.path.trim_end_matches('/')
            );
        }
        println!(
            "{:>12}  {} entries ({})",
            total,
            listing.entries.len(),
            listing.format
        );
    }
    Ok(())
}

fn extract_cmd(archive: &Path, a: &Args, flatten: bool) -> Result<()> {
    let cancel = cancel_token().map_err(|error| Error::Io(std::io::Error::other(error)))?;
    let mut only_paths = Vec::new();
    let mut include_patterns = a.include_patterns.clone();
    for item in a.positional.iter().skip(1) {
        if item.contains(['*', '?']) {
            include_patterns.push(item.clone());
        } else {
            only_paths.push(item.clone());
        }
    }
    let only = (!only_paths.is_empty()).then_some(only_paths);
    if a.stdout {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        archive_ops::extract_to_writer(
            archive,
            only.as_deref(),
            &include_patterns,
            &a.exclude_patterns,
            a.password.as_ref().map(|p| p.as_str()),
            a.encoding.as_deref(),
            &mut out,
            &cancel,
        )?;
        return Ok(());
    }
    let dest = a.out.clone().unwrap_or_else(|| PathBuf::from("."));
    let mut progress = TerminalProgress::default();
    let rep = archive_ops::extract_archive(
        archive,
        &dest,
        archive_ops::CliExtractOptions {
            password: a
                .password
                .as_ref()
                .map(|password| password.as_str().to_owned()),
            encoding: a.encoding.clone(),
            threads: a.threads.unwrap_or(0),
            conflict: a.overwrite.unwrap_or(OnConflict::Rename),
            only,
            include_patterns,
            exclude_patterns: a.exclude_patterns.clone(),
            flatten,
            smart: a.smart,
            symlink_policy: a.symlinks.unwrap_or_default(),
        },
        &cancel,
        &mut progress,
    )?;
    println!(
        "{} files, {} dirs, {} bytes ({} skipped)",
        rep.files, rep.dirs, rep.bytes, rep.skipped
    );
    Ok(())
}

fn update_cmd(archive: &Path, a: &Args) -> Result<()> {
    let sources: Vec<PathBuf> = a.positional[1..].iter().map(PathBuf::from).collect();
    if sources.is_empty() {
        return Err(Error::Unsupported("u: missing source path to add".into()));
    }
    let cancel = cancel_token().map_err(|error| Error::Io(std::io::Error::other(error)))?;
    let mut progress = TerminalProgress::default();
    let rep = archive_ops::edit_archive_cli(
        archive,
        &Edit::Add {
            into: a.into.clone().unwrap_or_default(),
            sources,
        },
        a.password.as_ref().map(|p| p.as_str().to_owned()),
        a.encoding.as_deref(),
        a.level.unwrap_or(6),
        a.threads.unwrap_or(0),
        &cancel,
        &mut progress,
    )?;
    println!(
        "Updated {}: {} entries, {} bytes",
        archive.display(),
        rep.files,
        rep.bytes
    );
    Ok(())
}

fn delete_cmd(archive: &Path, a: &Args) -> Result<()> {
    let entries: Vec<String> = a.positional[1..].to_vec();
    if entries.is_empty() {
        return Err(Error::Unsupported("d: missing entry path to delete".into()));
    }
    let cancel = cancel_token().map_err(|error| Error::Io(std::io::Error::other(error)))?;
    let mut progress = TerminalProgress::default();
    let rep = archive_ops::edit_archive_cli(
        archive,
        &Edit::Delete(entries),
        a.password.as_ref().map(|p| p.as_str().to_owned()),
        a.encoding.as_deref(),
        a.level.unwrap_or(6),
        a.threads.unwrap_or(0),
        &cancel,
        &mut progress,
    )?;
    println!(
        "Updated {}: {} entries, {} bytes",
        archive.display(),
        rep.files,
        rep.bytes
    );
    Ok(())
}

fn rename_cmd(archive: &Path, a: &Args) -> Result<()> {
    if a.positional.len() != 3 {
        return Err(Error::Unsupported(
            "rn: expects <archive> <old-path> <new-name>".into(),
        ));
    }
    let cancel = cancel_token().map_err(|error| Error::Io(std::io::Error::other(error)))?;
    let mut progress = TerminalProgress::default();
    let rep = archive_ops::edit_archive_cli(
        archive,
        &Edit::Rename {
            path: a.positional[1].clone(),
            new_name: a.positional[2].clone(),
        },
        a.password.as_ref().map(|p| p.as_str().to_owned()),
        a.encoding.as_deref(),
        a.level.unwrap_or(6),
        a.threads.unwrap_or(0),
        &cancel,
        &mut progress,
    )?;
    println!(
        "Renamed in {}: {} entries, {} bytes",
        archive.display(),
        rep.files,
        rep.bytes
    );
    Ok(())
}

fn mkdir_cmd(archive: &Path, a: &Args) -> Result<()> {
    if a.positional.len() != 2 {
        return Err(Error::Unsupported("mkdir: expects <archive> <dir>".into()));
    }
    let cancel = cancel_token().map_err(|error| Error::Io(std::io::Error::other(error)))?;
    let mut progress = TerminalProgress::default();
    let rep = archive_ops::edit_archive_cli(
        archive,
        &Edit::Mkdir(a.positional[1].clone()),
        a.password.as_ref().map(|p| p.as_str().to_owned()),
        a.encoding.as_deref(),
        a.level.unwrap_or(6),
        a.threads.unwrap_or(0),
        &cancel,
        &mut progress,
    )?;
    println!(
        "Updated {}: {} entries, {} bytes",
        archive.display(),
        rep.files,
        rep.bytes
    );
    Ok(())
}

/// Reads every file through the decoder and checks its checksum, writing nothing.
fn test(path: &Path, a: &Args) -> Result<()> {
    let cancel = cancel_token().map_err(|error| Error::Io(std::io::Error::other(error)))?;
    let mut progress = TerminalProgress::default();
    let report = archive_ops::test_archive(
        path,
        a.password.as_ref().map(|password| password.as_str()),
        a.encoding.as_deref(),
        &cancel,
        &mut progress,
    )?;
    println!(
        "OK: {} entries, {} bytes verified",
        report.entries, report.bytes
    );
    Ok(())
}

fn transform_cmd(a: &Args, recover: bool) -> Result<()> {
    let source = Path::new(&a.positional[0]);
    let output = Path::new(&a.positional[1]);
    let cancel = cancel_token().map_err(|error| Error::Io(std::io::Error::other(error)))?;
    let mut progress = TerminalProgress::default();
    let report = archive_ops::transform_archive(
        source,
        output,
        archive_ops::CliTransformOptions {
            input_password: a
                .password
                .as_ref()
                .map(|password| Zeroizing::new(password.as_str().to_owned())),
            output_password: a
                .output_password
                .as_ref()
                .map(|password| Zeroizing::new(password.as_str().to_owned())),
            encoding: a.encoding.clone(),
            threads: a.threads.unwrap_or(0),
            level: a.level.unwrap_or(6),
            volume_size: a.volume_size,
            dictionary_size: a.dictionary_size,
            solid_block_size: a.solid_block_size,
            method: a.method.unwrap_or_default(),
            encrypt_headers: !a.no_encrypt_headers,
            archive_comment: a.comment.clone(),
            portable: a.portable,
        },
        recover,
        &cancel,
        &mut progress,
    )?;
    if recover {
        println!(
            "Recovered {} items, {} bytes; skipped {} -> {}",
            report.files,
            report.bytes,
            report.skipped,
            output.display()
        );
        for issue in report.issues {
            eprintln!("warning: {issue}");
        }
    } else {
        println!(
            "Converted {} items, {} bytes -> {}",
            report.files,
            report.bytes,
            output.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_flags_and_positionals() {
        let a = parse(
            "a",
            &s(&[
                "x.zip",
                "-o",
                "out",
                "-p",
                "@password",
                "-q",
                "@output-password",
                "-l",
                "9",
                "-m",
                "zstd",
                "-t",
                "4",
                "-v",
                "700M",
                "-d",
                "8M",
                "-s",
                "256M",
                "-i",
                "*.rs",
                "-x",
                ".git",
                "--portable",
                "--verify",
                "--delete-sources",
                "--no-encrypt-headers",
                "--comment",
                "hello",
                "--symlinks",
                "follow",
                "-y",
            ]),
        )
        .unwrap_or_default();
        assert_eq!(a.positional, vec!["x.zip"]);
        assert_eq!(a.out, Some(PathBuf::from("out")));
        assert_eq!(
            a.password_source,
            Some(PasswordSource::File(PathBuf::from("password")))
        );
        assert_eq!(
            a.output_password_source,
            Some(PasswordSource::File(PathBuf::from("output-password")))
        );
        assert_eq!(a.level, Some(9));
        assert_eq!(a.method, Some(CompressionMethodChoice::Zstd));
        assert_eq!(a.threads, Some(4));
        assert_eq!(a.overwrite, Some(OnConflict::Replace));
        assert_eq!(a.volume_size, Some(700 * 1024 * 1024));
        assert_eq!(a.dictionary_size, Some(8 * 1024 * 1024));
        assert_eq!(a.solid_block_size, Some(256 * 1024 * 1024));
        assert_eq!(a.include_patterns, vec!["*.rs"]);
        assert_eq!(a.exclude_patterns, vec![".git"]);
        assert!(a.portable && a.verify && a.delete_sources && a.no_encrypt_headers);
        assert_eq!(a.comment.as_deref(), Some("hello"));
        assert_eq!(a.symlinks, Some(SymlinkPolicy::Follow));
    }

    #[test]
    fn parses_list_verbose_and_json_flags() {
        let a = parse("l", &s(&["x.zip", "-v", "--json"])).unwrap_or_default();
        assert!(a.verbose);
        assert!(a.json);
        assert!(a.volume_size.is_none());
    }

    #[test]
    fn parses_compare_password_overrides() {
        let args = parse(
            "diff",
            &s(&[
                "left.zip",
                "right.zip",
                "-p",
                "@shared",
                "--right-password",
                "@right",
                "-e",
                "gbk",
            ]),
        )
        .unwrap_or_default();
        assert_eq!(args.positional, vec!["left.zip", "right.zip"]);
        assert_eq!(
            args.password_source,
            Some(PasswordSource::File(PathBuf::from("shared")))
        );
        assert_eq!(
            args.right_password_source,
            Some(PasswordSource::File(PathBuf::from("right")))
        );
        assert_eq!(args.encoding.as_deref(), Some("gbk"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse("a", &s(&["-l", "10"])).is_err());
        assert!(parse("a", &s(&["-l", "x"])).is_err());
        assert!(parse("a", &s(&["-t", "0"])).is_err());
        assert!(parse("a", &s(&["-o"])).is_err());
        assert!(parse("a", &s(&["-v", "0"])).is_err());
        assert!(parse("a", &s(&["-v", "1TB"])).is_err());
        assert!(parse("a", &s(&["-d", "64G"])).is_err());
        assert_eq!(
            parse("a", &s(&["-s", "off"]))
                .unwrap_or_default()
                .solid_block_size,
            Some(0)
        );
        assert!(parse("h", &s(&["-a", "md5"])).is_err());
        assert_eq!(
            parse("h", &s(&["-a", "crc32"]))
                .unwrap_or_default()
                .hash_algorithm,
            Some(HashAlgorithm::Crc32)
        );
        assert!(parse("a", &s(&["-m", "bogus"])).is_err());
        assert!(parse("a", &s(&["--symlinks", "bogus"])).is_err());
        assert!(parse("a", &s(&["-p", "literal-secret"])).is_err());
        assert!(parse("a", &s(&["-q", "literal-secret"])).is_err());
        assert_eq!(
            parse("a", &s(&["-p", "-"]))
                .unwrap_or_default()
                .password_source,
            Some(PasswordSource::Prompt)
        );
        assert!(parse("a", &s(&["--nope"])).is_err());
    }
}
