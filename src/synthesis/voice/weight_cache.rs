use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAGIC: &[u8; 8] = b"RVWC0001";
static CACHE_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn directory() -> Result<PathBuf, String> {
    Ok(crate::platform::config_directory()?.join("model-weight-cache"))
}

pub(super) struct ArchiveCache(PathBuf);

impl ArchiveCache {
    pub(super) fn new(root: &Path, archive: &str, parameters: &[u8]) -> Option<Self> {
        let _guard = CACHE_LOCK.lock().ok()?;
        if !ensure_dir(root) {
            return None;
        }
        let scope = super::hex(&Sha256::digest(parameters));
        let path = root.join(format!("{archive}-{scope}"));
        ensure_dir(&path).then_some(Self(path))
    }

    pub(super) fn read(&self, index: usize, size: usize) -> Option<Vec<u8>> {
        let path = self.0.join(format!("{index}.weights"));
        let metadata = fs::symlink_metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len() != size.checked_add(40)? as u64 {
            return None;
        }
        let mut file = fs::File::open(path).ok()?;
        let mut header = [0; 40];
        file.read_exact(&mut header).ok()?;
        if &header[..8] != MAGIC {
            return None;
        }
        let mut data = vec![0; size];
        file.read_exact(&mut data).ok()?;
        let actual: [u8; 32] = self.digest(index, &data);
        (header[8..] == actual).then_some(data)
    }

    pub(super) fn write(&self, index: usize, bytes: &[u8]) {
        let Ok(_guard) = CACHE_LOCK.lock() else {
            return;
        };
        let target = self.0.join(format!("{index}.weights"));
        let temp = self.0.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> std::io::Result<()> {
            let mut options = fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temp)?;
            file.write_all(MAGIC)?;
            file.write_all(&self.digest(index, bytes))?;
            file.write_all(bytes)?;
            drop(file);
            fs::rename(&temp, target)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
    }

    fn digest(&self, index: usize, bytes: &[u8]) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(self.0.file_name().unwrap_or_default().as_encoded_bytes());
        hash.update((index as u64).to_le_bytes());
        hash.update(bytes);
        hash.finalize().into()
    }
}

fn ensure_dir(path: &Path) -> bool {
    if let Ok(data) = fs::symlink_metadata(path) {
        return data.is_dir();
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).is_ok()
        || fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

pub fn size() -> Result<u64, String> {
    let _guard = CACHE_LOCK.lock().map_err(|_| "模型缓存状态不可用")?;
    let root = directory()?;
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.to_string()),
    };
    let mut size = 0_u64;
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Ok(items) = fs::read_dir(entry.path())
        {
            for item in items
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            {
                size = size.saturating_add(item.metadata().map_or(0, |meta| meta.len()));
            }
        }
    }
    Ok(size)
}

pub fn clear() -> Result<(), String> {
    let _guard = CACHE_LOCK.lock().map_err(|_| "模型缓存状态不可用")?;
    let root = directory()?;
    match fs::symlink_metadata(&root) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(root).map_err(|error| error.to_string()),
        Ok(_) => Err("模型缓存路径不是普通目录".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}
