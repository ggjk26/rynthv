//! Discover only existing absolute interpreter paths. A manually selected
//! interpreter is authoritative; never silently switch its environment.
use std::{env, fs, path::{Path, PathBuf}};

#[cfg(windows)]
const EXECUTABLE: &str = "python.exe";
#[cfg(not(windows))]
const EXECUTABLE: &str = "python";

pub(super) fn normalize(path: &Path) -> PathBuf {
    let path = if path.is_dir() {
        let direct = path.join(EXECUTABLE);
        if direct.is_file() { direct } else {
            #[cfg(windows)]
            { path.join("Scripts").join(EXECUTABLE) }
            #[cfg(not(windows))]
            { path.join("bin").join(EXECUTABLE) }
        }
    } else { path.to_owned() };
    // IDLE commonly reports pythonw.exe on Windows; the console sibling
    // supports the worker's redirected binary stdin/stdout.
    #[cfg(windows)]
    if path.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("pythonw.exe")) {
        let console = path.with_file_name("python.exe");
        if console.is_file() { return console; }
    }
    path
}

fn add(paths: &mut Vec<PathBuf>, candidate: PathBuf) {
    if paths.len() >= 16 || !candidate.is_absolute() || !candidate.is_file() {
        return;
    }
    // Windows Store execution aliases can launch the Store instead of Python.
    #[cfg(windows)]
    if candidate.components().any(|part| part.as_os_str().to_string_lossy().eq_ignore_ascii_case("WindowsApps")) {
        return;
    }
    if !paths.iter().any(|p| p == &candidate) {
        paths.push(candidate);
    }
}

#[cfg(windows)]
fn installations(paths: &mut Vec<PathBuf>, root: PathBuf) {
    if !root.is_absolute() { return; }
    let Ok(entries) = fs::read_dir(root) else { return; };
    let mut dirs: Vec<_> = entries.filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase().starts_with("python"))
        .map(|entry| entry.path()).collect();
    dirs.sort();
    dirs.reverse();
    for dir in dirs {
        add(paths, dir.join(EXECUTABLE));
    }
}

#[cfg(windows)]
fn portable_candidates(paths: &mut Vec<PathBuf>, root: &Path, mode: &str) {
    let folders: &[&str] = match mode {
        "cuda" => &["cuda312", "cuda314", "python312", "python314"],
        "directml" | "dml" => &["directml312", "python312", "python314"],
        _ => &["cuda312", "directml312", "cuda314", "python312", "python314"],
    };
    for folder in folders {
        add(paths, root.join(folder).join(EXECUTABLE));
    }
}

pub(super) fn candidates(selected: &Path) -> Vec<PathBuf> {
    candidates_for(selected, "inspect")
}

pub(super) fn candidates_for(selected: &Path, mode: &str) -> Vec<PathBuf> {
    if !selected.as_os_str().is_empty() {
        return vec![normalize(selected)];
    }
    let mut paths = Vec::new();
    // Search relative to the executable, not cwd (DAW/Explorer may change it).
    #[cfg(windows)]
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            portable_candidates(&mut paths, &dir.join("runtime"), mode);
        }
    }
    // Setup uses isolated environments, discovered before unrelated PATH
    // interpreters. Manual selection remains authoritative.
    #[cfg(windows)]
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let root = PathBuf::from(local).join("RynthVRuntime");
        let folders: &[&str] = match mode {
            "cuda" => &["cuda312", "cuda"],
            "directml" => &["directml"],
            _ => &["cuda312", "cuda", "directml"],
        };
        for folder in folders {
            add(&mut paths, root.join(folder).join("Scripts").join(EXECUTABLE));
        }
        // Also discover the standalone interpreters installed by Setup.
        for folder in ["python312", "python314"] {
            add(&mut paths, root.join(folder).join(EXECUTABLE));
        }
    }
    #[cfg(not(windows))]
    let _ = mode;

    for key in ["VIRTUAL_ENV", "CONDA_PREFIX"] {
        if let Some(root) = env::var_os(key) {
            add(&mut paths, normalize(Path::new(&root)));
        }
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            if !dir.is_absolute() { continue; }
            add(&mut paths, dir.join(EXECUTABLE));
            #[cfg(not(windows))]
            add(&mut paths, dir.join("python3"));
        }
    }
    // Conda records named environments here even when the editor starts from Explorer.
    #[cfg(windows)]
    if let Some(home) = env::var_os("USERPROFILE") {
        let registry = PathBuf::from(home).join(".conda").join("environments.txt");
        if let Ok(entries) = fs::read_to_string(registry) {
            for root in entries.lines().map(str::trim).filter(|s| !s.is_empty()) {
                add(&mut paths, Path::new(root).join(EXECUTABLE));
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(root) = env::var_os("LOCALAPPDATA") {
            let root = PathBuf::from(root);
            installations(&mut paths, root.join("Programs").join("Python"));
            installations(&mut paths, root.join("Python"));
        }
        if let Some(root) = env::var_os("ProgramFiles") {
            installations(&mut paths, PathBuf::from(root));
        }
        if let Some(root) = env::var_os("USERPROFILE") {
            let root = PathBuf::from(root);
            for name in ["miniconda3", "anaconda3", "miniforge3", "mambaforge"] {
                add(&mut paths, root.join(name).join(EXECUTABLE));
            }
        }
    }
    #[cfg(not(windows))]
    {
        for dir in ["/usr/local/bin", "/usr/bin", "/opt/homebrew/bin"] {
            add(&mut paths, Path::new(dir).join("python3"));
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_selection_never_falls_back_to_other_interpreters() {
        let missing = PathBuf::from("not-an-installed-python");
        assert_eq!(candidates(&missing), vec![missing]);
    }
    #[cfg(windows)]
    #[test]
    fn portable_candidates_are_relative_to_installation_and_ordered() {
        let root = env::temp_dir().join(format!("rynthv-portable-discovery-{}", uuid::Uuid::new_v4()));
        for folder in ["cuda312", "directml312", "python312", "python314"] {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).join(EXECUTABLE), b"test").unwrap();
        }
        let mut paths = Vec::new();
        portable_candidates(&mut paths, &root, "cuda");
        assert_eq!(paths, ["cuda312", "python312", "python314"].into_iter().map(|f| root.join(f).join(EXECUTABLE)).collect::<Vec<_>>());
        paths.clear();
        portable_candidates(&mut paths, &root, "directml");
        assert_eq!(paths[0], root.join("directml312").join(EXECUTABLE));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn automatic_candidates_are_absolute_existing_files_and_bounded() {
        let paths = candidates(Path::new(""));
        assert!(paths.len() <= 16);
        assert!(paths.iter().all(|p| p.is_absolute() && p.is_file()));
    }
}
