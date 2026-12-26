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

/// The native program inside npm's `@openai/codex` package at `root`.
fn native_in(root: &Path) -> Option<PathBuf> {
    let arm = cfg!(target_arch = "aarch64");
    let (pkg, triplet) = match (cfg!(windows), cfg!(target_os = "macos"), arm) {
        (true, _, true) => ("codex-win32-arm64", "aarch64-pc-windows-msvc"),
        (true, _, false) => ("codex-win32-x64", "x86_64-pc-windows-msvc"),
        (_, true, true) => ("codex-darwin-arm64", "aarch64-apple-darwin"),
        (_, true, false) => ("codex-darwin-x64", "x86_64-apple-darwin"),
        (_, _, true) => ("codex-linux-arm64", "aarch64-unknown-linux-musl"),
        (_, _, false) => ("codex-linux-x64", "x86_64-unknown-linux-musl"),
    };
    let exe = if cfg!(windows) { "codex.exe" } else { "codex" };
    [root.join("node_modules/@openai").join(pkg), root.with_file_name(pkg), root.to_path_buf()]
        .into_iter()
        .flat_map(|dir| {
            let vendor = dir.join("vendor").join(triplet);
            [vendor.join("bin").join(exe), vendor.join("codex").join(exe)]
        })
        .find(|path| path.is_file())
}

/// npm's `codex` is a link to a Node script, and an app opened from the Finder
/// has no `node` on its PATH, so the script dies with "env: node: No such file
/// or directory". This is the native program it would have started.
fn behind_script(launcher: &Path) -> Option<PathBuf> {
    let script = launcher.canonicalize().ok()?;
    if script.file_name()? != "codex.js" {
        return None;
    }
    native_in(script.parent()?.parent()?)
}

/// `file` on PATH, or where installers put it.
pub fn find(file: &str) -> Option<PathBuf> {
    folders().into_iter().map(|dir| dir.join(file)).find(|path| path.is_file())
}

pub fn codex() -> Option<PathBuf> {
    if cfg!(windows) {
        return find("codex.exe")
            .or_else(|| folders().iter().find_map(|dir| native_in(&dir.join("node_modules/@openai/codex"))));
    }
    find("codex").map(|launcher| behind_script(&launcher).unwrap_or(launcher))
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn write(path: &Path) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        std::fs::write(path, "").expect("file");
    }

    #[test]
    fn npms_launcher_script_gives_way_to_the_native_program_it_starts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let modules = dir.path().canonicalize().expect("real path").join("lib/node_modules/@openai");
        write(&modules.join("codex/bin/codex.js"));
        let launcher = dir.path().join("codex");
        std::os::unix::fs::symlink(modules.join("codex/bin/codex.js"), &launcher).expect("link");
        // No native program for this machine: nothing to swap in, so `codex()` keeps the launcher.
        assert_eq!(behind_script(&launcher), None);

        let (os, triplet) =
            if cfg!(target_os = "macos") { ("darwin", "apple-darwin") } else { ("linux", "unknown-linux-musl") };
        let (short, long) = if cfg!(target_arch = "aarch64") { ("arm64", "aarch64") } else { ("x64", "x86_64") };
        let native = format!("codex-{os}-{short}/vendor/{long}-{triplet}/bin/codex");
        // Hoisted beside it, then npm's own nesting, which wins.
        write(&modules.join(&native));
        assert_eq!(behind_script(&launcher), Some(modules.join(&native)));
        let nested = modules.join("codex/node_modules/@openai").join(&native);
        write(&nested);
        assert_eq!(behind_script(&launcher), Some(nested));
    }

    #[test]
    fn a_native_codex_is_used_as_it_is() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(&dir.path().join("codex"));
        assert_eq!(behind_script(&dir.path().join("codex")), None);
    }
}
