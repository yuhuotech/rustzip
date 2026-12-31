#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

fn rz(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rz"))
        .args(args)
        .output()
        .unwrap()
}

fn s(o: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

fn p(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn sample(root: &Path) {
    fs::create_dir_all(root.join("proj/docs")).unwrap();
    fs::write(root.join("proj/readme.txt"), "hello rustzip").unwrap();
    fs::write(root.join("proj/docs/说明.md"), "# 中文文件名").unwrap();
    fs::write(root.join("proj/empty.bin"), "").unwrap();
}

fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
    let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, data) in files {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap();
}

#[test]
fn new_read_only_formats_work_through_list_test_extract_and_convert() {
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/rz-formats/tests/fixtures");
    let directory = tempfile::tempdir().unwrap();
    for name in [
        "wim_stored.wim",
        "wim_xpress.wim",
        "dmg_hfs_zlib.dmg",
        "nsis_deflate.exe",
        "nsis_lzma.exe",
        "nsis_deflate_solid.exe",
        "nsis_lzma_solid.exe",
    ] {
        let source = fixtures.join(name);
        let output = directory.path().join(name);
        let extracted = output.join("files");
        fs::create_dir_all(&output).unwrap();
        let listing = rz(&["l", p(&source)]);
        assert!(listing.status.success(), "{name}: {}", s(&listing).1);
        assert!(s(&listing).0.contains("目录/中文.txt"));
        let tested = rz(&["t", p(&source)]);
        assert!(tested.status.success(), "{name}: {}", s(&tested).1);
        let result = rz(&["x", p(&source), "-o", p(&extracted)]);
        assert!(result.status.success(), "{name}: {}", s(&result).1);
        assert_eq!(
            fs::read(extracted.join("目录/中文.txt")).unwrap(),
            include_bytes!("../../../crates/rz-formats/tests/fixtures/nsis_sources/payload.txt")
        );
        assert_eq!(fs::metadata(extracted.join("empty.txt")).unwrap().len(), 0);
        let zip = output.join("converted.zip");
        let converted = rz(&["c", p(&source), p(&zip)]);
        assert!(converted.status.success(), "{name}: {}", s(&converted).1);
        let roundtrip = output.join("converted");
        let result = rz(&["x", p(&zip), "-o", p(&roundtrip)]);
        assert!(result.status.success(), "{name}: {}", s(&result).1);
        assert_eq!(
            fs::read(roundtrip.join("目录/中文.txt")).unwrap(),
            fs::read(extracted.join("目录/中文.txt")).unwrap()
        );
    }
}

#[test]
fn testing_a_dmg_rejects_a_damaged_udif_master_checksum() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/rz-formats/tests/fixtures/dmg_hfs_zlib.dmg");
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("damaged.dmg");
    let mut bytes = fs::read(fixture).unwrap();
    let checksum = bytes.len() - 512 + 360;
    bytes[checksum] ^= 1;
    fs::write(&path, bytes).unwrap();
    let output = rz(&["t", p(&path)]);
    assert!(
        !output.status.success(),
        "a damaged UDIF master checksum was accepted"
    );
}

#[test]
fn diff_reports_added_removed_and_content_changed_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let left = tmp.path().join("left.zip");
    let right = tmp.path().join("right.zip");
    write_zip(
        &left,
        &[
            ("same.txt", b"same"),
            ("change.txt", b"left"),
            ("gone.txt", b"gone"),
        ],
    );
    write_zip(
        &right,
        &[
            ("same.txt", b"same"),
            ("change.txt", b"rght"),
            ("new.txt", b"new"),
        ],
    );

    let output = rz(&["diff", p(&left), p(&right)]);
    let (stdout, stderr) = s(&output);
    assert!(output.status.success(), "{stderr}");
    assert!(stdout.contains("ADDED  new.txt"), "{stdout}");
    assert!(stdout.contains("REMOVED  gone.txt"), "{stdout}");
    assert!(stdout.contains("CHANGED  change.txt"), "{stdout}");
    assert!(!stdout.contains("same.txt"), "{stdout}");
    assert!(stdout.contains("1 added, 1 removed, 1 changed"), "{stdout}");
}

#[test]
fn diff_accepts_different_archive_passwords_without_printing_them() {
    let tmp = tempfile::tempdir().unwrap();
    let left_source = tmp.path().join("left/proj");
    let right_source = tmp.path().join("right/proj");
    fs::create_dir_all(&left_source).unwrap();
    fs::create_dir_all(&right_source).unwrap();
    fs::write(left_source.join("same.txt"), b"same").unwrap();
    fs::write(right_source.join("same.txt"), b"same").unwrap();
    let left_password = password_file(tmp.path(), "left-password", "left-secret");
    let right_password = password_file(tmp.path(), "right-password", "right-secret");
    let left = tmp.path().join("left.zip");
    let right = tmp.path().join("right.zip");

    for (archive, source, password) in [
        (&left, &left_source, &left_password),
        (&right, &right_source, &right_password),
    ] {
        let output = rz(&["a", p(archive), p(source), "-p", password]);
        assert!(output.status.success(), "{}", s(&output).1);
    }

    let output = rz(&[
        "diff",
        p(&left),
        p(&right),
        "--left-password",
        &left_password,
        "--right-password",
        &right_password,
    ]);
    let (stdout, stderr) = s(&output);
    assert!(output.status.success(), "{stderr}");
    assert!(stdout.contains("0 added, 0 removed, 0 changed"), "{stdout}");
    assert!(!stdout.contains("left-secret"));
    assert!(!stdout.contains("right-secret"));
    assert!(!stderr.contains("left-secret"));
    assert!(!stderr.contains("right-secret"));
}

#[test]
fn diff_accepts_distinct_passwords_for_encrypted_7z_archives() {
    let tmp = tempfile::tempdir().unwrap();
    let left_source = tmp.path().join("left/data");
    let right_source = tmp.path().join("right/data");
    fs::create_dir_all(&left_source).unwrap();
    fs::create_dir_all(&right_source).unwrap();
    fs::write(left_source.join("same.txt"), b"same").unwrap();
    fs::write(right_source.join("same.txt"), b"same").unwrap();
    let left_password = password_file(tmp.path(), "left-7z-password", "left-7z-secret");
    let right_password = password_file(tmp.path(), "right-7z-password", "right-7z-secret");
    let left = tmp.path().join("left.7z");
    let right = tmp.path().join("right.7z");

    for (archive, source, password) in [
        (&left, &left_source, &left_password),
        (&right, &right_source, &right_password),
    ] {
        let output = rz(&["a", p(archive), p(source), "-p", password]);
        assert!(output.status.success(), "{}", s(&output).1);
    }

    let output = rz(&[
        "diff",
        p(&left),
        p(&right),
        "--left-password",
        &left_password,
        "--right-password",
        &right_password,
    ]);
    let (stdout, stderr) = s(&output);
    assert!(output.status.success(), "{stderr}");
    assert!(stdout.contains("0 added, 0 removed, 0 changed"), "{stdout}");
    assert!(!stdout.contains("left-7z-secret"));
    assert!(!stdout.contains("right-7z-secret"));
    assert!(!stderr.contains("left-7z-secret"));
    assert!(!stderr.contains("right-7z-secret"));
}

#[cfg(feature = "rar")]
#[test]
fn diff_reads_rar_entries_through_the_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let left = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/rz-formats/tests/fixtures/container.rar");
    let right = tmp.path().join("copy.rar");
    fs::copy(&left, &right).unwrap();

    let output = rz(&["diff", p(&left), p(&right)]);
    let (stdout, stderr) = s(&output);
    assert!(output.status.success(), "{stderr}");
    assert!(stdout.contains("0 added, 0 removed, 0 changed"), "{stdout}");
}

#[test]
fn diff_reads_long_tail_archives_through_the_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/rz-formats/tests/fixtures");
    for name in [
        "chm_basic.chm",
        "longtail_iso9660.iso.gz",
        "longtail_lha_lh0.lzh",
        "longtail_rpm_bzip2.rpm",
        "longtail_rpm_gzip.rpm",
        "longtail_xar.xar",
    ] {
        let left = fixtures.join(name);
        let right = tmp.path().join(name);
        fs::copy(&left, &right).unwrap();

        let output = rz(&["diff", p(&left), p(&right)]);
        let (stdout, stderr) = s(&output);
        assert!(output.status.success(), "{name}: {stderr}");
        assert!(
            stdout.contains("0 added, 0 removed, 0 changed"),
            "{name}: {stdout}"
        );
    }
}

#[test]
fn chm_fixture_lists_tests_and_extracts_through_the_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/rz-formats/tests/fixtures/chm_basic.chm");

    let listing = rz(&["l", p(&archive)]);
    let (stdout, stderr) = s(&listing);
    assert!(listing.status.success(), "{}", s(&listing).1);
    for name in [
        "a.htm",
        "b.htm",
        "empty.txt",
        "large.bin",
        "style.css",
        "项目.htm",
    ] {
        assert!(stdout.contains(name), "missing {name}: {stdout}");
    }
    assert!(
        stderr.contains("items,"),
        "missing listing progress: {stderr}"
    );

    let tested = rz(&["t", p(&archive)]);
    assert!(tested.status.success(), "{}", s(&tested).1);

    let output = tmp.path().join("out");
    let extracted = rz(&["x", p(&archive), "-o", p(&output)]);
    assert!(extracted.status.success(), "{}", s(&extracted).1);
    for (name, expected) in [
        (
            "a.htm",
            include_bytes!("../../../crates/rz-formats/tests/fixtures/chm_basic_sources/a.htm")
                .as_slice(),
        ),
        (
            "b.htm",
            include_bytes!("../../../crates/rz-formats/tests/fixtures/chm_basic_sources/b.htm")
                .as_slice(),
        ),
        (
            "empty.txt",
            include_bytes!("../../../crates/rz-formats/tests/fixtures/chm_basic_sources/empty.txt")
                .as_slice(),
        ),
        (
            "large.bin",
            include_bytes!("../../../crates/rz-formats/tests/fixtures/chm_basic_sources/large.bin")
                .as_slice(),
        ),
        (
            "style.css",
            include_bytes!("../../../crates/rz-formats/tests/fixtures/chm_basic_sources/style.css")
                .as_slice(),
        ),
        (
            "项目.htm",
            include_bytes!("../../../crates/rz-formats/tests/fixtures/chm_basic_sources/项目.htm")
                .as_slice(),
        ),
    ] {
        assert_eq!(fs::read(output.join(name)).unwrap(), expected, "{name}");
    }
}

fn password_file(root: &Path, name: &str, password: &str) -> String {
    let path = root.join(name);
    fs::write(&path, format!("{password}\n")).unwrap();
    format!("@{}", p(&path))
}

#[test]
fn no_args_prints_usage_and_succeeds() {
    let o = rz(&[]);
    assert!(o.status.success());
    assert!(s(&o).0.contains("Usage"));
}

#[test]
fn add_list_test_extract_round_trip_for_every_format() {
    for ext in [
        "zip", "7z", "tar", "tar.gz", "tgz", "tar.xz", "tar.zst", "tar.bz2",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        sample(tmp.path());
        let archive = tmp.path().join(format!("out.{ext}"));
        let out = tmp.path().join("extracted");

        let o = rz(&["a", p(&archive), p(&tmp.path().join("proj"))]);
        assert!(o.status.success(), "{ext}: add failed: {:?}", s(&o));

        let o = rz(&["l", p(&archive)]);
        let (stdout, stderr) = s(&o);
        assert!(o.status.success());
        assert!(stdout.contains("proj/readme.txt"), "{ext}: {stdout}");
        assert!(stdout.contains("proj/docs/说明.md"), "{ext}: {stdout}");
        assert!(
            stderr.contains("items,"),
            "{ext}: missing listing progress: {stderr}"
        );

        let o = rz(&["t", p(&archive)]);
        assert!(o.status.success(), "{ext}: {:?}", s(&o));
        assert!(s(&o).0.starts_with("OK"));

        let o = rz(&["x", p(&archive), "-o", p(&out)]);
        assert!(o.status.success(), "{ext}: {:?}", s(&o));
        assert_eq!(
            fs::read_to_string(out.join("proj/readme.txt")).unwrap(),
            "hello rustzip"
        );
        assert_eq!(
            fs::read_to_string(out.join("proj/docs/说明.md")).unwrap(),
            "# 中文文件名"
        );
        assert_eq!(fs::read(out.join("proj/empty.bin")).unwrap().len(), 0);
    }
}

#[test]
fn encrypted_zip_needs_the_right_password() {
    let tmp = tempfile::tempdir().unwrap();
    sample(tmp.path());
    let password = password_file(tmp.path(), "secret.txt", "s3cret");
    let wrong_password = password_file(tmp.path(), "wrong.txt", "wrong");
    let archive = tmp.path().join("secret.zip");
    let src = tmp.path().join("proj");
    let o = rz(&["a", p(&archive), p(&src), "-p", &password]);
    assert!(o.status.success(), "{:?}", s(&o));

    let out = tmp.path().join("o1");
    let o = rz(&["x", p(&archive), "-o", p(&out)]);
    assert!(!o.status.success());
    assert!(s(&o).1.to_lowercase().contains("password"));

    let o = rz(&["x", p(&archive), "-o", p(&out), "-p", &wrong_password]);
    assert!(!o.status.success());

    let out = tmp.path().join("o2");
    let o = rz(&["x", p(&archive), "-o", p(&out), "-p", &password]);
    assert!(o.status.success(), "{:?}", s(&o));
    assert_eq!(
        fs::read_to_string(out.join("proj/readme.txt")).unwrap(),
        "hello rustzip"
    );
}

#[test]
fn extract_keeps_both_unless_told_otherwise() {
    let tmp = tempfile::tempdir().unwrap();
    sample(tmp.path());
    let archive = tmp.path().join("a.zip");
    assert!(rz(&["a", p(&archive), p(&tmp.path().join("proj"))])
        .status
        .success());
    let out = tmp.path().join("out");
    assert!(rz(&["x", p(&archive), "-o", p(&out)]).status.success());
    fs::write(out.join("proj/readme.txt"), "edited").unwrap();

    // By default both are kept: the edited folder stays, the new one is numbered.
    assert!(rz(&["x", p(&archive), "-o", p(&out)]).status.success());
    assert_eq!(
        fs::read_to_string(out.join("proj/readme.txt")).unwrap(),
        "edited"
    );
    assert_eq!(
        fs::read_to_string(out.join("proj (1)/readme.txt")).unwrap(),
        "hello rustzip"
    );

    assert!(rz(&["x", p(&archive), "-o", p(&out), "-n"])
        .status
        .success());
    assert_eq!(
        fs::read_to_string(out.join("proj/readme.txt")).unwrap(),
        "edited"
    );

    assert!(rz(&["x", p(&archive), "-o", p(&out), "-y"])
        .status
        .success());
    assert_eq!(
        fs::read_to_string(out.join("proj/readme.txt")).unwrap(),
        "hello rustzip"
    );
}

#[test]
fn extract_blocks_path_traversal() {
    let tmp = tempfile::tempdir().unwrap();
    let archive = tmp.path().join("evil.zip");
    let mut w = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    w.start_file("../escaped.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    w.write_all(b"x").unwrap();
    w.finish().unwrap();

    let out = tmp.path().join("out");
    let o = rz(&["x", p(&archive), "-o", p(&out)]);
    assert!(!o.status.success());
    assert!(s(&o).1.contains("unsafe path"));
    assert!(!tmp.path().join("escaped.txt").exists());
}

#[test]
fn single_file_formats_round_trip_through_the_cli() {
    for ext in ["gz", "xz", "zst", "bz2"] {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("log.txt");
        fs::write(&file, "one line\n".repeat(5000)).unwrap();
        let archive = tmp.path().join(format!("log.txt.{ext}"));
        let o = rz(&["a", p(&archive), p(&file)]);
        assert!(o.status.success(), "{ext}: {:?}", s(&o));
        let o = rz(&["t", p(&archive)]);
        assert!(o.status.success(), "{ext}: {:?}", s(&o));
        let out = tmp.path().join("out");
        let o = rz(&["x", p(&archive), "-o", p(&out)]);
        assert!(o.status.success(), "{ext}: {:?}", s(&o));
        assert_eq!(
            fs::read_to_string(out.join("log.txt")).unwrap(),
            "one line\n".repeat(5000),
            "{ext}"
        );
    }
}

#[test]
fn encrypted_7z_lists_only_with_the_password() {
    let tmp = tempfile::tempdir().unwrap();
    sample(tmp.path());
    let password = password_file(tmp.path(), "secret.txt", "pw");
    let archive = tmp.path().join("secret.7z");
    let o = rz(&[
        "a",
        p(&archive),
        p(&tmp.path().join("proj")),
        "-p",
        &password,
        "-t",
        "2",
    ]);
    assert!(o.status.success(), "{:?}", s(&o));

    let o = rz(&["l", p(&archive)]);
    assert!(!o.status.success());
    assert!(s(&o).1.to_lowercase().contains("password"));

    let o = rz(&["l", p(&archive), "-p", &password]);
    assert!(o.status.success(), "{:?}", s(&o));
    assert!(s(&o).0.contains("proj/readme.txt"));

    let o = rz(&["t", p(&archive), "-p", &password]);
    assert!(o.status.success(), "{:?}", s(&o));
}

#[test]
fn sevenz_dictionary_and_solid_block_flags_create_readable_archives() {
    let tmp = tempfile::tempdir().unwrap();
    sample(tmp.path());
    let archive = tmp.path().join("advanced.7z");
    let o = rz(&[
        "a",
        p(&archive),
        p(&tmp.path().join("proj")),
        "-d",
        "2M",
        "-s",
        "1",
    ]);
    assert!(o.status.success(), "{:?}", s(&o));
    assert!(rz(&["t", p(&archive)]).status.success());

    let out = tmp.path().join("out");
    let o = rz(&["x", p(&archive), "-o", p(&out)]);
    assert!(o.status.success(), "{:?}", s(&o));
    assert_eq!(
        fs::read_to_string(out.join("proj/docs/说明.md")).unwrap(),
        "# 中文文件名"
    );

    let refused = tmp.path().join("over-budget.7z");
    let o = rz(&["a", p(&refused), p(&tmp.path().join("proj")), "-d", "64M"]);
    assert!(!o.status.success());
    assert!(s(&o).1.contains("memory budget"));
    assert!(!refused.exists());
}

#[test]
fn thread_count_does_not_change_the_result() {
    let tmp = tempfile::tempdir().unwrap();
    sample(tmp.path());
    for threads in ["1", "4"] {
        let archive = tmp.path().join(format!("t{threads}.zip"));
        let out = tmp.path().join(format!("o{threads}"));
        let src = tmp.path().join("proj");
        assert!(rz(&["a", p(&archive), p(&src), "-t", threads])
            .status
            .success());
        assert!(rz(&["x", p(&archive), "-o", p(&out), "-t", threads])
            .status
            .success());
        assert_eq!(
            fs::read_to_string(out.join("proj/docs/说明.md")).unwrap(),
            "# 中文文件名"
        );
    }
    assert!(!rz(&["a", "x.zip", "y", "-t", "0"]).status.success());
}

#[test]
fn single_file_formats_reject_folders_and_passwords_clearly() {
    let tmp = tempfile::tempdir().unwrap();
    sample(tmp.path());
    let password = password_file(tmp.path(), "secret.txt", "pw");
    let o = rz(&[
        "a",
        p(&tmp.path().join("x.gz")),
        p(&tmp.path().join("proj")),
    ]);
    assert!(!o.status.success());
    assert!(s(&o).1.contains("one file"));
    assert!(!tmp.path().join("x.gz").exists());

    let o = rz(&[
        "a",
        p(&tmp.path().join("y.tar.gz")),
        p(&tmp.path().join("proj")),
        "-p",
        &password,
    ]);
    assert!(!o.status.success());
    assert!(s(&o).1.contains("cannot be encrypted"));
}

/// A zip whose one file is named "测试文档.txt" in GBK without the UTF-8 flag,
/// as old Chinese Windows tools wrote them.
fn gbk_zip(path: &Path) {
    let mut w = zip::ZipWriter::new(fs::File::create(path).unwrap());
    w.start_file("QQQQQQQQQQQQ", zip::write::SimpleFileOptions::default())
        .unwrap();
    w.write_all("正文".as_bytes()).unwrap();
    w.finish().unwrap();
    let gbk: Vec<u8> = [
        &[0xB2, 0xE2, 0xCA, 0xD4, 0xCE, 0xC4, 0xB5, 0xB5][..],
        b".txt",
    ]
    .concat();
    let mut data = fs::read(path).unwrap();
    let mut patched = 0;
    while let Some(at) = data.windows(12).position(|w| w == b"QQQQQQQQQQQQ") {
        data[at..at + 12].copy_from_slice(&gbk);
        patched += 1;
    }
    assert_eq!(patched, 2);
    fs::write(path, data).unwrap();
}

#[test]
fn legacy_gbk_names_can_be_named_with_the_encoding_flag() {
    let tmp = tempfile::tempdir().unwrap();
    let archive = tmp.path().join("old.zip");
    gbk_zip(&archive);

    let o = rz(&["l", p(&archive), "-e", "gbk"]);
    assert!(o.status.success(), "{:?}", s(&o));
    assert!(s(&o).0.contains("测试文档.txt"), "{}", s(&o).0);

    let out = tmp.path().join("out");
    let o = rz(&["x", p(&archive), "-o", p(&out), "-e", "gbk"]);
    assert!(o.status.success(), "{:?}", s(&o));
    assert_eq!(
        fs::read_to_string(out.join("测试文档.txt")).unwrap(),
        "正文"
    );

    let o = rz(&["t", p(&archive), "-e", "gbk"]);
    assert!(o.status.success(), "{:?}", s(&o));

    let o = rz(&["l", p(&archive), "-e", "no-such-charset"]);
    assert!(!o.status.success());
    assert!(s(&o).1.contains("unknown character set"));
}

#[test]
fn reports_clear_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let junk = tmp.path().join("junk.zip");
    fs::write(&junk, "this is not an archive").unwrap();
    let o = rz(&["l", p(&junk)]);
    assert!(!o.status.success());
    assert!(
        s(&o).1.contains("unrecognized archive format"),
        "unexpected archive error: {:?}",
        s(&o)
    );

    let o = rz(&["l", p(&tmp.path().join("missing.zip"))]);
    assert!(!o.status.success());

    // RAR is read-only by design.
    let o = rz(&["a", p(&tmp.path().join("x.rar")), p(&junk)]);
    assert!(!o.status.success());
    assert!(s(&o).1.contains("cannot create"));

    let o = rz(&["bogus", "x"]);
    assert!(!o.status.success());
    assert!(s(&o).1.contains("unknown command"));

    let o = rz(&["a", p(&tmp.path().join("y.zip"))]);
    assert!(!o.status.success());
}

#[test]
fn hashes_files_with_sha256_and_blake3_or_a_selected_algorithm() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sample.bin");
    fs::write(&path, b"abc").unwrap();

    let both = rz(&["h", p(&path)]);
    assert!(both.status.success(), "{:?}", s(&both));
    let output = s(&both).0;
    assert!(output.contains("SHA-256"));
    assert!(output.contains("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    assert!(output.contains("BLAKE3"));
    assert!(output.contains("6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"));

    let selected = rz(&["h", p(&path), "-a", "sha256"]);
    assert!(selected.status.success(), "{:?}", s(&selected));
    assert!(s(&selected).0.contains("SHA-256"));
    assert!(!s(&selected).0.contains("BLAKE3"));
}

#[test]
fn failed_add_leaves_no_partial_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let archive = tmp.path().join("never.zip");
    let o = rz(&["a", p(&archive), p(&tmp.path().join("does-not-exist"))]);
    assert!(!o.status.success());
    assert!(!archive.exists());
    let leftovers: Vec<String> = fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".never.zip.rz-") || n.starts_with("never.zip.rz-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn convert_command_streams_to_a_new_archive_and_keeps_the_source() {
    let tmp = tempfile::tempdir().unwrap();
    sample(tmp.path());
    let source = tmp.path().join("source.zip");
    let output = tmp.path().join("converted.tar.zst");
    assert!(rz(&["a", p(&source), p(&tmp.path().join("proj"))])
        .status
        .success());
    let original = fs::read(&source).unwrap();

    let converted = rz(&["c", p(&source), p(&output)]);
    assert!(converted.status.success(), "{:?}", s(&converted));
    assert!(s(&converted).0.contains("Converted"));
    assert_eq!(fs::read(&source).unwrap(), original);

    let listing = rz(&["l", p(&output)]);
    assert!(listing.status.success(), "{:?}", s(&listing));
    assert!(s(&listing).0.contains("proj/docs/说明.md"));
    assert!(rz(&["t", p(&output)]).status.success());
}

#[test]
fn conversion_uses_separate_source_and_output_passwords() {
    let tmp = tempfile::tempdir().unwrap();
    sample(tmp.path());
    let source = tmp.path().join("source.zip");
    let output = tmp.path().join("converted.7z");
    let source_password = password_file(tmp.path(), "source-password.txt", "source-secret");
    let output_password = password_file(tmp.path(), "output-password.txt", "output-secret");
    assert!(rz(&[
        "a",
        p(&source),
        p(&tmp.path().join("proj")),
        "-p",
        &source_password,
    ])
    .status
    .success());

    let converted = rz(&[
        "convert",
        p(&source),
        p(&output),
        "-p",
        &source_password,
        "-q",
        &output_password,
    ]);
    assert!(converted.status.success(), "{:?}", s(&converted));
    let verified = rz(&["t", p(&output), "-p", &output_password]);
    assert!(verified.status.success(), "{:?}", s(&verified));
    assert!(!s(&verified).1.contains("output-secret"));
}

#[test]
fn repair_command_reports_and_skips_a_corrupt_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("damaged.zip");
    let output = tmp.path().join("repaired.zip");
    let mut writer = zip::ZipWriter::new(fs::File::create(&source).unwrap());
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    writer.start_file("damaged.txt", stored).unwrap();
    writer.write_all(b"BROKEN-PAYLOAD").unwrap();
    writer.start_file("healthy.txt", stored).unwrap();
    writer.write_all(b"SAFE-PAYLOAD").unwrap();
    writer.finish().unwrap();
    let mut bytes = fs::read(&source).unwrap();
    let offset = bytes
        .windows(14)
        .position(|chunk| chunk == b"BROKEN-PAYLOAD")
        .unwrap();
    bytes[offset] ^= 0xff;
    fs::write(&source, &bytes).unwrap();
    let damaged_bytes = fs::read(&source).unwrap();

    let repaired = rz(&["r", p(&source), p(&output)]);
    assert!(repaired.status.success(), "{:?}", s(&repaired));
    assert!(s(&repaired).0.contains("skipped 1"));
    assert!(s(&repaired).1.contains("damaged.txt"));
    assert_eq!(fs::read(&source).unwrap(), damaged_bytes);
    assert!(rz(&["t", p(&output)]).status.success());

    let extracted = tmp.path().join("extracted");
    let extraction = rz(&["x", p(&output), "-o", p(&extracted)]);
    assert!(extraction.status.success(), "{:?}", s(&extraction));
    assert_eq!(
        fs::read(extracted.join("healthy.txt")).unwrap(),
        b"SAFE-PAYLOAD"
    );
    assert!(!extracted.join("damaged.txt").exists());
}

#[test]
fn version_list_verbose_json_hash_crc32_and_selective_flat_stdout_extract_work() {
    let tmp = tempfile::tempdir().unwrap();
    sample(tmp.path());
    let archive = tmp.path().join("full.zip");

    let ver = rz(&["--version"]);
    assert!(ver.status.success());
    assert!(s(&ver).0.contains("RustZIP "));

    let created = rz(&[
        "a",
        p(&archive),
        p(&tmp.path().join("proj")),
        "-m",
        "zstd",
        "--comment",
        "cli-release",
        "--portable",
        "--verify",
        "-x",
        "*.bin",
    ]);
    assert!(created.status.success(), "{:?}", s(&created));

    let verbose = rz(&["l", p(&archive), "-v"]);
    let (v_out, v_err) = s(&verbose);
    assert!(verbose.status.success(), "{v_err}");
    assert!(v_out.contains("Zstd"), "{v_out}");
    assert!(v_out.contains("cli-release"), "{v_out}");
    assert!(!v_out.contains("empty.bin"), "{v_out}");

    let json = rz(&["l", p(&archive), "--json"]);
    let (j_out, j_err) = s(&json);
    assert!(json.status.success(), "{j_err}");
    assert!(j_out.contains("\"format\": \"zip\""), "{j_out}");
    assert!(j_out.contains("\"comment\": \"cli-release\""), "{j_out}");
    assert!(j_out.contains("\"method\": \"Zstd\""), "{j_out}");

    // Selective + stdout extract.
    let to_stdout = rz(&["x", p(&archive), "proj/readme.txt", "--stdout"]);
    assert!(to_stdout.status.success(), "{:?}", s(&to_stdout));
    assert_eq!(s(&to_stdout).0, "hello rustzip");

    // Flat extract with glob include.
    let flat_dir = tmp.path().join("flat");
    let flat = rz(&["e", p(&archive), "*.md", "-o", p(&flat_dir)]);
    assert!(flat.status.success(), "{:?}", s(&flat));
    assert_eq!(
        fs::read_to_string(flat_dir.join("说明.md")).unwrap(),
        "# 中文文件名"
    );
    assert!(!flat_dir.join("readme.txt").exists());

    // Smart extract of archive with multiple loose files creates a named folder.
    let loose = tmp.path().join("loose.zip");
    write_zip(&loose, &[("one.txt", b"1"), ("two.txt", b"2")]);
    let smart_out = tmp.path().join("smart");
    let smart = rz(&["x", p(&loose), "-o", p(&smart_out), "--smart"]);
    assert!(smart.status.success(), "{:?}", s(&smart));
    assert_eq!(
        fs::read_to_string(smart_out.join("loose/one.txt")).unwrap(),
        "1"
    );

    // Hash with CRC32.
    let sample_file = tmp.path().join("vec.bin");
    fs::write(&sample_file, b"123456789").unwrap();
    let crc = rz(&["h", p(&sample_file), "-a", "crc32"]);
    assert!(crc.status.success(), "{:?}", s(&crc));
    assert!(s(&crc).0.contains("CRC32  cbf43926"), "{}", s(&crc).0);
}

#[test]
fn cli_edit_commands_and_convert_volumes_and_delete_sources_work() {
    let tmp = tempfile::tempdir().unwrap();
    let src_dir = tmp.path().join("deleteme");
    fs::create_dir_all(&src_dir).unwrap();
    let f1 = src_dir.join("one.txt");
    fs::write(&f1, b"first").unwrap();
    let archive = tmp.path().join("editable.zip");

    let created = rz(&["a", p(&archive), p(&src_dir), "--delete-sources"]);
    assert!(created.status.success(), "{:?}", s(&created));
    assert!(!f1.exists());
    assert!(!src_dir.exists());

    // u (add), mkdir, rn, d.
    let extra = tmp.path().join("two.txt");
    fs::write(&extra, b"second").unwrap();
    assert!(rz(&["u", p(&archive), p(&extra), "--into", "deleteme"])
        .status
        .success());
    assert!(rz(&["mkdir", p(&archive), "empty_folder"]).status.success());
    assert!(rz(&["rn", p(&archive), "deleteme/two.txt", "renamed.txt"])
        .status
        .success());
    assert!(rz(&["d", p(&archive), "deleteme/one.txt"]).status.success());

    let listed = rz(&["l", p(&archive)]);
    let (out, err) = s(&listed);
    assert!(listed.status.success(), "{err}");
    assert!(out.contains("deleteme/renamed.txt"), "{out}");
    assert!(out.contains("empty_folder/"), "{out}");
    assert!(!out.contains("deleteme/one.txt"), "{out}");

    // Convert with volume output (-v).
    let mut state = 0xfeed_face_cafe_babe_u64;
    let big_bytes: Vec<u8> = (0..180_000)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 56) as u8
        })
        .collect();
    let big_src = tmp.path().join("big.bin");
    fs::write(&big_src, &big_bytes).unwrap();
    let big_zip = tmp.path().join("big.zip");
    assert!(rz(&["a", p(&big_zip), p(&big_src), "-l", "0"])
        .status
        .success());

    let vol_7z = tmp.path().join("converted.7z");
    let conv = rz(&["c", p(&big_zip), p(&vol_7z), "-v", "64K", "-l", "0"]);
    assert!(conv.status.success(), "{:?}", s(&conv));
    let part1 = tmp.path().join("converted.7z.001");
    let part2 = tmp.path().join("converted.7z.002");
    assert!(part1.is_file() && part2.is_file());
    assert!(rz(&["t", p(&part1)]).status.success());
}
