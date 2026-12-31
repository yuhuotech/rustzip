//! Streaming file and archive-entry hashes shared by the command line and graphical interfaces.

use rz_core::{CancelToken, Entry, EntryKind, Error, Progress, ProgressSink, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HashAlgorithm {
    Crc32,
    Sha256,
    Blake3,
}

impl HashAlgorithm {
    pub fn name(self) -> &'static str {
        match self {
            Self::Crc32 => "CRC32",
            Self::Sha256 => "SHA-256",
            Self::Blake3 => "BLAKE3",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashResult {
    pub algorithm: HashAlgorithm,
    pub hex: String,
}

fn hash_stream(
    mut reader: impl Read,
    total: u64,
    max_bytes: Option<u64>,
    algorithms: &[HashAlgorithm],
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<Vec<HashResult>> {
    cancel.check()?;
    let algorithms: BTreeSet<_> = algorithms.iter().copied().collect();
    if algorithms.is_empty() {
        return Err(Error::Unsupported(
            "select at least one hash algorithm".into(),
        ));
    }
    let mut crc32 = algorithms
        .contains(&HashAlgorithm::Crc32)
        .then(crc32fast::Hasher::new);
    let mut sha256 = algorithms
        .contains(&HashAlgorithm::Sha256)
        .then(Sha256::new);
    let mut blake3 = algorithms
        .contains(&HashAlgorithm::Blake3)
        .then(blake3::Hasher::new);
    let mut done = 0u64;
    let mut buffer = vec![0; 256 * 1024];
    loop {
        cancel.check()?;
        let count = reader.read(&mut buffer).map_err(|error| {
            if cancel.is_cancelled() {
                Error::Cancelled
            } else {
                Error::Io(error)
            }
        })?;
        if count == 0 {
            break;
        }
        done = done.saturating_add(count as u64);
        if max_bytes.is_some_and(|limit| done > limit) {
            return Err(Error::LimitExceeded(
                "hashed data exceeds the configured limit".into(),
            ));
        }
        let chunk = &buffer[..count];
        if let Some(hasher) = &mut crc32 {
            hasher.update(chunk);
        }
        if let Some(hasher) = &mut sha256 {
            hasher.update(chunk);
        }
        if let Some(hasher) = &mut blake3 {
            hasher.update(chunk);
        }
        progress.update(Progress {
            files_done: 0,
            files_total: 1,
            bytes_done: done,
            bytes_total: total,
        });
    }
    cancel.check()?;
    progress.update(Progress {
        files_done: 1,
        files_total: 1,
        bytes_done: done,
        bytes_total: total,
    });
    let mut results = Vec::with_capacity(algorithms.len());
    if let Some(hasher) = crc32 {
        results.push(HashResult {
            algorithm: HashAlgorithm::Crc32,
            hex: format!("{:08x}", hasher.finalize()),
        });
    }
    if let Some(hasher) = sha256 {
        let digest = hasher.finalize();
        results.push(HashResult {
            algorithm: HashAlgorithm::Sha256,
            hex: digest.iter().map(|byte| format!("{byte:02x}")).collect(),
        });
    }
    if let Some(hasher) = blake3 {
        results.push(HashResult {
            algorithm: HashAlgorithm::Blake3,
            hex: hasher.finalize().to_hex().to_string(),
        });
    }
    Ok(results)
}

/// Computes selected hashes in one bounded-memory pass over a regular file.
pub fn hash_file(
    path: &Path,
    algorithms: &[HashAlgorithm],
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<Vec<HashResult>> {
    cancel.check()?;
    if algorithms.is_empty() {
        return Err(Error::Unsupported(
            "select at least one hash algorithm".into(),
        ));
    }
    if !std::fs::metadata(path)?.is_file() {
        return Err(Error::Unsupported("hashing requires a regular file".into()));
    }
    let file = File::open(path)?;
    let total = file.metadata()?.len();
    hash_stream(file, total, None, algorithms, cancel, progress)
}

/// Computes selected hashes for one regular file inside an archive without extracting to disk.
#[allow(clippy::too_many_arguments)]
pub fn hash_archive_entry(
    archive: &Path,
    entry: &Entry,
    password: Option<&str>,
    encoding: Option<&str>,
    algorithms: &[HashAlgorithm],
    max_bytes: u64,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> Result<Vec<HashResult>> {
    cancel.check()?;
    if entry.kind != EntryKind::File {
        return Err(Error::Unsupported("hashing requires a regular file".into()));
    }
    if entry.size > max_bytes {
        return Err(Error::LimitExceeded(
            "archive entry exceeds the configured hashing limit".into(),
        ));
    }
    let mut reader = rz_formats::open(archive)?;
    if let Some(password) = password {
        reader.set_password(password)?;
    }
    if let Some(encoding) = encoding {
        reader.set_encoding(encoding)?;
    }
    reader.set_read_control(cancel.clone(), max_bytes);
    let limit = entry.size.min(max_bytes);
    let format = reader.format_name();
    if format == "7z" || format.starts_with("tar") {
        let mut computed = None;
        let result = reader.for_each(&mut |candidate, stream| {
            if candidate.index == entry.index {
                computed = Some(hash_stream(
                    stream,
                    entry.size,
                    Some(limit),
                    algorithms,
                    cancel,
                    progress,
                )?);
                return Err(Error::Cancelled);
            }
            Ok(())
        });
        match result {
            Err(Error::Cancelled) if computed.is_some() => {
                computed.ok_or_else(|| Error::Corrupt("entry not found".into()))
            }
            Err(error) => Err(error),
            Ok(()) => computed.ok_or_else(|| Error::Corrupt("entry not found".into())),
        }
    } else {
        reader.entries()?;
        let stream = reader.open(entry)?;
        hash_stream(
            stream,
            entry.size,
            Some(limit),
            algorithms,
            cancel,
            progress,
        )
    }
}

/// Checks whether a user-provided expected digest matches any computed hash (case-insensitive).
pub fn matches_expected_hex(results: &[HashResult], expected: &str) -> Option<HashAlgorithm> {
    let clean: String = expected
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    if clean.is_empty() {
        return None;
    }
    results
        .iter()
        .find(|result| result.hex == clean)
        .map(|result| result.algorithm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rz_core::NoProgress;
    use std::fs;

    #[test]
    fn known_empty_file_hashes_match_standard_vectors() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let results = hash_file(
            tmp.path(),
            &[
                HashAlgorithm::Crc32,
                HashAlgorithm::Sha256,
                HashAlgorithm::Blake3,
            ],
            &CancelToken::new(),
            &mut NoProgress,
        )
        .unwrap();
        assert_eq!(results[0].algorithm, HashAlgorithm::Crc32);
        assert_eq!(results[0].hex, "00000000");
        assert_eq!(results[1].algorithm, HashAlgorithm::Sha256);
        assert_eq!(
            results[1].hex,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(results[2].algorithm, HashAlgorithm::Blake3);
        assert_eq!(
            results[2].hex,
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        assert_eq!(matches_expected_hex(&results, "  CBF43926 "), None);
        assert_eq!(
            matches_expected_hex(&results, "00000000"),
            Some(HashAlgorithm::Crc32)
        );
    }

    #[test]
    fn crc32_and_archive_entry_hashing_match_standard_vector() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let raw = tmp.path().join("check.txt");
        fs::write(&raw, b"123456789").unwrap();
        let file_hashes = hash_file(
            &raw,
            &[HashAlgorithm::Crc32, HashAlgorithm::Sha256],
            &CancelToken::new(),
            &mut NoProgress,
        )
        .unwrap();
        assert_eq!(file_hashes[0].hex, "cbf43926");
        assert_eq!(
            matches_expected_hex(&file_hashes, "CBF43926"),
            Some(HashAlgorithm::Crc32)
        );

        let archive = tmp.path().join("check.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        zip.start_file("check.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"123456789").unwrap();
        zip.finish().unwrap();

        let mut reader = rz_formats::open(&archive).unwrap();
        let entry = reader.entries().unwrap().remove(0);
        let entry_hashes = hash_archive_entry(
            &archive,
            &entry,
            None,
            None,
            &[HashAlgorithm::Crc32, HashAlgorithm::Sha256],
            1 << 20,
            &CancelToken::new(),
            &mut NoProgress,
        )
        .unwrap();
        assert_eq!(entry_hashes, file_hashes);
    }

    #[test]
    fn hash_reads_large_files_in_chunks_and_reports_the_final_byte_count() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        fs::write(tmp.path(), vec![7u8; 800_000]).unwrap();
        let mut updates = Vec::new();
        let mut progress = |p| updates.push(p);
        hash_file(
            tmp.path(),
            &[HashAlgorithm::Blake3],
            &CancelToken::new(),
            &mut progress,
        )
        .unwrap();
        assert!(updates.len() >= 4);
        assert_eq!(updates.last().unwrap().bytes_done, 800_000);
        assert_eq!(updates.last().unwrap().files_done, 1);
    }

    #[test]
    fn no_algorithm_and_cancel_are_reported() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        assert!(hash_file(tmp.path(), &[], &CancelToken::new(), &mut NoProgress).is_err());
        let token = CancelToken::new();
        token.cancel();
        assert!(matches!(
            hash_file(
                tmp.path(),
                &[HashAlgorithm::Sha256],
                &token,
                &mut NoProgress
            ),
            Err(Error::Cancelled)
        ));
    }

    #[test]
    fn directories_are_rejected_before_opening() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            hash_file(
                tmp.path(),
                &[HashAlgorithm::Sha256],
                &CancelToken::new(),
                &mut NoProgress
            ),
            Err(Error::Unsupported(_))
        ));
    }
}
