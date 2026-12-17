use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use super::checksums::{sha256_file_hex, sha256_tree_content_hex};

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

const LARGE_FILE_LEN_BYTES: usize = 150 * 1024;
const HELLO_SHA256_HEX: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const TREE_SHA256_HEX: &str = "f3208400a55c9a84d433b6bac4f13fe9a8b7d8a89ed31d6953f798beef84f967";
const LARGE_FILE_SHA256_HEX: &str =
    "ed72645021ae5fde84c295870f5115e15e91af919927da650a4ce60c8b808c5a";

struct TestTempDir {
    path: PathBuf,
}

impl TestTempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tracel-llvm-bundler-checksums-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("test temp directory should be created");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn sha256_file_hex_hashes_regular_file() {
    let temp = TestTempDir::new("file");
    let file_path = temp.path().join("b.txt");
    fs::write(&file_path, b"hello").unwrap();

    assert_eq!(sha256_file_hex(&file_path).unwrap(), HELLO_SHA256_HEX);
}

#[test]
fn sha256_file_hex_hashes_file_larger_than_read_buffer() {
    let temp = TestTempDir::new("large-file");
    let file_path = temp.path().join("large.bin");
    let data: Vec<u8> = (0..LARGE_FILE_LEN_BYTES).map(|i| (i % 251) as u8).collect();
    fs::write(&file_path, &data).unwrap();

    assert_eq!(sha256_file_hex(&file_path).unwrap(), LARGE_FILE_SHA256_HEX);
}

#[test]
fn sha256_file_hex_errors_for_missing_file() {
    let temp = TestTempDir::new("missing-file");
    let missing = temp.path().join("does-not-exist.bin");

    assert!(sha256_file_hex(&missing).is_err());
}

#[test]
fn sha256_tree_content_hex_hashes_sorted_relative_paths_and_sizes() {
    let temp = TestTempDir::new("tree");
    fs::create_dir_all(temp.path().join("sub")).unwrap();
    fs::write(temp.path().join("b.txt"), b"hello").unwrap();
    fs::write(temp.path().join("sub").join("a.txt"), b"world!").unwrap();

    assert_eq!(
        sha256_tree_content_hex(temp.path()).unwrap(),
        TREE_SHA256_HEX
    );
}

#[test]
fn sha256_tree_content_hex_errors_for_missing_root() {
    let temp = TestTempDir::new("missing-root");
    let missing = temp.path().join("no-such-dir");

    assert!(sha256_tree_content_hex(&missing).is_err());
}

#[cfg(unix)]
#[test]
fn sha256_tree_content_hex_skips_symlinks() {
    let temp = TestTempDir::new("symlink");
    fs::create_dir_all(temp.path().join("sub")).unwrap();
    fs::write(temp.path().join("b.txt"), b"hello").unwrap();
    fs::write(temp.path().join("sub").join("a.txt"), b"world!").unwrap();
    std::os::unix::fs::symlink(temp.path().join("b.txt"), temp.path().join("link.txt")).unwrap();

    assert_eq!(
        sha256_tree_content_hex(temp.path()).unwrap(),
        TREE_SHA256_HEX
    );
}
