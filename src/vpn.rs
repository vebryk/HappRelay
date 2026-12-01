use crate::{
    engine::wide,
    happ_paths::find_core,
    sub::{
        decode_base64_str, percent_decode, split_fragment, split_host_port, split_query,
        ServerNode,
    },
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    mem::size_of,
    net::{TcpListener, TcpStream},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
};

#[link(name = "wininet")]
extern "system" {
    fn InternetSetOptionW(
        hInternet: *mut std::ffi::c_void,
        dwOption: u32,
        lpBuffer: *mut std::ffi::c_void,
        dwBufferLength: u32,
    ) -> i32;
}

const INTERNET_OPTION_REFRESH: u32 = 37;
const INTERNET_OPTION_SETTINGS_CHANGED: u32 = 39;

pub struct VpnCore {
    child: Option<Child>,
    pub session: Option<ProxySession>,
    pub active_http_port: Option<u16>,
    pub proxy_enabled: bool,
    config_path: PathBuf,
    port_path: PathBuf,
}

pub struct ProxySession {
    pub server: ServerNode,
    pub connected_at: Instant,
}

impl VpnCore {
    pub fn new() -> Self {
        let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Pulse");
        let config_path = dir.join("xray_config.json");
        let port_path = dir.join("proxy_port.txt");
        cleanup_stale_proxy(&port_path);
        Self {
            child: None,
            session: None,
            active_http_port: None,
            proxy_enabled: false,
            config_path,
            port_path,
        }
    }

    pub fn is_running(&mut self) -> bool {
        if let Some(ref mut child) = self.child {
            match child.try_wait() {
                Ok(None) => return true,
                _ => {
                    self.child = None;
                    self.session = None;
                    self.active_http_port = None;
                    if self.proxy_enabled {
                        let _ = set_system_proxy(None);
                        self.proxy_enabled = false;
                    }
                }
            }
        }
        false
    }

    pub fn start(&mut self, server: &ServerNode, route_ru_direct: bool) -> Result<(), String> {
        self.stop();

        let uri = server.raw_uri.trim();
        let use_singbox = is_singbox_uri(uri);

        let (core_dir, core_exe, socks_port, http_port, cfg) = if use_singbox {
            let exe = find_core("tun/sing-box.exe")
                .ok_or("Не удалось найти sing-box.exe. Укажите папку Happ в установщике.")?;
            let dir = exe.parent().unwrap().to_path_buf();
            let http_port = pick_free_port(20809);
            let cfg = build_singbox_config(uri, route_ru_direct, http_port)?;
            (dir, exe, http_port, http_port, cfg)
        } else {
            let exe = find_core("core/xray.exe")
                .ok_or("Не удалось найти xray.exe. Укажите папку Happ в установщике.")?;
            let dir = exe.parent().unwrap().to_path_buf();
            let socks_port = pick_free_port(20808);
            let http_port = pick_free_port(if socks_port == 20809 { 20810 } else { 20809 });
            let cfg = build_xray_config(server, route_ru_direct, socks_port, http_port)?;
            (dir, exe, socks_port, http_port, cfg)
        };
        let _ = socks_port;

        if let Some(parent) = self.config_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&self.config_path, serde_json::to_string_pretty(&cfg).unwrap())
            .map_err(|e| format!("Не удалось записать конфиг: {e}"))?;

        let mut command = Command::new(&core_exe);
        command.args(["run", "-c", &self.config_path.to_string_lossy()])
            .current_dir(&core_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x08000000);
        let mut child = crate::helpers::spawn(&mut command)
            .map_err(|e| format!("Не удалось запустить ядро: {e}"))?;

        std::thread::sleep(Duration::from_millis(220));
        if let Ok(Some(status)) = child.try_wait() {
            let mut out_txt = String::new();
            let mut err_txt = String::new();
            if let Some(mut so) = child.stdout.take() {
                let _ = so.read_to_string(&mut out_txt);
            }
            if let Some(mut se) = child.stderr.take() {
                let _ = se.read_to_string(&mut err_txt);
            }
            let combined = format!("{out_txt}\n{err_txt}");
            let first_line = combined
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim();
            return Err(if first_line.is_empty() {
                format!("Ядро завершилось с кодом {status}")
            } else {
                format!("Ядро: {first_line}")
            });
        }

        let _ = fs::write(&self.port_path, http_port.to_string());
        if let Err(e) = set_system_proxy(Some(http_port)) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Системный прокси: {e}"));
        }

        self.child = Some(child);
        self.session = Some(ProxySession {
            server: server.clone(),
            connected_at: Instant::now(),
        });
        self.active_http_port = Some(http_port);
        self.proxy_enabled = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.session = None;
        self.active_http_port = None;
        if self.proxy_enabled {
            let _ = set_system_proxy(None);
            self.proxy_enabled = false;
        }
    }
}

impl Drop for VpnCore {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn is_singbox_uri(uri: &str) -> bool {
    let uri = uri.trim();
    uri.starts_with("hysteria2://") || uri.starts_with("hy2://") || uri.starts_with("tuic://")
}

pub fn pick_free_port(preferred: u16) -> u16 {
    if let Ok(l) = TcpListener::bind(("127.0.0.1", preferred)) {
        drop(l);
        return preferred;
    }
    if let Ok(l) = TcpListener::bind(("127.0.0.1", 0)) {
        if let Ok(addr) = l.local_addr() {
            return addr.port();
        }
    }
    preferred
}

fn cleanup_stale_proxy(port_path: &PathBuf) {
    let Ok(port_str) = fs::read_to_string(port_path) else {
        return;
    };
    let Ok(port) = port_str.trim().parse::<u16>() else {
        return;
    };
    let expected = format!("127.0.0.1:{port}");
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    unsafe {
        let mut hkey: HKEY = ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return;
        }
        let mut enabled: u32 = 0;
        let mut size = size_of::<u32>() as u32;
        let ok_en = RegQueryValueExW(
            hkey,
            wide("ProxyEnable").as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            (&mut enabled as *mut u32).cast(),
            &mut size,
        );
        let mut buf = [0u16; 128];
        let mut buf_bytes = (buf.len() * 2) as u32;
        let ok_srv = RegQueryValueExW(
            hkey,
            wide("ProxyServer").as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut buf_bytes,
        );
        RegCloseKey(hkey);

        if ok_en == 0 && enabled == 1 && ok_srv == 0 {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let srv = String::from_utf16_lossy(&buf[..len]);
            if srv == expected
                && TcpStream::connect_timeout(
                    &expected.parse().unwrap(),
                    Duration::from_millis(80),
                )
                .is_err()
            {
                let _ = set_system_proxy(None);
            }
        }
    }
}

fn set_system_proxy(port: Option<u16>) -> Result<(), String> {
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    unsafe {
        let mut hkey: HKEY = ptr::null_mut();
        let rc = RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey);
        if rc != 0 {
            return Err(format!("RegOpenKeyExW: {rc}"));
        }

        let en_val: u32 = if port.is_some() { 1 } else { 0 };
        let rc1 = RegSetValueExW(
            hkey,
            wide("ProxyEnable").as_ptr(),
            0,
            REG_DWORD,
            (&en_val as *const u32).cast(),
            size_of::<u32>() as u32,
        );

        if let Some(p) = port {
            let srv_w = wide(&format!("127.0.0.1:{p}"));
            let _ = RegSetValueExW(
                hkey,
                wide("ProxyServer").as_ptr(),
                0,
                REG_SZ,
                srv_w.as_ptr().cast(),
                (srv_w.len() * 2) as u32,
            );
            let ovr_w = wide("localhost;127.*;10.*;172.16.*;192.168.*;<local>");
            let _ = RegSetValueExW(
                hkey,
                wide("ProxyOverride").as_ptr(),
                0,
                REG_SZ,
                ovr_w.as_ptr().cast(),
                (ovr_w.len() * 2) as u32,
            );
        }

        RegCloseKey(hkey);
        if rc1 != 0 {
            return Err(format!("RegSetValueExW: {rc1}"));
        }

        InternetSetOptionW(ptr::null_mut(), INTERNET_OPTION_SETTINGS_CHANGED, ptr::null_mut(), 0);
        InternetSetOptionW(ptr::null_mut(), INTERNET_OPTION_REFRESH, ptr::null_mut(), 0);
    }
    Ok(())
}

pub fn build_singbox_outbound(uri: &str) -> Result<Value, String> {
    let outbound = if let Some(rest) = uri
        .strip_prefix("hysteria2://")
        .or_else(|| uri.strip_prefix("hy2://"))
    {
        let (body, _) = split_fragment(rest);
        let (creds_host, q) = split_query(body);
        let (pass, hostport) = creds_host
            .split_once('@')
            .ok_or("Неверный формат Hysteria2")?;
        let (host, port) = split_host_port(hostport, 443).ok_or("Неверный адрес Hysteria2")?;
        let sni = q
            .get("sni")
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .unwrap_or(&host);
        let insecure = q
            .get("insecure")
            .or_else(|| q.get("allowInsecure"))
            .is_some_and(|v| v == "1" || v == "true");
        let mut out = json!({
            "type": "hysteria2",
            "tag": "proxy",
            "server": host,
            "server_port": port,
            "password": percent_decode(pass),
            "tls": {
                "enabled": true,
                "server_name": sni,
                "insecure": insecure
            }
        });
        if let Some(obfs) = q.get("obfs").filter(|s| !s.is_empty()) {
            out["obfs"] = json!({
                "type": obfs,
                "password": q.get("obfs-password").map(String::as_str).unwrap_or("")
            });
        }
        out
    } else if let Some(rest) = uri.strip_prefix("tuic://") {
        let (body, _) = split_fragment(rest);
        let (creds_host, q) = split_query(body);
        let (creds, hostport) = creds_host.split_once('@').ok_or("Неверный формат TUIC")?;
        let (uuid, pass) = creds.split_once(':').unwrap_or((creds, ""));
        let (host, port) = split_host_port(hostport, 443).ok_or("Неверный адрес TUIC")?;
        let sni = q
            .get("sni")
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .unwrap_or(&host);
        let insecure = q
            .get("allow_insecure")
            .or_else(|| q.get("allowInsecure"))
            .is_some_and(|v| v == "1" || v == "true");
        let mut tls = json!({
            "enabled": true,
            "server_name": sni,
            "insecure": insecure
        });
        if let Some(alpn) = q.get("alpn").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = alpn.split(',').map(str::trim).collect();
            tls["alpn"] = json!(parts);
        }
        json!({
            "type": "tuic",
            "tag": "proxy",
            "server": host,
            "server_port": port,
            "uuid": percent_decode(uuid),
            "password": percent_decode(pass),
            "congestion_control": q.get("congestion_control").map(String::as_str).unwrap_or("bbr"),
            "tls": tls
        })
    } else {
        return Err("Неподдерживаемый QUIC-протокол".into());
    };
    Ok(outbound)
}

fn build_singbox_config(uri: &str, route_ru_direct: bool, mixed_port: u16) -> Result<Value, String> {
    let outbound = build_singbox_outbound(uri)?;

    let mut rules = vec![json!({
        "ip_is_private": true,
        "outbound": "direct"
    })];
    if route_ru_direct {
        rules.push(json!({
            "domain_suffix": [".ru", ".xn--p1ai"],
            "outbound": "direct"
        }));
    }

    Ok(json!({
        "log": { "level": "warn" },
        "inbounds": [{
            "type": "mixed",
            "tag": "mixed-in",
            "listen": "127.0.0.1",
            "listen_port": mixed_port
        }],
        "outbounds": [
            outbound,
            { "type": "direct", "tag": "direct" }
        ],
        "route": {
            "rules": rules,
            "final": "proxy"
        }
    }))
}

fn build_xray_config(
    server: &ServerNode,
    route_ru_direct: bool,
    socks_port: u16,
    http_port: u16,
) -> Result<Value, String> {
    let proxy_outbound = build_outbound(&server.raw_uri)?;

    let mut rules = vec![json!({
        "type": "field",
        "ip": ["geoip:private"],
        "outboundTag": "direct"
    })];
    if route_ru_direct {
        rules.push(json!({
            "type": "field",
            "domain": ["geosite:category-ru", "domain:ru"],
            "outboundTag": "direct"
        }));
        rules.push(json!({
            "type": "field",
            "ip": ["geoip:ru"],
            "outboundTag": "direct"
        }));
    }

    Ok(json!({
        "log": { "loglevel": "warning" },
        "inbounds": [
            {
                "tag": "socks-in",
                "listen": "127.0.0.1",
                "port": socks_port,
                "protocol": "socks",
                "settings": { "auth": "noauth", "udp": true },
                "sniffing": { "enabled": true, "destOverride": ["http", "tls", "quic"] }
            },
            {
                "tag": "http-in",
                "listen": "127.0.0.1",
                "port": http_port,
                "protocol": "http",
                "settings": {},
                "sniffing": { "enabled": true, "destOverride": ["http", "tls", "quic"] }
            }
        ],
        "outbounds": [
            proxy_outbound,
            { "tag": "direct", "protocol": "freedom" },
            { "tag": "block", "protocol": "blackhole" }
        ],
        "routing": {
            "domainStrategy": "IPIfNonMatch",
            "rules": rules
        }
    }))
}

pub fn build_outbound(uri: &str) -> Result<Value, String> {
    let uri = uri.trim();
    if let Some(json_str) = uri.strip_prefix("xrayjson:") {
        let payload: Value = serde_json::from_str(json_str).map_err(|_| "Неверный JSON сервера")?;
        let mut ob = payload["o"].clone();
        if !ob.is_object() {
            return Err("Отсутствует outbound в профиле".into());
        }
        ob["tag"] = json!("proxy");
        return Ok(ob);
    }
    if let Some(rest) = uri.strip_prefix("vless://") {
        let (body, _) = split_fragment(rest);
        let (creds_host, q) = split_query(body);
        let (uuid, hostport) = creds_host
            .split_once('@')
            .ok_or("Неверный VLESS формат")?;
        let (host, port) = split_host_port(hostport, 443).ok_or("Неверный адрес VLESS")?;
        let mut user = json!({
            "id": percent_decode(uuid),
            "encryption": q.get("encryption").map(String::as_str).unwrap_or("none"),
        });
        if let Some(flow) = q.get("flow").filter(|s| !s.is_empty()) {
            user["flow"] = json!(flow);
        }
        let stream = build_stream_settings(&q, &host);
        Ok(json!({
            "tag": "proxy",
            "protocol": "vless",
            "settings": {
                "vnext": [{
                    "address": host,
                    "port": port,
                    "users": [user]
                }]
            },
            "streamSettings": stream
        }))
    } else if let Some(rest) = uri.strip_prefix("trojan://") {
        let (body, _) = split_fragment(rest);
        let (creds_host, q) = split_query(body);
        let (pass, hostport) = creds_host
            .split_once('@')
            .ok_or("Неверный Trojan формат")?;
        let (host, port) = split_host_port(hostport, 443).ok_or("Неверный адрес Trojan")?;
        let mut q_mut = q;
        q_mut.entry("security".into()).or_insert_with(|| "tls".into());
        let stream = build_stream_settings(&q_mut, &host);
        Ok(json!({
            "tag": "proxy",
            "protocol": "trojan",
            "settings": {
                "servers": [{
                    "address": host,
                    "port": port,
                    "password": percent_decode(pass)
                }]
            },
            "streamSettings": stream
        }))
    } else if let Some(rest) = uri.strip_prefix("ss://") {
        let (body, _) = split_fragment(rest);
        let (main_part, _) = split_query(body);
        let (method, pass, host, port) = if let Some((creds, hp)) = main_part.split_once('@') {
            let (host, port) = split_host_port(hp, 8388).ok_or("Неверный адрес SS")?;
            let decoded = if creds.contains(':') {
                percent_decode(creds)
            } else {
                decode_base64_str(creds).ok_or("Неверный base64 в SS")?
            };
            let (m, p) = decoded.split_once(':').ok_or("Неверный метод/пароль SS")?;
            (m.to_string(), p.to_string(), host, port)
        } else {
            let dec = decode_base64_str(main_part).ok_or("Неверный legacy SS")?;
            let (creds, hp) = dec.split_once('@').ok_or("Неверный SS формат")?;
            let (m, p) = creds.split_once(':').ok_or("Неверный метод SS")?;
            let (host, port) = split_host_port(hp, 8388).ok_or("Неверный адрес SS")?;
            (m.to_string(), p.to_string(), host, port)
        };
        Ok(json!({
            "tag": "proxy",
            "protocol": "shadowsocks",
            "settings": {
                "servers": [{
                    "address": host,
                    "port": port,
                    "method": method,
                    "password": pass
                }]
            }
        }))
    } else if let Some(b64) = uri.strip_prefix("vmess://") {
        let json_str = decode_base64_str(b64.trim()).ok_or("Неверный base64 в VMess")?;
        let v: Value = serde_json::from_str(&json_str).map_err(|_| "Неверный JSON в VMess")?;
        let host = v["add"].as_str().ok_or("Нет поля add в VMess")?.to_string();
        let port = v["port"]
            .as_u64()
            .or_else(|| v["port"].as_str().and_then(|s| s.parse().ok()))
            .ok_or("Нет поля port в VMess")? as u16;
        let id = v["id"].as_str().ok_or("Нет поля id в VMess")?;
        let aid = v["aid"]
            .as_u64()
            .or_else(|| v["aid"].as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(0);
        let mut q = HashMap::new();
        if let Some(net) = v["net"].as_str() {
            q.insert("type".into(), net.into());
        }
        if let Some(tls) = v["tls"].as_str().filter(|s| !s.is_empty()) {
            q.insert("security".into(), tls.into());
        }
        if let Some(sni) = v["sni"].as_str().filter(|s| !s.is_empty()) {
            q.insert("sni".into(), sni.into());
        }
        if let Some(h) = v["host"].as_str().filter(|s| !s.is_empty()) {
            q.insert("host".into(), h.into());
        }
        if let Some(p) = v["path"].as_str().filter(|s| !s.is_empty()) {
            q.insert("path".into(), p.into());
        }
        if let Some(fp) = v["fp"].as_str().filter(|s| !s.is_empty()) {
            q.insert("fp".into(), fp.into());
        }
        let stream = build_stream_settings(&q, &host);
        Ok(json!({
            "tag": "proxy",
            "protocol": "vmess",
            "settings": {
                "vnext": [{
                    "address": host,
                    "port": port,
                    "users": [{
                        "id": id,
                        "alterId": aid,
                        "security": v["scy"].as_str().unwrap_or("auto")
                    }]
                }]
            },
            "streamSettings": stream
        }))
    } else if let Some(rest) = uri
        .strip_prefix("wireguard://")
        .or_else(|| uri.strip_prefix("wg://"))
    {
        let (body, _) = split_fragment(rest);
        let (creds_host, q) = split_query(body);
        let (priv_key, hostport) = creds_host
            .split_once('@')
            .ok_or("Неверный формат WireGuard")?;
        let (host, port) = split_host_port(hostport, 51820).ok_or("Неверный адрес WireGuard")?;
        let addrs: Vec<&str> = q
            .get("address")
            .map(|s| s.split(',').map(str::trim).collect())
            .unwrap_or_else(|| vec!["10.0.0.2/32"]);
        let mut peer = json!({
            "endpoint": format!("{host}:{port}"),
            "publicKey": q.get("publickey").or_else(|| q.get("publicKey")).map(String::as_str).unwrap_or("")
        });
        if let Some(psk) = q.get("presharedkey").or_else(|| q.get("psk")).filter(|s| !s.is_empty()) {
            peer["preSharedKey"] = json!(psk);
        }
        let mut settings = json!({
            "secretKey": percent_decode(priv_key),
            "address": addrs,
            "peers": [peer]
        });
        if let Some(mtu) = q.get("mtu").and_then(|s| s.parse::<u32>().ok()) {
            settings["mtu"] = json!(mtu);
        }
        if let Some(res) = q.get("reserved").filter(|s| !s.is_empty()) {
            let bytes: Vec<u8> = res
                .split(',')
                .filter_map(|x| x.trim().parse::<u8>().ok())
                .collect();
            if !bytes.is_empty() {
                settings["reserved"] = json!(bytes);
            }
        }
        Ok(json!({
            "tag": "proxy",
            "protocol": "wireguard",
            "settings": settings
        }))
    } else if let Some(rest) = uri
        .strip_prefix("socks://")
        .or_else(|| uri.strip_prefix("socks5://"))
    {
        let (body, _) = split_fragment(rest);
        let (creds_host, _) = split_query(body);
        let (host, port, users) = if let Some((creds, hp)) = creds_host.split_once('@') {
            let (host, port) = split_host_port(hp, 1080).ok_or("Неверный адрес SOCKS5")?;
            let decoded = if creds.contains(':') {
                percent_decode(creds)
            } else {
                decode_base64_str(creds).unwrap_or_else(|| percent_decode(creds))
            };
            let (u, p) = decoded.split_once(':').unwrap_or((&decoded, ""));
            (
                host,
                port,
                Some(json!([{ "user": u, "pass": p }])),
            )
        } else {
            let (host, port) = split_host_port(creds_host, 1080).ok_or("Неверный адрес SOCKS5")?;
            (host, port, None)
        };
        let mut srv = json!({ "address": host, "port": port });
        if let Some(u) = users {
            srv["users"] = u;
        }
        Ok(json!({
            "tag": "proxy",
            "protocol": "socks",
            "settings": { "servers": [srv] }
        }))
    } else {
        Err("Неподдерживаемый протокол сервера".into())
    }
}

fn build_stream_settings(q: &HashMap<String, String>, host: &str) -> Value {
    let raw_net = q
        .get("type")
        .or_else(|| q.get("net"))
        .map(String::as_str)
        .unwrap_or("tcp")
        .to_ascii_lowercase();
    let network = match raw_net.as_str() {
        "splithttp" => "xhttp",
        "http" => "h2",
        other => other,
    };
    let security = q.get("security").map(String::as_str).unwrap_or("none");
    let sni = q
        .get("sni")
        .filter(|s| !s.is_empty())
        .map(String::as_str)
        .unwrap_or(host);
    let fp = q
        .get("fp")
        .filter(|s| !s.is_empty())
        .map(String::as_str)
        .unwrap_or("chrome");

    let mut stream = json!({
        "network": network,
        "security": security,
    });

    match security {
        "tls" => {
            let mut tls = json!({
                "serverName": sni,
                "fingerprint": fp,
            });
            if let Some(alpn) = q.get("alpn").filter(|s| !s.is_empty()) {
                let parts: Vec<&str> = alpn.split(',').map(str::trim).collect();
                tls["alpn"] = json!(parts);
            }
            if q.get("allowInsecure").is_some_and(|v| v == "1" || v == "true") {
                tls["allowInsecure"] = json!(true);
            }
            if let Some(ech) = q.get("ech").filter(|s| !s.is_empty()) {
                tls["echConfigList"] = json!(ech);
            }
            stream["tlsSettings"] = tls;
        }
        "reality" => {
            let mut rl = json!({
                "serverName": sni,
                "fingerprint": fp,
                "publicKey": q.get("pbk").map(String::as_str).unwrap_or(""),
                "shortId": q.get("sid").map(String::as_str).unwrap_or(""),
                "spiderX": q.get("spx").map(String::as_str).unwrap_or("/"),
            });
            if let Some(pqv) = q.get("pqv").filter(|s| !s.is_empty()) {
                rl["mldsa65Verify"] = json!(pqv);
            }
            stream["realitySettings"] = rl;
        }
        _ => {}
    }

    match network {
        "tcp" | "raw" => {
            if q.get("headerType").is_some_and(|v| v == "http") {
                let mut req = json!({
                    "path": [q.get("path").map(String::as_str).unwrap_or("/")],
                });
                if let Some(h) = q.get("host").filter(|s| !s.is_empty()) {
                    req["headers"] = json!({ "Host": [h] });
                }
                stream["rawSettings"] = json!({
                    "header": {
                        "type": "http",
                        "request": req
                    }
                });
            }
        }
        "ws" => {
            let mut ws = json!({
                "path": q.get("path").map(String::as_str).unwrap_or("/"),
            });
            if let Some(h) = q.get("host").filter(|s| !s.is_empty()) {
                ws["headers"] = json!({ "Host": h });
            }
            stream["wsSettings"] = ws;
        }
        "grpc" => {
            let mut grpc = json!({
                "serviceName": q.get("serviceName").map(String::as_str).unwrap_or(""),
                "multiMode": q.get("mode").is_some_and(|m| m == "multi"),
            });
            if let Some(auth) = q.get("authority").filter(|s| !s.is_empty()) {
                grpc["authority"] = json!(auth);
            }
            stream["grpcSettings"] = grpc;
        }
        "httpupgrade" => {
            let mut hu = json!({
                "path": q.get("path").map(String::as_str).unwrap_or("/"),
            });
            if let Some(h) = q.get("host").filter(|s| !s.is_empty()) {
                hu["host"] = json!(h);
            }
            stream["httpupgradeSettings"] = hu;
        }
        "xhttp" => {
            let mut xh = json!({
                "path": q.get("path").map(String::as_str).unwrap_or("/"),
            });
            if let Some(h) = q.get("host").filter(|s| !s.is_empty()) {
                xh["host"] = json!(h);
            }
            if let Some(m) = q.get("mode").filter(|s| !s.is_empty()) {
                xh["mode"] = json!(m);
            }
            if let Some(extra_raw) = q.get("extra").filter(|s| !s.is_empty()) {
                if let Ok(extra_val) = serde_json::from_str::<Value>(extra_raw) {
                    xh["extra"] = extra_val;
                }
            }
            stream["xhttpSettings"] = xh;
        }
        "h2" => {
            let mut h2 = json!({
                "path": q.get("path").map(String::as_str).unwrap_or("/"),
            });
            if let Some(h) = q.get("host").filter(|s| !s.is_empty()) {
                h2["host"] = json!(h.split(',').map(str::trim).collect::<Vec<_>>());
            }
            stream["httpSettings"] = h2;
        }
        "kcp" | "mkcp" => {
            stream["network"] = json!("kcp");
            let mut kcp = json!({
                "header": { "type": q.get("headerType").map(String::as_str).unwrap_or("none") }
            });
            if let Some(seed) = q.get("seed").filter(|s| !s.is_empty()) {
                kcp["seed"] = json!(seed);
            }
            stream["kcpSettings"] = kcp;
        }
        "quic" => {
            let mut quic = json!({
                "security": q.get("quicSecurity").map(String::as_str).unwrap_or("none"),
                "header": { "type": q.get("headerType").map(String::as_str).unwrap_or("none") }
            });
            if let Some(key) = q.get("key").filter(|s| !s.is_empty()) {
                quic["key"] = json!(key);
            }
            stream["quicSettings"] = quic;
        }
        _ => {}
    }

    stream
}
