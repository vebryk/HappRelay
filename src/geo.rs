use native_windows_gui as ui;
use std::{
    mem::size_of,
    net::IpAddr,
    os::windows::process::CommandExt,
    ptr,
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP,
};

struct Location {
    country: String,
    city: String,
    ip: IpAddr,
    code: String,
}

#[derive(Clone)]
pub struct FlagPixels {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

fn lookup(proxy_port: Option<u16>) -> Option<Location> {
    let curl = std::path::PathBuf::from(std::env::var_os("SystemRoot")?).join("System32/curl.exe");
    let mut cmd = Command::new(curl);
    cmd.args([
        "--disable",
        "--fail",
        "--silent",
        "--max-time",
        "8",
        "-H",
        "Cache-Control: no-cache",
    ]);
    if let Some(p) = proxy_port {
        cmd.args(["--proxy", &format!("http://127.0.0.1:{p}")]);
    }
    cmd.arg("https://ipwho.is/?lang=ru&fields=success,country,country_code,city,ip")
        .creation_flags(0x08000000);
    let result = crate::helpers::output(&mut cmd).ok()?;
    if !result.status.success() {
        return None;
    }
    let json: serde_json::Value = serde_json::from_slice(&result.stdout).ok()?;
    if json["success"] != true {
        return None;
    }
    let raw_city = json["city"].as_str().unwrap_or("");
    let city = clean_city(raw_city);
    Some(Location {
        country: json["country"].as_str()?.into(),
        city,
        code: json["country_code"].as_str()?.into(),
        ip: json["ip"].as_str()?.parse().ok()?,
    })
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let p_chars: Vec<char> = prefix.chars().collect();
    let mut s_iter = s.char_indices();
    for pc in p_chars {
        let (_, sc) = s_iter.next()?;
        if sc.to_lowercase().to_string() != pc.to_lowercase().to_string() {
            return None;
        }
    }
    let next_idx = s_iter.next().map(|(i, _)| i).unwrap_or(s.len());
    Some(&s[next_idx..])
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let s_chars: Vec<(usize, char)> = s.char_indices().collect();
    let p_chars: Vec<char> = suffix.chars().collect();
    if s_chars.len() < p_chars.len() {
        return None;
    }
    let start = s_chars.len() - p_chars.len();
    for (i, pc) in p_chars.iter().enumerate() {
        if s_chars[start + i].1.to_lowercase().to_string() != pc.to_lowercase().to_string() {
            return None;
        }
    }
    Some(&s[..s_chars[start].0])
}

fn clean_city(raw: &str) -> String {
    let mut s = raw
        .split('(')
        .next()
        .unwrap_or("")
        .split(',')
        .next()
        .unwrap_or("")
        .trim();

    fn trim_q(val: &str) -> &str {
        val.trim_matches(|c: char| {
            c == '"' || c == '\'' || c == '«' || c == '»' || c == '„' || c == '“' || c.is_whitespace()
        })
    }
    s = trim_q(s);

    let prefixes = [
        "муниципальное образование город ",
        "муниципальное образование г. ",
        "муниципальное образование ",
        "городской округ город ",
        "городской округ г. ",
        "городской округ ",
        "муниципальный округ ",
        "муниципальный район ",
        "административный округ ",
        "городское поселение ",
        "сельское поселение ",
        "город федерального значения ",
        "федеральный город ",
        "столичный город ",
        "столичный округ ",
        "поселок городского типа ",
        "посёлок городского типа ",
        "city of ",
        "municipality of ",
        "город ",
        "г. ",
        "г.",
    ];
    loop {
        let mut changed = false;
        s = trim_q(s);
        for p in prefixes {
            if let Some(rest) = strip_prefix_ci(s, p) {
                s = trim_q(rest);
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }

    let suffixes = [
        " муниципальное образование",
        " городской округ",
        " муниципальный округ",
        " муниципальный район",
        " административный округ",
        " городское поселение",
        " район",
        " округ",
        " уезд",
        " municipality",
        " city",
    ];
    loop {
        let mut changed = false;
        s = trim_q(s);
        for suf in suffixes {
            if let Some(rest) = strip_suffix_ci(s, suf) {
                s = trim_q(rest);
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }

    let s = trim_q(s);
    if s.is_empty() {
        "Город не определён".into()
    } else {
        format!("г. {s}")
    }
}

// Asset records contain an ISO country code, a byte count and the original FlagCDN PNG.
fn flag_bytes(code: &str) -> Option<&'static [u8]> {
    let mut bytes = include_bytes!("../flags.bin").as_slice();
    while bytes.len() >= 6 {
        let size = u32::from_le_bytes(bytes[2..6].try_into().ok()?) as usize;
        let png = bytes.get(6..6 + size)?;
        if &bytes[..2] == code.as_bytes() {
            return Some(png);
        }
        bytes = &bytes[6 + size..];
    }
    None
}

pub fn decode_flag(code: &str) -> Option<FlagPixels> {
    let png = flag_bytes(code)?;
    let bitmap = ui::Bitmap::from_bin(png).ok()?;
    let raw_handle = bitmap.handle as HBITMAP;
    unsafe {
        let mut bmp: BITMAP = std::mem::zeroed();
        if GetObjectW(raw_handle as _, size_of::<BITMAP>() as i32, (&mut bmp as *mut BITMAP).cast()) == 0 {
            return None;
        }
        let w = bmp.bmWidth;
        let h = bmp.bmHeight.abs();
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut pixels = vec![0u32; (w * h) as usize];
        let hdc = CreateCompatibleDC(ptr::null_mut());
        if hdc.is_null() {
            return None;
        }
        let copied = GetDIBits(
            hdc,
            raw_handle,
            0,
            h as u32,
            pixels.as_mut_ptr().cast(),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        DeleteDC(hdc);
        if copied == 0 {
            return None;
        }
        if pixels.iter().all(|&p| (p >> 24) == 0) {
            for p in &mut pixels {
                *p |= 0xFF00_0000;
            }
        }
        Some(FlagPixels {
            width: w as usize,
            height: h as usize,
            pixels,
        })
    }
}

pub struct Panel {
    pub country: String,
    pub city: String,
    pub ip: String,
    pub stamp: String,
    pub flag: Option<FlagPixels>,
    pub current_country: Option<String>,
    pending: Option<(u64, Receiver<Option<Location>>)>,
    generation: u64,
    visible: bool,
    vpn: Option<bool>,
    proxy_port: Option<u16>,
    next: Instant,
    checked: String,
    route_lookup: bool,
}

impl Panel {
    pub fn new() -> Self {
        Self {
            country: "Определяем страну…".into(),
            city: String::new(),
            ip: String::new(),
            stamp: "Подготовка к проверке…".into(),
            flag: None,
            current_country: None,
            pending: None,
            generation: 0,
            visible: false,
            vpn: None,
            proxy_port: None,
            next: Instant::now(),
            checked: String::new(),
            route_lookup: true,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.pending.is_some()
    }

    fn clear(&mut self, text: &str) {
        self.country = text.into();
        self.city.clear();
        self.ip.clear();
        self.flag = None;
    }

    pub fn refresh(&mut self) {
        self.stamp = "Обновляем IP…".into();
        if self.pending.is_none() {
            self.next = Instant::now();
        }
        self.tick(true, self.vpn, self.proxy_port);
    }

    pub fn tick(&mut self, visible: bool, vpn: Option<bool>, proxy_port: Option<u16>) {
        let now = Instant::now();
        if (visible && !self.visible) || self.vpn != vpn || self.proxy_port != proxy_port {
            if self.vpn != vpn || self.proxy_port != proxy_port {
                self.route_lookup = true;
                self.current_country = None;
            }
            self.visible = visible;
            self.vpn = vpn;
            self.proxy_port = proxy_port;
            self.generation += 1;
            self.next = now;
            if visible {
                self.stamp = "Проверяем IP…".into();
            }
        }
        self.visible = visible;
        if let Some((generation, rx)) = &self.pending {
            let result = match rx.try_recv() {
                Ok(r) => r,
                Err(TryRecvError::Empty) => return,
                Err(_) => None,
            };
            if *generation == self.generation {
                if let Some(loc) = result {
                    let mut time = unsafe { std::mem::zeroed() };
                    unsafe {
                        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut time)
                    };
                    self.checked = format!("Проверено в {:02}:{:02}", time.wHour, time.wMinute);
                    self.stamp = self.checked.clone();
                    self.current_country = Some(loc.country.clone());
                    self.country = loc.country;
                    self.city = loc.city;
                    self.ip = format!("IP  {}", loc.ip);
                    self.flag = decode_flag(&loc.code);
                } else {
                    self.current_country = None;
                    if self.checked.is_empty() {
                        self.clear("IP недоступен");
                        self.stamp = "Нет успешных проверок".into();
                    } else {
                        self.stamp = format!("{} · не удалось обновить", self.checked);
                    }
                }
            }
            self.pending = None;
        }
        if (visible || self.route_lookup) && now >= self.next {
            self.route_lookup = false;
            self.next = now + Duration::from_secs(60);
            let (tx, rx) = mpsc::channel();
            self.pending = Some((self.generation, rx));
            let p = self.proxy_port;
            std::thread::spawn(move || {
                let _ = tx.send(lookup(p));
            });
        }
    }
}
