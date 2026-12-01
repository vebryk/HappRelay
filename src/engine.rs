use std::{
    fs,
    path::PathBuf,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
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

#[derive(Clone, PartialEq, Eq)]
pub struct Engine {
    pub profiles: Vec<String>,
    pub selected: usize,
    pub auto: bool,
    pub mode: ZapretMode,
    settings: PathBuf,
    off_since: Option<Instant>,
    force_stop: bool,
}
type EngineResult = (Engine, Result<String, String>);

#[derive(Default)]
pub struct EngineCheck {
    pending: Option<PendingCheck>,
}

struct PendingCheck {
    requested: Engine,
    vpn: Option<bool>,
    cancel: Arc<AtomicBool>,
    result: Receiver<EngineResult>,
}

impl EngineCheck {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn start(&mut self, engine: &Engine, vpn: Option<bool>, notify: impl FnOnce() + Send + 'static) {
        self.start_with(engine, vpn, move |engine, cancel| engine.update(vpn, cancel), notify);
    }

    fn start_with(
        &mut self,
        engine: &Engine,
        vpn: Option<bool>,
        check: impl FnOnce(&mut Engine, &AtomicBool) -> Result<String, String> + Send + 'static,
        notify: impl FnOnce() + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        let mut snapshot = engine.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (send, receive) = mpsc::channel();
        self.pending = Some(PendingCheck {
            requested: engine.clone(),
            vpn,
            cancel,
            result: receive,
        });
        std::thread::spawn(move || {
            let status = check(&mut snapshot, &worker_cancel);
            if send.send((snapshot, status)).is_ok() {
                notify();
            }
        });
    }

    pub fn poll(&mut self, engine: &mut Engine, vpn: Option<bool>) -> Option<Result<String, String>> {
        let pending = self.pending.as_ref()?;
        let current = pending.requested == *engine && pending.vpn == vpn;
        if !current {
            pending.cancel.store(true, Ordering::Release);
        }
        let usable = current && !pending.cancel.load(Ordering::Acquire);
        match pending.result.try_recv() {
            Ok((updated, status)) => {
                self.pending = None;
                if usable {
                    *engine = updated;
                    return Some(status);
                }
            }
            Err(TryRecvError::Disconnected) => self.pending = None,
            Err(TryRecvError::Empty) => {}
        }
        None
    }

    pub fn cancel(&self) {
        if let Some(pending) = &self.pending {
            pending.cancel.store(true, Ordering::Release);
        }
    }
}

impl Drop for EngineCheck {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Engine {
    pub fn load() -> Self {
        let profiles = load_profiles();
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
    pub fn reload_profiles(&mut self) {
        let selected = self.profiles.get(self.selected);
        let profiles = load_profiles();
        self.selected = profiles
            .iter()
            .position(|profile| Some(profile) == selected)
            .or_else(|| profiles.iter().position(|profile| profile == "ALT13"))
            .unwrap_or(0);
        self.profiles = profiles;
        self.off_since = None;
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

    fn update(&mut self, vpn: Option<bool>, cancel: &AtomicBool) -> Result<String, String> {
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
                if cancel.load(Ordering::Acquire) {
                    return Err("Проверка отменена".into());
                }
                let stop = stopping_all
                    || zapret_enabled && (vpn == Some(true) || ready && i != self.selected);
                match profile_status(&scm, p, stop, cancel) {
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
                if !cancel.load(Ordering::Acquire)
                    && StartServiceW(svc.0, 0, ptr::null()) == 0
                {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                return Ok(format!("{p} · запуск"));
            }
            Ok("Остановлен".into())
        }
    }
}

fn load_profiles() -> Vec<String> {
    let root = crate::happ_paths::service_root();
    fs::read_to_string(root.join("profiles.txt"))
        .unwrap_or_default()
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::to_string)
        .collect::<Vec<_>>()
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

#[test]
fn pending_service_check_leaves_caller_free_and_discards_stale_results() {
    let mut engine = Engine {
        profiles: vec!["ALT".into()],
        selected: 0,
        auto: true,
        mode: ZapretMode::FollowPreference,
        settings: PathBuf::new(),
        off_since: None,
        force_stop: false,
    };
    let (release, blocked) = mpsc::channel();
    let (notify, completed) = mpsc::channel();
    let mut check = EngineCheck::default();
    check.start_with(
        &engine,
        Some(false),
        move |snapshot, cancel| {
            blocked.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(cancel.load(Ordering::Acquire));
            snapshot.force_stop = true;
            Ok("old status".into())
        },
        move || { let _ = notify.send(()); },
    );

    assert!(check.busy());
    assert!(check.poll(&mut engine, Some(false)).is_none());
    engine.select_mode(ZapretMode::Off);
    assert!(check.poll(&mut engine, Some(false)).is_none());
    release.send(()).unwrap();
    completed.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(check.poll(&mut engine, Some(false)).is_none());
    assert!(!check.busy());
    assert!(engine.mode == ZapretMode::Off && !engine.force_stop);
}

fn profile_status(scm: &Handle, profile: &str, stop: bool, cancel: &AtomicBool) -> Result<Option<String>, String> {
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
            && !cancel.load(Ordering::Acquire)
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

pub fn stop_all_zapret_services(profiles: &[String], exiting: &AtomicBool) -> Result<(), String> {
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
                    if exiting.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    if st.dwCurrentState == SERVICE_RUNNING {
                        let _ = ControlService(svc.0, SERVICE_CONTROL_STOP, &mut st);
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

pub fn start_zapret_service_blocking(profile: &str, exiting: &AtomicBool) -> Result<(), String> {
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
            if exiting.load(Ordering::Acquire) {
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
