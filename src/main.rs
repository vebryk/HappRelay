#![windows_subsystem = "windows"]
mod audio;
mod canvas;
mod engine;
mod geo;
mod helpers;
mod happ_paths;
mod startup;
mod sub;
mod updater;
mod vpn;
mod zapret_folder;
mod zapret_test;

use canvas::{Align, Canvas, Color, RectF, Star};
use engine::{stop_vpn, tunnel, wide, Engine, EngineCheck, ZapretMode};
use geo::{decode_flag, FlagPixels};
use native_windows_gui as ui;
use std::{
    cell::RefCell,
    collections::HashMap,
    mem::size_of,
    ptr,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use sub::SubManager;
use vpn::VpnCore;
use zapret_test::{ProfileTestStatus, ZapretTester};

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(uPeriod: u32) -> u32;
    fn timeEndPeriod(uPeriod: u32) -> u32;
}

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{
        Dwm::DwmSetWindowAttribute,
        Gdi::{BeginPaint, EndPaint, GetDC, InvalidateRect, ReleaseDC, PAINTSTRUCT},
    },
    NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, NotifyIpInterfaceChange, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
    },
    System::{
        DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
        LibraryLoader::GetModuleHandleW,
        Memory::{GlobalLock, GlobalUnlock},
    },
    UI::{
        HiDpi::{
            GetDpiForWindow, SetProcessDpiAwarenessContext,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        },
        Input::KeyboardAndMouse::{
            GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
            TRACKMOUSEEVENT,
        },
        WindowsAndMessaging::*,
    },
};

const LOGICAL_W: i32 = 860;
const LOGICAL_H: i32 = 560;
const HEADER_H: f32 = 38.0;
const SIDEBAR_W: f32 = 278.0;

const TIMER_ENGINE: usize = 1;
const WM_APP_FRAME: u32 = WM_APP + 1;
const WM_APP_ENGINE_RESULT: u32 = WM_APP + 2;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_ROUND: u32 = 2;

// Titlebar controls (Right: Settings, Minimize, Close - NO maximize)
const RECT_SETTINGS: RectF = RectF::new(744.0, 6.0, 28.0, 26.0);
const RECT_MIN: RectF = RectF::new(778.0, 6.0, 28.0, 26.0);
const RECT_CLOSE: RectF = RectF::new(812.0, 6.0, 28.0, 26.0);

// Sidebar header controls
const RECT_PING_ALL: RectF = RectF::new(206.0, 50.0, 28.0, 28.0);
const RECT_SUB_ADD: RectF = RectF::new(238.0, 50.0, 28.0, 28.0);
const RECT_SUB_REFRESH: RectF = RectF::new(240.0, 81.0, 24.0, 22.0);
const RECT_SIDEBAR_LIST: RectF = RectF::new(8.0, 108.0, 262.0, 444.0);

// Right Space controls
const SPACE_CX: f32 = SIDEBAR_W + (LOGICAL_W as f32 - SIDEBAR_W) * 0.5; // 569.0
const RECT_GEO_PILL: RectF = RectF::new(419.0, 248.0, 300.0, 50.0);
const RECT_REFRESH: RectF = RectF::new(679.0, 257.0, 32.0, 32.0);
const RECT_DOCK_CARD: RectF = RectF::new(444.0, 392.0, 250.0, 62.0);
const RECT_MODE_PILL: RectF = RectF::new(444.0, 466.0, 250.0, 38.0);
const RECT_MODE_OFF: RectF = RectF::new(447.0, 469.0, 81.0, 32.0);
const RECT_MODE_PROXY: RectF = RectF::new(528.0, 469.0, 82.0, 32.0);
const RECT_MODE_ZAPRET: RectF = RectF::new(610.0, 469.0, 81.0, 32.0);

// Settings modal rects
const RECT_SET_BOX: RectF = RectF::new(220.0, 108.0, 420.0, 344.0);
const RECT_SET_ZAP_DD: RectF = RectF::new(242.0, 184.0, 290.0, 34.0);
const RECT_SET_ZAP_TEST: RectF = RectF::new(540.0, 184.0, 78.0, 34.0);
const RECT_SET_AUTO_TOGGLE: RectF = RectF::new(570.0, 242.0, 48.0, 26.0);
const RECT_SET_RU_TOGGLE: RectF = RectF::new(570.0, 294.0, 48.0, 26.0);
const RECT_SET_STARTUP_TOGGLE: RectF = RectF::new(570.0, 346.0, 48.0, 26.0);
const RECT_SET_ZAP_FOLDER: RectF = RectF::new(354.0, 398.0, 132.0, 34.0);
const RECT_SET_DONE: RectF = RectF::new(498.0, 398.0, 120.0, 34.0);

// Sub Modal rects (centered in 860x560)
const RECT_MODAL_BOX: RectF = RectF::new(225.0, 130.0, 410.0, 300.0);
const RECT_MODAL_NAME: RectF = RectF::new(247.0, 200.0, 366.0, 34.0);
const RECT_MODAL_URL: RectF = RectF::new(247.0, 266.0, 366.0, 34.0);
const RECT_MODAL_DEL: RectF = RectF::new(247.0, 374.0, 94.0, 34.0);
const RECT_MODAL_CANCEL: RectF = RectF::new(415.0, 374.0, 94.0, 34.0);
const RECT_MODAL_SAVE: RectF = RectF::new(517.0, 374.0, 96.0, 34.0);

// Test Modal rects (centered in 860x560)
const RECT_TEST_BOX: RectF = RectF::new(190.0, 48.0, 480.0, 464.0);
const RECT_TEST_RUN: RectF = RectF::new(466.0, 62.0, 114.0, 28.0);
const RECT_TEST_CLOSE: RectF = RectF::new(586.0, 62.0, 68.0, 28.0);
const RECT_TEST_APPLY: RectF = RectF::new(564.0, 126.0, 84.0, 26.0);
const RECT_TEST_LIST: RectF = RectF::new(208.0, 166.0, 444.0, 330.0);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum HitTarget {
    None,
    Settings,
    Minimize,
    Close,
    PingAll,
    SubAdd,
    SubRefresh,
    FolderHeader(usize),
    FolderEdit(usize),
    AutoFast(usize),
    ServerItem(usize, usize),
    ServerPing(usize, usize),
    RefreshGeo,
    DockCard,
    ModeOff,
    ModeProxy,
    ModeZapret,
    // Settings modal
    SettingsBackdrop,
    SetZapDropdown,
    SetZapItem(usize),
    SetZapTest,
    SetZapFolder,
    SetAutoToggle,
    SetRuToggle,
    SetStartupToggle,
    SetDone,
    // Sub modal
    ModalName,
    ModalUrl,
    ModalDelete,
    ModalCancel,
    ModalSave,
    // Test modal
    TestRun,
    TestClose,
    TestApply,
    TestRow(usize),
}

impl HitTarget {
    fn is_interactive(self) -> bool {
        !matches!(self, Self::None | Self::SettingsBackdrop)
    }

    fn is_button(self) -> bool {
        self.is_interactive() && !matches!(self, Self::ModalName | Self::ModalUrl)
    }
}

// Let the pressed state appear before actions that hide or replace the control.
const BUTTON_PRESS_TIME: Duration = Duration::from_millis(55);

fn format_connection_time(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

#[cfg(test)]
#[test]
fn connection_time_includes_hours_without_wrapping_at_a_day() {
    assert_eq!(format_connection_time(Duration::ZERO), "00:00:00");
    assert_eq!(format_connection_time(Duration::from_secs(3661)), "01:01:01");
    assert_eq!(format_connection_time(Duration::from_secs(90061)), "25:01:01");
}

#[cfg(test)]
#[test]
fn settings_backdrop_is_silent_and_settings_buttons_remain_interactive() {
    assert!(!HitTarget::SettingsBackdrop.is_interactive());
    assert!(!HitTarget::SettingsBackdrop.is_button());
    assert!(HitTarget::SetDone.is_button());
    assert!(HitTarget::SetStartupToggle.is_button());
    assert!(HitTarget::SetZapDropdown.is_button());
}

struct SubModal {
    edit_idx: Option<usize>,
    name: String,
    url: String,
    focus: usize, // 0 = name, 1 = url
    select_all: bool,
}

#[derive(Clone)]
enum SidebarRow {
    Folder { sub_idx: usize, y: f32, h: f32 },
    AutoFast { sub_idx: usize, y: f32, h: f32 },
    Server { sub_idx: usize, srv_idx: usize, y: f32, h: f32 },
}

struct HoverAnim {
    button_hover: HashMap<HitTarget, f32>,
    button_press: Option<(HitTarget, Instant)>,
    settings_progress: f32,
    mode_pos: f32, // 0.0 = Off, 1.0 = Proxy, 2.0 = Zapret
    auto_toggle_pos: f32,
    ru_toggle_pos: f32,
    startup_toggle_pos: f32,
    dropdown_open: f32,
    spin_geo: f32,
    spin_sub: f32,
    planet_speed: f32,
}

impl HoverAnim {
    fn new(init_mode: f32, auto_on: bool, ru_direct: bool, startup_on: bool) -> Self {
        Self {
            button_hover: HashMap::new(),
            button_press: None,
            settings_progress: 0.0,
            mode_pos: init_mode,
            auto_toggle_pos: if auto_on { 1.0 } else { 0.0 },
            ru_toggle_pos: if ru_direct { 1.0 } else { 0.0 },
            startup_toggle_pos: if startup_on { 1.0 } else { 0.0 },
            dropdown_open: 0.0,
            spin_geo: 0.0,
            spin_sub: 0.0,
            planet_speed: 1.0,
        }
    }

    fn hover(&self, target: HitTarget) -> f32 {
        self.button_hover.get(&target).copied().unwrap_or(0.0)
    }

    fn press(&self, target: HitTarget) -> f32 {
        self.button_press
            .filter(|&(pressed, _)| pressed == target)
            .map_or(0.0, |(_, started)| {
                let age = started.elapsed().as_secs_f32();
                let rise = (age / 0.035).min(1.0);
                let release = ((age - BUTTON_PRESS_TIME.as_secs_f32()) / 0.125).clamp(0.0, 1.0);
                rise * (1.0 - release).powi(2)
            })
    }
}

struct FramePacer {
    active: Mutex<bool>,
    cv: Condvar,
    stop: AtomicBool,
    queued: AtomicBool,
}

impl FramePacer {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            active: Mutex::new(false),
            cv: Condvar::new(),
            stop: AtomicBool::new(false),
            queued: AtomicBool::new(false),
        })
    }

    fn set_active(&self, active: bool) {
        if let Ok(mut guard) = self.active.lock() {
            if *guard != active {
                *guard = active;
                self.cv.notify_one();
            }
        }
    }
}

struct DragState {
    active: bool,
    start_cursor: POINT,
    start_win_x: i32,
    start_win_y: i32,
}

struct AppState {
    hwnd: HWND,
    canvas: Canvas,
    engine: Engine,
    engine_check: EngineCheck,
    geo: geo::Panel,
    subs: SubManager,
    vpn: VpnCore,
    tester: ZapretTester,
    settings_open: bool,
    startup_on: bool,
    startup_error: bool,
    zapret_folder: Option<zapret_folder::FolderChange>,
    zapret_folder_status: Option<String>,
    update: updater::UpdateCheck,
    settings_background: Vec<u32>,
    pending_button: Option<(HitTarget, Instant)>,
    test_modal_open: bool,
    test_requested: bool,
    test_scroll: f32,
    vpn_state: Result<bool, String>,
    zap_status: Result<String, String>,
    detail_msg: String,
    tray: ui::TrayNotification,
    icon_happ: ui::Icon,
    icon_zapret: ui::Icon,
    icon_idle: ui::Icon,
    last_tip: String,
    stars: Vec<Star>,
    anim: HoverAnim,
    hover: HitTarget,
    dropdown_opened: bool,
    dropdown_scroll: f32,
    expanded_subs: Vec<bool>,
    sidebar_scroll: f32,
    sidebar_scroll_target: f32,
    modal: Option<SubModal>,
    mouse_tracking: bool,
    drag: DragState,
    start_time: Instant,
    last_frame: Instant,
    anim_running: bool,
    pacer: Arc<FramePacer>,
    accent_color: Color,
    flag_cache: HashMap<String, Option<FlagPixels>>,
}

impl AppState {
    fn active_profile_name(&self) -> &str {
        self.engine
            .profiles
            .get(self.engine.selected)
            .map(|s| s.as_str())
            .unwrap_or("ALT")
    }

    fn poll_zapret_folder(&mut self) {
        let Some(change) = &mut self.zapret_folder else {
            return;
        };
        let status = match change.poll() {
            Ok(None) => return,
            Ok(Some(status)) => status.code(),
            Err(_) => None,
        };
        self.zapret_folder = None;
        self.zapret_folder_status = match status {
            Some(0) => {
                self.engine.reload_profiles();
                self.tester = ZapretTester::new(&self.engine.profiles);
                self.dropdown_scroll = 0.0;
                Some("Папка Zapret обновлена".into())
            }
            Some(2) => None,
            _ => Some("Не удалось изменить папку Zapret".into()),
        };
    }

    fn sync_expanded(&mut self) {
        while self.expanded_subs.len() < self.subs.subs.len() {
            let idx = self.expanded_subs.len();
            self.expanded_subs.push(idx == self.subs.active_sub);
        }
        self.expanded_subs.truncate(self.subs.subs.len());
    }

    fn logical_mode_index(&self) -> usize {
        if self.engine.mode == ZapretMode::Off {
            0 // Off
        } else if self.vpn_state.as_ref().is_ok_and(|&v| v) {
            1 // Proxy
        } else if self.engine.zapret_enabled()
            || self
                .zap_status
                .as_deref()
                .is_ok_and(|s| s.ends_with("работает"))
        {
            2 // Zapret
        } else {
            0 // Off
        }
    }

    fn sync_status(&mut self) {
        self.refresh_status(true);
    }

    fn start_zapret_test(&mut self) {
        if self.zapret_folder.is_some() {
            self.tester.status_line = "Дождитесь смены папки Zapret".into();
        } else if self.engine.mode == ZapretMode::Off {
            self.tester.status_line = "Для запуска теста сначала выберите режим Zapret".into();
        } else if self.vpn_state.as_ref().is_ok_and(|&active| active) {
            self.tester.status_line =
                "Сначала отключите Proxy для точного теста Zapret".into();
        } else if self.engine_check.busy() {
            self.test_requested = true;
            self.tester.status_line = "Ждём ответа службы Zapret…".into();
        } else {
            self.tester.start(&self.engine.profiles);
        }
    }

    fn refresh_status(&mut self, request_check: bool) {
        self.sync_expanded();
        self.poll_zapret_folder();
        let visible = unsafe { IsWindowVisible(self.hwnd) != 0 && IsIconic(self.hwnd) == 0 };
        let ext_vpn = tunnel();
        let internal_vpn = self.vpn.is_running();
        self.vpn_state = match ext_vpn {
            Ok(true) => Ok(true),
            _ if internal_vpn => Ok(true),
            other => other,
        };
        self.geo.tick(
            visible,
            self.vpn_state.as_ref().ok().copied(),
            self.vpn.active_http_port,
        );
        let vpn = self.vpn_state.as_ref().ok().copied();
        if let Some(result) = self.engine_check.poll(&mut self.engine, vpn) {
            self.zap_status = result;
        }
        if self.test_requested && !self.engine_check.busy() {
            self.test_requested = false;
            self.start_zapret_test();
        }
        if self.tester.running {
            self.zap_status = Ok("Тестирование…".into());
        } else if request_check && !self.test_requested && self.zapret_folder.is_none() {
            let hwnd = self.hwnd as usize;
            self.engine_check.start(&self.engine, vpn, move || unsafe {
                PostMessageW(hwnd as HWND, WM_APP_ENGINE_RESULT, 0, 0);
            });
        }

        let safe_to_restart = !visible
            && self.vpn_state == Ok(false)
            && !self.tester.running
            && !self.test_requested
            && self.zapret_folder.is_none()
            && !self.subs.pinging
            && !self.subs.fetching;
        if self.update.tick(safe_to_restart) {
            self.tester.finish_for_exit();
            self.engine_check.cancel();
            unsafe { PostQuitMessage(0) };
            return;
        }

        let (tray_icon, tip) = match (self.vpn_state.as_ref(), self.zap_status.as_deref()) {
            (Ok(true), Ok("Остановлен")) => (
                &self.icon_happ,
                if let Some(session) = &self.vpn.session {
                    format!("VPN подключён · {}", session.server.name)
                } else {
                    self.geo
                        .current_country
                        .as_ref()
                        .map(|c| format!("Happ подключён · {c}"))
                        .unwrap_or_else(|| "Happ подключён".into())
                },
            ),
            (Ok(false), Ok(s)) if s.ends_with(" · работает") => (
                &self.icon_zapret,
                format!("Zapret работает · {}", s.trim_end_matches(" · работает")),
            ),
            (Ok(false), Ok("Остановлен")) => {
                (&self.icon_idle, "VPN отключён · Zapret остановлен".into())
            }
            (Ok(true), Ok(s)) => (&self.icon_idle, format!("VPN подключён · Zapret: {s}")),
            (Ok(false), Ok(s)) => (&self.icon_idle, format!("Zapret: {s}")),
            _ => (&self.icon_idle, "Не удалось проверить состояние".into()),
        };

        let tip = format!("Pulse · {tip}");
        if self.last_tip != tip {
            self.tray.set_icon(tray_icon);
            self.tray.set_tip(&tip);
            self.last_tip = tip;
        }

        if let Some(err) = self.zap_status.as_ref().err().or(self.vpn_state.as_ref().err()) {
            self.detail_msg = err.clone();
        } else if !self.detail_msg.starts_with("Не удалось") && !self.detail_msg.starts_with("Xray")
        {
            self.detail_msg.clear();
        }
    }

    fn connect_selected_server(&mut self) {
        let Some(srv) = self.subs.current_server().cloned() else {
            self.subs.status_msg = "Сначала добавьте подписку (+)".into();
            self.detail_msg = "Нажмите «+» в списке серверов слева".into();
            return;
        };
        if self.vpn.is_running()
            && self.vpn.session.as_ref().is_some_and(|session| session.server.raw_uri == srv.raw_uri)
        {
            return;
        }
        self.connect_server(&srv);
    }

    fn connect_server(&mut self, srv: &sub::ServerNode) {
        match self.vpn.start(srv, self.subs.route_ru_direct) {
            Ok(()) => {
                self.tester.cancel();
                let persist_mode = self.engine.mode != ZapretMode::FollowPreference;
                self.engine.stop_for_proxy();
                self.detail_msg.clear();
                self.subs.status_msg = format!("Подключено: {}", srv.name);
                if persist_mode {
                    if let Err(e) = self.engine.save() {
                        self.detail_msg = format!("Не удалось сохранить режим: {e}");
                    }
                }
            }
            Err(e) => {
                self.detail_msg = e.clone();
                self.subs.status_msg = e;
            }
        }
        self.sync_status();
    }

    fn connect_fastest_in_sub(&mut self, sub_idx: usize) {
        let Some(sub) = self.subs.subs.get_mut(sub_idx) else {
            return;
        };
        if sub.servers.is_empty() {
            return;
        }
        // Pick lowest positive ping, otherwise index 0
        let best_idx = sub
            .servers
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match s.ping_ms {
                Some(ms) if ms >= 0 => Some((i, ms)),
                _ => None,
            })
            .min_by_key(|&(_, ms)| ms)
            .map(|(i, _)| i)
            .unwrap_or(0);
        sub.selected = best_idx;
        self.subs.active_sub = sub_idx;
        let _ = self.subs.save();
        self.connect_selected_server();
    }

    fn disconnect_all_vpn(&mut self) {
        let external_connected = tunnel() == Ok(true);
        self.vpn.stop();
        if let Err(e) = stop_vpn() {
            if external_connected {
                self.detail_msg = format!("Не удалось остановить службу Happ: {e}");
            }
        }
        self.subs.status_msg = "Отключено".into();
    }

    fn set_zapret_mode(&mut self, mode: ZapretMode) {
        self.engine.select_mode(mode);
        self.tester.cancel();
        self.disconnect_all_vpn();
        self.sync_status();
        if let Err(e) = self.engine.save() {
            self.detail_msg = format!("Не удалось сохранить режим: {e}");
        }
    }

    fn build_sidebar_rows(&self) -> (Vec<SidebarRow>, f32) {
        let mut rows = Vec::new();
        let mut y = 0.0f32;
        for (sub_idx, sub) in self.subs.subs.iter().enumerate() {
            rows.push(SidebarRow::Folder {
                sub_idx,
                y,
                h: 34.0,
            });
            y += 36.0;
            let expanded = self.expanded_subs.get(sub_idx).copied().unwrap_or(false);
            if expanded {
                if !sub.servers.is_empty() {
                    rows.push(SidebarRow::AutoFast {
                        sub_idx,
                        y,
                        h: 34.0,
                    });
                    y += 36.0;
                }
                for srv_idx in 0..sub.servers.len() {
                    rows.push(SidebarRow::Server {
                        sub_idx,
                        srv_idx,
                        y,
                        h: 44.0,
                    });
                    y += 46.0;
                }
            }
        }
        (rows, y)
    }

    fn dropdown_menu_rect(&self) -> Option<RectF> {
        if self.engine.profiles.is_empty() {
            return None;
        }
        let vis_count = self.engine.profiles.len().min(7);
        let h = vis_count as f32 * 28.0 + 10.0;
        Some(RectF::new(
            RECT_SET_ZAP_DD.x,
            RECT_SET_ZAP_DD.y + RECT_SET_ZAP_DD.h + 6.0,
            RECT_SET_ZAP_DD.w,
            h,
        ))
    }

    fn get_flag(&mut self, code: &str) -> Option<FlagPixels> {
        if let Some(cached) = self.flag_cache.get(code) {
            return cached.clone();
        }
        let parsed = decode_flag(code);
        self.flag_cache.insert(code.to_string(), parsed.clone());
        parsed
    }

    fn hit_test(&self, lx: f32, ly: f32) -> HitTarget {
        if self.test_modal_open {
            if RECT_TEST_RUN.contains(lx, ly) {
                return HitTarget::TestRun;
            }
            if RECT_TEST_CLOSE.contains(lx, ly) {
                return HitTarget::TestClose;
            }
            if self.tester.best_idx.is_some() && RECT_TEST_APPLY.contains(lx, ly) {
                return HitTarget::TestApply;
            }
            if RECT_TEST_LIST.contains(lx, ly) {
                let row_h = 32.0;
                let idx = ((ly - RECT_TEST_LIST.y + self.test_scroll) / row_h).floor() as isize;
                if idx >= 0 && (idx as usize) < self.tester.rows.len() {
                    return HitTarget::TestRow(idx as usize);
                }
            }
            return HitTarget::None;
        }

        if let Some(ref modal) = self.modal {
            if RECT_MODAL_NAME.contains(lx, ly) {
                return HitTarget::ModalName;
            }
            if RECT_MODAL_URL.contains(lx, ly) {
                return HitTarget::ModalUrl;
            }
            if modal.edit_idx.is_some() && RECT_MODAL_DEL.contains(lx, ly) {
                return HitTarget::ModalDelete;
            }
            if RECT_MODAL_CANCEL.contains(lx, ly) {
                return HitTarget::ModalCancel;
            }
            if RECT_MODAL_SAVE.contains(lx, ly) {
                return HitTarget::ModalSave;
            }
            return HitTarget::None;
        }

        if self.settings_open {
            if self.dropdown_opened {
                if let Some(menu) = self.dropdown_menu_rect() {
                    if menu.contains(lx, ly) {
                        let rel = ly - (menu.y + 5.0) + self.dropdown_scroll;
                        let idx = (rel / 28.0).floor() as isize;
                        if idx >= 0 && (idx as usize) < self.engine.profiles.len() {
                            return HitTarget::SetZapItem(idx as usize);
                        }
                    }
                }
            }
            if RECT_SET_ZAP_DD.contains(lx, ly) {
                return HitTarget::SetZapDropdown;
            }
            if RECT_SET_ZAP_TEST.contains(lx, ly) {
                return HitTarget::SetZapTest;
            }
            if RECT_SET_AUTO_TOGGLE.contains(lx, ly) {
                return HitTarget::SetAutoToggle;
            }
            if RECT_SET_RU_TOGGLE.contains(lx, ly) {
                return HitTarget::SetRuToggle;
            }
            if RECT_SET_STARTUP_TOGGLE.contains(lx, ly) {
                return HitTarget::SetStartupToggle;
            }
            if RECT_SET_ZAP_FOLDER.contains(lx, ly) {
                return HitTarget::SetZapFolder;
            }
            if RECT_SET_DONE.contains(lx, ly) {
                return HitTarget::SetDone;
            }
            if !RECT_SET_BOX.contains(lx, ly) {
                return HitTarget::SettingsBackdrop;
            }
            return HitTarget::None;
        }

        if self.anim.settings_progress > 0.0 && !RECT_SETTINGS.contains(lx, ly) {
            return HitTarget::None;
        }

        // Titlebar controls
        if RECT_SETTINGS.contains(lx, ly) {
            return HitTarget::Settings;
        }
        if RECT_MIN.contains(lx, ly) {
            return HitTarget::Minimize;
        }
        if RECT_CLOSE.contains(lx, ly) {
            return HitTarget::Close;
        }

        // Sidebar header
        if RECT_PING_ALL.contains(lx, ly) {
            return HitTarget::PingAll;
        }
        if RECT_SUB_ADD.contains(lx, ly) {
            return HitTarget::SubAdd;
        }
        if self.subs.current_sub().is_some() && RECT_SUB_REFRESH.contains(lx, ly) {
            return HitTarget::SubRefresh;
        }

        // Sidebar dynamic rows
        if RECT_SIDEBAR_LIST.contains(lx, ly) {
            let (rows, _) = self.build_sidebar_rows();
            let local_y = ly - RECT_SIDEBAR_LIST.y + self.sidebar_scroll;
            for row in rows {
                match row {
                    SidebarRow::Folder { sub_idx, y, h } => {
                        if local_y >= y && local_y <= y + h {
                            let edit_rect = RectF::new(212.0, y + 6.0, 24.0, 22.0);
                            if edit_rect.contains(lx, local_y) {
                                return HitTarget::FolderEdit(sub_idx);
                            }
                            return HitTarget::FolderHeader(sub_idx);
                        }
                    }
                    SidebarRow::AutoFast { sub_idx, y, h } => {
                        if local_y >= y && local_y <= y + h {
                            return HitTarget::AutoFast(sub_idx);
                        }
                    }
                    SidebarRow::Server {
                        sub_idx,
                        srv_idx,
                        y,
                        h,
                    } => {
                        if local_y >= y && local_y <= y + h {
                            let ping_r = RectF::new(206.0, y + 8.0, 56.0, 28.0);
                            if ping_r.contains(lx, local_y) {
                                return HitTarget::ServerPing(sub_idx, srv_idx);
                            }
                            return HitTarget::ServerItem(sub_idx, srv_idx);
                        }
                    }
                }
            }
        }

        // Right space controls
        if RECT_REFRESH.contains(lx, ly) {
            return HitTarget::RefreshGeo;
        }
        if RECT_DOCK_CARD.contains(lx, ly) {
            return HitTarget::DockCard;
        }
        if RECT_MODE_OFF.contains(lx, ly) {
            return HitTarget::ModeOff;
        }
        if RECT_MODE_PROXY.contains(lx, ly) {
            return HitTarget::ModeProxy;
        }
        if RECT_MODE_ZAPRET.contains(lx, ly) {
            return HitTarget::ModeZapret;
        }

        HitTarget::None
    }

    fn update_anim_timer(&mut self) {
        let visible = unsafe { IsWindowVisible(self.hwnd) != 0 && IsIconic(self.hwnd) == 0 };
        if visible != self.anim_running {
            self.anim_running = visible;
            self.pacer.set_active(visible);
        }
    }

    fn tick_animations(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.001, 0.05);
        self.last_frame = now;

        let smooth = |val: &mut f32, target: f32, speed: f32| {
            let factor = 1.0 - (-speed * dt).exp();
            *val += (target - *val) * factor;
        };

        if self.hover.is_button() {
            self.anim.button_hover.entry(self.hover).or_default();
        }
        self.anim.button_hover.retain(|&target, value| {
            let hovered = target == self.hover;
            smooth(value, if hovered { 1.0 } else { 0.0 }, 22.0);
            hovered || *value > 0.005
        });
        let progress = &mut self.anim.settings_progress;
        *progress = if self.settings_open {
            (*progress + dt / 0.22).min(1.0)
        } else {
            (*progress - dt / 0.18).max(0.0)
        };

        let mode_target = self.logical_mode_index() as f32;
        smooth(&mut self.anim.mode_pos, mode_target, 16.0);
        smooth(&mut self.anim.auto_toggle_pos, if self.engine.auto { 1.0 } else { 0.0 }, 18.0);
        smooth(&mut self.anim.ru_toggle_pos, if self.subs.route_ru_direct { 1.0 } else { 0.0 }, 18.0);
        smooth(
            &mut self.anim.startup_toggle_pos,
            if self.startup_on { 1.0 } else { 0.0 },
            18.0,
        );
        smooth(&mut self.anim.dropdown_open, if self.dropdown_opened { 1.0 } else { 0.0 }, 18.0);

        // Smooth scroll inertia
        smooth(&mut self.sidebar_scroll, self.sidebar_scroll_target, 18.0);

        // Ambient speed multiplier for 3D orb
        let target_planet_speed = if self.vpn_state.as_ref().is_ok_and(|&v| v) {
            1.65
        } else if self.engine.auto {
            1.25
        } else {
            0.75
        };
        smooth(&mut self.anim.planet_speed, target_planet_speed, 4.0);

        if self.geo.is_loading() {
            self.anim.spin_geo = (self.anim.spin_geo + dt * 5.2) % std::f32::consts::TAU;
        } else if self.anim.spin_geo > 0.01 {
            smooth(&mut self.anim.spin_geo, 0.0, 12.0);
        } else {
            self.anim.spin_geo = 0.0;
        }

        if self.subs.fetching || self.subs.pinging {
            self.anim.spin_sub = (self.anim.spin_sub + dt * 5.5) % std::f32::consts::TAU;
        } else if self.anim.spin_sub > 0.01 {
            smooth(&mut self.anim.spin_sub, 0.0, 12.0);
        } else {
            self.anim.spin_sub = 0.0;
        }

        let scroll_speed = if self.vpn_state.as_ref().is_ok_and(|&v| v) {
            0.35
        } else {
            0.16
        };
        for star in &mut self.stars {
            star.z -= star.speed * dt * scroll_speed;
            if star.z <= 0.05 {
                star.z += 0.95;
            }
        }

        // Poll async sub/ping/tester updates
        let changed = self.subs.poll();
        if changed {
            self.sync_expanded();
            if let Some(session) = &mut self.vpn.session {
                if let Some(updated) = self.subs.subs.iter().flat_map(|sub| &sub.servers)
                    .find(|server| server.raw_uri == session.server.raw_uri)
                {
                    session.server.ping_ms = updated.ping_ms;
                }
            }
        }

        let (test_changed, done_best) = self.tester.poll();
        if let Some(best_idx) = done_best {
            if best_idx < self.engine.profiles.len() {
                self.engine.selected = best_idx;
                let _ = self.engine.save();
            }
        }
        if test_changed {
            self.sync_status();
        }
    }

    fn draw_button_feedback(&mut self, target: HitTarget, rect: RectF, radius: f32, ink: Color) {
        let hover = self.anim.hover(target);
        let press = self.anim.press(target);
        let fill = 0.08 * hover + 0.18 * press;
        if fill > 0.002 {
            self.canvas.draw_rounded_rect(
                rect,
                radius,
                ink,
                fill,
                Some((ink, 0.14 * press)),
            );
        }
    }

    fn render(&mut self) {
        self.canvas.clear_with_space();
        let elapsed = self.start_time.elapsed().as_secs_f32();

        let text_primary = Color::rgb(242, 244, 248);
        let text_muted = Color::rgb(156, 162, 174);
        let text_dim = Color::rgb(96, 102, 114);
        let border_subtle = Color::rgb(255, 255, 255);
        let accent = match self.logical_mode_index() {
            1 => Color::rgb(230, 236, 250), // Proxy: bright crisp cosmic white-blue
            2 => Color::rgb(167, 243, 208), // Zapret: emerald tint
            _ => Color::rgb(148, 154, 166), // Off: monochrome silver
        };
        self.accent_color = accent;

        // 1. Starfield exclusively inside right space canvas
        self.canvas.draw_starfield_in_rect(
            &self.stars,
            SIDEBAR_W + 1.0,
            HEADER_H + 1.0,
            LOGICAL_W as f32 - SIDEBAR_W - 1.0,
            LOGICAL_H as f32 - HEADER_H - 1.0,
        );

        // 2. Titlebar (y: 0..38)
        self.canvas.draw_brand_icon(24.0, 19.0, Color::rgb(235, 238, 245));
        self.canvas.draw_text(
            "Pulse",
            RectF::new(40.0, 0.0, 160.0, HEADER_H),
            self.canvas.fonts.title_brand,
            text_primary,
            Align::Left,
        );

        // Settings
        self.draw_button_feedback(HitTarget::Settings, RECT_SETTINGS, 7.0, text_primary);
        self.canvas.draw_settings_icon(
            RECT_SETTINGS.x + RECT_SETTINGS.w * 0.5,
            RECT_SETTINGS.y + RECT_SETTINGS.h * 0.5,
            text_muted.lerp(text_primary, self.anim.hover(HitTarget::Settings)),
        );

        // Minimize
        self.draw_button_feedback(HitTarget::Minimize, RECT_MIN, 7.0, text_primary);
        self.canvas.draw_minimize_icon(
            RECT_MIN.x + RECT_MIN.w * 0.5,
            RECT_MIN.y + RECT_MIN.h * 0.5,
            text_muted.lerp(text_primary, self.anim.hover(HitTarget::Minimize)),
        );

        // Close
        let close_hover = self.anim.hover(HitTarget::Close);
        if close_hover > 0.01 {
            self.canvas.draw_rounded_rect(
                RECT_CLOSE,
                7.0,
                Color::rgb(239, 68, 68),
                0.72 * close_hover,
                None,
            );
        }
        self.draw_button_feedback(HitTarget::Close, RECT_CLOSE, 7.0, text_primary);
        self.canvas.draw_close_icon(
            RECT_CLOSE.x + RECT_CLOSE.w * 0.5,
            RECT_CLOSE.y + RECT_CLOSE.h * 0.5,
            text_muted.lerp(text_primary, close_hover),
        );

        // 3. Left Sidebar
        self.render_sidebar(text_primary, text_muted, text_dim, border_subtle);

        // 4. Right Space Scene
        self.render_space_scene(elapsed, accent, text_primary, text_muted, text_dim, border_subtle);

        // 5. Overlays (Settings -> Sub Modal -> Zapret Test Modal)
        let progress = self.anim.settings_progress;
        if progress > 0.0 {
            if progress < 1.0 {
                self.canvas.capture_frame(&mut self.settings_background);
            }
            self.render_settings_modal(text_primary, text_muted, text_dim, border_subtle);
            if progress < 1.0 {
                let opacity = progress * progress * (3.0 - 2.0 * progress);
                self.canvas.blend_from_frame(&self.settings_background, opacity);
            }
        }
        if self.modal.is_some() {
            self.render_sub_modal(text_primary, text_muted, text_dim, border_subtle);
        }
        if self.test_modal_open {
            self.render_test_modal(text_primary, text_muted, text_dim, border_subtle);
        }

        // Flush to Win32 DC
        let dc = unsafe { GetDC(self.hwnd) };
        if !dc.is_null() {
            self.canvas.present(dc);
            unsafe { ReleaseDC(self.hwnd, dc) };
        }
    }

    fn render_sidebar(
        &mut self,
        text_primary: Color,
        text_muted: Color,
        text_dim: Color,
        border_subtle: Color,
    ) {
        // Heading "Серверы"
        self.canvas.draw_text(
            "Серверы",
            RectF::new(16.0, 48.0, 175.0, 32.0),
            self.canvas.fonts.hero_title,
            text_primary,
            Align::Left,
        );

        // Ping-all pulse icon
        if self.subs.pinging {
            self.canvas.draw_rounded_rect(
                RECT_PING_ALL,
                7.0,
                Color::rgb(255, 255, 255),
                0.05,
                None,
            );
        }
        self.draw_button_feedback(HitTarget::PingAll, RECT_PING_ALL, 7.0, text_primary);
        self.canvas.draw_pulse_icon(
            RECT_PING_ALL.x + RECT_PING_ALL.w * 0.5,
            RECT_PING_ALL.y + RECT_PING_ALL.h * 0.5,
            if self.subs.pinging {
                Color::rgb(74, 222, 128)
            } else {
                text_muted.lerp(text_primary, self.anim.hover(HitTarget::PingAll))
            },
        );

        // Add subscription '+' icon
        self.draw_button_feedback(HitTarget::SubAdd, RECT_SUB_ADD, 7.0, text_primary);
        self.canvas.draw_plus_icon(
            RECT_SUB_ADD.x + RECT_SUB_ADD.w * 0.5,
            RECT_SUB_ADD.y + RECT_SUB_ADD.h * 0.5,
            text_muted.lerp(text_primary, self.anim.hover(HitTarget::SubAdd)),
        );

        // Host/Status strip
        let host_label = if !self.subs.status_msg.is_empty() && (self.subs.fetching || self.subs.pinging) {
            self.subs.status_msg.clone()
        } else if let Some(sub) = self.subs.current_sub() {
            let clean = sub
                .url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .split('/')
                .next()
                .unwrap_or(&sub.name);
            if clean.is_empty() || sub.url.starts_with("vless://") {
                sub.name.to_uppercase()
            } else {
                clean.to_uppercase()
            }
        } else {
            "НЕТ ПОДПИСКИ".into()
        };
        self.canvas.draw_text(
            &host_label,
            RectF::new(16.0, 83.0, 218.0, 18.0),
            self.canvas.fonts.micro,
            text_dim,
            Align::Left,
        );

        // Refresh subscription icon
        if self.subs.current_sub().is_some() {
            self.draw_button_feedback(HitTarget::SubRefresh, RECT_SUB_REFRESH, 6.0, text_primary);
            self.canvas.draw_refresh_icon(
                RECT_SUB_REFRESH.x + RECT_SUB_REFRESH.w * 0.5,
                RECT_SUB_REFRESH.y + RECT_SUB_REFRESH.h * 0.5,
                self.anim.spin_sub,
                text_dim.lerp(text_primary, self.anim.hover(HitTarget::SubRefresh)),
            );
        }

        // Server / Folder tree
        let (rows, total_h) = self.build_sidebar_rows();
        let max_scroll = (total_h - RECT_SIDEBAR_LIST.h).max(0.0);
        self.sidebar_scroll_target = self.sidebar_scroll_target.clamp(0.0, max_scroll);
        self.sidebar_scroll = self.sidebar_scroll.clamp(0.0, max_scroll);

        if self.subs.subs.is_empty() {
            self.canvas.draw_text(
                "Нажмите «+» выше,\nчтобы добавить подписку",
                RectF::new(18.0, 160.0, 240.0, 46.0),
                self.canvas.fonts.body,
                text_dim,
                Align::Center,
            );
            return;
        }

        let top_limit = RECT_SIDEBAR_LIST.y;
        let bot_limit = RECT_SIDEBAR_LIST.y + RECT_SIDEBAR_LIST.h;

        for row in rows {
            match row {
                SidebarRow::Folder { sub_idx, y, h } => {
                    let sy = RECT_SIDEBAR_LIST.y + y - self.sidebar_scroll;
                    if sy + h < top_limit || sy > bot_limit {
                        continue;
                    }
                    let expanded = self.expanded_subs.get(sub_idx).copied().unwrap_or(false);
                    let folder = HitTarget::FolderHeader(sub_idx);
                    let edit = HitTarget::FolderEdit(sub_idx);
                    let hover = self.anim.hover(folder).max(self.anim.hover(edit));
                    let r = RectF::new(10.0, sy, 258.0, h);
                    self.draw_button_feedback(folder, r, 8.0, text_primary);
                    self.draw_button_feedback(edit, RectF::new(212.0, sy + 6.0, 24.0, 22.0), 6.0, text_primary);
                    self.canvas.draw_folder_icon(
                        24.0,
                        sy + h * 0.5,
                        if expanded { text_primary } else { text_muted },
                    );
                    let sub_name = self.subs.subs[sub_idx].name.clone();
                    self.canvas.draw_text_plain(
                        &sub_name,
                        RectF::new(38.0, sy, 168.0, h),
                        if expanded {
                            self.canvas.fonts.body_bold
                        } else {
                            self.canvas.fonts.body
                        },
                        if expanded { text_primary } else { text_muted },
                        Align::Left,
                    );
                    if hover > 0.005 || sub_idx == self.subs.active_sub {
                        self.canvas.draw_text(
                            "Изм.",
                            RectF::new(204.0, sy, 36.0, h),
                            self.canvas.fonts.micro,
                            text_dim.lerp(text_primary, self.anim.hover(edit)),
                            Align::Center,
                        );
                    }
                    self.canvas.draw_chevron(
                        252.0,
                        sy + h * 0.5,
                        expanded,
                        text_dim.lerp(text_primary, hover),
                    );
                }
                SidebarRow::AutoFast { sub_idx, y, h } => {
                    let sy = RECT_SIDEBAR_LIST.y + y - self.sidebar_scroll;
                    if sy + h < top_limit || sy > bot_limit {
                        continue;
                    }
                    let target = HitTarget::AutoFast(sub_idx);
                    let hover = self.anim.hover(target);
                    let r = RectF::new(14.0, sy, 254.0, h);
                    self.draw_button_feedback(target, r, 8.0, text_primary);
                    self.canvas.draw_turbo_icon(
                        32.0,
                        sy + h * 0.5,
                        text_muted.lerp(text_primary, hover),
                    );
                    self.canvas.draw_text(
                        "Авто",
                        RectF::new(46.0, sy, 180.0, h),
                        self.canvas.fonts.body,
                        text_muted.lerp(text_primary, hover),
                        Align::Left,
                    );
                }
                SidebarRow::Server {
                    sub_idx,
                    srv_idx,
                    y,
                    h,
                } => {
                    let sy = RECT_SIDEBAR_LIST.y + y - self.sidebar_scroll;
                    if sy + h < top_limit || sy > bot_limit {
                        continue;
                    }
                    let srv = self.subs.subs[sub_idx].servers[srv_idx].clone();
                    let is_sel = sub_idx == self.subs.active_sub
                        && self.vpn.session.as_ref().map_or_else(
                            || srv_idx == self.subs.subs[sub_idx].selected,
                            |session| session.server.raw_uri == srv.raw_uri,
                        );
                    let card_r = RectF::new(10.0, sy, 258.0, h);
                    if is_sel {
                        self.canvas.draw_rounded_rect(
                            card_r,
                            10.0,
                            Color::rgb(42, 43, 49),
                            0.94,
                            Some((border_subtle, 0.14)),
                        );
                        // White left active bar just like Flux
                        self.canvas.draw_rounded_rect(
                            RectF::new(card_r.x + 5.0, sy + 10.0, 2.5, h - 20.0),
                            1.25,
                            Color::rgb(245, 247, 252),
                            0.96,
                            None,
                        );
                    }
                    self.draw_button_feedback(HitTarget::ServerItem(sub_idx, srv_idx), card_r, 10.0, text_primary);
                    self.draw_button_feedback(
                        HitTarget::ServerPing(sub_idx, srv_idx),
                        RectF::new(206.0, sy + 8.0, 56.0, 28.0),
                        6.0,
                        text_primary,
                    );

                    // Circular Country Flag
                    let flag_cx = 36.0;
                    let flag_cy = sy + h * 0.5;
                    let flag_opt = srv
                        .country_code
                        .as_deref()
                        .and_then(|cc| self.get_flag(cc));
                    if let Some(ref fpx) = flag_opt {
                        self.canvas.draw_flag_circle(flag_cx, flag_cy, 10.5, fpx);
                    } else if srv.is_auto_selection() {
                        self.canvas.draw_turbo_icon(flag_cx, flag_cy, text_muted);
                    } else {
                        self.canvas.draw_circle(
                            flag_cx,
                            flag_cy,
                            10.5,
                            Color::rgb(46, 50, 62),
                            0.95,
                        );
                    }

                    // Server Name & Protocol
                    self.canvas.draw_text_plain(
                        &srv.name,
                        RectF::new(54.0, sy + 4.0, 148.0, 20.0),
                        if is_sel {
                            self.canvas.fonts.body_bold
                        } else {
                            self.canvas.fonts.body
                        },
                        text_primary,
                        Align::Left,
                    );
                    self.canvas.draw_text_plain(
                        &srv.proto,
                        RectF::new(54.0, sy + 23.0, 148.0, 16.0),
                        self.canvas.fonts.micro,
                        text_dim,
                        Align::Left,
                    );

                    // Ping text (thresholds: green < 450, yellow 450..799, red >= 800 / timeout)
                    let (ping_txt, ping_col) = match srv.ping_ms {
                        Some(ms) if ms >= 800 => (format!("{ms}ms"), Color::rgb(248, 113, 113)),
                        Some(ms) if ms >= 450 => (format!("{ms}ms"), Color::rgb(250, 204, 21)),
                        Some(ms) if ms >= 0 => (format!("{ms}ms"), Color::rgb(74, 222, 128)),
                        Some(_) => ("Таймаут".into(), Color::rgb(248, 113, 113)),
                        None => ("—".into(), text_dim),
                    };
                    self.canvas.draw_text(
                        &ping_txt,
                        RectF::new(204.0, sy, 46.0, h),
                        self.canvas.fonts.small,
                        ping_col,
                        Align::Right,
                    );
                    if is_sel {
                        self.canvas.draw_circle(
                            258.0,
                            sy + h * 0.5,
                            2.5,
                            if self.vpn.is_running() {
                                Color::rgb(74, 222, 128)
                            } else {
                                text_muted
                            },
                            0.95,
                        );
                    }
                }
            }
        }
    }

    fn render_space_scene(
        &mut self,
        elapsed: f32,
        accent: Color,
        text_primary: Color,
        text_muted: Color,
        text_dim: Color,
        border_subtle: Color,
    ) {
        // Central monochrome 3D orb
        self.canvas.draw_3d_planet(
            SPACE_CX,
            166.0,
            46.0,
            elapsed,
            accent,
            self.anim.planet_speed,
        );

        // Clean compact Geo/IP readout pill
        self.canvas.draw_rounded_rect(
            RECT_GEO_PILL,
            13.0,
            Color::rgb(16, 17, 21),
            0.76,
            Some((border_subtle, 0.08)),
        );

        let flag_cx = RECT_GEO_PILL.x + 25.0;
        let flag_cy = RECT_GEO_PILL.y + RECT_GEO_PILL.h * 0.5;
        if let Some(ref fpx) = self.geo.flag {
            self.canvas.draw_flag_circle(flag_cx, flag_cy, 10.5, fpx);
        } else {
            self.canvas.draw_circle(flag_cx, flag_cy, 10.5, Color::rgb(38, 40, 48), 0.9);
        }

        let geo_top = self.geo.country.clone();
        self.canvas.draw_text_plain(
            &geo_top,
            RectF::new(RECT_GEO_PILL.x + 46.0, RECT_GEO_PILL.y + 6.0, 224.0, 20.0),
            self.canvas.fonts.body_bold,
            text_primary,
            Align::Left,
        );
        let geo_bot = if self.geo.stamp.is_empty() {
            self.geo.ip.clone()
        } else {
            format!("{}  ·  {}", self.geo.ip, self.geo.stamp)
        };
        self.canvas.draw_text_plain(
            &geo_bot,
            RectF::new(RECT_GEO_PILL.x + 46.0, RECT_GEO_PILL.y + 25.0, 224.0, 18.0),
            self.canvas.fonts.micro,
            text_muted,
            Align::Left,
        );

        // Geo refresh button
        self.draw_button_feedback(HitTarget::RefreshGeo, RECT_REFRESH, 8.0, text_primary);
        self.canvas.draw_refresh_icon(
            RECT_REFRESH.x + RECT_REFRESH.w * 0.5,
            RECT_REFRESH.y + RECT_REFRESH.h * 0.5,
            self.anim.spin_geo,
            text_muted.lerp(text_primary, self.anim.hover(HitTarget::RefreshGeo)),
        );

        // Bottom floating Selected Server Capsule
        self.canvas.draw_rounded_rect(
            RECT_DOCK_CARD,
            13.0,
            Color::rgb(20, 21, 25),
            0.88,
            Some((border_subtle, 0.11)),
        );
        self.draw_button_feedback(HitTarget::DockCard, RECT_DOCK_CARD, 13.0, text_primary);

        let mode = self.logical_mode_index();
        let session = self.vpn.session.as_ref().filter(|_| mode == 1);
        let selected = self.subs.current_server();
        let displayed = session.map(|session| &session.server).or_else(|| {
            if mode == 0 { selected } else { None }
        });
        let country_code = displayed.and_then(|s| s.country_code.clone());
        let auto_selection = displayed.is_some_and(|s| s.is_auto_selection());
        let elapsed = session.map(|session| session.connected_at.elapsed());

        let (title_line, sub_line, dot_col) = if mode == 1 {
            let name = displayed
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Happ VPN".into());
            let ping_s = displayed
                .and_then(|server| server.ping_ms)
                .filter(|&p| p >= 0)
                .map(|p| format!("Подключён · {p} ms"))
                .unwrap_or_else(|| "Подключён".into());
            (name, ping_s, Color::rgb(74, 222, 128))
        } else if mode == 2 {
            let prof = self.active_profile_name().to_string();
            let st = self
                .zap_status
                .as_deref()
                .unwrap_or("Работает")
                .to_string();
            (format!("Zapret · {prof}"), st, Color::rgb(52, 211, 153))
        } else {
            let name = displayed
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Нет сервера".into());
            (name, "Отключено".into(), text_dim)
        };

        let d_flag_cx = RECT_DOCK_CARD.x + 28.0;
        let d_flag_cy = RECT_DOCK_CARD.y + RECT_DOCK_CARD.h * 0.5;
        if let Some(fpx) = country_code.as_deref().and_then(|cc| self.get_flag(cc)) {
            self.canvas.draw_flag_circle(d_flag_cx, d_flag_cy, 12.5, &fpx);
        } else if auto_selection {
            self.canvas.draw_turbo_icon(d_flag_cx, d_flag_cy, text_muted);
        } else {
            self.canvas.draw_circle(d_flag_cx, d_flag_cy, 12.5, Color::rgb(42, 44, 52), 0.9);
            self.canvas.draw_bolt_icon(d_flag_cx, d_flag_cy, text_muted);
        }

        let title_offset = if elapsed.is_some() { 5.0 } else { 12.0 };
        self.canvas.draw_text_plain(
            &title_line,
            RectF::new(RECT_DOCK_CARD.x + 50.0, RECT_DOCK_CARD.y + title_offset, 174.0, 20.0),
            self.canvas.fonts.body_bold,
            text_primary,
            Align::Left,
        );
        self.canvas.draw_text_plain(
            &sub_line,
            RectF::new(RECT_DOCK_CARD.x + 50.0, RECT_DOCK_CARD.y + title_offset + 19.0, 174.0, 18.0),
            self.canvas.fonts.small,
            if mode == 0 { text_dim } else { text_muted },
            Align::Left,
        );
        if let Some(elapsed) = elapsed {
            self.canvas.draw_text(
                &format!("В сети {}", format_connection_time(elapsed)),
                RectF::new(RECT_DOCK_CARD.x + 50.0, RECT_DOCK_CARD.y + 41.0, 174.0, 16.0),
                self.canvas.fonts.micro,
                text_muted,
                Align::Left,
            );
        }
        self.canvas.draw_circle(
            RECT_DOCK_CARD.x + RECT_DOCK_CARD.w - 16.0,
            RECT_DOCK_CARD.y + RECT_DOCK_CARD.h * 0.5,
            3.5,
            dot_col,
            0.95,
        );

        // Segmented Mode Capsule [ Off | Proxy | Zapret ]
        self.canvas.draw_rounded_rect(
            RECT_MODE_PILL,
            11.0,
            Color::rgb(17, 18, 22),
            0.90,
            Some((border_subtle, 0.09)),
        );

        let thumb_w = 80.5;
        let thumb_x = RECT_MODE_OFF.x + self.anim.mode_pos * 81.5;
        self.canvas.draw_rounded_rect(
            RectF::new(thumb_x, RECT_MODE_OFF.y, thumb_w, RECT_MODE_OFF.h),
            8.0,
            Color::rgb(42, 44, 50),
            0.96,
            Some((border_subtle, 0.14)),
        );

        for (index, (target, rect, label)) in [
            (HitTarget::ModeOff, RECT_MODE_OFF, "Off"),
            (HitTarget::ModeProxy, RECT_MODE_PROXY, "Proxy"),
            (HitTarget::ModeZapret, RECT_MODE_ZAPRET, "Zapret"),
        ].into_iter().enumerate() {
            self.draw_button_feedback(target, rect, 8.0, text_primary);
            let (font, color) = if index == mode {
                (self.canvas.fonts.body_bold, text_primary)
            } else {
                (self.canvas.fonts.body, text_dim.lerp(text_muted, self.anim.hover(target)))
            };
            self.canvas.draw_text(label, rect, font, color, Align::Center);
        }

        // Compact footer note (only when there is an error or user feedback message)
        if !self.detail_msg.is_empty() {
            self.canvas.draw_text_plain(
                &self.detail_msg,
                RectF::new(SIDEBAR_W + 24.0, 520.0, LOGICAL_W as f32 - SIDEBAR_W - 48.0, 24.0),
                self.canvas.fonts.small,
                Color::rgb(248, 113, 113),
                Align::Center,
            );
        }
    }

    fn render_settings_modal(
        &mut self,
        text_primary: Color,
        text_muted: Color,
        text_dim: Color,
        border_subtle: Color,
    ) {
        self.canvas.draw_rounded_rect(
            RectF::new(0.0, 0.0, LOGICAL_W as f32, LOGICAL_H as f32),
            0.0,
            Color::rgb(4, 4, 6),
            0.72,
            None,
        );
        self.canvas.draw_rounded_rect(
            RECT_SET_BOX,
            16.0,
            Color::rgb(16, 17, 21),
            0.98,
            Some((border_subtle, 0.14)),
        );

        self.canvas.draw_text(
            "Настройки",
            RectF::new(242.0, 122.0, 220.0, 28.0),
            self.canvas.fonts.heading,
            text_primary,
            Align::Left,
        );

        // Zapret profile selector
        self.canvas.draw_text(
            "Профиль Zapret",
            RectF::new(242.0, 160.0, 240.0, 20.0),
            self.canvas.fonts.small,
            text_muted,
            Align::Left,
        );
        self.canvas.draw_rounded_rect(
            RECT_SET_ZAP_DD,
            9.0,
            if self.dropdown_opened { Color::rgb(30, 32, 39) } else { Color::rgb(23, 24, 30) },
            0.96,
            Some((border_subtle, if self.dropdown_opened { 0.25 } else { 0.10 })),
        );
        self.draw_button_feedback(HitTarget::SetZapDropdown, RECT_SET_ZAP_DD, 9.0, text_primary);
        let prof_name = self.active_profile_name().to_string();
        self.canvas.draw_text_plain(
            &prof_name,
            RectF::new(RECT_SET_ZAP_DD.x + 12.0, RECT_SET_ZAP_DD.y, RECT_SET_ZAP_DD.w - 38.0, RECT_SET_ZAP_DD.h),
            self.canvas.fonts.body_bold,
            text_primary,
            Align::Left,
        );
        self.canvas.draw_chevron(
            RECT_SET_ZAP_DD.x + RECT_SET_ZAP_DD.w - 16.0,
            RECT_SET_ZAP_DD.y + RECT_SET_ZAP_DD.h * 0.5,
            self.dropdown_opened,
            text_muted,
        );

        self.canvas.draw_rounded_rect(
            RECT_SET_ZAP_TEST,
            9.0,
            Color::rgb(30, 32, 39),
            0.96,
            Some((border_subtle, 0.12)),
        );
        self.draw_button_feedback(HitTarget::SetZapTest, RECT_SET_ZAP_TEST, 9.0, text_primary);
        self.canvas.draw_text(
            "Тест",
            RECT_SET_ZAP_TEST,
            self.canvas.fonts.body_bold,
            text_primary,
            Align::Center,
        );

        // Auto-Zapret toggle
        self.canvas.draw_text(
            "Автопереключение Zapret при отключении VPN",
            RectF::new(242.0, 242.0, 316.0, 26.0),
            self.canvas.fonts.body,
            text_primary,
            Align::Left,
        );
        self.draw_toggle(HitTarget::SetAutoToggle, RECT_SET_AUTO_TOGGLE, self.anim.auto_toggle_pos);

        // RU direct toggle
        self.canvas.draw_text(
            "Сайты .ru напрямую (без VPN)",
            RectF::new(242.0, 294.0, 316.0, 26.0),
            self.canvas.fonts.body,
            text_primary,
            Align::Left,
        );
        self.draw_toggle(HitTarget::SetRuToggle, RECT_SET_RU_TOGGLE, self.anim.ru_toggle_pos);

        self.canvas.draw_text(
            "Запускать Pulse при входе в Windows",
            RectF::new(242.0, 346.0, 316.0, 26.0),
            self.canvas.fonts.body,
            text_primary,
            Align::Left,
        );
        self.draw_toggle(
            HitTarget::SetStartupToggle,
            RECT_SET_STARTUP_TOGGLE,
            self.anim.startup_toggle_pos,
        );

        let st_line = if let Some(message) = &self.zapret_folder_status {
            message.clone()
        } else if self.startup_error {
            "Не удалось изменить автозапуск Pulse".to_owned()
        } else {
            match &self.zap_status {
                Ok(s) => format!("Zapret: {s}"),
                Err(e) => format!("Zapret: {e}"),
            }
        };
        self.canvas.draw_text_plain(
            &st_line,
            RectF::new(242.0, 374.0, 376.0, 20.0),
            self.canvas.fonts.small,
            text_dim,
            Align::Left,
        );

        self.canvas.draw_text_plain(
            concat!("Pulse ", env!("CARGO_PKG_VERSION")),
            RectF::new(242.0, RECT_SET_DONE.y, 106.0, RECT_SET_DONE.h),
            self.canvas.fonts.small,
            text_dim,
            Align::Left,
        );

        self.canvas.draw_rounded_rect(
            RECT_SET_ZAP_FOLDER,
            9.0,
            Color::rgb(30, 32, 39),
            0.96,
            Some((border_subtle, 0.12)),
        );
        self.draw_button_feedback(HitTarget::SetZapFolder, RECT_SET_ZAP_FOLDER, 9.0, text_primary);
        self.canvas.draw_text(
            "Папка Zapret…",
            RECT_SET_ZAP_FOLDER,
            self.canvas.fonts.body_bold,
            text_primary,
            Align::Center,
        );

        // Done button
        self.canvas.draw_rounded_rect(
            RECT_SET_DONE,
            9.0,
            Color::rgb(232, 236, 244),
            0.98,
            None,
        );
        self.draw_button_feedback(HitTarget::SetDone, RECT_SET_DONE, 9.0, Color::rgb(10, 12, 16));
        self.canvas.draw_text(
            "Готово",
            RECT_SET_DONE,
            self.canvas.fonts.body_bold,
            Color::rgb(10, 12, 16),
            Align::Center,
        );

        // Scrollable profile dropdown menu on top
        if self.dropdown_opened {
            if let Some(menu) = self.dropdown_menu_rect() {
                self.canvas.draw_rounded_rect(
                    menu,
                    10.0,
                    Color::rgb(20, 21, 26),
                    0.99,
                    Some((border_subtle, 0.16)),
                );
                let item_h = 28.0;
                let inner_h = menu.h - 10.0;
                let max_s = (self.engine.profiles.len() as f32 * item_h - inner_h).max(0.0);
                self.dropdown_scroll = self.dropdown_scroll.clamp(0.0, max_s);
                let first = (self.dropdown_scroll / item_h).floor() as usize;
                let vis = (inner_h / item_h).ceil() as usize + 1;
                for idx in first..(first + vis).min(self.engine.profiles.len()) {
                    let iy = menu.y + 5.0 + idx as f32 * item_h - self.dropdown_scroll;
                    if iy < menu.y + 2.0 || iy + item_h > menu.y + menu.h - 2.0 {
                        continue;
                    }
                    let ir = RectF::new(menu.x + 5.0, iy, menu.w - 10.0, item_h - 2.0);
                    let is_sel = idx == self.engine.selected;
                    if is_sel {
                        self.canvas.draw_rounded_rect(
                            ir,
                            6.0,
                            Color::rgb(255, 255, 255),
                            0.12,
                            None,
                        );
                    }
                    self.draw_button_feedback(HitTarget::SetZapItem(idx), ir, 6.0, text_primary);
                    self.canvas.draw_text_plain(
                        &self.engine.profiles[idx],
                        RectF::new(ir.x + 10.0, ir.y, ir.w - 20.0, ir.h),
                        if is_sel { self.canvas.fonts.body_bold } else { self.canvas.fonts.body },
                        text_primary,
                        Align::Left,
                    );
                }
            }
        }
    }

    fn draw_toggle(&mut self, target: HitTarget, rect: RectF, pos: f32) {
        let bg = Color::rgb(34, 36, 44).lerp(Color::rgb(232, 236, 244), pos);
        self.canvas.draw_rounded_rect(
            rect,
            rect.h * 0.5,
            bg,
            0.96,
            Some((Color::rgb(255, 255, 255), 0.12)),
        );
        let ink = Color::rgb(244, 246, 250).lerp(Color::rgb(12, 14, 18), pos);
        self.draw_button_feedback(target, rect, rect.h * 0.5, ink);
        let knob_r = (rect.h - 6.0) * 0.5;
        let knob_x = rect.x + 3.0 + knob_r + pos * (rect.w - 6.0 - knob_r * 2.0);
        let knob_y = rect.y + rect.h * 0.5;
        let knob_col = Color::rgb(175, 180, 192).lerp(Color::rgb(14, 15, 20), pos);
        self.canvas.draw_circle(knob_x, knob_y, knob_r - self.anim.press(target), knob_col, 0.98);
    }

    fn render_sub_modal(
        &mut self,
        text_primary: Color,
        text_muted: Color,
        text_dim: Color,
        border_subtle: Color,
    ) {
        let Some(ref modal) = self.modal else {
            return;
        };
        let elapsed = self.start_time.elapsed().as_secs_f32();
        self.canvas.draw_rounded_rect(
            RectF::new(0.0, 0.0, LOGICAL_W as f32, LOGICAL_H as f32),
            0.0,
            Color::rgb(4, 4, 6),
            0.74,
            None,
        );
        self.canvas.draw_rounded_rect(
            RECT_MODAL_BOX,
            16.0,
            Color::rgb(16, 17, 21),
            0.98,
            Some((border_subtle, 0.14)),
        );
        self.canvas.draw_text(
            if modal.edit_idx.is_some() { "Редактировать подписку" } else { "Новая подписка" },
            RectF::new(247.0, 146.0, 366.0, 26.0),
            self.canvas.fonts.heading,
            text_primary,
            Align::Left,
        );

        let blink = ((elapsed * 2.2) as i32 % 2) == 0;
        let tail = |s: &str, max_chars: usize| -> String {
            let cnt = s.chars().count();
            if cnt <= max_chars { s.to_string() } else { s.chars().skip(cnt - max_chars).collect() }
        };

        self.canvas.draw_text(
            "Название",
            RectF::new(247.0, 180.0, 200.0, 18.0),
            self.canvas.fonts.small,
            text_muted,
            Align::Left,
        );
        let f0 = modal.focus == 0;
        self.canvas.draw_rounded_rect(
            RECT_MODAL_NAME,
            9.0,
            Color::rgb(10, 11, 15),
            0.98,
            Some((border_subtle, if f0 { 0.45 } else { 0.12 })),
        );
        let name_show = if modal.name.is_empty() && !f0 {
            "Например: Основной VPN".to_string()
        } else {
            let mut t = tail(&modal.name, 40);
            if f0 && blink {
                t.push('|');
            }
            t
        };
        self.canvas.draw_text_plain(
            &name_show,
            RectF::new(RECT_MODAL_NAME.x + 10.0, RECT_MODAL_NAME.y, RECT_MODAL_NAME.w - 20.0, RECT_MODAL_NAME.h),
            self.canvas.fonts.body,
            if modal.name.is_empty() && !f0 {
                text_dim
            } else if f0 && modal.select_all && !modal.name.is_empty() {
                Color::rgb(147, 197, 253)
            } else {
                text_primary
            },
            Align::Left,
        );

        self.canvas.draw_text(
            "Ссылка подписки или конфиг (Ctrl+V)",
            RectF::new(247.0, 245.0, 366.0, 18.0),
            self.canvas.fonts.small,
            text_muted,
            Align::Left,
        );
        let f1 = modal.focus == 1;
        self.canvas.draw_rounded_rect(
            RECT_MODAL_URL,
            9.0,
            Color::rgb(10, 11, 15),
            0.98,
            Some((border_subtle, if f1 { 0.45 } else { 0.12 })),
        );
        let url_show = if modal.url.is_empty() && !f1 {
            "https://... или vless://...".to_string()
        } else {
            let mut t = tail(&modal.url, 40);
            if f1 && blink {
                t.push('|');
            }
            t
        };
        self.canvas.draw_text_plain(
            &url_show,
            RectF::new(RECT_MODAL_URL.x + 10.0, RECT_MODAL_URL.y, RECT_MODAL_URL.w - 20.0, RECT_MODAL_URL.h),
            self.canvas.fonts.body,
            if modal.url.is_empty() && !f1 {
                text_dim
            } else if f1 && modal.select_all && !modal.url.is_empty() {
                Color::rgb(147, 197, 253)
            } else {
                text_primary
            },
            Align::Left,
        );

        self.canvas.draw_text(
            "Поддержка https:// подписок и vless / trojan / ss / vmess / hy2",
            RectF::new(247.0, 312.0, 366.0, 18.0),
            self.canvas.fonts.small,
            text_dim,
            Align::Left,
        );

        if modal.edit_idx.is_some() {
            self.canvas.draw_rounded_rect(
                RECT_MODAL_DEL,
                9.0,
                Color::rgb(36, 24, 30),
                0.95,
                Some((Color::rgb(248, 113, 113), 0.3)),
            );
            self.draw_button_feedback(HitTarget::ModalDelete, RECT_MODAL_DEL, 9.0, Color::rgb(248, 113, 113));
            self.canvas.draw_text("Удалить", RECT_MODAL_DEL, self.canvas.fonts.body_bold, text_primary, Align::Center);
        }

        self.canvas.draw_rounded_rect(
            RECT_MODAL_CANCEL,
            9.0,
            Color::rgb(28, 30, 36),
            0.95,
            Some((border_subtle, 0.14)),
        );
        self.draw_button_feedback(HitTarget::ModalCancel, RECT_MODAL_CANCEL, 9.0, text_primary);
        self.canvas.draw_text("Отмена", RECT_MODAL_CANCEL, self.canvas.fonts.body_bold, text_primary, Align::Center);

        self.canvas.draw_rounded_rect(
            RECT_MODAL_SAVE,
            9.0,
            Color::rgb(232, 236, 244),
            0.98,
            None,
        );
        self.draw_button_feedback(HitTarget::ModalSave, RECT_MODAL_SAVE, 9.0, Color::rgb(12, 14, 18));
        self.canvas.draw_text("Сохранить", RECT_MODAL_SAVE, self.canvas.fonts.body_bold, Color::rgb(12, 14, 18), Align::Center);
    }

    fn render_test_modal(
        &mut self,
        text_primary: Color,
        text_muted: Color,
        text_dim: Color,
        border_subtle: Color,
    ) {
        self.canvas.draw_rounded_rect(
            RectF::new(0.0, 0.0, LOGICAL_W as f32, LOGICAL_H as f32),
            0.0,
            Color::rgb(4, 4, 6),
            0.76,
            None,
        );
        self.canvas.draw_rounded_rect(
            RECT_TEST_BOX,
            16.0,
            Color::rgb(16, 17, 21),
            0.98,
            Some((border_subtle, 0.14)),
        );
        self.canvas.draw_text(
            "Тест профилей Zapret",
            RectF::new(208.0, 62.0, 240.0, 28.0),
            self.canvas.fonts.heading,
            text_primary,
            Align::Left,
        );

        let busy = self.tester.running || self.test_requested;
        let (run_bg, run_ink) = if busy {
            (Color::rgb(68, 32, 44), text_primary)
        } else {
            (Color::rgb(232, 236, 244), Color::rgb(12, 14, 18))
        };
        self.canvas.draw_rounded_rect(
            RECT_TEST_RUN,
            8.0,
            run_bg,
            0.98,
            if busy {
                Some((Color::rgb(248, 113, 113), 0.45))
            } else {
                None
            },
        );
        self.draw_button_feedback(HitTarget::TestRun, RECT_TEST_RUN, 8.0, run_ink);
        self.canvas.draw_text(
            if busy { "Остановить" } else { "Запустить тест" },
            RECT_TEST_RUN,
            self.canvas.fonts.small,
            if busy { text_primary } else { Color::rgb(12, 14, 18) },
            Align::Center,
        );

        self.canvas.draw_rounded_rect(
            RECT_TEST_CLOSE,
            8.0,
            Color::rgb(28, 30, 36),
            0.95,
            Some((border_subtle, 0.14)),
        );
        self.draw_button_feedback(HitTarget::TestClose, RECT_TEST_CLOSE, 8.0, text_primary);
        self.canvas.draw_text("Закрыть", RECT_TEST_CLOSE, self.canvas.fonts.small, text_primary, Align::Center);

        self.canvas.draw_text(
            &self.tester.status_line,
            RectF::new(208.0, 94.0, 444.0, 20.0),
            self.canvas.fonts.small,
            text_muted,
            Align::Left,
        );

        let banner_r = RectF::new(208.0, 120.0, 444.0, 38.0);
        if let Some(b_idx) = self.tester.best_idx {
            if let Some(row) = self.tester.rows.get(b_idx) {
                self.canvas.draw_rounded_rect(
                    banner_r,
                    10.0,
                    Color::rgb(18, 40, 36),
                    0.85,
                    Some((Color::rgb(52, 211, 153), 0.45)),
                );
                let summary = match row.status {
                    ProfileTestStatus::Done { ok, total, ping_ok, avg_ms } => {
                        format!("Лучший: {} · {ok}/{total} OK · Ping {ping_ok}/4 · {avg_ms} мс", row.name)
                    }
                    _ => format!("Лучший: {}", row.name),
                };
                self.canvas.draw_text(
                    &summary,
                    RectF::new(220.0, 120.0, 336.0, 38.0),
                    self.canvas.fonts.small,
                    Color::rgb(167, 243, 208),
                    Align::Left,
                );
                self.canvas.draw_rounded_rect(
                    RECT_TEST_APPLY,
                    7.0,
                    Color::rgb(34, 150, 110),
                    0.95,
                    None,
                );
                self.draw_button_feedback(HitTarget::TestApply, RECT_TEST_APPLY, 7.0, text_primary);
                self.canvas.draw_text("Выбрать", RECT_TEST_APPLY, self.canvas.fonts.small, Color::rgb(10, 18, 16), Align::Center);
            }
        } else {
            self.canvas.draw_rounded_rect(
                banner_r,
                10.0,
                Color::rgb(22, 23, 29),
                0.85,
                Some((border_subtle, 0.08)),
            );
            self.canvas.draw_text(
                "Standard tests: HTTP/1.1, TLS 1.2, TLS 1.3 для Discord, YouTube, Google, CF",
                RectF::new(218.0, 120.0, 424.0, 38.0),
                self.canvas.fonts.small,
                text_dim,
                Align::Left,
            );
        }

        let row_h = 32.0;
        let max_scroll = ((self.tester.rows.len() as f32 * row_h) - RECT_TEST_LIST.h).max(0.0);
        self.test_scroll = self.test_scroll.clamp(0.0, max_scroll);
        let first = (self.test_scroll / row_h).floor() as usize;
        let vis = (RECT_TEST_LIST.h / row_h).ceil() as usize + 1;

        for idx in first..(first + vis).min(self.tester.rows.len()) {
            let y = RECT_TEST_LIST.y + idx as f32 * row_h - self.test_scroll;
            if y < RECT_TEST_LIST.y - 2.0 || y + row_h - 4.0 > RECT_TEST_LIST.y + RECT_TEST_LIST.h + 2.0 {
                continue;
            }
            let r = RectF::new(RECT_TEST_LIST.x, y, RECT_TEST_LIST.w - 6.0, row_h - 4.0);
            let is_best = self.tester.best_idx == Some(idx);
            let is_cur = self.engine.selected == idx;
            let is_running = matches!(self.tester.rows[idx].status, ProfileTestStatus::Running);

            let (bg, brd, brd_a) = if is_running {
                (Color::rgb(28, 32, 46), Color::rgb(200, 210, 235), 0.45)
            } else if is_best {
                (Color::rgb(16, 34, 30), Color::rgb(52, 211, 153), 0.35)
            } else {
                (Color::rgb(22, 23, 29), border_subtle, if is_cur { 0.2 } else { 0.06 })
            };
            self.canvas.draw_rounded_rect(r, 8.0, bg, 0.9, Some((brd, brd_a)));
            self.draw_button_feedback(HitTarget::TestRow(idx), r, 8.0, text_primary);

            let name_label = if is_cur {
                format!("● {}", self.tester.rows[idx].name)
            } else {
                self.tester.rows[idx].name.clone()
            };
            self.canvas.draw_text(
                &name_label,
                RectF::new(r.x + 10.0, r.y, 175.0, r.h),
                if is_best || is_cur { self.canvas.fonts.body_bold } else { self.canvas.fonts.body },
                text_primary,
                Align::Left,
            );

            let (st_text, st_col) = match &self.tester.rows[idx].status {
                ProfileTestStatus::Pending => ("ожидает".into(), text_dim),
                ProfileTestStatus::Running => ("тестируется…".into(), Color::rgb(226, 232, 240)),
                ProfileTestStatus::Done { ok, total, ping_ok, avg_ms } => {
                    let col = if *ok >= *total && *ping_ok >= 3 {
                        Color::rgb(52, 211, 153)
                    } else if *ok >= (*total * 2 / 3) {
                        Color::rgb(250, 204, 21)
                    } else {
                        Color::rgb(248, 113, 113)
                    };
                    (format!("{ok}/{total} OK · Ping {ping_ok}/4 · {avg_ms} мс"), col)
                }
                ProfileTestStatus::Failed(msg) => (msg.clone(), Color::rgb(248, 113, 113)),
            };
            self.canvas.draw_text(
                &st_text,
                RectF::new(r.x + 190.0, r.y, r.w - 200.0, r.h),
                self.canvas.fonts.small,
                st_col,
                Align::Right,
            );
        }
    }
}

fn read_clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let h = GetClipboardData(13 /* CF_UNICODETEXT */);
        let res = if !h.is_null() {
            let p = GlobalLock(h as _) as *const u16;
            if !p.is_null() {
                let mut len = 0usize;
                while *p.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(p, len);
                let s = String::from_utf16_lossy(slice);
                GlobalUnlock(h as _);
                Some(s)
            } else {
                None
            }
        } else {
            None
        };
        CloseClipboard();
        res
    }
}

fn build_stars() -> Vec<Star> {
    let mut seed: u32 = 0x5A17_93F1;
    let mut next_f = || -> f32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / ((1u32 << 24) as f32)
    };
    (0..85)
        .map(|i| Star {
            x: (next_f() - 0.5) * 2.2,
            y: (next_f() - 0.5) * 2.4,
            z: 0.08 + next_f() * 0.92,
            speed: 0.035 + next_f() * 0.065,
            soft: i % 5 == 0,
            brightness: 0.42 + next_f() * 0.58,
        })
        .collect()
}

unsafe extern "system" fn network_event(
    ctx: *const std::ffi::c_void,
    _: *const MIB_IPINTERFACE_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    (*(ctx as *const ui::NoticeSender)).notice();
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<AppState>;
    if msg == WM_CREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return 0;
    }
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state_cell = &*ptr;

    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.render();
            }
            let _ = hdc;
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SHOWWINDOW => {
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.last_frame = Instant::now();
                state.update_anim_timer();
            }
            0
        }
        WM_SIZE => {
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.update_anim_timer();
            }
            0
        }
        WM_APP_FRAME => {
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.pacer.queued.store(false, Ordering::Release);
                if state.anim_running {
                    state.tick_animations();
                    InvalidateRect(hwnd, ptr::null(), 0);
                    if let Some((target, ready)) = state.pending_button {
                        if Instant::now() >= ready {
                            state.pending_button = None;
                            activate_target(&mut state, hwnd, target);
                        }
                    }
                }
            }
            0
        }
        WM_APP_ENGINE_RESULT => {
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.refresh_status(false);
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ENGINE {
                if let Ok(mut state) = state_cell.try_borrow_mut() {
                    state.sync_status();
                    state.update_anim_timer();
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let px = (lparam as i16) as f32;
            let py = ((lparam >> 16) as i16) as f32;
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                if state.drag.active {
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    let nx = state.drag.start_win_x + (pt.x - state.drag.start_cursor.x);
                    let ny = state.drag.start_win_y + (pt.y - state.drag.start_cursor.y);
                    SetWindowPos(hwnd, ptr::null_mut(), nx, ny, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    return 0;
                }
                if !state.mouse_tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    state.mouse_tracking = true;
                }
                let lx = px / state.canvas.scale;
                let ly = py / state.canvas.scale;
                let new_hover = state.hit_test(lx, ly);
                if new_hover != state.hover {
                    if new_hover.is_interactive() {
                        audio::hover();
                    }
                    state.hover = new_hover;
                }
            }
            0
        }
        WM_MOUSELEAVE_MSG => {
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.mouse_tracking = false;
                state.hover = HitTarget::None;
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as f32 / 120.0;
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                if state.test_modal_open {
                    state.test_scroll = (state.test_scroll - delta * 36.0).max(0.0);
                } else if state.settings_open && state.dropdown_opened {
                    state.dropdown_scroll = (state.dropdown_scroll - delta * 28.0).max(0.0);
                } else if !state.settings_open
                    && state.anim.settings_progress == 0.0
                    && state.modal.is_none()
                {
                    let (_, total_h) = state.build_sidebar_rows();
                    let max_s = (total_h - RECT_SIDEBAR_LIST.h).max(0.0);
                    state.sidebar_scroll_target =
                        (state.sidebar_scroll_target - delta * 42.0).clamp(0.0, max_s);
                }
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u32;
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                if vk == 0x1B {
                    state.pending_button = None;
                }
                if state.test_modal_open && vk == 0x1B {
                    state.test_modal_open = false;
                    return 0;
                }
                if state.settings_open && vk == 0x1B {
                    state.settings_open = false;
                    state.dropdown_opened = false;
                    return 0;
                }
                if let Some(ref mut modal) = state.modal {
                    let ctrl = (GetKeyState(0x11) as i16) < 0;
                    match vk {
                        0x1B => {
                            state.modal = None;
                        }
                        0x09 => {
                            modal.focus = 1 - modal.focus;
                            modal.select_all = false;
                        }
                        0x0D => {
                            if let Some(m) = state.modal.take() {
                                state.subs.add_or_edit_sub(m.edit_idx, m.name, m.url);
                                state.sync_expanded();
                                state.sidebar_scroll_target = 0.0;
                            }
                        }
                        0x08 => {
                            let target = if modal.focus == 0 { &mut modal.name } else { &mut modal.url };
                            if modal.select_all {
                                target.clear();
                                modal.select_all = false;
                            } else {
                                target.pop();
                            }
                        }
                        0x41 if ctrl => {
                            modal.select_all = true;
                        }
                        0x56 if ctrl => {
                            if let Some(clip) = read_clipboard_text(hwnd) {
                                let clean: String = clip
                                    .chars()
                                    .filter(|c| !c.is_control())
                                    .collect();
                                if let Some(ref mut m) = state.modal {
                                    let target = if m.focus == 0 { &mut m.name } else { &mut m.url };
                                    if m.select_all {
                                        *target = clean;
                                        m.select_all = false;
                                    } else {
                                        target.push_str(&clean);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CHAR => {
            let ch = char::from_u32(wparam as u32);
            if let Some(c) = ch {
                if !c.is_control() {
                    if let Ok(mut state) = state_cell.try_borrow_mut() {
                        if let Some(ref mut modal) = state.modal {
                            let target = if modal.focus == 0 { &mut modal.name } else { &mut modal.url };
                            if modal.select_all {
                                target.clear();
                                modal.select_all = false;
                            }
                            target.push(c);
                            return 0;
                        }
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                if state.drag.active {
                    state.drag.active = false;
                    ReleaseCapture();
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let px = (lparam as i16) as f32;
            let py = ((lparam >> 16) as i16) as f32;
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                let lx = px / state.canvas.scale;
                let ly = py / state.canvas.scale;
                let target = state.hit_test(lx, ly);

                if target == HitTarget::SettingsBackdrop {
                    state.pending_button = None;
                } else if state.pending_button.is_some() {
                    return 0;
                }

                if target == HitTarget::None
                    && !state.test_modal_open
                    && !state.settings_open
                    && state.anim.settings_progress == 0.0
                    && state.modal.is_none()
                    && ly < HEADER_H
                {
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    let mut wr: RECT = std::mem::zeroed();
                    GetWindowRect(hwnd, &mut wr);
                    state.drag = DragState {
                        active: true,
                        start_cursor: pt,
                        start_win_x: wr.left,
                        start_win_y: wr.top,
                    };
                    SetCapture(hwnd);
                    return 0;
                }

                if target.is_interactive() {
                    audio::click();
                }

                if target.is_button() && state.anim_running {
                    let started = Instant::now();
                    state.anim.button_press = Some((target, started));
                    state.pending_button = Some((target, started + BUTTON_PRESS_TIME));
                } else {
                    activate_target(&mut state, hwnd, target);
                }
            }
            0
        }
        WM_GETDLGCODE => 0x0084,
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            if let Ok(mut state) = state_cell.try_borrow_mut() {
                state.pending_button = None;
                state.update_anim_timer();
                state.sync_status();
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn activate_target(state: &mut AppState, hwnd: HWND, target: HitTarget) {
    match target {
        HitTarget::Settings => {
            state.settings_open = !state.settings_open;
            state.dropdown_opened = false;
            if state.settings_open {
                if let Ok(enabled) = startup::enabled() {
                    state.startup_on = enabled;
                }
                state.startup_error = false;
            }
        }
        HitTarget::Minimize => {
            ShowWindow(hwnd, SW_MINIMIZE);
            state.update_anim_timer();
        }
        HitTarget::Close => {
            ShowWindow(hwnd, SW_HIDE);
            state.update_anim_timer();
        }
        HitTarget::PingAll => {
            state.subs.ping_all();
        }
        HitTarget::SubAdd => {
            SetFocus(hwnd);
            state.modal = Some(SubModal {
                edit_idx: None,
                name: String::new(),
                url: String::new(),
                focus: 1,
                select_all: false,
            });
        }
        HitTarget::SubRefresh => {
            state.subs.refresh_active_sub();
        }
        HitTarget::FolderHeader(sub_idx) => {
            state.sync_expanded();
            if let Some(flag) = state.expanded_subs.get_mut(sub_idx) {
                *flag = !*flag;
            }
        }
        HitTarget::FolderEdit(sub_idx) => {
            SetFocus(hwnd);
            if let Some(sub) = state.subs.subs.get(sub_idx).cloned() {
                state.modal = Some(SubModal {
                    edit_idx: Some(sub_idx),
                    name: sub.name,
                    url: sub.url,
                    focus: 1,
                    select_all: false,
                });
            }
        }
        HitTarget::AutoFast(sub_idx) => {
            state.connect_fastest_in_sub(sub_idx);
        }
        HitTarget::ServerItem(sub_idx, srv_idx) => {
            state.subs.active_sub = sub_idx;
            if let Some(sub) = state.subs.subs.get_mut(sub_idx) {
                sub.selected = srv_idx;
            }
            let _ = state.subs.save();
            if state.vpn.is_running() {
                state.connect_selected_server();
            }
        }
        HitTarget::ServerPing(sub_idx, srv_idx) => {
            state.subs.ping_one(sub_idx, srv_idx);
        }
        HitTarget::RefreshGeo => {
            state.geo.refresh();
        }
        HitTarget::DockCard => {
            if state.vpn_state.as_ref().is_ok_and(|&v| v) {
                state.disconnect_all_vpn();
                state.sync_status();
            } else {
                state.connect_selected_server();
            }
        }
        HitTarget::ModeOff => {
            state.set_zapret_mode(ZapretMode::Off);
        }
        HitTarget::ModeProxy => {
            state.connect_selected_server();
        }
        HitTarget::ModeZapret => {
            state.set_zapret_mode(ZapretMode::Zapret);
        }
        HitTarget::SettingsBackdrop | HitTarget::SetDone => {
            state.settings_open = false;
            state.dropdown_opened = false;
        }
        HitTarget::SetZapDropdown => {
            state.dropdown_opened = !state.dropdown_opened;
        }
        HitTarget::SetZapItem(idx) => {
            state.engine.selected = idx;
            state.dropdown_opened = false;
            if let Err(e) = state.engine.save() {
                state.detail_msg = e;
            }
            state.sync_status();
        }
        HitTarget::SetZapFolder => {
            state.dropdown_opened = false;
            if state.zapret_folder.is_none() {
                if state.tester.running || state.test_requested {
                    state.zapret_folder_status = Some("Сначала остановите тест Zapret".into());
                } else {
                    state.engine_check.cancel();
                    match zapret_folder::FolderChange::choose() {
                        Ok(change) => {
                            state.zapret_folder = Some(change);
                            state.zapret_folder_status = Some("Выберите новую папку Zapret…".into());
                        }
                        Err(_) => {
                            state.zapret_folder_status = Some("Не удалось открыть выбор папки".into());
                        }
                    }
                }
            }
        }
        HitTarget::SetZapTest => {
            state.dropdown_opened = false;
            state.test_modal_open = true;
            state.test_scroll = 0.0;
        }
        HitTarget::SetAutoToggle => {
            state.dropdown_opened = false;
            state.engine.auto = !state.engine.auto;
            if let Err(e) = state.engine.save() {
                state.detail_msg = e;
            }
            state.sync_status();
        }
        HitTarget::SetRuToggle => {
            state.dropdown_opened = false;
            state.subs.route_ru_direct = !state.subs.route_ru_direct;
            let _ = state.subs.save();
            if state.vpn.is_running() {
                if let Some(server) = state.vpn.session.as_ref().map(|session| session.server.clone()) {
                    state.connect_server(&server);
                }
            }
        }
        HitTarget::SetStartupToggle => {
            state.dropdown_opened = false;
            let enabled = !state.startup_on;
            state.startup_error = startup::set_enabled(enabled).is_err();
            if !state.startup_error {
                state.startup_on = enabled;
            }
        }
        HitTarget::ModalName => {
            SetFocus(hwnd);
            if let Some(ref mut m) = state.modal {
                m.focus = 0;
                m.select_all = false;
            }
        }
        HitTarget::ModalUrl => {
            SetFocus(hwnd);
            if let Some(ref mut m) = state.modal {
                m.focus = 1;
                m.select_all = false;
            }
        }
        HitTarget::ModalDelete => {
            if let Some(idx) = state.modal.take().and_then(|modal| modal.edit_idx) {
                state.subs.delete_sub(idx);
                if idx < state.expanded_subs.len() {
                    state.expanded_subs.remove(idx);
                }
                state.sync_expanded();
                state.sidebar_scroll_target = 0.0;
            }
        }
        HitTarget::ModalCancel => {
            state.modal = None;
        }
        HitTarget::ModalSave => {
            if let Some(m) = state.modal.take() {
                state.subs.add_or_edit_sub(m.edit_idx, m.name, m.url);
                state.sync_expanded();
                state.sidebar_scroll_target = 0.0;
            }
        }
        HitTarget::TestRun => {
            if state.test_requested {
                state.test_requested = false;
                state.tester.status_line = "Запуск теста отменён".into();
            } else if state.tester.running {
                state.tester.cancel();
            } else {
                state.start_zapret_test();
            }
        }
        HitTarget::TestClose => {
            state.test_modal_open = false;
        }
        HitTarget::TestApply => {
            if let Some(b_idx) = state.tester.best_idx {
                if b_idx < state.engine.profiles.len() {
                    state.engine.selected = b_idx;
                    let _ = state.engine.save();
                    state.test_modal_open = false;
                    state.sync_status();
                }
            }
        }
        HitTarget::TestRow(idx) => {
            if !state.tester.running && idx < state.engine.profiles.len() {
                state.engine.selected = idx;
                let _ = state.engine.save();
                state.sync_status();
            }
        }
        HitTarget::None => {
            state.dropdown_opened = false;
        }
    }
}

fn show_main_window(hwnd: HWND) {
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
    }
}

fn confirm_tray_exit(hwnd: HWND) -> bool {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return false;
        }
        let added = AppendMenuW(menu, MF_STRING, 1, wide("Закрыть Pulse…").as_ptr());
        let mut cursor = POINT { x: 0, y: 0 };
        let mut selected = 0;
        if added != 0 && GetCursorPos(&mut cursor) != 0 {
            SetForegroundWindow(hwnd);
            selected = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                cursor.x,
                cursor.y,
                0,
                hwnd,
                ptr::null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
        }
        DestroyMenu(menu);

        selected == 1
            && MessageBoxW(
                hwnd,
                wide("Закрыть Pulse и завершить его фоновые процессы? Если включён встроенный VPN, он отключится. Работающий Zapret продолжит работу.").as_ptr(),
                wide("Закрыть Pulse").as_ptr(),
                MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_SETFOREGROUND,
            ) == IDYES
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let hidden = std::env::args().any(|a| a == "--tray");
    let title_w = wide("Pulse");
    unsafe {
        let other = FindWindowW(wide("PulseWindow").as_ptr(), title_w.as_ptr());
        if !other.is_null() {
            if !hidden {
                show_main_window(other);
            }
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    helpers::init()?;
    ui::init()?;
    let mut msg_win = ui::MessageWindow::default();
    ui::MessageWindow::builder().build(&mut msg_win)?;

    let load_icon = |bytes: &[u8]| -> Result<ui::Icon, ui::NwgError> {
        let mut ic = ui::Icon::default();
        ui::Icon::builder().source_bin(Some(bytes)).build(&mut ic)?;
        Ok(ic)
    };
    let icon_happ = load_icon(include_bytes!("../relay.ico"))?;
    let icon_zapret = load_icon(include_bytes!("../zapret.ico"))?;
    let icon_idle = load_icon(include_bytes!("../idle.ico"))?;

    let mut tray = ui::TrayNotification::default();
    ui::TrayNotification::builder()
        .parent(&msg_win)
        .icon(Some(&icon_happ))
        .tip(Some("Pulse"))
        .build(&mut tray)?;

    let engine = Engine::load();
    let auto_on = engine.auto;
    let startup_on = startup::enabled().unwrap_or(false);
    let tester = ZapretTester::new(&engine.profiles);
    let subs = SubManager::load();
    let ru_direct = subs.route_ru_direct;
    let init_expanded: Vec<bool> = (0..subs.subs.len())
        .map(|i| i == subs.active_sub)
        .collect();
    let init_mode = if engine.zapret_enabled() { 2.0 } else { 0.0 };

    let class_name = wide("PulseWindow");
    let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: icon_happ.handle as _,
        hCursor: unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) },
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: icon_happ.handle as _,
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let temp_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name.as_ptr(),
            title_w.as_ptr(),
            WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            LOGICAL_W,
            LOGICAL_H,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };
    if temp_hwnd.is_null() {
        return Err("Не удалось создать окно приложения".into());
    }

    let dpi = unsafe { GetDpiForWindow(temp_hwnd) };
    let scale = (dpi as f32 / 96.0).max(1.0);
    let phys_w = (LOGICAL_W as f32 * scale).round() as i32;
    let phys_h = (LOGICAL_H as f32 * scale).round() as i32;
    let scr_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let scr_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let pos_x = (scr_w - phys_w) / 2;
    let pos_y = (scr_h - phys_h) / 2;

    unsafe {
        SetWindowPos(
            temp_hwnd,
            ptr::null_mut(),
            pos_x,
            pos_y,
            phys_w,
            phys_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let round_pref: u32 = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            temp_hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&round_pref as *const u32).cast(),
            size_of::<u32>() as u32,
        );
        let border_col: u32 = 0x0024_2428; // subtle monochrome border
        let _ = DwmSetWindowAttribute(
            temp_hwnd,
            DWMWA_BORDER_COLOR,
            (&border_col as *const u32).cast(),
            size_of::<u32>() as u32,
        );
    }

    let canvas = Canvas::new(LOGICAL_W, LOGICAL_H, scale, SIDEBAR_W);

    let pacer = FramePacer::new();
    let pacer_thread_ref = pacer.clone();
    let hwnd_raw = temp_hwnd as usize;
    let pacer_handle = std::thread::spawn(move || {
        let frame_step = Duration::from_nanos(16_666_667);
        let mut period_on = false;
        loop {
            let mut active = pacer_thread_ref.active.lock().unwrap();
            while !*active && !pacer_thread_ref.stop.load(Ordering::Acquire) {
                if period_on {
                    unsafe { timeEndPeriod(1) };
                    period_on = false;
                }
                active = pacer_thread_ref.cv.wait(active).unwrap();
            }
            if pacer_thread_ref.stop.load(Ordering::Acquire) {
                if period_on {
                    unsafe { timeEndPeriod(1) };
                }
                break;
            }
            drop(active);

            if !period_on {
                unsafe { timeBeginPeriod(1) };
                period_on = true;
            }

            let mut next_tick = Instant::now() + frame_step;
            while *pacer_thread_ref.active.lock().unwrap()
                && !pacer_thread_ref.stop.load(Ordering::Acquire)
            {
                let now = Instant::now();
                if now < next_tick {
                    let rem = next_tick - now;
                    if rem > Duration::from_millis(2) {
                        std::thread::sleep(rem - Duration::from_millis(1));
                    }
                    while Instant::now() < next_tick {
                        std::hint::spin_loop();
                    }
                }
                next_tick += frame_step;
                let now_after = Instant::now();
                if now_after.saturating_duration_since(next_tick) > frame_step {
                    next_tick = now_after + frame_step;
                }
                if !pacer_thread_ref.queued.swap(true, Ordering::AcqRel) {
                    unsafe {
                        PostMessageW(hwnd_raw as HWND, WM_APP_FRAME, 0, 0);
                    }
                }
            }
        }
    });

    let tray_handle = tray.handle;
    let state = Rc::new(RefCell::new(AppState {
        hwnd: temp_hwnd,
        canvas,
        engine,
        engine_check: EngineCheck::default(),
        geo: geo::Panel::new(),
        subs,
        vpn: VpnCore::new(),
        tester,
        settings_open: false,
        startup_on,
        startup_error: false,
        zapret_folder: None,
        zapret_folder_status: None,
        update: updater::UpdateCheck::new(),
        settings_background: Vec::new(),
        pending_button: None,
        test_modal_open: false,
        test_requested: false,
        test_scroll: 0.0,
        vpn_state: Ok(false),
        zap_status: Ok("Проверка…".into()),
        detail_msg: String::new(),
        tray,
        icon_happ,
        icon_zapret,
        icon_idle,
        last_tip: String::new(),
        stars: build_stars(),
        anim: HoverAnim::new(init_mode, auto_on, ru_direct, startup_on),
        hover: HitTarget::None,
        dropdown_opened: false,
        dropdown_scroll: 0.0,
        expanded_subs: init_expanded,
        sidebar_scroll: 0.0,
        sidebar_scroll_target: 0.0,
        modal: None,
        mouse_tracking: false,
        drag: DragState {
            active: false,
            start_cursor: POINT { x: 0, y: 0 },
            start_win_x: 0,
            start_win_y: 0,
        },
        start_time: Instant::now(),
        last_frame: Instant::now(),
        anim_running: false,
        pacer: pacer.clone(),
        accent_color: Color::rgb(148, 154, 166),
        flag_cache: HashMap::new(),
    }));

    unsafe {
        SetWindowLongPtrW(temp_hwnd, GWLP_USERDATA, Rc::as_ptr(&state) as isize);
        SetTimer(temp_hwnd, TIMER_ENGINE, 2500, None);
    }
    state.borrow_mut().sync_status();

    let notice = ui::Notice::create(&msg_win)?;
    let sender = Box::new(notice.sender());
    let mut subscription = ptr::null_mut();
    unsafe {
        NotifyIpInterfaceChange(
            0,
            Some(network_event),
            (&*sender as *const ui::NoticeSender).cast(),
            0,
            &mut subscription,
        );
    }

    let state_events = state.clone();
    let handler = ui::full_bind_event_handler(&msg_win.handle, move |event, _, handle| {
        use ui::Event::*;
        match event {
            OnMousePress(ui::MousePressEvent::MousePressLeftUp) if handle == tray_handle => {
                show_main_window(temp_hwnd);
                if let Ok(mut s) = state_events.try_borrow_mut() {
                    s.sync_status();
                    s.update_anim_timer();
                    unsafe { InvalidateRect(temp_hwnd, ptr::null(), 0) };
                }
            }
            OnContextMenu if handle == tray_handle => {
                if confirm_tray_exit(temp_hwnd) {
                    state_events.borrow_mut().tester.finish_for_exit();
                    unsafe { PostQuitMessage(0) };
                }
            }
            OnNotice => {
                if let Ok(mut s) = state_events.try_borrow_mut() {
                    s.sync_status();
                    unsafe { InvalidateRect(temp_hwnd, ptr::null(), 0) };
                }
            }
            _ => {}
        }
    });

    if !hidden {
        show_main_window(temp_hwnd);
        state.borrow_mut().update_anim_timer();
    }

    updater::acknowledge_startup();

    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    {
        let mut state = state.borrow_mut();
        state.engine_check.cancel();
        state.tester.finish_for_exit();
    }
    pacer.stop.store(true, Ordering::Release);
    pacer.set_active(false);
    pacer.cv.notify_one();
    let _ = pacer_handle.join();

    state.borrow_mut().vpn.stop();
    helpers::shutdown();

    if !subscription.is_null() {
        unsafe {
            CancelMibChangeNotify2(subscription);
        }
    }
    unsafe {
        KillTimer(temp_hwnd, TIMER_ENGINE);
        SetWindowLongPtrW(temp_hwnd, GWLP_USERDATA, 0);
        DestroyWindow(temp_hwnd);
    }
    ui::unbind_event_handler(&handler);
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "--apply-update") {
        if let [_, _, tag, parent] = args.as_slice() {
            if let (Some(tag), Some(parent)) = (tag.to_str(), parent.to_str()) {
                let _ = updater::apply(tag, parent);
            }
        }
        return;
    }
    if let Err(e) = run() {
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                wide(&e.to_string()).as_ptr(),
                wide("Pulse").as_ptr(),
                MB_ICONERROR,
            );
        }
    }
}
