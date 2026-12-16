use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, bail};

pub fn decompress_tar_xz_file_to(archive_path: &Path, dest_dir: &Path) -> anyhow::Result<()> {
    if !archive_path.is_file() {
        bail!("archive file does not exist: {}", archive_path.display());
    }
    fs::create_dir_all(dest_dir)
        .with_context(|| format!("creating destination directory {}", dest_dir.display()))?;

    let tar = tar_executable();
    let output = Command::new(&tar)
        .arg("-xf")
        .arg(archive_path)
        .arg("-C")
        .arg(dest_dir)
        .output()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!(
                    "`{}` was not found in PATH; install `tar` with xz support to extract the LLVM bundle",
                    tar.display()
                )
            } else {
                anyhow::Error::new(err)
                    .context(format!("failed to spawn `{}`", tar.display()))
            }
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if stderr.is_empty() {
            bail!(
                "`{}` failed to extract '{}' (exit status: {})",
                tar.display(),
                archive_path.display(),
                output.status
            );
        }
        bail!(
            "`{}` failed to extract '{}' (exit status: {}): {}",
            tar.display(),
            archive_path.display(),
            output.status,
            stderr
        );
    }

    Ok(())
}

fn tar_executable() -> PathBuf {
    #[cfg(windows)]
    {
        // Prefer Windows' built-in bsdtar over MSYS2/Git GNU tar, which treats
        // `C:\...` drive letters as remote host specs without `--force-local`.
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            let builtin = PathBuf::from(system_root).join("System32").join("tar.exe");
            if builtin.is_file() {
                return builtin;
            }
        }
        PathBuf::from("tar.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("tar")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decompresses_tar_xz_archive() {
        let base = std::env::temp_dir().join(format!(
            "tracel-llvm-bundler-archive-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(src.join("bundle")).unwrap();
        fs::write(src.join("bundle").join("hello.txt"), b"llvm-bundle").unwrap();

        let archive = base.join("bundle.tar.xz");
        let status = Command::new(tar_executable())
            .arg("-cJf")
            .arg(&archive)
            .arg("-C")
            .arg(&src)
            .arg("bundle")
            .status()
            .expect("system tar should create .tar.xz");
        assert!(status.success(), "tar -cJf failed");

        decompress_tar_xz_file_to(&archive, &dst).unwrap();
        assert_eq!(
            fs::read_to_string(dst.join("bundle").join("hello.txt")).unwrap(),
            "llvm-bundle"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn errors_when_archive_missing() {
        let missing = std::env::temp_dir().join("tracel-llvm-bundler-nonexistent.tar.xz");
        let dst = std::env::temp_dir();
        assert!(decompress_tar_xz_file_to(&missing, &dst).is_err());
    }
}
