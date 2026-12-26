//! Run one installed CLI with fixed, separate arguments: no shell, no console
//! window on Windows, bounded output and a hard deadline.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const OUTPUT_CAP: usize = 2 * 1024 * 1024;

pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }

    /// The CLI's own explanation, first lines only.
    pub fn complaint(&self) -> String {
        let text = if self.stderr.trim().is_empty() { &self.stdout } else { &self.stderr };
        let first: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).take(3).collect();
        if first.is_empty() {
            format!("exited with code {:?}", self.code)
        } else {
            crate::util::clip(&first.join(" "), 400)
        }
    }
}

/// Hide the console window a console program would otherwise flash on Windows.
pub fn no_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Batch files reparse their arguments through cmd.exe, so user text must
/// never reach one.
pub fn is_batch(program: &Path) -> bool {
    program
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

pub fn run(
    program: &Path,
    args: &[OsString],
    stdin: Option<&str>,
    cwd: Option<&Path>,
    timeout: Duration,
) -> Result<Output, String> {
    if is_batch(program) {
        return Err(format!("Refusing to pass arguments through the batch file {}.", program.display()));
    }
    let mut command = Command::new(program);
    likh_cli::configure_t3_cli(&mut command, program);
    command
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    no_window(&mut command);
    let name = program.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut child = command.spawn().map_err(|e| format!("Could not start {name}: {e}"))?;

    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let text = text.to_string();
        std::thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    let stdout = collect(child.stdout.take());
    let stderr = collect(child.stderr.take());

    // Wait only while this one call is in flight. A detached grandchild (such
    // as `claude --bg`'s session) may keep the pipes open, so exit is judged by
    // the child itself, not by end of output.
    let deadline = Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name} did not finish within {}s.", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("Lost track of {name}: {e}")),
        }
    };
    let settle = Instant::now() + Duration::from_millis(500);
    while Instant::now() < settle && (Arc::strong_count(&stdout) > 1 || Arc::strong_count(&stderr) > 1) {
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(Output { code, stdout: take(&stdout), stderr: take(&stderr) })
}

fn collect(pipe: Option<impl Read + Send + 'static>) -> Arc<Mutex<Vec<u8>>> {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    if let Some(mut pipe) = pipe {
        let sink = Arc::clone(&buffer);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut buf) = sink.lock()
                            && buf.len() < OUTPUT_CAP
                        {
                            buf.extend_from_slice(&chunk[..n]);
                        }
                    }
                }
            }
        });
    }
    buffer
}

fn take(buffer: &Arc<Mutex<Vec<u8>>>) -> String {
    buffer.lock().map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}
