//! Platform-specific locations for RynthV's persistent user configuration.

use std::path::PathBuf;

#[cfg(windows)]
mod windows;

/// RynthV's saved model contexts use the user's roaming directory on Windows.
pub fn context_directory() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        windows::roaming_directory().map(|root| root.join("RynthV"))
    }
    #[cfg(not(windows))]
    {
        config_directory()
    }
}

/// The current user's configuration directory. Resource libraries are selected
/// separately and are never inferred from another platform's environment.
pub fn config_directory() -> Result<PathBuf, String> {
    config_root().map(|root| root.join("RynthV"))
}

/// The current user's display language, independent of their region format.
pub fn ui_locale() -> Option<String> {
    #[cfg(windows)]
    {
        windows::ui_locale()
    }
    #[cfg(not(windows))]
    {
        let messages = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok())
            .find(|value| !value.trim().is_empty());
        if matches!(messages.as_deref(), Some("C" | "POSIX")) {
            return messages;
        }
        std::env::var("LANGUAGE")
            .ok()
            .and_then(|value| {
                value
                    .split(':')
                    .map(str::trim)
                    .find(|tag| !tag.is_empty())
                    .map(str::to_owned)
            })
            .or(messages)
    }
}

#[cfg(windows)]
fn config_root() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "LOCALAPPDATA 未设置，无法定位用户配置目录。".into())
}

#[cfg(target_os = "linux")]
fn config_root() -> Result<PathBuf, String> {
    // XDG specifies that unset, empty, and relative values use $HOME/.config.
    if let Some(root) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Ok(root);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|home| home.join(".config"))
        .ok_or_else(|| "XDG_CONFIG_HOME 和 HOME 未设置为绝对路径，无法定位用户配置目录。".into())
}

#[cfg(target_os = "android")]
pub(crate) static ANDROID_FILES: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

#[cfg(target_os = "android")]
fn config_root() -> Result<PathBuf, String> {
    ANDROID_FILES.get().cloned().ok_or_else(|| "Android files directory is unavailable".into())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
fn config_root() -> Result<PathBuf, String> {
    Err("当前平台尚未支持用户配置目录。".into())
}

#[cfg(target_os = "android")]
pub(crate) fn android_starter() -> Option<&'static std::path::Path> {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let files = ANDROID_FILES.get()?;
    let root = ROOT.get_or_init(|| files.join("starter-v1"));
    let bank = root.join("Luo-Tianyi-Bundled");
    ["voice.nofs", "license.txt", "package-config"].iter()
        .all(|name| std::fs::metadata(bank.join(name)).is_ok_and(|m| m.is_file() && m.len() > 0))
        .then_some(root.as_path())
}
