use crate::engine::wide;
use std::{env, io, mem::size_of_val, os::windows::ffi::OsStrExt, ptr};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR},
    System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    },
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "Pulse";

fn command() -> io::Result<Vec<u16>> {
    let exe = env::current_exe()?;
    Ok(std::iter::once(b'"' as u16)
        .chain(exe.as_os_str().encode_wide())
        .chain(wide("\" --tray"))
        .collect())
}

pub fn enabled() -> io::Result<bool> {
    has_value(RUN_KEY, VALUE, &command()?)
}

pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let command = command()?;
    set_value(RUN_KEY, VALUE, enabled.then_some(command.as_slice()))
}

fn has_value(key: &str, name: &str, expected: &[u16]) -> io::Result<bool> {
    let mut buffer = vec![0u16; expected.len()];
    let mut bytes = size_of_val(buffer.as_slice()) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match status {
        ERROR_SUCCESS => Ok(buffer == expected),
        ERROR_FILE_NOT_FOUND | ERROR_MORE_DATA => Ok(false),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

fn set_value(key: &str, name: &str, value: Option<&[u16]>) -> io::Result<()> {
    let mut handle: HKEY = ptr::null_mut();
    let name = wide(name);
    // The per-user key gives the toggle write access without elevation.
    unsafe {
        check(RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            0,
            ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            ptr::null(),
            &mut handle,
            ptr::null_mut(),
        ))?;
        let status = if let Some(value) = value {
            RegSetValueExW(
                handle,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                size_of_val(value) as u32,
            )
        } else {
            match RegDeleteValueW(handle, name.as_ptr()) {
                ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                status => status,
            }
        };
        RegCloseKey(handle);
        check(status)
    }
}

fn check(status: WIN32_ERROR) -> io::Result<()> {
    match status {
        ERROR_SUCCESS => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

#[test]
fn autostart_registration_can_be_enabled_and_disabled() {
    use windows_sys::Win32::System::Registry::RegDeleteKeyW;

    // Exercise the same registry operations without registering anything at logon.
    let key = format!(r"Software\Pulse-Test-{}", std::process::id());
    let cmd = command().unwrap();
    assert!(!has_value(&key, VALUE, &cmd).unwrap());
    set_value(&key, VALUE, Some(&cmd)).unwrap();
    assert!(has_value(&key, VALUE, &cmd).unwrap());
    set_value(&key, VALUE, None).unwrap();
    assert!(!has_value(&key, VALUE, &cmd).unwrap());
    unsafe { check(RegDeleteKeyW(HKEY_CURRENT_USER, wide(&key).as_ptr())).unwrap() };
}
