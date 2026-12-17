use std::{
    fs::{self, File},
    path::Path,
    process::Command,
};

use anyhow::{Context as _, bail};

use super::command::ToolRunner;

const TAR_UNIX_BIN: &str = "tar";
const TAR_WINDOWS_BIN: &str = "tar.exe";
const TAR_NOT_FOUND_HINT: &str = "install `tar` to extract the LLVM bundle";
#[cfg(not(windows))]
const TAR_EXTRACT_XZ_STDIN_ARGS: [&str; 2] = ["-xJf", "-"];
#[cfg(any(windows, test))]
const TAR_EXTRACT_STDIN_ARGS: [&str; 2] = ["-xf", "-"];
const TAR_NO_SAME_OWNER_FLAG: &str = "--no-same-owner";
const TAR_CHANGE_DIR_FLAG: &str = "-C";

/// Extracts a `.tar.xz` archive into `dest_dir` using the system `tar` binary.
///
/// # Assumptions
///
/// - A `tar` executable is installed in `PATH` (or
///   `%SystemRoot%\System32\tar.exe` on Windows). Outside Windows it can
///   decompress xz itself.
/// - The entries of the archive are trusted to be extracted under `dest_dir`.
///
/// # Guarantees
///
/// - Creates `dest_dir` and any missing parent directories before extraction.
/// - Feeds the archive over `tar`'s standard input so archive paths
///   containing `:` are never parsed as remote host specifications. On
///   Windows the archive is decompressed here first, since `tar.exe` cannot
///   decompress xz before Windows 11 23H2.
/// - Extracted files belong to the user running the build, even as root.
/// - Returns an error if `archive_path` is missing or not a regular file, if
///   the archive is not valid xz, if `tar` cannot be spawned, or if `tar`
///   exits with a non-zero status.
pub fn decompress_tar_xz_file_to(archive_path: &Path, dest_dir: &Path) -> anyhow::Result<()> {
    let archive = File::open(archive_path)
        .with_context(|| format!("opening archive file {}", archive_path.display()))?;
    let metadata = archive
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
    let action = format!("extract '{}'", archive_path.display());
    extract(&runner, archive, dest_dir, &action)
}

#[cfg(not(windows))]
fn extract(
    runner: &ToolRunner,
    archive: File,
    dest_dir: &Path,
    action: &str,
) -> anyhow::Result<()> {
    let mut command = tar_command(runner, TAR_EXTRACT_XZ_STDIN_ARGS, dest_dir);
    command.stdin(archive);
    runner.run(&mut command, action)
}

#[cfg(windows)]
fn extract(
    runner: &ToolRunner,
    archive: File,
    dest_dir: &Path,
    action: &str,
) -> anyhow::Result<()> {
    extract_decompressing_xz(runner, archive, dest_dir, action)
}

#[cfg(any(windows, test))]
fn extract_decompressing_xz(
    runner: &ToolRunner,
    archive: File,
    dest_dir: &Path,
    action: &str,
) -> anyhow::Result<()> {
    let mut command = tar_command(runner, TAR_EXTRACT_STDIN_ARGS, dest_dir);
    runner.run_feeding(&mut command, action, |stdin| {
        let mut reader = std::io::BufReader::new(archive);
        lzma_rs::xz_decompress(&mut reader, stdin)
            .map_err(|err| anyhow::anyhow!("decompressing xz archive: {err:?}"))
    })
}

fn tar_command(runner: &ToolRunner, extract_args: [&str; 2], dest_dir: &Path) -> Command {
    let mut command = Command::new(runner.program());
    command
        .args(extract_args)
        .arg(TAR_NO_SAME_OWNER_FLAG)
        .arg(TAR_CHANGE_DIR_FLAG)
        .arg(dest_dir);
    command
}

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;
