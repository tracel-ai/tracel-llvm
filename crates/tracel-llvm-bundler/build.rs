include!("src/config.rs");

mod build_support {
    pub mod archive {
        include!("src/build_support/archive.rs");
    }
    pub mod checksums {
        include!("src/build_support/checksums.rs");
    }
    pub mod sidecar {
        include!("src/build_support/sidecar.rs");
    }
}

use anyhow::{Context, Result, bail};
use std::fs::{File, create_dir_all};

type AnyResult<T> = Result<T>;

fn main() {
    println!("cargo:rerun-if-env-changed=DOCS_RS");
    println!("cargo:rerun-if-env-changed={TRACEL_LLVM_PATH_ENV}");
    println!("cargo:rerun-if-env-changed=TRACEL_LLVM_BUNDLER_SKIP_CHECKSUM_DOWNLOAD");

    // docs.rs does not need native LLVM setup.
    // https://docs.rs/about/builds#detecting-docsrs
    if std::env::var_os("DOCS_RS").is_some() {
        return;
    }

    // in xtask mode we skip the bundler installation altogether
    if std::env::var_os("CARGO_FEATURE_XTASK").is_some() {
        println!("cargo:warning=xtask mode enabled, skipping bundle installation.");
        return;
    }

    if let Err(error) = bundle_cache() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

struct RollbackDir {
    path: PathBuf,
    armed: bool,
}
impl RollbackDir {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }
    fn commit(mut self) {
        self.armed = false;
    }
}
impl Drop for RollbackDir {
    fn drop(&mut self) {
        if self.armed && self.path.exists() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn curl_executable() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            let builtin = PathBuf::from(system_root).join("System32").join("curl.exe");
            if builtin.is_file() {
                return builtin;
            }
        }
        PathBuf::from("curl.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("curl")
    }
}

fn temp_download_path(dest: &Path) -> PathBuf {
    let mut name = dest
        .file_name()
        .map(OsString::from)
        .unwrap_or_else(|| OsString::from("download"));
    name.push(format!(".part.{}", std::process::id()));
    dest.with_file_name(name)
}

/// Download (overwriting) to a path using the system `curl` binary.
fn download_to_path(url: &str, dest: &Path) -> AnyResult<()> {
    if let Some(parent) = dest.parent() {
        create_dir_all(parent)?;
    }

    let part = temp_download_path(dest);
    let curl = curl_executable();
    let output = Command::new(&curl)
        .args(["--fail", "--silent", "--show-error", "--location", "--retry", "3"])
        .arg("--output")
        .arg(&part)
        .arg(url)
        .output()
        .map_err(|err| {
            let _ = fs::remove_file(&part);
            if err.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!(
                    "`{}` was not found in PATH; install `curl` or set {TRACEL_LLVM_PATH_ENV} to a pre-installed LLVM directory",
                    curl.display()
                )
            } else {
                anyhow::Error::new(err)
                    .context(format!("failed to spawn `{}`", curl.display()))
            }
        })?;

    if !output.status.success() {
        let _ = fs::remove_file(&part);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if stderr.is_empty() {
            bail!(
                "`{}` failed for `{url}` (exit status: {})",
                curl.display(),
                output.status
            );
        }
        bail!(
            "`{}` failed for `{url}` (exit status: {}): {}",
            curl.display(),
            output.status,
            stderr
        );
    }

    if dest.exists() {
        fs::remove_file(dest)?;
    }
    fs::rename(&part, dest).with_context(|| {
        let _ = fs::remove_file(&part);
        format!("moving downloaded file to {}", dest.display())
    })?;
    Ok(())
}

pub fn bundle_cache() -> AnyResult<()> {
    // 0a) Explicit pre-installed LLVM directory override?
    if let Some(custom_path) = std::env::var_os(TRACEL_LLVM_PATH_ENV).filter(|val| !val.is_empty())
    {
        let custom_path = PathBuf::from(custom_path);
        if !custom_path.is_dir() {
            bail!(
                "{TRACEL_LLVM_PATH_ENV} does not point to an existing directory: {}",
                custom_path.display()
            );
        }
        return Ok(());
    }

    let env = Environment::current();
    let llvm_path = llvm_path()?;

    let sentinel = env.sentinel_path(&llvm_path);
    println!("cargo:rerun-if-changed={}", sentinel.display());

    // 0b) Already installed?
    if sentinel.exists() {
        return Ok(());
    }

    // 1) Prepare installation
    let parent = llvm_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Invalid llvm_path"))?;
    create_dir_all(parent)?;
    let rollback = RollbackDir::new(llvm_path.clone());

    // 2) Download and parse checksums sidecar
    let skip_download = std::env::var_os("TRACEL_LLVM_BUNDLER_SKIP_CHECKSUM_DOWNLOAD").is_some();

    let checksum_path = env.checksum_cache_path()?;
    if !skip_download {
        download_to_path(&env.checksum_url(), &checksum_path)
            .with_context(|| format!("downloading {}", env.checksum_url()))?;
    } else {
        println!(
            "cargo:warning=TRACEL_LLVM_BUNDLER_SKIP_CHECKSUM_DOWNLOAD is set, skipping checksum download."
        );
    }

    let sidecar_text = fs::read_to_string(&checksum_path)
        .with_context(|| format!("reading {}", checksum_path.display()))?;
    let sidecar = build_support::sidecar::parse_sidecar(&sidecar_text)
        .with_context(|| "parsing checksum sidecar JSON")?;

    // 3) Download bundle if required / verify archive checksum
    let archive_path = env.artifact_cache_path()?;
    if archive_path.exists() {
        let local = build_support::checksums::sha256_file_hex(&archive_path)?;
        if local != sidecar.archive_sha256 {
            download_to_path(&env.artifact_url(), &archive_path)
                .with_context(|| format!("re-downloading {}", env.artifact_url()))?;
            let again = build_support::checksums::sha256_file_hex(&archive_path)?;
            if again != sidecar.archive_sha256 {
                bail!(
                    "Archive checksum mismatch after re-download.\n  expected: {}\n  got:      {}\nURL: {}",
                    sidecar.archive_sha256,
                    again,
                    env.artifact_url()
                );
            }
        }
    } else {
        download_to_path(&env.artifact_url(), &archive_path)
            .with_context(|| format!("downloading {}", env.artifact_url()))?;
        let got = build_support::checksums::sha256_file_hex(&archive_path)?;
        if got != sidecar.archive_sha256 {
            bail!(
                "Archive checksum mismatch after download.\n  expected: {}\n  got:      {}\nURL: {}",
                sidecar.archive_sha256,
                got,
                env.artifact_url()
            );
        }
    }

    // 4) Extract bundle
    build_support::archive::decompress_tar_xz_file_to(&archive_path, parent)
        .with_context(|| "extracting tar.xz bundle should succeed")?;

    if !llvm_path.exists() {
        bail!(
            "Extraction completed but expected directory not found: {}",
            llvm_path.display()
        );
    }

    // 5) Verify extracted content checksum on final destination folder
    let content = build_support::checksums::sha256_tree_content_hex(&llvm_path)?;
    if content != sidecar.content_sha256 {
        bail!(
            "Extracted content checksum mismatch.\n  expected: {}\n  got:      {}\n\n\
             Please re-run the build. If the issue persists, contact the repository admins.",
            sidecar.content_sha256,
            content
        );
    }

    // 6) Mark install complete
    if !sentinel.exists() {
        File::create(&sentinel)
            .with_context(|| format!("creating sentinel {}", sentinel.display()))?;
    }

    rollback.commit();
    Ok(())
}
