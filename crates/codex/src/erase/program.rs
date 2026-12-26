use std::env;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

pub(super) fn find() -> Option<PathBuf> {
    let cwd = env::current_dir().ok()?.canonicalize().ok()?;
    let path = env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = env::split_paths(&path).collect();
    if let Some(dir) = env::var_os("CODEX_INSTALL_DIR") {
        dirs.push(dir.into());
    }
    #[cfg(windows)]
    if let Some(local) = dirs::data_local_dir() {
        dirs.push(local.join("Programs/OpenAI/Codex/bin"));
        dirs.push(local.join("Microsoft/WindowsApps"));
    }
    #[cfg(unix)]
    {
        if let Some(home) = dirs::home_dir() {
            dirs.push(home.join(".local/bin"));
        }
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    }
    #[cfg(target_os = "macos")]
    dirs.push("/Applications/Codex.app/Contents/Resources".into());

    let search = |dir: PathBuf| candidate(&dir, &cwd);
    if let Some(program) = dirs.into_iter().find_map(search) {
        return Some(program);
    }
    #[cfg(windows)]
    if let Some(root) = env::var_os("ProgramFiles")
        && let Some(program) = installs(&Path::new(&root).join("WindowsApps"), "OpenAI.Codex_")
            .into_iter()
            .find_map(|dir| search(dir.join("app/resources")))
    {
        return Some(program);
    }
    let os = match env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let bin = format!("bin/{os}-{}", env::consts::ARCH);
    installs(
        &dirs::home_dir()?.join(".vscode/extensions"),
        "openai.chatgpt-",
    )
    .into_iter()
    .find_map(|dir| search(dir.join(&bin)))
}

fn installs(folder: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(entries) = fs::read_dir(folder) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(prefix) {
                dirs.push(entry.path());
            }
        }
    }
    dirs.sort_unstable_by(|a, b| b.cmp(a));
    dirs
}

fn candidate(dir: &Path, cwd: &Path) -> Option<PathBuf> {
    if !dir.is_absolute() || dir.canonicalize().ok()? == cwd {
        return None;
    }
    let exe = dir.join(if cfg!(windows) { "codex.exe" } else { "codex" });
    #[cfg(windows)]
    let exe = if !exe.is_file() && dir.join("codex.cmd").is_file() {
        npm(dir)?
    } else {
        exe
    };
    if !exe.is_file() || exe.canonicalize().ok()?.parent()? == cwd {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if exe.metadata().ok()?.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(exe)
}

#[test]
fn the_working_directory_is_never_searched() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let exe = dir.join(format!("codex{}", env::consts::EXE_SUFFIX));
    fs::copy(env::current_exe().unwrap(), &exe).unwrap();
    assert_eq!(candidate(&dir, dir.parent().unwrap()), Some(exe));
    assert_eq!(candidate(&dir, &dir), None);
    assert_eq!(candidate(Path::new("."), &dir), None);
}

#[cfg(windows)]
#[test]
fn resolve_the_npm_package_without_running_the_shim() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let arch = env::consts::ARCH;
    let package = if arch == "aarch64" { "arm64" } else { "x64" };
    let exe = dir.join(format!(
        "node_modules/@openai/codex/node_modules/@openai/codex-win32-{package}/vendor/\
         {arch}-pc-windows-msvc/bin/codex.exe"
    ));
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(dir.join("codex.cmd"), []).unwrap();
    assert_eq!(candidate(dir, dir.parent().unwrap()), None);
    fs::write(&exe, []).unwrap();
    assert_eq!(candidate(dir, dir.parent().unwrap()), Some(exe));
}

// Never invoke cmd.exe. Resolve the platform package as the npm launcher does.
#[cfg(windows)]
fn npm(dir: &Path) -> Option<PathBuf> {
    let arch = env::consts::ARCH;
    let platform = if arch == "aarch64" { "arm64" } else { "x64" };
    let package = format!("codex-win32-{platform}");
    let scope = dir.join("node_modules/@openai");
    let cli = scope.join("codex");
    for root in [
        cli.join("node_modules/@openai").join(&package),
        scope.join(package),
        cli,
    ] {
        let vendor = root.join(format!("vendor/{arch}-pc-windows-msvc"));
        for path in ["bin/codex.exe", "codex/codex.exe"] {
            let exe = vendor.join(path);
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}
