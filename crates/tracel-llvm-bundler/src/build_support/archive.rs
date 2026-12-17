use std::{
    fs::{self, File},
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context as _, bail};

use super::command::ToolRunner;

const TAR_UNIX_BIN: &str = "tar";
const TAR_WINDOWS_BIN: &str = "tar.exe";
const TAR_NOT_FOUND_HINT: &str = "install `tar` with xz support to extract the LLVM bundle";
const TAR_EXTRACT_XZ_STDIN_ARGS: [&str; 2] = ["-xJf", "-"];
const TAR_CHANGE_DIR_FLAG: &str = "-C";

/// Extracts a `.tar.xz` archive into `dest_dir` using the system `tar` binary.
///
/// # Assumptions
///
/// - A `tar` executable with xz decompression support is installed in `PATH`
///   (or `%SystemRoot%\System32\tar.exe` on Windows).
/// - `archive_path` points to a readable regular `.tar.xz` file whose entries
///   are trusted to be extracted under `dest_dir`.
///
/// # Guarantees
///
/// - Creates `dest_dir` and any missing parent directories before extraction.
/// - Feeds the opened archive file over `tar`'s standard input so archive
///   paths containing `:` are never parsed as remote host specifications.
/// - Returns an error if `archive_path` is missing or not a regular file, if
///   `tar` cannot be spawned, or if `tar` exits with a non-zero status.
pub fn decompress_tar_xz_file_to(archive_path: &Path, dest_dir: &Path) -> anyhow::Result<()> {
    let file = File::open(archive_path)
        .with_context(|| format!("opening archive file {}", archive_path.display()))?;
    let metadata = file
        .metadata()
        .with_context(|| format!("reading metadata for {}", archive_path.display()))?;
    if !metadata.is_file() {
        bail!(
            "archive path is not a regular file: {}",
            archive_path.display()
        );
    }
    fs::create_dir_all(dest_dir)
        .with_context(|| format!("creating destination directory {}", dest_dir.display()))?;

    let runner = ToolRunner::new(TAR_UNIX_BIN, TAR_WINDOWS_BIN, TAR_NOT_FOUND_HINT);
    let mut command = Command::new(runner.program());
    command
        .args(TAR_EXTRACT_XZ_STDIN_ARGS)
        .arg(TAR_CHANGE_DIR_FLAG)
        .arg(dest_dir)
        .stdin(Stdio::from(file));
    let action = format!("extract '{}'", archive_path.display());
    runner.run(&mut command, &action)
}
