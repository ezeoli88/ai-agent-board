//! Opens a folder in VS Code.

use std::io;
use std::path::Path;
use std::process::Stdio;

use crate::error::AppError;

/// VS Code's command. On Windows it is a batch file, and is started by its full
/// name: through `cmd /C code`, a missing command would look like a success.
/// Rust escapes the arguments of a batch file.
const CODE: &str = if cfg!(windows) { "code.cmd" } else { "code" };

/// Opens `folder` in VS Code and does not wait for it. Only a window: nothing
/// in the folder changes. Fails (400) when VS Code can't be started.
///
/// Test builds never start it: they only record the folder (`test_support`).
pub(crate) fn open_in_vscode(folder: &Path) -> Result<(), AppError> {
    #[cfg(not(test))]
    let started = start(open_command(CODE, folder));
    #[cfg(test)]
    let started = test_support::open(folder);
    started.map_err(|e| AppError::Validation(not_started(folder, &e)))
}

/// Why VS Code did not start, and how to go on without it.
fn not_started(folder: &Path, error: &io::Error) -> String {
    let folder = folder.display();
    if error.kind() == io::ErrorKind::NotFound {
        return format!(
            "VS Code's `code` command was not found in PATH. Add it to PATH and restart agent-board, or open this folder yourself: {folder}"
        );
    }
    format!("VS Code did not start ({error}). Open this folder yourself: {folder}")
}

/// `<program> <folder>`, with no console window and no input or output.
fn open_command(program: &str, folder: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.arg(folder).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Starts `command` and leaves it running. It is waited for in the background,
/// so that it leaves no zombie process.
fn start(command: std::process::Command) -> io::Result<()> {
    let mut child = tokio::process::Command::from(command).spawn()?;
    tokio::spawn(async move {
        match child.wait().await {
            Ok(status) if status.success() => {}
            Ok(status) => tracing::warn!(%status, "VS Code's `code` command failed"),
            Err(e) => tracing::warn!(error = %e, "Could not wait for VS Code's `code` command"),
        }
    });
    Ok(())
}

/// What tests see of [`open_in_vscode`], for all of them: each has folders of
/// its own.
#[cfg(test)]
pub(crate) mod test_support {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static MISSING_FOR: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(super) fn open(folder: &Path) -> io::Result<()> {
        if MISSING_FOR.lock().unwrap().iter().any(|f| f == folder) {
            return Err(io::ErrorKind::NotFound.into());
        }
        OPENED.lock().unwrap().push(folder.to_path_buf());
        Ok(())
    }

    /// How many times VS Code would have opened `folder`.
    pub(crate) fn times_opened(folder: &Path) -> usize {
        OPENED.lock().unwrap().iter().filter(|f| *f == folder).count()
    }

    /// From now on VS Code is not found when it should open `folder`.
    pub(crate) fn vscode_is_missing_for(folder: &Path) {
        MISSING_FOR.lock().unwrap().push(folder.to_path_buf());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_the_only_argument() {
        let command = open_command(CODE, Path::new("C:/my repos/app & co"));
        assert_eq!(command.get_program(), if cfg!(windows) { "code.cmd" } else { "code" });
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["C:/my repos/app & co"]);
    }

    #[tokio::test]
    async fn a_missing_command_is_an_error_that_says_what_to_do() {
        let folder = Path::new("C:/repo");
        let missing = format!("agent-board-no-such-command-{}", uuid::Uuid::new_v4());
        for program in [missing.clone(), format!("{missing}.cmd")] {
            let error = start(open_command(&program, folder)).unwrap_err();
            assert_eq!(
                not_started(folder, &error),
                "VS Code's `code` command was not found in PATH. Add it to PATH and restart agent-board, or open this folder yourself: C:/repo",
                "{program}"
            );
        }
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert_eq!(
            not_started(folder, &denied),
            "VS Code did not start (permission denied). Open this folder yourself: C:/repo"
        );
    }

    /// What the launcher relies on: a batch file gets the folder as it is, also
    /// with characters that mean something to `cmd`.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_batch_file_gets_the_folder_as_it_is() {
        let dir = std::env::temp_dir().join(format!("agent-board-editor-test-{}", uuid::Uuid::new_v4()));
        let folder = dir.join("a & b (100% ^ %PATH%)");
        std::fs::create_dir_all(&folder).unwrap();
        let script = dir.join("fake code.cmd");
        std::fs::write(&script, "@>\"%~dp0got.tmp\" echo %1\r\n@ren \"%~dp0got.tmp\" got.txt\r\n").unwrap();

        start(open_command(script.to_str().unwrap(), &folder)).unwrap();

        let got = dir.join("got.txt");
        for _ in 0..400 {
            if got.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let text = std::fs::read_to_string(&got).expect("the batch file did not run");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(text.trim(), format!("\"{}\"", folder.display()));
    }
}
