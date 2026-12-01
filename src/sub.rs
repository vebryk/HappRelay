use crate::{
    engine::wide,
    vpn::{build_outbound, build_singbox_outbound, is_singbox_uri},
};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    ptr,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
};

#[derive(Clone, Debug)]
pub struct ServerNode {
    pub name: String,
    pub country_code: Option<String>,
    pub proto: String,
    pub host: String,
    pub port: u16,
    pub raw_uri: String,
    pub ping_ms: Option<i32>, // None = untested, Some(-2) = checking, Some(-1) = timeout, Some(>=0) = ms
}

impl ServerNode {
    pub fn is_auto_selection(&self) -> bool {
        self.name
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| matches!(word.to_lowercase().as_str(), "авто" | "автовыбор" | "auto" | "autoselect"))
    }
}

#[derive(Clone, Debug)]
pub struct Subscription {
    pub name: String,
    pub url: String,
    pub servers: Vec<ServerNode>,
    pub selected: usize,
    pub updated_at: String,
}

pub enum SubEvent {
    Fetched {
        sub_idx: usize,
        result: Result<Vec<ServerNode>, String>,
    },
    PingResult {
        sub_idx: Option<usize>,
        raw_uri: String,
        ms: i32,
    },
    PingDone(HashSet<String>),
}

pub struct SubManager {
    pub subs: Vec<Subscription>,
    pub active_sub: usize,
    pub route_ru_direct: bool,
    pub fetching: bool,
    pub pinging: bool,
    pub status_msg: String,
    path: PathBuf,
    tx: mpsc::Sender<SubEvent>,
    rx: Receiver<SubEvent>,
}

impl SubManager {
    pub fn load() -> Self {
        let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
            .join("Pulse")
            .join("subs.json");
        let (tx, rx) = mpsc::channel();
        let mut mgr = Self {
            subs: Vec::new(),
            active_sub: 0,
            route_ru_direct: true,
            fetching: false,
            pinging: false,
            status_msg: String::new(),
            path,
            tx,
            rx,
        };
        if let Ok(raw) = fs::read_to_string(&mgr.path) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                mgr.active_sub = v["active_sub"].as_u64().unwrap_or(0) as usize;
                mgr.route_ru_direct = v["route_ru_direct"].as_bool().unwrap_or(true);
                if let Some(arr) = v["subs"].as_array() {
                    for s in arr {
                        let mut servers = Vec::new();
                        if let Some(s_arr) = s["servers"].as_array() {
                            for n in s_arr {
                                let raw_uri = n["raw_uri"].as_str().unwrap_or("").to_string();
                                if let Some(mut node) = parse_uri(&raw_uri) {
                                    if let Some(p) = n["ping_ms"].as_i64() {
                                        if p >= -1 {
                                            node.ping_ms = Some(p as i32);
                                        }
                                    }
                                    servers.push(node);
                                }
                            }
                        }
                        let selected = s["selected"].as_u64().unwrap_or(0) as usize;
                        let mut sub_obj = Subscription {
                            name: s["name"].as_str().unwrap_or("Подписка").to_string(),
                            url: s["url"].as_str().unwrap_or("").to_string(),
                            selected: if servers.is_empty() {
                                0
                            } else {
                                selected.min(servers.len() - 1)
                            },
                            servers,
                            updated_at: s["updated_at"].as_str().unwrap_or("").to_string(),
                        };
                        sort_servers_by_ping(&mut sub_obj);
                        mgr.subs.push(sub_obj);
                    }
                }
                if !mgr.subs.is_empty() {
                    mgr.active_sub = mgr.active_sub.min(mgr.subs.len() - 1);
                } else {
                    mgr.active_sub = 0;
                }
            }
        }
        mgr
    }

    pub fn save(&self) -> Result<(), String> {
        let arr: Vec<Value> = self
            .subs
            .iter()
            .map(|s| {
                let srv_arr: Vec<Value> = s
                    .servers
                    .iter()
                    .map(|n| {
                        json!({
                            "raw_uri": n.raw_uri,
                            "ping_ms": n.ping_ms.filter(|&p| p >= -1),
                        })
                    })
                    .collect();
                json!({
                    "name": s.name,
                    "url": s.url,
                    "selected": s.selected,
                    "updated_at": s.updated_at,
                    "servers": srv_arr,
                })
            })
            .collect();
        let root = json!({
            "active_sub": self.active_sub,
            "route_ru_direct": self.route_ru_direct,
            "subs": arr,
        });
        (move || -> std::io::Result<()> {
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent)?;
            }
            let tmp = self.path.with_extension("tmp");
            fs::write(&tmp, serde_json::to_string_pretty(&root).unwrap_or_default())?;
            fs::rename(tmp, &self.path)
        })()
        .map_err(|e| e.to_string())
    }

    pub fn current_sub(&self) -> Option<&Subscription> {
        self.subs.get(self.active_sub)
    }

    pub fn current_server(&self) -> Option<&ServerNode> {
        let sub = self.subs.get(self.active_sub)?;
        sub.servers.get(sub.selected)
    }

    pub fn add_or_edit_sub(&mut self, edit_idx: Option<usize>, name: String, url: String) {
        let clean_name = if name.trim().is_empty() {
            format!("Подписка {}", self.subs.len() + 1)
        } else {
            name.trim().to_string()
        };
        let clean_url = url.trim().to_string();
        let idx = if let Some(i) = edit_idx.filter(|&i| i < self.subs.len()) {
            self.subs[i].name = clean_name;
            self.subs[i].url = clean_url;
            i
        } else {
            self.subs.push(Subscription {
                name: clean_name,
                url: clean_url,
                servers: Vec::new(),
                selected: 0,
                updated_at: String::new(),
            });
            self.subs.len() - 1
        };
        let _ = self.save();
        self.refresh_sub(idx);
    }

    pub fn delete_sub(&mut self, idx: usize) {
        if idx < self.subs.len() {
            self.subs.remove(idx);
            if idx < self.active_sub {
                self.active_sub -= 1;
            }
            self.active_sub = self.active_sub.min(self.subs.len().saturating_sub(1));
            let _ = self.save();
        }
    }

    pub fn refresh_active_sub(&mut self) {
        self.refresh_sub(self.active_sub);
    }

    fn refresh_sub(&mut self, sub_idx: usize) {
        let Some(sub) = self.subs.get(sub_idx) else {
            return;
        };
        let url = sub.url.clone();
        if url.is_empty() {
            self.status_msg = "Укажите ссылку подписки".into();
            return;
        }
        self.fetching = true;
        self.status_msg = "Загрузка подписки…".into();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = fetch_and_parse(&url);
            let _ = tx.send(SubEvent::Fetched {
                sub_idx,
                result: res,
            });
        });
    }

    pub fn ping_all(&mut self) {
        if self.pinging {
            return;
        }
        let jobs = collect_ping_jobs(&mut self.subs);
        if jobs.is_empty() {
            return;
        }
        self.pinging = true;
        let server_count: usize = self.subs.iter().map(|sub| sub.servers.len()).sum();
        self.status_msg = format!("Проверка всех серверов ({server_count})…");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            // Each batch opens one local port and starts one probe thread per server.
            for batch in jobs.chunks(32) {
                run_proxy_ping_batch(batch, None, &tx);
            }
            let _ = tx.send(SubEvent::PingDone(jobs.into_iter().collect()));
        });
    }

    pub fn ping_one(&mut self, sub_idx: usize, srv_idx: usize) {
        if self.pinging {
            return;
        }
        let Some(sub) = self.subs.get_mut(sub_idx) else {
            return;
        };
        let Some(srv) = sub.servers.get_mut(srv_idx) else {
            return;
        };
        srv.ping_ms = Some(-2);
        let raw_uri = srv.raw_uri.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            run_proxy_ping_batch(&[raw_uri], Some(sub_idx), &tx);
        });
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(SubEvent::Fetched { sub_idx, result }) => {
                    self.fetching = false;
                    changed = true;
                    match result {
                        Ok(nodes) => {
                            if let Some(sub) = self.subs.get_mut(sub_idx) {
                                let prev_uri = sub
                                    .servers
                                    .get(sub.selected)
                                    .map(|s| s.raw_uri.clone());
                                sub.servers = nodes;
                                sub.selected = prev_uri
                                    .and_then(|u| sub.servers.iter().position(|s| s.raw_uri == u))
                                    .unwrap_or(0);
                                let mut time = unsafe { std::mem::zeroed() };
                                unsafe {
                                    windows_sys::Win32::System::SystemInformation::GetLocalTime(
                                        &mut time,
                                    )
                                };
                                sub.updated_at =
                                    format!("{:02}:{:02}", time.wHour, time.wMinute);
                                self.status_msg =
                                    format!("Загружено серверов: {}", sub.servers.len());
                            }
                            let _ = self.save();
                        }
                        Err(e) => {
                            self.status_msg = e;
                        }
                    }
                }
                Ok(SubEvent::PingResult {
                    sub_idx,
                    raw_uri,
                    ms,
                }) => {
                    if self.pinging && sub_idx.is_some() {
                        continue;
                    }
                    if apply_ping_result(&mut self.subs, sub_idx, &raw_uri, ms) {
                        changed = true;
                        if !self.pinging {
                            let _ = self.save();
                        }
                    }
                }
                Ok(SubEvent::PingDone(tested)) => {
                    self.pinging = false;
                    changed = true;
                    let (online, total) = finish_ping_batch(&mut self.subs, &tested);
                    self.status_msg = format!("Пинг завершён · доступно {online}/{total}");
                    let _ = self.save();
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        changed
    }
}

fn collect_ping_jobs(subs: &mut [Subscription]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut jobs = Vec::new();
    for server in subs.iter_mut().flat_map(|sub| &mut sub.servers) {
        server.ping_ms = Some(-2);
        if seen.insert(server.raw_uri.clone()) {
            jobs.push(server.raw_uri.clone());
        }
    }
    jobs
}

fn apply_ping_result(
    subs: &mut [Subscription],
    sub_idx: Option<usize>,
    raw_uri: &str,
    ms: i32,
) -> bool {
    let mut changed = false;
    for (index, sub) in subs.iter_mut().enumerate() {
        if sub_idx.is_some_and(|target| target != index) {
            continue;
        }
        let mut matched = false;
        for server in &mut sub.servers {
            if server.raw_uri == raw_uri {
                server.ping_ms = Some(ms);
                matched = true;
            }
        }
        if matched {
            sort_servers_by_ping(sub);
            changed = true;
        }
    }
    changed
}

fn finish_ping_batch(subs: &mut [Subscription], tested: &HashSet<String>) -> (usize, usize) {
    let mut online = 0;
    let mut total = 0;
    for sub in subs {
        for server in &mut sub.servers {
            if tested.contains(&server.raw_uri) {
                total += 1;
                if server.ping_ms.is_some_and(|ms| ms >= 0) {
                    online += 1;
                } else {
                    server.ping_ms = Some(-1);
                }
            }
        }
        sort_servers_by_ping(sub);
    }
    (online, total)
}

fn sort_servers_by_ping(sub: &mut Subscription) {
    if sub.servers.len() <= 1 {
        return;
    }
    let selected_uri = sub.servers.get(sub.selected).map(|s| s.raw_uri.clone());
    sub.servers.sort_by_key(|s| match s.ping_ms {
        Some(ms) if ms >= 0 => (0u8, ms),
        None | Some(-2) => (1u8, i32::MAX),
        _ => (2u8, i32::MAX),
    });
    if let Some(uri) = selected_uri {
        if let Some(pos) = sub.servers.iter().position(|s| s.raw_uri == uri) {
            sub.selected = pos;
        }
    }
}

fn alloc_free_ports(count: usize) -> Vec<u16> {
    let mut listeners = Vec::with_capacity(count);
    let mut ports = Vec::with_capacity(count);
    for _ in 0..count {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", 0)) {
            if let Ok(addr) = l.local_addr() {
                ports.push(addr.port());
                listeners.push(l);
            }
        }
    }
    drop(listeners);
    ports
}

fn proxy_http_get_ping(local_port: u16) -> i32 {
    let addr: std::net::SocketAddr = ([127, 0, 0, 1], local_port).into();
    let start = Instant::now();
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(1200)) else {
        return -1;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(4500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let req = b"GET http://www.gstatic.com/generate_204 HTTP/1.1\r\nHost: www.gstatic.com\r\nUser-Agent: Mozilla/5.0\r\nConnection: close\r\n\r\n";
    if stream.write_all(req).is_err() {
        return -1;
    }
    let mut buf = [0u8; 64];
    match stream.read(&mut buf) {
        Ok(n) if n >= 12 => {
            let head = String::from_utf8_lossy(&buf[..n]);
            if head.starts_with("HTTP/1.")
                && (head.contains(" 204")
                    || head.contains(" 200")
                    || head.contains(" 301")
                    || head.contains(" 302"))
            {
                start.elapsed().as_millis().max(1) as i32
            } else {
                -1
            }
        }
        _ => -1,
    }
}

fn wait_port_ready(child: &mut Child, port: u16) -> bool {
    let addr: std::net::SocketAddr = ([127, 0, 0, 1], port).into();
    for _ in 0..30 {
        if let Ok(Some(_)) = child.try_wait() {
            return false;
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(40)).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    false
}

fn run_proxy_ping_batch(
    uris: &[String],
    sub_idx: Option<usize>,
    tx: &mpsc::Sender<SubEvent>,
) {
    let mut xray_items = Vec::new();
    let mut sb_items = Vec::new();
    for uri in uris {
        if is_singbox_uri(uri) {
            sb_items.push(uri.clone());
        } else {
            xray_items.push(uri.clone());
        }
    }

    if !xray_items.is_empty() {
        ping_xray_group(&xray_items, sub_idx, tx, true);
    }
    if !sb_items.is_empty() {
        ping_singbox_group(&sb_items, sub_idx, tx, true);
    }
}

fn ping_xray_group(
    uris: &[String],
    sub_idx: Option<usize>,
    tx: &mpsc::Sender<SubEvent>,
    allow_fallback: bool,
) {
    let Some(xray_exe) = crate::happ_paths::find_core("core/xray.exe") else {
        for u in uris {
            let _ = tx.send(SubEvent::PingResult {
                sub_idx,
                raw_uri: u.clone(),
                ms: -1,
            });
        }
        return;
    };
    let xray_dir = xray_exe.parent().unwrap();

    let mut valid: Vec<(String, Value)> = Vec::new();
    for u in uris {
        match build_outbound(u) {
            Ok(ob) => valid.push((u.clone(), ob)),
            Err(_) => {
                let _ = tx.send(SubEvent::PingResult {
                    sub_idx,
                    raw_uri: u.clone(),
                    ms: -1,
                });
            }
        }
    }
    if valid.is_empty() {
        return;
    }

    let ports = alloc_free_ports(valid.len());
    if ports.len() != valid.len() {
        for (u, _) in valid {
            let _ = tx.send(SubEvent::PingResult {
                sub_idx,
                raw_uri: u,
                ms: -1,
            });
        }
        return;
    }

    let mut inbounds = Vec::with_capacity(valid.len());
    let mut outbounds = Vec::with_capacity(valid.len());
    let mut rules = Vec::with_capacity(valid.len());

    for (i, ((_, mut ob), &port)) in valid.iter().cloned().zip(ports.iter()).enumerate() {
        let in_tag = format!("in_{i}");
        let out_tag = format!("out_{i}");
        ob["tag"] = json!(out_tag);
        inbounds.push(json!({
            "tag": in_tag,
            "listen": "127.0.0.1",
            "port": port,
            "protocol": "http",
            "settings": {}
        }));
        outbounds.push(ob);
        rules.push(json!({
            "type": "field",
            "inboundTag": [in_tag],
            "outboundTag": out_tag
        }));
    }

    let cfg = json!({
        "log": { "loglevel": "none" },
        "inbounds": inbounds,
        "outbounds": outbounds,
        "routing": { "rules": rules }
    });

    let cfg_path = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("Pulse")
        .join(format!("ping_xray_{}.json", ports[0]));
    if let Some(p) = cfg_path.parent() {
        let _ = fs::create_dir_all(p);
    }
    if fs::write(&cfg_path, serde_json::to_string(&cfg).unwrap_or_default()).is_err() {
        return;
    }

    let mut command = Command::new(&xray_exe);
    command
        .args(["run", "-c", &cfg_path.to_string_lossy()])
        .current_dir(&xray_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000);
    let child = crate::helpers::spawn(&mut command);

    let Ok(mut child) = child else {
        let _ = fs::remove_file(&cfg_path);
        return;
    };

    if !wait_port_ready(&mut child, ports[0]) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_file(&cfg_path);
        if allow_fallback && uris.len() > 1 {
            for u in uris {
                ping_xray_group(std::slice::from_ref(u), sub_idx, tx, false);
            }
        } else {
            for (u, _) in valid {
                let _ = tx.send(SubEvent::PingResult {
                    sub_idx,
                    raw_uri: u,
                    ms: -1,
                });
            }
        }
        return;
    }

    let mut handles = Vec::with_capacity(valid.len());
    for ((u, _), &port) in valid.into_iter().zip(ports.iter()) {
        let tx_c = tx.clone();
        handles.push(std::thread::spawn(move || {
            let ms = proxy_http_get_ping(port);
            let _ = tx_c.send(SubEvent::PingResult {
                sub_idx,
                raw_uri: u,
                ms,
            });
        }));
    }
    for h in handles {
        let _ = h.join();
    }

    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_file(&cfg_path);
}

fn ping_singbox_group(
    uris: &[String],
    sub_idx: Option<usize>,
    tx: &mpsc::Sender<SubEvent>,
    allow_fallback: bool,
) {
    let Some(sb_exe) = crate::happ_paths::find_core("tun/sing-box.exe") else {
        for u in uris {
            let _ = tx.send(SubEvent::PingResult {
                sub_idx,
                raw_uri: u.clone(),
                ms: -1,
            });
        }
        return;
    };
    let sb_dir = sb_exe.parent().unwrap();

    let mut valid: Vec<(String, Value)> = Vec::new();
    for u in uris {
        match build_singbox_outbound(u) {
            Ok(ob) => valid.push((u.clone(), ob)),
            Err(_) => {
                let _ = tx.send(SubEvent::PingResult {
                    sub_idx,
                    raw_uri: u.clone(),
                    ms: -1,
                });
            }
        }
    }
    if valid.is_empty() {
        return;
    }

    let ports = alloc_free_ports(valid.len());
    if ports.len() != valid.len() {
        return;
    }

    let mut inbounds = Vec::with_capacity(valid.len());
    let mut outbounds = Vec::with_capacity(valid.len());
    let mut rules = Vec::with_capacity(valid.len());

    for (i, ((_, mut ob), &port)) in valid.iter().cloned().zip(ports.iter()).enumerate() {
        let in_tag = format!("in_{i}");
        let out_tag = format!("out_{i}");
        ob["tag"] = json!(out_tag);
        inbounds.push(json!({
            "type": "mixed",
            "tag": in_tag,
            "listen": "127.0.0.1",
            "listen_port": port
        }));
        outbounds.push(ob);
        rules.push(json!({
            "inbound": [in_tag],
            "outbound": out_tag
        }));
    }

    let cfg = json!({
        "log": { "level": "disabled" },
        "inbounds": inbounds,
        "outbounds": outbounds,
        "route": { "rules": rules }
    });

    let cfg_path = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("Pulse")
        .join(format!("ping_sb_{}.json", ports[0]));
    if fs::write(&cfg_path, serde_json::to_string(&cfg).unwrap_or_default()).is_err() {
        return;
    }

    let mut command = Command::new(&sb_exe);
    command
        .args(["run", "-c", &cfg_path.to_string_lossy()])
        .current_dir(&sb_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000);
    let child = crate::helpers::spawn(&mut command);

    let Ok(mut child) = child else {
        let _ = fs::remove_file(&cfg_path);
        return;
    };

    if !wait_port_ready(&mut child, ports[0]) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_file(&cfg_path);
        if allow_fallback && valid.len() > 1 {
            for (uri, _) in valid {
                ping_singbox_group(&[uri], sub_idx, tx, false);
            }
            return;
        }
        for (u, _) in valid {
            let _ = tx.send(SubEvent::PingResult {
                sub_idx,
                raw_uri: u,
                ms: -1,
            });
        }
        return;
    }

    let mut handles = Vec::with_capacity(valid.len());
    for ((u, _), &port) in valid.into_iter().zip(ports.iter()) {
        let tx_c = tx.clone();
        handles.push(std::thread::spawn(move || {
            let ms = proxy_http_get_ping(port);
            let _ = tx_c.send(SubEvent::PingResult {
                sub_idx,
                raw_uri: u,
                ms,
            });
        }));
    }
    for h in handles {
        let _ = h.join();
    }

    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_file(&cfg_path);
}

fn get_or_create_hwid() -> String {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Pulse");
    let hwid_path = dir.join("hwid.txt");
    if let Ok(existing) = fs::read_to_string(&hwid_path) {
        let clean = existing.trim();
        if !clean.is_empty() {
            return clean.to_string();
        }
    }

    // Read stable Windows MachineGuid or generate a persistent 16-char hex ID
    let mut hwid = read_machine_guid().unwrap_or_default();
    if hwid.is_empty() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(123456789);
        hwid = format!("{:016x}", (t as u64) ^ ((std::process::id() as u64) << 32));
    }
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(&hwid_path, &hwid);
    hwid
}

fn read_machine_guid() -> Option<String> {
    let subkey = wide(r"SOFTWARE\Microsoft\Cryptography");
    unsafe {
        let mut hkey: HKEY = ptr::null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut buf = [0u16; 128];
        let mut buf_bytes = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(
            hkey,
            wide("MachineGuid").as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut buf_bytes,
        );
        RegCloseKey(hkey);
        if rc == 0 {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let guid = String::from_utf16_lossy(&buf[..len]);
            let clean: String = guid.chars().filter(|c| c.is_ascii_alphanumeric()).take(16).collect();
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

fn fetch_and_parse(input: &str) -> Result<Vec<ServerNode>, String> {
    let trimmed = input.trim();
    if trimmed.starts_with("vless://")
        || trimmed.starts_with("trojan://")
        || trimmed.starts_with("ss://")
        || trimmed.starts_with("vmess://")
        || trimmed.starts_with("hysteria2://")
        || trimmed.starts_with("hy2://")
        || trimmed.starts_with("tuic://")
        || trimmed.starts_with("wireguard://")
        || trimmed.starts_with("wg://")
        || trimmed.starts_with("socks://")
        || trimmed.starts_with("socks5://")
    {
        let nodes = parse_text_list(trimmed);
        if nodes.is_empty() {
            return Err("Не удалось распознать ссылки серверов".into());
        }
        return Ok(nodes);
    }

    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err("URL должен начинаться с http://, https:// или ссылки сервера".into());
    }

    let curl = std::path::PathBuf::from(
        std::env::var_os("SystemRoot").ok_or("SystemRoot not found")?,
    )
    .join("System32/curl.exe");
    let hwid = get_or_create_hwid();

    let try_curl = |ua: &str, with_hwid: bool, no_proxy: bool| -> Result<Vec<u8>, String> {
        let mut cmd = Command::new(&curl);
        cmd.args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--max-time",
            "15",
            "-A",
            ua,
        ]);
        if with_hwid {
            cmd.args([
                "-H",
                &format!("x-hwid: {hwid}"),
                "-H",
                "x-device-os: Windows",
                "-H",
                "x-ver-os: 10.0",
                "-H",
                "x-device-model: Windows PC",
            ]);
        }
        if no_proxy {
            cmd.args(["--noproxy", "*"]);
        }
        cmd.arg(trimmed).creation_flags(0x08000000);
        let out = crate::helpers::output(&mut cmd)
            .map_err(|e| format!("Ошибка curl: {e}"))?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if err.is_empty() {
                format!("Ошибка загрузки ({})", out.status)
            } else {
                err
            })
        }
    };

    let stdout = match try_curl("Happ/3.8.0/windows", true, false) {
        Ok(bytes) => bytes,
        Err(first_err) => {
            std::thread::sleep(Duration::from_millis(300));
            try_curl("Happ/3.8.0/windows", true, true)
                .or_else(|_| try_curl("v2rayN/6.0", false, true))
                .map_err(|_| first_err)?
        }
    };

    let body = String::from_utf8_lossy(&stdout).trim().to_string();
    if body.is_empty() {
        return Err("Подписка вернула пустой ответ".into());
    }

    let mut nodes = if body.starts_with('[') || body.starts_with('{') {
        parse_xray_json_list(&body)
    } else {
        parse_text_list(&body)
    };
    if nodes.is_empty() {
        if let Some(decoded) = decode_base64_str(&body) {
            let dec_trim = decoded.trim();
            nodes = if dec_trim.starts_with('[') || dec_trim.starts_with('{') {
                parse_xray_json_list(dec_trim)
            } else {
                parse_text_list(dec_trim)
            };
        }
    }
    if nodes.is_empty() {
        return Err("В подписке не найдено поддерживаемых серверов".into());
    }
    Ok(nodes)
}

fn parse_xray_json_list(text: &str) -> Vec<ServerNode> {
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let items: Vec<&Value> = if let Some(arr) = val.as_array() {
        arr.iter().collect()
    } else if val.is_object() {
        vec![&val]
    } else {
        return Vec::new();
    };

    let mut nodes = Vec::new();
    for item in items {
        let remarks = item["remarks"]
            .as_str()
            .or_else(|| item["name"].as_str())
            .unwrap_or("")
            .to_string();
        let Some(outbounds) = item["outbounds"].as_array() else {
            continue;
        };
        let proxy_ob = outbounds
            .iter()
            .find(|o| o["tag"].as_str() == Some("proxy"))
            .or_else(|| {
                outbounds.iter().find(|o| {
                    let p = o["protocol"].as_str().unwrap_or("");
                    !p.is_empty() && p != "freedom" && p != "blackhole" && p != "dns"
                })
            });
        let Some(ob) = proxy_ob else {
            continue;
        };
        let payload = json!({ "r": remarks, "o": ob });
        let raw_uri = format!("xrayjson:{}", serde_json::to_string(&payload).unwrap_or_default());
        if let Some(node) = parse_xray_json_uri(&raw_uri) {
            nodes.push(node);
        }
    }
    nodes
}

fn parse_xray_json_uri(uri: &str) -> Option<ServerNode> {
    let json_str = uri.strip_prefix("xrayjson:")?;
    let payload: Value = serde_json::from_str(json_str).ok()?;
    let remarks = payload["r"].as_str().unwrap_or("").to_string();
    let ob = &payload["o"];
    let protocol = ob["protocol"].as_str().unwrap_or("proxy").to_ascii_uppercase();

    let (host, port) = if let Some(vnext) = ob["settings"]["vnext"].as_array().and_then(|a| a.first()) {
        let h = vnext["address"].as_str()?.to_string();
        let p = vnext["port"].as_u64()? as u16;
        (h, p)
    } else if let Some(srv) = ob["settings"]["servers"].as_array().and_then(|a| a.first()) {
        let h = srv["address"].as_str()?.to_string();
        let p = srv["port"].as_u64()? as u16;
        (h, p)
    } else if let Some(peer) = ob["settings"]["peers"].as_array().and_then(|a| a.first()) {
        let ep = peer["endpoint"].as_str()?;
        split_host_port(ep, 51820)?
    } else {
        return None;
    };

    let ss = &ob["streamSettings"];
    let raw_net = ss["network"].as_str().unwrap_or("tcp").to_ascii_uppercase();
    let net = match raw_net.as_str() {
        "RAW" => "TCP",
        "SPLITHTTP" => "XHTTP",
        other => other,
    };
    let sec = ss["security"].as_str().unwrap_or("none").to_ascii_uppercase();
    let proto_str = if sec == "NONE" || sec.is_empty() {
        format!("{protocol} / {net}")
    } else {
        format!("{protocol} / {net} / {sec}")
    };

    Some(make_node(remarks, proto_str, host, port, uri))
}

fn parse_text_list(text: &str) -> Vec<ServerNode> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(parse_uri)
        .collect()
}

fn format_transport_sec(q: &HashMap<String, String>, default_net: &str, default_sec: &str) -> String {
    let raw_net = q
        .get("type")
        .or_else(|| q.get("net"))
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_net);
    let net = match raw_net.to_ascii_lowercase().as_str() {
        "raw" | "tcp" => "TCP",
        "ws" | "websocket" => "WS",
        "grpc" => "GRPC",
        "xhttp" | "splithttp" => "XHTTP",
        "httpupgrade" => "HTTPUPGRADE",
        "h2" | "http" => "H2",
        "kcp" | "mkcp" => "KCP",
        "quic" => "QUIC",
        other => {
            return format_upper_chain(other, q.get("security").map(String::as_str).unwrap_or(default_sec));
        }
    };
    let sec = q
        .get("security")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_sec);
    format_upper_chain(net, sec)
}

fn format_upper_chain(net: &str, sec: &str) -> String {
    let net_u = net.to_ascii_uppercase();
    let sec_u = sec.to_ascii_uppercase();
    if sec_u == "NONE" || sec_u.is_empty() {
        net_u
    } else {
        format!("{net_u} / {sec_u}")
    }
}

fn extract_country_and_clean(raw: &str) -> (Option<String>, String) {
    let mut code: Option<String> = None;
    let mut cleaned = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;

    // 1. Strip Regional Indicator emoji flags (U+1F1E6..=U+1F1FF) anywhere in the name and capture ISO code
    while i < chars.len() {
        let c = chars[i];
        if ('\u{1F1E6}'..='\u{1F1FF}').contains(&c) {
            if i + 1 < chars.len() && ('\u{1F1E6}'..='\u{1F1FF}').contains(&chars[i + 1]) {
                if code.is_none() {
                    let c1 = (b'A' + (c as u32 - 0x1F1E6) as u8) as char;
                    let c2 = (b'A' + (chars[i + 1] as u32 - 0x1F1E6) as u8) as char;
                    code = Some(format!("{c1}{c2}"));
                }
                i += 2;
                continue;
            }
        }
        cleaned.push(c);
        i += 1;
    }

    let mut name = cleaned.trim().to_string();

    // 2. Strip leading ASCII country code if present like "[NL] ..." or "NL | ..." or "NL ..." when followed by another word
    if name.len() >= 3 {
        let b = name.as_bytes();
        if b[0].is_ascii_uppercase() && b[1].is_ascii_uppercase() && (b[2] == b' ' || b[2] == b'-' || b[2] == b'|' || b[2] == b':') {
            let maybe = &name[..2];
            if code.is_none() {
                code = Some(maybe.to_string());
            }
            let rest = name[2..].trim_start_matches(|c: char| c == ' ' || c == '-' || c == '|' || c == ':');
            if !rest.is_empty() {
                name = rest.to_string();
            }
        } else if name.starts_with('[') && b.len() >= 5 && b[1].is_ascii_uppercase() && b[2].is_ascii_uppercase() && b[3] == b']' {
            if code.is_none() {
                code = Some(name[1..3].to_string());
            }
            let rest = name[4..].trim();
            if !rest.is_empty() {
                name = rest.to_string();
            }
        }
    }

    // 3. Fallback: detect country by Russian or English name/city keywords
    if code.is_none() {
        let lower = name.to_lowercase();
        let map: &[(&[&str], &str)] = &[
            (&["нидерланд", "голлан", "netherlands", "amsterdam", "holland"], "NL"),
            (&["герман", "germany", "deutsch", "frankfurt", "berlin", "munich"], "DE"),
            (&["финлянд", "finland", "helsinki"], "FI"),
            (&["сша", "америк", "usa", "united states", "new york", "los angeles", "dallas", "chicago", "miami"], "US"),
            (&["великобрит", "англия", "британия", "united kingdom", "london", "britain"], "GB"),
            (&["франц", "france", "paris"], "FR"),
            (&["польш", "poland", "warsaw", "варшав"], "PL"),
            (&["турц", "turkey", "turkiye", "istanbul", "стамбул"], "TR"),
            (&["росс", "russia", "moscow", "москв", "санкт-петербург"], "RU"),
            (&["швец", "sweden", "stockholm"], "SE"),
            (&["швейцар", "switzerland", "zurich"], "CH"),
            (&["эстон", "estonia", "tallinn"], "EE"),
            (&["латв", "latvia", "riga"], "LV"),
            (&["литв", "lithuania", "vilnius"], "LT"),
            (&["казах", "kazakhstan", "almaty", "astana"], "KZ"),
            (&["япон", "japan", "tokyo"], "JP"),
            (&["сингапур", "singapore"], "SG"),
            (&["канад", "canada", "toronto"], "CA"),
            (&["австр", "austria", "vienna"], "AT"),
            (&["чех", "czech", "prague"], "CZ"),
            (&["испан", "spain", "madrid", "barcelona"], "ES"),
            (&["итал", "italy", "milan", "rome"], "IT"),
            (&["норвег", "norway", "oslo"], "NO"),
            (&["дан", "denmark", "copenhagen"], "DK"),
            (&["ирланд", "ireland", "dublin"], "IE"),
            (&["португал", "portugal", "lisbon"], "PT"),
            (&["грец", "greece", "athens"], "GR"),
            (&["румын", "romania", "bucharest"], "RO"),
            (&["болгар", "bulgaria", "sofia"], "BG"),
            (&["украин", "ukraine", "kyiv"], "UA"),
            (&["белару", "belarus", "minsk"], "BY"),
            (&["груз", "georgia", "tbilisi"], "GE"),
            (&["армен", "armenia", "yerevan"], "AM"),
            (&["оаэ", "эмират", "uae", "dubai"], "AE"),
            (&["гонконг", "hong kong"], "HK"),
            (&["коре", "korea", "seoul"], "KR"),
            (&["бразил", "brazil", "sao paulo"], "BR"),
            (&["израил", "israel", "tel aviv"], "IL"),
            (&["серб", "serbia", "belgrade"], "RS"),
            (&["венгр", "hungary", "budapest"], "HU"),
            (&["молдов", "moldova", "chisinau"], "MD"),
        ];
        'outer: for (keys, iso) in map {
            for k in *keys {
                if lower.contains(k) {
                    code = Some((*iso).to_string());
                    break 'outer;
                }
            }
        }
    }

    (code, name)
}

fn make_node(frag: String, proto: String, host: String, port: u16, uri: &str) -> ServerNode {
    let raw_name = if frag.is_empty() {
        format!("{host}:{port}")
    } else {
        frag
    };
    let (country_code, name) = extract_country_and_clean(&raw_name);
    let final_name = if name.is_empty() { raw_name } else { name };
    ServerNode {
        name: final_name,
        country_code,
        proto,
        host,
        port,
        raw_uri: uri.to_string(),
        ping_ms: None,
    }
}

pub fn parse_uri(uri: &str) -> Option<ServerNode> {
    let uri = uri.trim();
    if uri.starts_with("xrayjson:") {
        return parse_xray_json_uri(uri);
    }
    if let Some(rest) = uri.strip_prefix("vless://") {
        let (body, frag) = split_fragment(rest);
        let (creds_host, q) = split_query(body);
        let (_, hostport) = creds_host.split_once('@')?;
        let (host, port) = split_host_port(hostport, 443)?;
        let chain = format_transport_sec(&q, "tcp", "none");
        Some(make_node(frag, format!("VLESS / {chain}"), host, port, uri))
    } else if let Some(rest) = uri.strip_prefix("trojan://") {
        let (body, frag) = split_fragment(rest);
        let (creds_host, q) = split_query(body);
        let (_, hostport) = creds_host.split_once('@')?;
        let (host, port) = split_host_port(hostport, 443)?;
        let chain = format_transport_sec(&q, "tcp", "tls");
        Some(make_node(frag, format!("TROJAN / {chain}"), host, port, uri))
    } else if let Some(rest) = uri.strip_prefix("ss://") {
        let (body, frag) = split_fragment(rest);
        let (main_part, q) = split_query(body);
        let hostport = if let Some((_, hp)) = main_part.split_once('@') {
            hp.to_string()
        } else {
            let dec = decode_base64_str(main_part)?;
            dec.split_once('@')?.1.to_string()
        };
        let (host, port) = split_host_port(&hostport, 8388)?;
        let proto = if let Some(pl) = q.get("plugin").filter(|s| !s.is_empty()) {
            let p_name = pl.split(';').next().unwrap_or(pl).to_ascii_uppercase();
            format!("SHADOWSOCKS / {p_name}")
        } else {
            "SHADOWSOCKS / TCP".into()
        };
        Some(make_node(frag, proto, host, port, uri))
    } else if let Some(b64) = uri.strip_prefix("vmess://") {
        let json_str = decode_base64_str(b64.trim())?;
        let v: Value = serde_json::from_str(&json_str).ok()?;
        let host = v["add"].as_str()?.to_string();
        let port = v["port"]
            .as_u64()
            .or_else(|| v["port"].as_str().and_then(|s| s.parse().ok()))? as u16;
        let net = v["net"].as_str().unwrap_or("tcp").to_ascii_uppercase();
        let tls = v["tls"].as_str().unwrap_or("").to_ascii_uppercase();
        let proto = if tls.is_empty() || tls == "NONE" {
            format!("VMESS / {net}")
        } else {
            format!("VMESS / {net} / {tls}")
        };
        let frag = v["ps"].as_str().unwrap_or("").to_string();
        Some(make_node(frag, proto, host, port, uri))
    } else if let Some(rest) = uri
        .strip_prefix("hysteria2://")
        .or_else(|| uri.strip_prefix("hy2://"))
    {
        let (body, frag) = split_fragment(rest);
        let (creds_host, q) = split_query(body);
        let hostport = creds_host
            .split_once('@')
            .map(|x| x.1)
            .unwrap_or(creds_host);
        let (host, port) = split_host_port(hostport, 443)?;
        let proto = if q.contains_key("obfs") {
            "HYSTERIA2 / QUIC / OBFS".into()
        } else {
            "HYSTERIA2 / QUIC / TLS".into()
        };
        Some(make_node(frag, proto, host, port, uri))
    } else if let Some(rest) = uri.strip_prefix("tuic://") {
        let (body, frag) = split_fragment(rest);
        let (creds_host, _) = split_query(body);
        let (_, hostport) = creds_host.split_once('@')?;
        let (host, port) = split_host_port(hostport, 443)?;
        Some(make_node(frag, "TUIC / QUIC / TLS".into(), host, port, uri))
    } else if let Some(rest) = uri
        .strip_prefix("wireguard://")
        .or_else(|| uri.strip_prefix("wg://"))
    {
        let (body, frag) = split_fragment(rest);
        let (creds_host, _) = split_query(body);
        let hostport = creds_host
            .split_once('@')
            .map(|x| x.1)
            .unwrap_or(creds_host);
        let (host, port) = split_host_port(hostport, 51820)?;
        Some(make_node(frag, "WIREGUARD / UDP".into(), host, port, uri))
    } else if let Some(rest) = uri
        .strip_prefix("socks://")
        .or_else(|| uri.strip_prefix("socks5://"))
    {
        let (body, frag) = split_fragment(rest);
        let (creds_host, _) = split_query(body);
        let hostport = creds_host
            .split_once('@')
            .map(|x| x.1)
            .unwrap_or(creds_host);
        let (host, port) = split_host_port(hostport, 1080)?;
        Some(make_node(frag, "SOCKS5 / TCP".into(), host, port, uri))
    } else {
        None
    }
}

pub fn split_fragment(s: &str) -> (&str, String) {
    if let Some((a, b)) = s.split_once('#') {
        (a, percent_decode(b))
    } else {
        (s, String::new())
    }
}

pub fn split_query(s: &str) -> (&str, HashMap<String, String>) {
    let mut map = HashMap::new();
    if let Some((a, q)) = s.split_once('?') {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                map.insert(percent_decode(k), percent_decode(v));
            }
        }
        (a, map)
    } else {
        (s, map)
    }
}

pub fn split_host_port(hp: &str, default_port: u16) -> Option<(String, u16)> {
    let hp = hp.trim().trim_end_matches('/');
    if let Some(rest) = hp.strip_prefix('[') {
        let (h, p) = rest.split_once(']')?;
        let port = p
            .strip_prefix(':')
            .and_then(|s| s.parse().ok())
            .unwrap_or(default_port);
        Some((h.to_string(), port))
    } else if let Some((h, p)) = hp.rsplit_once(':') {
        let port = p.parse().ok().unwrap_or(default_port);
        Some((h.to_string(), port))
    } else if !hp.is_empty() {
        Some((hp.to_string(), default_port))
    } else {
        None
    }
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn decode_base64_str(input: &str) -> Option<String> {
    let bytes = decode_base64_bytes(input)?;
    String::from_utf8(bytes).ok()
}

pub fn decode_base64_bytes(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
        .collect();
    if clean.is_empty() {
        return None;
    }
    let val = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    let mut i = 0;
    while i + 1 < clean.len() {
        let a = val(clean[i])?;
        let b = val(clean[i + 1])?;
        out.push(((a << 2) | (b >> 4)) as u8);
        if i + 2 < clean.len() {
            let c = val(clean[i + 2])?;
            out.push((((b & 0xF) << 4) | (c >> 2)) as u8);
            if i + 3 < clean.len() {
                let d = val(clean[i + 3])?;
                out.push((((c & 0x3) << 6) | d) as u8);
            }
        }
        i += 4;
    }
    Some(out)
}


#[test]
fn bulk_ping_includes_all_subscriptions_and_updates_duplicate_servers() {
    fn subscription(links: &[&str]) -> Subscription {
        Subscription {
            name: String::new(),
            url: String::new(),
            servers: links
                .iter()
                .map(|&uri| ServerNode {
                    name: uri.into(),
                    country_code: None,
                    proto: String::new(),
                    host: String::new(),
                    port: 0,
                    raw_uri: uri.into(),
                    ping_ms: None,
                })
                .collect(),
            selected: 0,
            updated_at: String::new(),
        }
    }

    let mut subs = vec![
        subscription(&["shared", "first"]),
        subscription(&["second", "shared"]),
    ];
    let jobs = collect_ping_jobs(&mut subs);
    assert_eq!(jobs, ["shared", "first", "second"]);
    assert!(subs
        .iter()
        .flat_map(|sub| &sub.servers)
        .all(|node| node.ping_ms == Some(-2)));

    assert!(apply_ping_result(&mut subs, None, "shared", 70));
    assert!(apply_ping_result(&mut subs, None, "second", 40));
    let tested = jobs.into_iter().collect();
    assert_eq!(finish_ping_batch(&mut subs, &tested), (3, 4));
    assert_eq!(subs[0].servers[1].ping_ms, Some(-1));
    assert_eq!(subs[1].servers[0].raw_uri, "second");
    assert_eq!(subs[1].servers[1].ping_ms, Some(70));
    assert_eq!(subs[1].servers[subs[1].selected].raw_uri, "second");
}
