#[cfg(unix)]
pub fn process_gone(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| !status.success())
}

#[cfg(windows)]
pub fn process_gone(pid: u32) -> bool {
    use std::os::windows::process::CommandExt;
    let filter = format!("PID eq {pid}");
    std::process::Command::new("tasklist.exe")
        .creation_flags(0x08000000)
        .args(["/FI", &filter, "/FO", "CSV", "/NH"])
        .output()
        .is_ok_and(|out| out.status.success() && !String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\"")))
}
