use std::{
    fs::{self, File},
    path::Path,
    process::{Command, Stdio},
};

use super::*;
use crate::build_support::test_dir::TestDir;

const TAR_CREATE_XZ_STDOUT_ARGS: [&str; 2] = ["-cJf", "-"];

fn create_tar_xz(src_parent: &Path, entry_name: &str, archive_path: &Path) {
    let out_file = File::create(archive_path).expect("archive file should be created");
    let runner = ToolRunner::new(TAR_UNIX_BIN, TAR_WINDOWS_BIN, TAR_NOT_FOUND_HINT);
    let status = Command::new(runner.program())
        .args(TAR_CREATE_XZ_STDOUT_ARGS)
        .arg(TAR_CHANGE_DIR_FLAG)
        .arg(src_parent)
        .arg(entry_name)
        .stdout(Stdio::from(out_file))
        .status()
        .expect("system tar should create .tar.xz");
    assert!(status.success(), "tar -cJf - failed");
}

#[test]
fn decompresses_valid_tar_xz_archive() {
    let temp = TestDir::new("archive-valid");
    let src = temp.path().join("src");
    let dst = temp.path().join("dst");
    fs::create_dir_all(src.join("bundle")).unwrap();
    fs::write(src.join("bundle").join("hello.txt"), b"llvm-bundle").unwrap();

    let archive = temp.path().join("bundle.tar.xz");
    create_tar_xz(&src, "bundle", &archive);

    decompress_tar_xz_file_to(&archive, &dst).unwrap();
    assert_eq!(
        fs::read_to_string(dst.join("bundle").join("hello.txt")).unwrap(),
        "llvm-bundle"
    );
}

#[cfg(unix)]
#[test]
fn decompresses_archive_with_colon_in_filename() {
    let temp = TestDir::new("archive-colon");
    let src = temp.path().join("src");
    let dst = temp.path().join("dst");
    fs::create_dir_all(src.join("bundle")).unwrap();
    fs::write(src.join("bundle").join("file.txt"), b"colon-safe").unwrap();

    let archive = temp.path().join("host:bundle.tar.xz");
    create_tar_xz(&src, "bundle", &archive);

    decompress_tar_xz_file_to(&archive, &dst).unwrap();
    assert_eq!(
        fs::read_to_string(dst.join("bundle").join("file.txt")).unwrap(),
        "colon-safe"
    );
}

#[test]
fn errors_when_archive_is_missing() {
    let temp = TestDir::new("archive-missing");
    let missing = temp.path().join("nonexistent.tar.xz");
    let dst = temp.path().join("dst");
    assert!(decompress_tar_xz_file_to(&missing, &dst).is_err());
}

#[test]
fn errors_when_archive_path_is_a_directory() {
    let temp = TestDir::new("archive-dir-as-archive");
    let archive_dir = temp.path().join("not-a-file");
    let dst = temp.path().join("dst");
    fs::create_dir_all(&archive_dir).unwrap();
    assert!(decompress_tar_xz_file_to(&archive_dir, &dst).is_err());
}

#[test]
fn errors_when_archive_is_corrupt() {
    let temp = TestDir::new("archive-corrupt");
    let archive = temp.path().join("corrupt.tar.xz");
    let dst = temp.path().join("dst");
    fs::write(&archive, b"not a valid xz archive").unwrap();
    assert!(decompress_tar_xz_file_to(&archive, &dst).is_err());
}

#[test]
fn errors_when_destination_is_an_existing_file() {
    let temp = TestDir::new("archive-dest-file");
    let src = temp.path().join("src");
    fs::create_dir_all(src.join("bundle")).unwrap();
    fs::write(src.join("bundle").join("hello.txt"), b"data").unwrap();

    let archive = temp.path().join("bundle.tar.xz");
    create_tar_xz(&src, "bundle", &archive);

    let dest_file = temp.path().join("occupied");
    fs::write(&dest_file, b"already a file").unwrap();
    assert!(decompress_tar_xz_file_to(&archive, &dest_file).is_err());
}

#[test]
fn decompressing_xz_here_extracts_a_valid_archive() {
    let temp = TestDir::new("archive-rust-xz");
    let src = temp.path().join("src");
    let dst = temp.path().join("dst");
    fs::create_dir_all(src.join("bundle")).unwrap();
    fs::write(src.join("bundle").join("hello.txt"), b"llvm-bundle").unwrap();
    fs::create_dir_all(&dst).unwrap();

    let archive = temp.path().join("bundle.tar.xz");
    create_tar_xz(&src, "bundle", &archive);

    let runner = ToolRunner::new(TAR_UNIX_BIN, TAR_WINDOWS_BIN, TAR_NOT_FOUND_HINT);
    extract_decompressing_xz(&runner, File::open(&archive).unwrap(), &dst, "extract").unwrap();
    assert_eq!(
        fs::read_to_string(dst.join("bundle").join("hello.txt")).unwrap(),
        "llvm-bundle"
    );
}

#[test]
fn decompressing_xz_here_rejects_a_corrupt_archive() {
    let temp = TestDir::new("archive-rust-xz-corrupt");
    let archive = temp.path().join("corrupt.tar.xz");
    let dst = temp.path().join("dst");
    fs::write(&archive, b"not a valid xz archive").unwrap();
    fs::create_dir_all(&dst).unwrap();

    let runner = ToolRunner::new(TAR_UNIX_BIN, TAR_WINDOWS_BIN, TAR_NOT_FOUND_HINT);
    let err = extract_decompressing_xz(&runner, File::open(&archive).unwrap(), &dst, "extract")
        .unwrap_err();
    assert!(format!("{err:#}").contains("decompressing xz archive"));
}
