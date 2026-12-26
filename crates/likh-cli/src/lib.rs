//! Locate native provider binaries. A GUI launch often has a shorter PATH than
//! the terminal. Never interpolate arguments into PowerShell or a .cmd launcher.
use std::path::{Path, PathBuf};

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).filter(|p| p.is_absolute())
}
fn folders() -> Vec<PathBuf> {
    let mut dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).filter(|d| d.is_absolute()).collect::<Vec<_>>())
        .unwrap_or_default();
    if let Some(home) = home() {
        dirs.extend([".local/bin", ".bun/bin", ".npm-global/bin", ".cargo/bin"].map(|p| home.join(p)));
        if cfg!(windows) {
            dirs.push(home.join("scoop/apps/nodejs-lts/current/bin"));
        }
    }
    if cfg!(windows) {
        if let Some(roaming) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(roaming).join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("Programs/OpenAI/Codex/bin"));
        }
    } else {
        dirs.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/Applications/Codex.app/Contents/Resources"].map(PathBuf::from),
        );
    }
    dirs
}

fn native_in(folder: &Path) -> Option<PathBuf> {
    let root = folder.join("node_modules/@openai/codex");
    let (pkg, triplet) = if cfg!(target_arch = "aarch64") {
        ("codex-win32-arm64", "aarch64-pc-windows-msvc")
    } else {
        ("codex-win32-x64", "x86_64-pc-windows-msvc")
    };
    let package = root.join("node_modules/@openai").join(pkg);
    [package, root]
        .into_iter()
        .flat_map(|dir| {
            let vendor = dir.join("vendor").join(triplet);
            [vendor.join("bin/codex.exe"), vendor.join("codex/codex.exe")]
        })
        .find(|path| path.is_file())
}

pub fn codex() -> Option<PathBuf> {
    let dirs = folders();
    let exe = if cfg!(windows) { "codex.exe" } else { "codex" };
    dirs.iter()
        .map(|dir| dir.join(exe))
        .find(|p| p.is_file())
        .or_else(|| if cfg!(windows) { dirs.iter().find_map(|dir| native_in(dir)) } else { None })
}

pub fn claude_npm() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    folders().iter().map(|dir| dir.join("node_modules/@anthropic-ai/claude-code/bin/claude.exe")).find(|p| p.is_file())
}

/// Match the desktop installation's own CLI entry point. Keep argv separated.
/// The app is never launched in GUI mode by this route.
pub fn t3_desktop() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let apps = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs");
    for install in ["t3code", "T3 Code", "t3code-nightly"] {
        let folder = apps.join(install);
        if !folder.join("resources/server.asar").is_file() {
            continue;
        }
        for name in ["T3 Code (Nightly).exe", "T3 Code.exe"] {
            let p = folder.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

pub fn configure_t3_cli(command: &mut std::process::Command, program: &Path) {
    if !cfg!(windows) || t3_desktop().as_deref() != Some(program) {
        return;
    }
    if let Some(parent) = program.parent() {
        command
            .env("ELECTRON_RUN_AS_NODE", "1")
            .env("T3CODE_DESKTOP_CLI_LAUNCHER", "1")
            .arg(parent.join("resources/server.asar/apps/server/dist/bin.mjs"));
        if let Some(dir) = home() {
            let root = std::env::var_os("T3CODE_HOME").map(PathBuf::from).unwrap_or_else(|| dir.join(".t3"));
            command.env("T3CODE_CLI_PATH", root.join("bin/t3.cmd")).env("T3CODE_HOME", root);
        }
    }
}
