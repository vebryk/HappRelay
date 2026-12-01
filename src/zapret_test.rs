use crate::engine::{start_zapret_service_blocking, stop_all_zapret_services};
use std::{
    net::TcpStream,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    time::{Duration, Instant},
};

const TARGET_URLS: &[&str] = &[
    "https://discord.com",
    "https://gateway.discord.gg",
    "https://cdn.discordapp.com",
    "https://updates.discord.com",
    "https://www.youtube.com",
    "https://youtu.be",
    "https://i.ytimg.com",
    "https://redirector.googlevideo.com",
    "https://www.google.com",
    "https://www.gstatic.com",
    "https://www.cloudflare.com",
    "https://cdnjs.cloudflare.com",
];

const PING_DNS: &[&str] = &["1.1.1.1", "1.0.0.1", "8.8.8.8", "8.8.4.4"];

#[derive(Clone, Debug)]
pub enum ProfileTestStatus {
    Pending,
    Running,
    Done {
        ok: usize,
        total: usize,
        ping_ok: usize,
        avg_ms: u32,
    },
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct ProfileTestRow {
    pub name: String,
    pub status: ProfileTestStatus,
}

pub enum TestEvent {
    Started(usize),
    Finished {
        idx: usize,
        ok: usize,
        total: usize,
        ping_ok: usize,
        avg_ms: u32,
    },
    Error {
        idx: usize,
        msg: String,
    },
    AllDone {
        cancelled: bool,
    },
}

pub struct ZapretTester {
    pub rows: Vec<ProfileTestRow>,
    pub running: bool,
    pub best_idx: Option<usize>,
    pub status_line: String,
    stop_flag: Arc<AtomicBool>,
    exiting: Arc<AtomicBool>,
    rx: Option<Receiver<TestEvent>>,
}

impl ZapretTester {
    pub fn new(profiles: &[String]) -> Self {
        let rows = profiles
            .iter()
            .map(|p| ProfileTestRow {
                name: p.clone(),
                status: ProfileTestStatus::Pending,
            })
            .collect();
        Self {
            rows,
            running: false,
            best_idx: None,
            status_line: "Проверка всех профилей по стандарту Zapret (Discord, YouTube, Google, Cloudflare)".into(),
            stop_flag: Arc::new(AtomicBool::new(false)),
            exiting: Arc::new(AtomicBool::new(false)),
            rx: None,
        }
    }

    pub fn sync_profiles(&mut self, profiles: &[String]) {
        if self.running {
            return;
        }
        if self.rows.len() != profiles.len()
            || self.rows.iter().zip(profiles.iter()).any(|(r, p)| &r.name != p)
        {
            self.rows = profiles
                .iter()
                .map(|p| ProfileTestRow {
                    name: p.clone(),
                    status: ProfileTestStatus::Pending,
                })
                .collect();
            self.best_idx = None;
        }
    }

    pub fn start(&mut self, profiles: &[String]) {
        if self.running || profiles.is_empty() {
            return;
        }
        self.rows = profiles
            .iter()
            .map(|p| ProfileTestRow {
                name: p.clone(),
                status: ProfileTestStatus::Pending,
            })
            .collect();
        self.best_idx = None;
        self.running = true;
        self.stop_flag = Arc::new(AtomicBool::new(false));
        self.status_line = format!("Подготовка теста ({} профилей)…", profiles.len());

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let list = profiles.to_vec();
        let stop = self.stop_flag.clone();
        let exiting = self.exiting.clone();

        std::thread::spawn(move || {
            let total_profiles = list.len();
            let mut cancelled = false;

            for (idx, profile) in list.iter().enumerate() {
                if stop.load(Ordering::Acquire) {
                    cancelled = true;
                    break;
                }
                let _ = tx.send(TestEvent::Started(idx));

                if let Err(e) = stop_all_zapret_services(&list, &exiting) {
                    let _ = tx.send(TestEvent::Error { idx, msg: e });
                    continue;
                }
                if stop.load(Ordering::Acquire) {
                    cancelled = true;
                    break;
                }
                if let Err(e) = start_zapret_service_blocking(profile, &exiting) {
                    let _ = tx.send(TestEvent::Error { idx, msg: e });
                    continue;
                }
                if stop.load(Ordering::Acquire) {
                    cancelled = true;
                    break;
                }

                let (ok, total, ping_ok, avg_ms) = run_standard_suite(&stop);
                if stop.load(Ordering::Acquire) {
                    cancelled = true;
                    break;
                }
                let _ = tx.send(TestEvent::Finished {
                    idx,
                    ok,
                    total,
                    ping_ok,
                    avg_ms,
                });
            }

            let _ = stop_all_zapret_services(&list, &exiting);
            let _ = total_profiles;
            let _ = tx.send(TestEvent::AllDone { cancelled });
        });
    }

    pub fn cancel(&mut self) {
        if self.running {
            self.stop_flag.store(true, Ordering::Release);
            self.status_line = "Остановка теста…".into();
        }
    }

    pub fn finish_for_exit(&mut self) {
        self.exiting.store(true, Ordering::Release);
        self.cancel();
    }

    /// Returns Some(best_idx) when all tests finished cleanly and a best profile was found.
    pub fn poll(&mut self) -> (bool, Option<usize>) {
        let Some(rx) = self.rx.take() else {
            return (false, None);
        };
        let mut changed = false;
        let mut finished_best = None;

        loop {
            match rx.try_recv() {
                Ok(TestEvent::Started(idx)) => {
                    changed = true;
                    let total_len = self.rows.len();
                    if let Some(r) = self.rows.get_mut(idx) {
                        r.status = ProfileTestStatus::Running;
                        self.status_line = format!(
                            "Тест {} / {}: {}…",
                            idx + 1,
                            total_len,
                            r.name
                        );
                    }
                }
                Ok(TestEvent::Finished {
                    idx,
                    ok,
                    total,
                    ping_ok,
                    avg_ms,
                }) => {
                    changed = true;
                    if let Some(r) = self.rows.get_mut(idx) {
                        r.status = ProfileTestStatus::Done {
                            ok,
                            total,
                            ping_ok,
                            avg_ms,
                        };
                    }
                    self.recompute_best();
                }
                Ok(TestEvent::Error { idx, msg }) => {
                    changed = true;
                    if let Some(r) = self.rows.get_mut(idx) {
                        r.status = ProfileTestStatus::Failed(msg);
                    }
                }
                Ok(TestEvent::AllDone { cancelled }) => {
                    changed = true;
                    self.running = false;
                    self.recompute_best();
                    if cancelled {
                        self.status_line = "Тест остановлен".into();
                    } else if let Some(b) = self.best_idx {
                        finished_best = Some(b);
                        if let Some(r) = self.rows.get(b) {
                            if let ProfileTestStatus::Done { ok, total, .. } = r.status {
                                self.status_line =
                                    format!("Готово · лучший: {} ({ok}/{total} OK)", r.name);
                            }
                        }
                    } else {
                        self.status_line = "Тест завершён".into();
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.running = false;
                    break;
                }
            }
        }
        if self.running {
            self.rx = Some(rx);
        }
        (changed, finished_best)
    }

    fn recompute_best(&mut self) {
        let mut best: Option<(usize, usize, usize, u32)> = None;
        for (i, r) in self.rows.iter().enumerate() {
            if let ProfileTestStatus::Done {
                ok,
                ping_ok,
                avg_ms,
                ..
            } = r.status
            {
                let better = match best {
                    None => true,
                    Some((_, b_ok, b_ping, b_ms)) => {
                        ok > b_ok
                            || (ok == b_ok && ping_ok > b_ping)
                            || (ok == b_ok && ping_ok == b_ping && avg_ms < b_ms)
                    }
                };
                if better {
                    best = Some((i, ok, ping_ok, avg_ms));
                }
            }
        }
        self.best_idx = best.map(|b| b.0);
    }
}

fn run_standard_suite(stop: &Arc<AtomicBool>) -> (usize, usize, usize, u32) {
    let curl = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default())
        .join("System32/curl.exe");

    let mut handles = Vec::with_capacity(TARGET_URLS.len());
    for &url in TARGET_URLS {
        let curl_path = curl.clone();
        let stop_c = Arc::clone(stop);
        handles.push(std::thread::spawn(move || {
            let modes: &[&[&str]] = &[
                &["--http1.1"],
                &["--tlsv1.2", "--tls-max", "1.2"],
                &["--tlsv1.3", "--tls-max", "1.3"],
            ];
            let mut ok = 0usize;
            let mut total = 0usize;
            let mut sum_ms = 0u64;

            for flags in modes {
                if stop_c.load(Ordering::Acquire) {
                    break;
                }
                let start = Instant::now();
                let mut cmd = Command::new(&curl_path);
                cmd.args([
                    "--noproxy",
                    "*",
                    "-I",
                    "-s",
                    "-m",
                    "4",
                    "--connect-timeout",
                    "2",
                    "-o",
                    "NUL",
                    "-w",
                    "%{http_code}",
                    "--show-error",
                ]);
                cmd.args(*flags);
                cmd.arg(url).creation_flags(0x08000000);
                let out = crate::helpers::output(&mut cmd);
                let elapsed = start.elapsed().as_millis() as u64;

                match out {
                    Ok(res) => {
                        let stderr = String::from_utf8_lossy(&res.stderr);
                        let code = res.status.code().unwrap_or(-1);
                        let unsupported = code == 35
                            || stderr.contains("not supported")
                            || stderr.contains("does not support")
                            || stderr.contains("unsupported");
                        if unsupported {
                            continue;
                        }
                        total += 1;
                        let ssl_or_dns = stderr.contains("certificate")
                            || stderr.contains("SSL")
                            || stderr.contains("Could not resolve");
                        if res.status.success() && !ssl_or_dns {
                            ok += 1;
                            sum_ms += elapsed;
                        }
                    }
                    Err(_) => {
                        total += 1;
                    }
                }
            }
            (ok, total, sum_ms)
        }));
    }

    let ping_handle = std::thread::spawn(|| {
        let mut p_ok = 0usize;
        for &ip in PING_DNS {
            if let Ok(addr) = format!("{ip}:443").parse() {
                if TcpStream::connect_timeout(&addr, Duration::from_millis(900)).is_ok() {
                    p_ok += 1;
                }
            }
        }
        p_ok
    });

    let mut total_ok = 0usize;
    let mut total_checks = 0usize;
    let mut total_ms = 0u64;
    for h in handles {
        if let Ok((o, t, m)) = h.join() {
            total_ok += o;
            total_checks += t;
            total_ms += m;
        }
    }
    let ping_ok = ping_handle.join().unwrap_or(0);
    let avg_ms = if total_ok > 0 {
        (total_ms / total_ok as u64) as u32
    } else {
        9999
    };

    (total_ok, total_checks.max(1), ping_ok, avg_ms)
}
