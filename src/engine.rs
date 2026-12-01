use std::{
    fs,
    path::PathBuf,
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{NetworkManagement::IpHelper::*, System::Services::*};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn tunnel() -> Result<bool, String> {
    unsafe {
        let mut table = ptr::null_mut();
        let err = GetIfTable2(&mut table);
        if err != 0 {
            return Err(format!("Сеть: ошибка {err}"));
        }
        let rows =
            std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let active = rows.iter().any(|r| {
            r.OperStatus == 1
                && String::from_utf16_lossy(
                    &r.Alias[..r
                        .Alias
                        .iter()
                        .position(|&x| x == 0)
                        .unwrap_or(r.Alias.len())],
                )
                .eq_ignore_ascii_case("happ-xray")
        });
        FreeMibTable(table.cast());
        Ok(active)
    }
}
struct Handle(SC_HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}
fn handle(raw: SC_HANDLE) -> Result<Handle, String> {
    if raw.is_null() {
        Err(format!("Служба: {}", std::io::Error::last_os_error()))
    } else {
        Ok(Handle(raw))
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ZapretMode {
    FollowPreference,
    Off,
    Zapret,
}

impl ZapretMode {
    fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("off") => Self::Off,
            Some("zapret") => Self::Zapret,
            _ => Self::FollowPreference,
        }
    }

    fn setting(self) -> &'static str {
        match self {
            Self::FollowPreference => "",
            Self::Off => "off",
            Self::Zapret => "zapret",
        }
    }

    fn should_start(self, auto: bool) -> bool {
        match self {
            Self::FollowPreference => auto,
            Self::Off => false,
            Self::Zapret => true,
        }
    }
}

pub struct Engine {
    pub profiles: Vec<String>,
    pub selected: usize,
    pub auto: bool,
    pub mode: ZapretMode,
    settings: PathBuf,
    off_since: Option<Instant>,
    force_stop: bool,
}
impl Engine {
    pub fn load() -> Self {
        let root = crate::happ_paths::service_root();
        let profiles = fs::read_to_string(root.join("profiles.txt"))
            .unwrap_or_default()
            .trim_start_matches('\u{feff}')
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let settings = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
            .join("Pulse")
            .join("settings.txt");
        let prefs = fs::read_to_string(&settings).unwrap_or_default();
        let mut lines = prefs.lines();
        let auto = lines.next() != Some("manual");
        let name = lines.next().unwrap_or("ALT13");
        let mode = ZapretMode::from_setting(lines.next());
        let selected = profiles
            .iter()
            .position(|p| p == name)
            .or_else(|| profiles.iter().position(|p| p == "ALT13"))
            .unwrap_or(0);
        Self {
            profiles,
            selected,
            auto,
            mode,
            settings,
            off_since: None,
            force_stop: false,
        }
    }
    pub fn save(&self) -> Result<(), String> {
        (move || -> std::io::Result<()> {
            fs::create_dir_all(self.settings.parent().unwrap())?;
            let tmp = self.settings.with_extension("tmp");
            fs::write(
                &tmp,
                format!(
                    "{}\n{}\n{}",
                    if self.auto { "auto" } else { "manual" },
                    self.profiles
                        .get(self.selected)
                        .map(String::as_str)
                        .unwrap_or(""),
                    self.mode.setting(),
                ),
            )?;
            fs::rename(tmp, &self.settings)
        })()
        .map_err(|e| e.to_string())
    }
    pub fn zapret_enabled(&self) -> bool {
        self.mode.should_start(self.auto)
    }

    pub fn select_mode(&mut self, mode: ZapretMode) {
        self.mode = mode;
        self.off_since = None;
        self.force_stop = false;
    }

    pub fn stop_for_proxy(&mut self) {
        self.select_mode(ZapretMode::FollowPreference);
        self.force_stop = true;
    }

    pub fn update(&mut self, vpn: Option<bool>) -> Result<String, String> {
        if self.profiles.is_empty() {
            return Err("Требуется установка служб".into());
        }
        let zapret_enabled = self.zapret_enabled();
        if zapret_enabled && vpn == Some(false) {
            self.off_since.get_or_insert_with(Instant::now);
        } else {
            self.off_since = None;
        }
        let ready = self
            .off_since
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(2));
        let stopping_all = self.mode == ZapretMode::Off || self.force_stop;
        unsafe {
            let scm = handle(OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT))?;
            let mut active = None;
            let mut first_error = None;
            for (i, p) in self.profiles.iter().enumerate() {
                let stop = stopping_all
                    || zapret_enabled && (vpn == Some(true) || ready && i != self.selected);
                match profile_status(&scm, p, stop) {
                    Ok(Some(status)) => active = Some(status),
                    Ok(None) => {}
                    Err(error) if stopping_all => {
                        first_error.get_or_insert_with(|| format!("{p} · {error}"));
                    }
                    Err(error) => return Err(format!("{p} · {error}")),
                }
            }
            if let Some(error) = first_error {
                return Err(error);
            }
            if let Some(s) = active {
                return Ok(s);
            }
            self.force_stop = false;
            if zapret_enabled && ready {
                let p = &self.profiles[self.selected];
                let svc = handle(OpenServiceW(
                    scm.0,
                    profile_service_name(p).as_ptr(),
                    SERVICE_START,
                ))?;
                if StartServiceW(svc.0, 0, ptr::null()) == 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                return Ok(format!("{p} · запуск"));
            }
            Ok("Остановлен".into())
        }
    }
}

fn profile_service_name(profile: &str) -> Vec<u16> {
    static PREFIX: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let prefix = PREFIX.get_or_init(|| {
        let root = crate::happ_paths::service_root();
        let fallback = if root.file_name().is_some_and(|name| name == "HappRelay") {
            "HappRelay-"
        } else {
            "Pulse-Zapret-"
        };
        fs::read_to_string(root.join("zapret-service-prefix.txt")).ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| fallback.into())
    });
    wide(&format!("{prefix}{}", profile.replace(' ', "_")))
}

fn profile_status(scm: &Handle, profile: &str, stop: bool) -> Result<Option<String>, String> {
    let name = profile_service_name(profile);
    unsafe {
        let svc = handle(OpenServiceW(
            scm.0,
            name.as_ptr(),
            SERVICE_QUERY_STATUS | SERVICE_STOP,
        ))?;
        let mut state = std::mem::zeroed();
        if QueryServiceStatus(svc.0, &mut state) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if state.dwCurrentState == SERVICE_STOPPED {
            return Ok(None);
        }
        if stop
            && matches!(state.dwCurrentState, SERVICE_RUNNING | SERVICE_PAUSED)
            && ControlService(svc.0, SERVICE_CONTROL_STOP, &mut state) == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let status = if stop || state.dwCurrentState == SERVICE_STOP_PENDING {
            "остановка"
        } else if state.dwCurrentState == SERVICE_RUNNING {
            "работает"
        } else {
            "запуск"
        };
        Ok(Some(format!("{profile} · {status}")))
    }
}

#[cfg(test)]
#[test]
fn explicit_modes_override_the_saved_auto_preference() {
    for auto in [false, true] {
        assert_eq!(ZapretMode::from_setting(None).should_start(auto), auto);
        assert!(!ZapretMode::from_setting(Some(ZapretMode::Off.setting())).should_start(auto));
        assert!(ZapretMode::from_setting(Some(ZapretMode::Zapret.setting())).should_start(auto));
    }
}

pub fn stop_vpn() -> Result<(), String> {
    unsafe {
        let scm = handle(OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT))?;
        let svc = handle(OpenServiceW(
            scm.0,
            wide("HappService").as_ptr(),
            SERVICE_QUERY_STATUS | SERVICE_STOP,
        ))?;
        let mut state = std::mem::zeroed();
        if QueryServiceStatus(svc.0, &mut state) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if state.dwCurrentState == SERVICE_RUNNING || state.dwCurrentState == SERVICE_PAUSED {
            if ControlService(svc.0, SERVICE_CONTROL_STOP, &mut state) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
        Ok(())
    }
}

pub fn start_happ_service() -> Result<(), String> {
    unsafe {
        let scm = handle(OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT))?;
        let svc = handle(OpenServiceW(
            scm.0,
            wide("HappService").as_ptr(),
            SERVICE_QUERY_STATUS | SERVICE_START,
        ))?;
        let mut state = std::mem::zeroed();
        if QueryServiceStatus(svc.0, &mut state) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if state.dwCurrentState == SERVICE_STOPPED {
            if StartServiceW(svc.0, 0, ptr::null()) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
        Ok(())
    }
}

pub fn stop_all_zapret_services(profiles: &[String], exiting: &std::sync::Mutex<bool>) -> Result<(), String> {
    unsafe {
        let scm = handle(OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT))?;
        for p in profiles {
            let name = profile_service_name(p);
            if let Ok(svc) = handle(OpenServiceW(
                scm.0,
                name.as_ptr(),
                SERVICE_QUERY_STATUS | SERVICE_STOP,
            )) {
                let mut st: SERVICE_STATUS = std::mem::zeroed();
                if QueryServiceStatus(svc.0, &mut st) != 0 && st.dwCurrentState != SERVICE_STOPPED {
                    {
                        let exiting = exiting.lock().unwrap();
                        if *exiting {
                            return Ok(());
                        }
                        if st.dwCurrentState == SERVICE_RUNNING {
                            let _ = ControlService(svc.0, SERVICE_CONTROL_STOP, &mut st);
                        }
                    }
                    for _ in 0..35 {
                        std::thread::sleep(Duration::from_millis(100));
                        if QueryServiceStatus(svc.0, &mut st) == 0
                            || st.dwCurrentState == SERVICE_STOPPED
                        {
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

pub fn start_zapret_service_blocking(profile: &str, exiting: &std::sync::Mutex<bool>) -> Result<(), String> {
    unsafe {
        let scm = handle(OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT))?;
        let name = profile_service_name(profile);
        let svc = handle(OpenServiceW(
            scm.0,
            name.as_ptr(),
            SERVICE_QUERY_STATUS | SERVICE_START,
        ))?;
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        if QueryServiceStatus(svc.0, &mut st) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if st.dwCurrentState == SERVICE_STOPPED {
            let exiting = exiting.lock().unwrap();
            if *exiting {
                return Ok(());
            }
            if StartServiceW(svc.0, 0, ptr::null()) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
        for _ in 0..40 {
            if QueryServiceStatus(svc.0, &mut st) != 0 && st.dwCurrentState == SERVICE_RUNNING {
                std::thread::sleep(Duration::from_millis(350));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("Таймаут запуска службы".into())
    }
}
