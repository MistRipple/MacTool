use anyhow::{Context, Result, ensure};
use std::process::Command;

/// Never log command arguments that may contain signing profiles or release notes.
pub trait Run {
    fn run(&mut self) -> Result<()>;
    fn read(&mut self) -> Result<String>;
    fn diagnostics(&mut self) -> Result<String>;
}
impl Run for Command {
    fn run(&mut self) -> Result<()> {
        let status = self
            .status()
            .with_context(|| format!("launch {:?}", self.get_program()))?;
        ensure!(
            status.success(),
            "{:?} exited with {status}",
            self.get_program()
        );
        Ok(())
    }
    fn read(&mut self) -> Result<String> {
        let result = self
            .output()
            .with_context(|| format!("launch {:?}", self.get_program()))?;
        ensure!(
            result.status.success(),
            "{:?}: {}",
            self.get_program(),
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(String::from_utf8(result.stdout)?.trim().to_owned())
    }
    fn diagnostics(&mut self) -> Result<String> {
        let result = self.output()?;
        ensure!(
            result.status.success(),
            "{:?} failed: {}",
            self.get_program(),
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(String::from_utf8(result.stderr)?)
    }
}
