use super::SynthesisSettings;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

const DEFAULT_JSON: &[u8] = include_bytes!("synthesis.default.json");

impl SynthesisSettings {
    pub fn load() -> Result<(Self, Option<PathBuf>), String> {
        let path = Self::path()?;
        let Some(bytes) = read(&path)? else {
            return Ok((built_in()?, None));
        };
        if let Ok(settings) = parse(&bytes) {
            return Ok((settings, None));
        }

        let _lock = lock(&path)?;
        // A different instance may have repaired the file while we waited.
        let Some(bytes) = read(&path)? else {
            return Ok((built_in()?, None));
        };
        if let Ok(settings) = parse(&bytes) {
            return Ok((settings, None));
        }
        let settings = built_in()?;
        let backup = path.with_file_name(format!("synthesis-{}.json.bak", uuid::Uuid::new_v4()));
        write_new(&backup, &bytes)
            .map_err(|error| format!("无法备份损坏的合成设置 {}：{error}", path.display()))?;
        replace(&path, DEFAULT_JSON).map_err(|error| {
            format!(
                "无法恢复合成设置 {}：{error}。原配置备份：{}",
                path.display(),
                backup.display()
            )
        })?;
        Ok((settings, Some(backup)))
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path()?;
        let _lock = lock(&path)?;
        if let Some(bytes) = read(&path)? {
            parse(&bytes).map_err(|error| {
                format!(
                    "合成设置 {} 无法保存，请重新打开 RynthV 以恢复配置：{error}",
                    path.display()
                )
            })?;
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| format!("无法序列化合成设置：{error}"))?;
        replace(&path, &bytes)
            .map_err(|error| format!("无法保存合成设置 {}：{error}", path.display()))
    }
}

fn built_in() -> Result<SynthesisSettings, String> {
    parse(DEFAULT_JSON).map_err(|error| format!("内置合成设置无效：{error}"))
}

fn parse(bytes: &[u8]) -> Result<SynthesisSettings, String> {
    if bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        != Some(b'{')
    {
        return Err("合成设置必须是 JSON 对象".to_owned());
    }
    serde_json::from_slice(bytes).map_err(|error| error.to_string())
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("无法读取合成设置 {}：{error}", path.display())),
    }
}

fn lock(path: &Path) -> Result<File, String> {
    let parent = path.parent().expect("settings path has a parent");
    fs::create_dir_all(parent)
        .map_err(|error| format!("无法创建合成设置目录 {}：{error}", parent.display()))?;
    let path = parent.join("synthesis.lock");
    let result = (|| -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        file.lock()?;
        Ok(file)
    })();
    result.map_err(|error| format!("无法锁定合成设置 {}：{error}", path.display()))
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = path.with_file_name(format!("synthesis-{}.tmp", uuid::Uuid::new_v4()));
    write_new(&temporary, bytes)?;
    let result = fs::rename(&temporary, path);
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
