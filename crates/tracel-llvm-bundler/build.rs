include!("src/config.rs");

mod build_support {
    pub mod archive {
        include!("src/build_support/archive.rs");
    }
    pub mod checksums {
        include!("src/build_support/checksums.rs");
    }
    pub mod command {
        include!("src/build_support/command.rs");
    }
    pub mod sidecar {
        include!("src/build_support/sidecar.rs");
    }
}

use anyhow::{Context, Result, bail};
use build_support::command::ToolRunner;
use build_support::sidecar::Sidecar;
use std::fs::{File, create_dir_all};

type AnyResult<T> = Result<T>;

const DOCS_RS_ENV: &str = "DOCS_RS";
const CARGO_FEATURE_XTASK_ENV: &str = "CARGO_FEATURE_XTASK";
const SKIP_CHECKSUM_DOWNLOAD_ENV: &str = "TRACEL_LLVM_BUNDLER_SKIP_CHECKSUM_DOWNLOAD";
const DEFAULT_DOWNLOAD_NAME: &str = "download";
const STAGING_DIR_PREFIX: &str = ".tracel-llvm-staging-";
const CURL_UNIX_BIN: &str = "curl";
const CURL_WINDOWS_BIN: &str = "curl.exe";
const CURL_NOT_FOUND_HINT: &str =
    "install `curl` or set TRACEL_LLVM_PATH to a pre-installed LLVM directory";
const CURL_DOWNLOAD_ARGS: [&str; 6] = [
    "--fail",
    "--silent",
    "--show-error",
    "--location",
    "--retry",
    "3",
];
const CURL_OUTPUT_FLAG: &str = "--output";

fn main() {
    println!("cargo:rerun-if-env-changed={DOCS_RS_ENV}");
    println!("cargo:rerun-if-env-changed={TRACEL_LLVM_PATH_ENV}");
    println!("cargo:rerun-if-env-changed={SKIP_CHECKSUM_DOWNLOAD_ENV}");

    // docs.rs does not need native LLVM setup.
    // https://docs.rs/about/builds#detecting-docsrs
    if std::env::var_os(DOCS_RS_ENV).is_some() {
        return;
    }

    // in xtask mode we skip the bundler installation altogether
    if std::env::var_os(CARGO_FEATURE_XTASK_ENV).is_some() {
        println!("cargo:warning=xtask mode enabled, skipping bundle installation.");
        return;
    }

    let Err(error) = bundle_cache() else {
        return;
    };
    eprintln!("{error:?}");
    std::process::exit(1);
}

/// Temporary staging directory removed automatically when dropped.
struct StagingDir {
    path: PathBuf,
}

impl StagingDir {
    pub fn create_under(parent: &Path) -> AnyResult<Self> {
        let path = parent.join(format!("{STAGING_DIR_PREFIX}{}", std::process::id()));
        remove_dir_if_exists(&path)?;
        create_dir_all(&path)
            .with_context(|| format!("creating staging directory {}", path.display()))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn remove_dir_if_exists(path: &Path) -> AnyResult<()> {
    if !path.exists() {
        return Ok(());
    }
    fs::remove_dir_all(path).with_context(|| format!("removing directory {}", path.display()))
}

fn ensure_parent_dir(path: &Path) -> AnyResult<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    create_dir_all(parent)?;
    Ok(())
}

fn temp_download_path(dest: &Path) -> PathBuf {
    let mut name = dest
        .file_name()
        .map(OsString::from)
        .unwrap_or_else(|| OsString::from(DEFAULT_DOWNLOAD_NAME));
    name.push(format!(".part.{}", std::process::id()));
    dest.with_file_name(name)
}

/// Download (atomically replacing) to a path using the system `curl` binary.
fn download_to_path(url: &str, dest: &Path) -> AnyResult<()> {
    ensure_parent_dir(dest)?;

    let part = temp_download_path(dest);
    let runner = ToolRunner::new(CURL_UNIX_BIN, CURL_WINDOWS_BIN, CURL_NOT_FOUND_HINT);
    let mut command = Command::new(runner.program());
    command
        .args(CURL_DOWNLOAD_ARGS)
        .arg(CURL_OUTPUT_FLAG)
        .arg(&part)
        .arg(url);
    let action = format!("download `{url}`");
    runner.run(&mut command, &action).inspect_err(|_| {
        let _ = fs::remove_file(&part);
    })?;

    fs::rename(&part, dest).with_context(|| {
        let _ = fs::remove_file(&part);
        format!("moving downloaded file to {}", dest.display())
    })?;
    Ok(())
}

fn validate_custom_llvm_path(custom_path: &Path) -> AnyResult<()> {
    if !custom_path.is_absolute() {
        bail!(
            "{TRACEL_LLVM_PATH_ENV} must be an absolute path: {}",
            custom_path.display()
        );
    }
    if !custom_path.is_dir() {
        bail!(
            "{TRACEL_LLVM_PATH_ENV} does not point to an existing directory: {}",
            custom_path.display()
        );
    }
    Ok(())
}

fn ensure_sidecar(env: &Environment) -> AnyResult<Sidecar> {
    let checksum_path = env.checksum_cache_path()?;
    fetch_checksum_if_enabled(env, &checksum_path)?;
    let sidecar_text = fs::read_to_string(&checksum_path)
        .with_context(|| format!("reading {}", checksum_path.display()))?;
    Sidecar::try_from_json(&sidecar_text).with_context(|| "parsing checksum sidecar JSON")
}

fn fetch_checksum_if_enabled(env: &Environment, checksum_path: &Path) -> AnyResult<()> {
    if std::env::var_os(SKIP_CHECKSUM_DOWNLOAD_ENV).is_some() {
        println!("cargo:warning={SKIP_CHECKSUM_DOWNLOAD_ENV} is set, skipping checksum download.");
        return Ok(());
    }
    download_to_path(&env.checksum_url(), checksum_path)
        .with_context(|| format!("downloading {}", env.checksum_url()))
}

fn archive_matches_checksum(archive_path: &Path, expected_sha256: &str) -> AnyResult<bool> {
    if !archive_path.exists() {
        return Ok(false);
    }
    let local = build_support::checksums::sha256_file_hex(archive_path)?;
    Ok(local == expected_sha256)
}

fn ensure_verified_archive(env: &Environment, expected_sha256: &str) -> AnyResult<PathBuf> {
    let archive_path = env.artifact_cache_path()?;
    if archive_matches_checksum(&archive_path, expected_sha256)? {
        return Ok(archive_path);
    }
    download_to_path(&env.artifact_url(), &archive_path)
        .with_context(|| format!("downloading {}", env.artifact_url()))?;
    let actual = build_support::checksums::sha256_file_hex(&archive_path)?;
    if actual != expected_sha256 {
        bail!(
            "Archive checksum mismatch after download.\n  expected: {expected_sha256}\n  got:      {actual}\nURL: {}",
            env.artifact_url()
        );
    }
    Ok(archive_path)
}

fn stage_and_install_bundle(
    env: &Environment,
    archive_path: &Path,
    llvm_path: &Path,
    sentinel: &Path,
    expected_content_sha256: &str,
) -> AnyResult<()> {
    let parent = llvm_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Invalid llvm_path"))?;
    let llvm_dir_name = llvm_path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("Invalid llvm_path"))?;
    create_dir_all(parent)?;

    let staging = StagingDir::create_under(parent)?;
    build_support::archive::decompress_tar_xz_file_to(archive_path, staging.path())
        .with_context(|| "extracting tar.xz bundle should succeed")?;

    let extracted_dir = staging.path().join(llvm_dir_name);
    if !extracted_dir.is_dir() {
        bail!(
            "Extraction completed but expected directory not found: {}",
            extracted_dir.display()
        );
    }

    let content = build_support::checksums::sha256_tree_content_hex(&extracted_dir)?;
    if content != expected_content_sha256 {
        bail!(
            "Extracted content checksum mismatch.\n  expected: {expected_content_sha256}\n  got:      {content}\n\n\
             Please re-run the build. If the issue persists, contact the repository admins."
        );
    }

    let staged_sentinel = env.sentinel_path(&extracted_dir);
    File::create(&staged_sentinel)
        .with_context(|| format!("creating sentinel {}", staged_sentinel.display()))?;

    install_staged_bundle(&extracted_dir, llvm_path, sentinel)
}

fn install_staged_bundle(extracted_dir: &Path, llvm_path: &Path, sentinel: &Path) -> AnyResult<()> {
    if sentinel.exists() {
        return Ok(());
    }
    match fs::rename(extracted_dir, llvm_path) {
        Ok(()) => Ok(()),
        Err(err) => retry_install_over_stale(err, extracted_dir, llvm_path, sentinel),
    }
}

fn retry_install_over_stale(
    first_err: std::io::Error,
    extracted_dir: &Path,
    llvm_path: &Path,
    sentinel: &Path,
) -> AnyResult<()> {
    if sentinel.exists() {
        return Ok(());
    }
    if !llvm_path.exists() {
        return handle_install_rename_error(first_err, extracted_dir, llvm_path, sentinel);
    }
    remove_dir_if_exists(llvm_path)?;
    match fs::rename(extracted_dir, llvm_path) {
        Ok(()) => Ok(()),
        Err(err) => handle_install_rename_error(err, extracted_dir, llvm_path, sentinel),
    }
}

fn handle_install_rename_error(
    err: std::io::Error,
    extracted_dir: &Path,
    llvm_path: &Path,
    sentinel: &Path,
) -> AnyResult<()> {
    if sentinel.exists() {
        return Ok(());
    }
    Err(err).with_context(|| {
        format!(
            "installing extracted bundle from {} to {}",
            extracted_dir.display(),
            llvm_path.display()
        )
    })
}

fn bundle_cache() -> AnyResult<()> {
    if let Some(custom_path) = custom_llvm_path_override() {
        return validate_custom_llvm_path(&custom_path);
    }

    let env = Environment::current();
    let llvm_path = llvm_path()?;

    let sentinel = env.sentinel_path(&llvm_path);
    println!("cargo:rerun-if-changed={}", sentinel.display());

    if sentinel.exists() {
        return Ok(());
    }

    let sidecar = ensure_sidecar(&env)?;
    let archive_path = ensure_verified_archive(&env, &sidecar.archive_sha256)?;
    stage_and_install_bundle(
        &env,
        &archive_path,
        &llvm_path,
        &sentinel,
        &sidecar.content_sha256,
    )
}
