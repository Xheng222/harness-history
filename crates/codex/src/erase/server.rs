use std::env;
use std::fs::File;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::sync::mpsc::{self};
use std::thread;
use std::time::Duration;
use std::time::Instant;

use anyhow::bail;
use anyhow::ensure;
use hh_core::Context;
use hh_core::Result;
use serde_json::Value;
use serde_json::json;

const START_TIMEOUT: Duration = Duration::from_secs(15);
const DELETE_TIMEOUT: Duration = Duration::from_secs(60);

fn command(program: &Path, home: &Path, databases: &Path) -> Result<Command> {
    let mut cmd = Command::new(program);
    cmd.current_dir(home).arg("app-server").env_clear();
    for key in [
        "PATH",
        "SystemRoot",
        "SystemDrive",
        "WINDIR",
        "ProgramFiles",
        "ProgramData",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("CODEX_HOME", home)
        .env("CODEX_SQLITE_HOME", databases)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("APPDATA", home.join("roaming"))
        .env("LOCALAPPDATA", home.join("local"))
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED", "1");
    // Codex ignores retired settings in the file but rejects them with -c.
    let path = serde_json::to_string(databases)?;
    writeln!(
        File::create_new(home.join("config.toml"))?,
        "sqlite_home = {path}\nlog_dir = {path}\n{}",
        include_str!("config.toml")
    )?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        cmd.process_group(0);
        #[cfg(target_os = "linux")]
        // SAFETY: only a syscall and errno access between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    Ok(cmd)
}

pub(super) struct Server {
    child: Child,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
    requests: Option<mpsc::Sender<Value>>,
    responses: mpsc::Receiver<Result<Value>>,
    id: u64,
}

impl Server {
    pub(super) fn start(program: &Path, home: &Path, databases: &Path) -> Result<Self> {
        let home = std::path::absolute(home)?;
        ensure!(
            home.canonicalize()? != databases.canonicalize()?,
            "Codex needs a private home"
        );
        let mut cmd = command(program, &home, databases)?;
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("could not start Codex")?;
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (requests, rx) = mpsc::channel::<Value>();
        let (tx, responses) = mpsc::channel();
        let mut server = Self {
            child,
            #[cfg(windows)]
            job: None,
            requests: Some(requests),
            responses,
            id: 0,
        };
        #[cfg(windows)]
        {
            server.job = Some(job(&server.child)?);
        }
        // Keep both pipe operations off the caller's thread. A broken program
        // can also hang without ever reading stdin.
        thread::Builder::new().spawn(move || {
            for request in rx {
                let result = exchange(&mut input, &mut output, request);
                let failed = result.is_err();
                if tx.send(result).is_err() || failed {
                    break;
                }
            }
        })?;
        let response = server.call(
            "initialize",
            json!({
                "clientInfo":{"name":"harness_history","version":env!("CARGO_PKG_VERSION")}
            }),
            START_TIMEOUT,
        )?;
        if let Some(message) = response["error"]["message"].as_str() {
            bail!("Codex: {message}");
        }
        let reported = response["result"]["codexHome"]
            .as_str()
            .context("Codex is too old to delete sessions, update it")?;
        ensure!(
            Path::new(reported).canonicalize()? == home.canonicalize()?,
            "Codex opened a different home"
        );
        Ok(server)
    }

    fn call(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let tx = self.requests.as_ref().context("Codex stopped")?;
        self.id += 1;
        let request = json!({"id":self.id,"method":method,"params":params});
        tx.send(request).context("Codex stopped")?;
        match self.responses.recv_timeout(timeout) {
            Ok(Ok(reply)) => Ok(reply),
            result => {
                self.stop();
                match result {
                    Ok(err) => err,
                    Err(mpsc::RecvTimeoutError::Timeout) => bail!("Codex did not respond in time"),
                    Err(_) => bail!("Codex stopped unexpectedly"),
                }
            }
        }
    }

    pub(super) fn delete(&mut self, id: &str) -> Result<()> {
        let reply = self.call("thread/delete", json!({"threadId":id}), DELETE_TIMEOUT)?;
        if let Some(error) = reply.get("error") {
            let message = error["message"].as_str().unwrap_or("unknown error");
            if error["code"] == -32601
                || (message.contains("unknown variant") && message.contains("thread/delete"))
            {
                bail!("Codex is too old to delete sessions, update it");
            }
            if error["code"] == -32600
                && (message == format!("thread not found: {id}")
                    || message == format!("no rollout found for thread id {id}"))
            {
                return Ok(());
            }
            bail!("Codex: {message}");
        }
        ensure!(reply["result"].is_object(), "invalid reply from Codex");
        Ok(())
    }

    fn stop(&mut self) {
        if self.requests.take().is_none() {
            return;
        }
        // EOF is the app-server's normal shutdown signal.
        let until = Instant::now() + Duration::from_millis(750);
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        #[cfg(windows)]
        self.job.take();
        #[cfg(unix)]
        // SAFETY: the child leads its own process group and has not been reaped.
        unsafe {
            libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn exchange(input: &mut impl Write, output: &mut impl BufRead, request: Value) -> Result<Value> {
    writeln!(input, "{request}")?;
    input.flush()?;
    loop {
        let mut line = Vec::new();
        output.take(1024 * 1024).read_until(b'\n', &mut line)?;
        ensure!(
            !line.is_empty(),
            "Codex stopped unexpectedly, check your Codex installation"
        );
        ensure!(line.ends_with(b"\n"), "invalid reply from Codex");
        let reply: Value = serde_json::from_slice(&line).context("invalid reply from Codex")?;
        if reply.get("method").is_some() || reply["id"] != request["id"] {
            continue;
        }
        if request["method"] == "initialize" && reply.get("result").is_some() {
            writeln!(input, r#"{{"method":"initialized"}}"#)?;
            input.flush()?;
        }
        return Ok(reply);
    }
}

// Closing the job also stops the server if Windows terminates the app.
#[cfg(windows)]
fn job(child: &Child) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::io::FromRawHandle;
    use std::os::windows::io::OwnedHandle;
    use std::ptr;

    use windows_sys::Win32::System::JobObjects::*;

    // SAFETY: the job has one owner. Both handles and the limits structure
    // stay valid for the duration of each call.
    unsafe {
        let raw = CreateJobObjectW(ptr::null(), ptr::null());
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            ptr::from_ref(&limits).cast(),
            size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(raw, child.as_raw_handle()) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(handle)
    }
}
