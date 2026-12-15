//! Ties the processes of an agent to the life of the server.

use tokio::process::Child;

/// Makes `agent`, which was just started, and all it starts from now on end with
/// the server, however the server ends: stopped, crashed or killed.
///
/// On Windows they go in a job object that Windows ends when the server's
/// process is gone. A run that ends does not end the job: what its agent left
/// running goes on until the server ends. Only for agents: what must outlive the
/// server (VS Code, the browser) or finish its work (git) stays out of the job.
///
/// The agent already runs when it joins the job, and what it started before that
/// would stay out. It has no time to: it joins within a millisecond of its start,
/// and `cmd` or PowerShell need over 40 to start something.
///
/// Without the job the agent runs all the same; it is only logged. There is none
/// on macOS and Linux, where an agent outlives a server that is killed.
pub(crate) fn end_with_server(agent: &Child) {
    #[cfg(windows)]
    if let Some(process) = agent.raw_handle() {
        if let Err(error) = job::add(process) {
            tracing::warn!(%error, pid = agent.id(), "This agent will not be stopped if the server is killed");
        }
    }
    #[cfg(not(windows))]
    let _ = agent;
}

#[cfg(windows)]
mod job {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::sync::LazyLock;

    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// The job of every agent. Its only handle closes with the server's process.
    static AGENTS: LazyLock<io::Result<OwnedHandle>> = LazyLock::new(create);

    pub(super) fn add(process: RawHandle) -> io::Result<()> {
        add_to(AGENTS.as_ref().ok(), process)
    }

    /// Puts `process` in the `shared` job, or in one of its own if that one can't
    /// take it: Windows refuses a job whose last process is just ending, as when a
    /// run starts right after another.
    pub(super) fn add_to(shared: Option<&OwnedHandle>, process: RawHandle) -> io::Result<()> {
        if shared.is_some_and(|job| assign(job, process).is_ok()) {
            return Ok(());
        }
        let own = create()?;
        assign(&own, process)?;
        // Left open, as closing it ends the process: the server's end does.
        std::mem::forget(own);
        Ok(())
    }

    /// A job whose processes end when its last handle closes. They can't leave it:
    /// a job that allows that loses what Git Bash starts. Its handle is not
    /// inherited; a process that had it would keep the job open.
    pub(super) fn create() -> io::Result<OwnedHandle> {
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    pub(super) fn assign(job: &OwnedHandle, process: RawHandle) -> io::Result<()> {
        match unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::job;

    use std::collections::HashMap;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

    use crate::agent::{tools, AgentType, CLIAgentRunner, CLIRunnerOptions};
    use crate::utils::SSEEmitter;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// More than anything here takes, also on a busy machine.
    const LONG: Duration = Duration::from_secs(60);

    /// The folder of the server process under test. Set only for that process.
    const SERVER_DIR: &str = "AGENT_BOARD_TEST_SERVER_DIR";

    /// What every program of the test is in the end: one that writes its pid to
    /// `<name>.pid` and runs until that file is deleted (3 minutes at most).
    const PROGRAM: &str = r#"param($name)
$file = "$PSScriptRoot\$name.pid"
Set-Content $file $PID
for ($i = 0; $i -lt 900 -and (Test-Path $file); $i++) { Start-Sleep -Milliseconds 200 }
"#;

    /// Leaves the program called `$name` running.
    const LEAVE_PROGRAM: &str = r#"param($name)
Start-Process powershell.exe -WindowStyle Hidden "-NoProfile -ExecutionPolicy Bypass -File `"$PSScriptRoot\program.ps1`" $name"
"#;

    /// The folder of the test. Deleting it ends the programs that still run.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("agent-board-job-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("program.ps1"), PROGRAM).unwrap();
            std::fs::write(dir.join("leave-program.ps1"), LEAVE_PROGRAM).unwrap();
            // What npm installs for a CLI. One fake agent has a tool running; the
            // other leaves a program running on purpose, and ends.
            for (cli, script) in [("codex", "program.ps1"), ("copilot", "leave-program.ps1")] {
                let shim = format!("@{POWERSHELL} -File \"%~dp0{script}\" {cli} <nul\r\n");
                std::fs::write(dir.join(format!("{cli}.cmd")), shim).unwrap();
            }
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            // It can't be deleted while a program runs in it.
            let start = Instant::now();
            while std::fs::remove_dir_all(&self.0).is_err() && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    const POWERSHELL: &str = "powershell.exe -NoProfile -ExecutionPolicy Bypass";

    fn wait_for<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(value) = ready() {
                return value;
            }
            assert!(start.elapsed() < LONG, "{what} did not start");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// The program called `name`, once it runs.
    fn program(dir: &Path, name: &str) -> OwnedHandle {
        let file = dir.join(format!("{name}.pid"));
        let pid: u32 = wait_for(name, || std::fs::read_to_string(&file).ok()?.trim().parse().ok());
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!handle.is_null(), "{name} is already gone");
        unsafe { OwnedHandle::from_raw_handle(handle) }
    }

    fn ends_within(process: &OwnedHandle, limit: Duration) -> bool {
        unsafe { WaitForSingleObject(process.as_raw_handle(), limit.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    /// A run of the fake `agent_type` of `dir`.
    fn runner(dir: PathBuf, agent_type: AgentType) -> CLIAgentRunner {
        let path = format!("{};{}", dir.display(), std::env::var("PATH").unwrap());
        CLIAgentRunner::new(CLIRunnerOptions {
            entity_id: "task-1".to_string(),
            agent_type,
            prompt: "do it".to_string(),
            model: None,
            effort: None,
            cwd: dir,
            env: HashMap::from([("PATH".to_string(), path)]),
            plan_only: false,
            read_dirs: vec![],
        })
    }

    /// Not a test: the server that the next test starts, as a process of its own,
    /// and kills.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "started by another test"]
    async fn a_server_to_kill() {
        let Ok(dir) = std::env::var(SERVER_DIR).map(PathBuf::from) else { return };
        // Runs through PowerShell, and then the npm shim.
        let mut codex = runner(dir.clone(), AgentType::Codex);
        tokio::spawn(async move { codex.run(&SSEEmitter::new()).await });
        // Runs through `cmd /C`. This run ends.
        let ended = runner(dir.clone(), AgentType::Copilot).run(&SSEEmitter::new()).await.unwrap();
        assert!(ended.success, "{:?}", ended.error);
        // An agent without a CLI: the server runs its commands.
        let script = dir.join("program.ps1").display().to_string().replace('\\', "/");
        let args = serde_json::json!({ "command": format!("{POWERSHELL} -File \"{script}\" api") });
        let cwd = dir.clone();
        tokio::spawn(async move { tools::execute_tool("bash", args, &cwd).await });
        wait_for("api", || dir.join("api.pid").exists().then_some(()));
        // What the server opens for the user, such as VS Code. It comes last: it
        // would inherit what keeps the agents alive.
        Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(dir.join("program.ps1"))
            .arg("editor")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        tokio::time::sleep(LONG * 2).await;
    }

    #[test]
    fn a_killed_server_takes_its_agents_and_what_they_started_but_no_other_program() {
        let dir = TestDir::new();
        let mut server = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "agent::agent_job::tests::a_server_to_kill"])
            .env(SERVER_DIR, &dir.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();

        let started = std::panic::catch_unwind(|| {
            let programs = ["codex", "copilot", "api", "editor"].map(|name| program(&dir.0, name));
            // Its run has ended, and the server lives.
            assert!(!ends_within(&programs[1], Duration::ZERO), "the run stopped what its agent left running");
            programs
        });
        server.kill().unwrap();
        server.wait().unwrap();
        let [codex, copilot, api, editor] = started.unwrap();

        for (name, process) in [("codex", codex), ("copilot", copilot), ("api", api)] {
            assert!(ends_within(&process, Duration::from_secs(10)), "{name} outlived the server");
        }
        assert!(!ends_within(&editor, Duration::from_secs(1)), "the editor was stopped with the server");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn canceling_a_run_stops_what_its_agent_started() {
        let dir = TestDir::new();
        let mut codex = runner(dir.0.clone(), AgentType::Codex);
        let cancel = codex.cancel_token();
        let run = tokio::spawn(async move { codex.run(&SSEEmitter::new()).await });
        let started = program(&dir.0, "codex");

        cancel.cancel();

        let result = run.await.unwrap().unwrap();
        assert_eq!(result.error.as_deref(), Some("Agent was cancelled"));
        assert!(ends_within(&started, Duration::from_secs(10)), "the program outlived the run");
    }

    /// Windows refuses to put a process that is in a job in another one with
    /// processes from outside that job.
    #[test]
    fn an_agent_the_shared_job_refuses_gets_a_job_of_its_own() {
        let ping = || {
            Command::new("ping")
                .args(["-n", "120", "127.0.0.1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .unwrap()
        };
        let (shared, other) = (job::create().unwrap(), job::create().unwrap());
        let (mut first, mut agent) = (ping(), ping());
        job::assign(&shared, first.as_raw_handle()).unwrap();
        job::assign(&other, agent.as_raw_handle()).unwrap();
        let refused = job::assign(&shared, agent.as_raw_handle());

        let added = job::add_to(Some(&shared), agent.as_raw_handle());

        // Closing the shared job ends its process, and not the agent.
        drop(shared);
        first.wait().unwrap();
        let runs = agent.try_wait().unwrap().is_none();
        agent.kill().unwrap();
        agent.wait().unwrap();
        assert!(refused.is_err(), "the test needs a job that refuses the agent");
        added.unwrap();
        assert!(runs, "the agent was stopped");
    }
}
