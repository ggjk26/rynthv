use std::{ffi::c_void, os::windows::ffi::OsStringExt, path::PathBuf, ptr};

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetSpecialFolderPathW(
        window: *mut c_void,
        path: *mut u16,
        folder: i32,
        create: i32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserPreferredUILanguages(
        flags: u32,
        count: *mut u32,
        buffer: *mut u16,
        capacity: *mut u32,
    ) -> i32;
}

pub(super) fn ui_locale() -> Option<String> {
    const MUI_LANGUAGE_NAME: u32 = 0x8;
    let (mut count, mut capacity) = (0, 0);
    // SAFETY: A null buffer with a zero capacity queries the required size.
    if unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            ptr::null_mut(),
            &mut capacity,
        )
    } == 0
        || capacity == 0
    {
        return None;
    }
    let mut buffer = vec![0; capacity as usize];
    // SAFETY: The buffer is allocated for the capacity requested by the API.
    if unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            buffer.as_mut_ptr(),
            &mut capacity,
        )
    } == 0
        || count == 0
    {
        return None;
    }
    let end = buffer.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&buffer[..end]).ok()
}

pub(super) fn roaming_directory() -> Result<PathBuf, String> {
    let mut buffer = [0u16; 260];
    // SAFETY: The buffer has MAX_PATH characters. CSIDL_APPDATA is read only;
    // create=false ensures this lookup cannot create application directories.
    if unsafe { SHGetSpecialFolderPathW(ptr::null_mut(), buffer.as_mut_ptr(), 0x1a, 0) } == 0 {
        return Err("无法定位当前用户的漫游配置目录。".into());
    }
    let end = buffer
        .iter()
        .position(|unit| *unit == 0)
        .ok_or("当前用户的漫游配置目录路径无效。")?;
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&buffer[..end])))
}
