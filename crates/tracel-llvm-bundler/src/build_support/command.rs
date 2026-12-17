use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// Resolves and runs an external CLI tool, preferring Windows' `System32` binary when present.
pub struct ToolRunner {
    program: PathBuf,
    not_found_hint: &'static str,
}

impl ToolRunner {
    pub fn new(
        unix_name: &'static str,
        windows_name: &'static str,
        not_found_hint: &'static str,
    ) -> Self {
        Self {
            program: Self::resolve_program(unix_name, windows_name),
            not_found_hint,
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn run(&self, command: &mut Command, action: &str) -> anyhow::Result<()> {
        let output = command
            .output()
            .map_err(|err| self.format_spawn_error(err))?;
        if !output.status.success() {
            return Err(self.format_exit_error(action, output.status, &output.stderr));
        }
        Ok(())
    }
}

impl ToolRunner {
    #[cfg(windows)]
    fn resolve_program(_unix_name: &'static str, windows_name: &'static str) -> PathBuf {
        std::env::var_os("SystemRoot")
            .map(|root| PathBuf::from(root).join("System32").join(windows_name))
            .filter(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from(windows_name))
    }

    #[cfg(not(windows))]
    fn resolve_program(unix_name: &'static str, _windows_name: &'static str) -> PathBuf {
        PathBuf::from(unix_name)
    }

    fn format_spawn_error(&self, err: std::io::Error) -> anyhow::Error {
        if err.kind() == std::io::ErrorKind::NotFound {
            return anyhow::anyhow!(
                "`{}` was not found in PATH; {}",
                self.program.display(),
                self.not_found_hint
            );
        }
        anyhow::Error::new(err).context(format!("failed to spawn `{}`", self.program.display()))
    }

    fn format_exit_error(
        &self,
        action: &str,
        status: impl std::fmt::Display,
        stderr: &[u8],
    ) -> anyhow::Error {
        let stderr = String::from_utf8_lossy(stderr).trim().to_owned();
        if stderr.is_empty() {
            return anyhow::anyhow!(
                "`{}` failed to {action} (exit status: {status})",
                self.program.display()
            );
        }
        anyhow::anyhow!(
            "`{}` failed to {action} (exit status: {status}): {stderr}",
            self.program.display()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_HINT: &str = "install the sample tool";

    #[test]
    fn format_spawn_error_uses_hint_on_not_found() {
        let runner = ToolRunner::new("sample-tool", "sample-tool.exe", SAMPLE_HINT);
        let err = runner.format_spawn_error(std::io::Error::from(std::io::ErrorKind::NotFound));
        let msg = err.to_string();
        assert!(msg.contains(SAMPLE_HINT));
    }

    #[test]
    fn format_spawn_error_reports_context_on_other_io_error() {
        let runner = ToolRunner::new("sample-tool", "sample-tool.exe", SAMPLE_HINT);
        let err =
            runner.format_spawn_error(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        let msg = err.to_string();
        assert!(msg.contains("failed to spawn"));
    }

    #[test]
    fn format_exit_error_omits_stderr_when_empty() {
        let runner = ToolRunner::new("sample-tool", "sample-tool.exe", SAMPLE_HINT);
        let err = runner.format_exit_error("do work", "exit status: 1", b"  \n ");
        assert_eq!(
            err.to_string(),
            format!(
                "`{}` failed to do work (exit status: exit status: 1)",
                runner.program().display()
            )
        );
    }

    #[test]
    fn format_exit_error_appends_trimmed_stderr() {
        let runner = ToolRunner::new("sample-tool", "sample-tool.exe", SAMPLE_HINT);
        let err = runner.format_exit_error("do work", "exit status: 2", b"  boom\n");
        assert!(err.to_string().ends_with(": boom"));
    }

    #[test]
    fn run_reports_not_found_hint_for_missing_binary() {
        let missing = "tracel-llvm-definitely-missing-tool-9f8e7d6c";
        let runner = ToolRunner::new(missing, missing, SAMPLE_HINT);
        let mut command = Command::new(runner.program());
        let err = runner.run(&mut command, "run check").unwrap_err();
        assert!(err.to_string().contains(SAMPLE_HINT));
    }
}
