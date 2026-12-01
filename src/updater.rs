use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    os::windows::{
        ffi::OsStrExt,
        io::{FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command},
    ptr,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
    Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY},
    Storage::FileSystem::ReplaceFileW,
    System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, WaitForSingleObject},
    UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId},
};

const REPO: &str = "vebryk/HappRelay";
const PUBLIC_KEY: &[u8; 32] = include_bytes!("update-public-key.bin");
const MAX_EXE: usize = 64 * 1024 * 1024;
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
type Version = [u32; 3];

pub struct UpdateCheck {
    next: Instant,
    worker: Option<Receiver<Option<String>>>,
    pending: Option<String>,
    installed: Option<PathBuf>,
}

impl UpdateCheck {
    pub fn new() -> Self {
        let installed = running_in_managed_install();
        if let Some(path) = &installed {
            remove_old_runners(path);
        }
        Self {
            next: Instant::now() + Duration::from_secs(15),
            worker: None,
            pending: None,
            installed,
        }
    }

    pub fn tick(&mut self, safe_to_restart: bool) -> bool {
        let Some(installed) = self.installed.as_ref() else {
            return false;
        };
        if let Some(worker) = &self.worker {
            match worker.try_recv() {
                Ok(version) => self.pending = version,
                Err(TryRecvError::Disconnected) => {}
                Err(TryRecvError::Empty) => return false,
            }
            self.worker = None;
        }
        if let Some(version) = &self.pending {
            if !safe_to_restart {
                return false;
            }
            let started = hand_off(installed, version).is_ok();
            self.pending = None;
            return started;
        }
        if Instant::now() >= self.next {
            let path = installed.clone();
            let (send, receive) = mpsc::channel();
            self.worker = Some(receive);
            self.next = Instant::now() + INTERVAL;
            thread::spawn(move || {
                let _ = send.send(download_update(&path).ok().flatten());
            });
        }
        false
    }
}

fn managed_exe() -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join(r"Programs\Pulse\Pulse.exe"))
}

fn is_unprivileged() -> bool {
    unsafe {
        let mut token = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let _token = OwnedHandle::from_raw_handle(token);
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut length = 0;
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of_val(&elevation) as u32,
            &mut length,
        ) != 0
            && elevation.TokenIsElevated == 0
    }
}

pub fn running_in_managed_install() -> Option<PathBuf> {
    if !is_unprivileged() {
        return None;
    }
    let path = managed_exe()?;
    (path.canonicalize().ok()? == env::current_exe().ok()?.canonicalize().ok()?).then_some(path)
}

fn version(text: &str) -> Option<Version> {
    let mut parts = text.split('.');
    let parsed = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    if parts.next().is_some() || format!("{}.{}.{}", parsed[0], parsed[1], parsed[2]) != text {
        return None;
    }
    Some(parsed)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn manifest_digest(
    key: &[u8; 32],
    expected_version: &str,
    data: &[u8],
    signature: &[u8],
) -> io::Result<String> {
    let key = VerifyingKey::from_bytes(key).map_err(|_| invalid("Invalid signing key"))?;
    let signature =
        Signature::from_slice(signature).map_err(|_| invalid("Invalid signature size"))?;
    key.verify_strict(data, &signature)
        .map_err(|_| invalid("Invalid update signature"))?;
    let manifest: Value = serde_json::from_slice(data)?;
    let hash = manifest["sha256"]
        .as_str()
        .filter(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        })
        .ok_or_else(|| invalid("Invalid update hash"))?;
    if manifest["version"].as_str() != Some(expected_version) {
        return Err(invalid("Update version mismatch"));
    }
    Ok(hash.to_owned())
}

fn fetch(url: &str, limit: usize) -> io::Result<Vec<u8>> {
    let system = env::var_os("SystemRoot").ok_or_else(|| invalid("SystemRoot missing"))?;
    let mut curl = Command::new(PathBuf::from(system).join(r"System32\curl.exe"));
    curl.creation_flags(0x0800_0000).args([
        "--disable",
        "--silent",
        "--fail",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "4",
        "--connect-timeout",
        "10",
        "--max-time",
        "75",
        "--max-filesize",
        &limit.to_string(),
        "--user-agent",
        "Pulse-updater",
        url,
    ]);
    let result = crate::helpers::output(&mut curl)?;
    if !result.status.success() || result.stdout.len() > limit {
        return Err(invalid("Update download failed"));
    }
    Ok(result.stdout)
}

fn updates(installed: &Path) -> PathBuf {
    installed.with_file_name("updates")
}

fn download_update(installed: &Path) -> io::Result<Option<String>> {
    let latest = fetch(
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        256 * 1024,
    )?;
    let release: Value = serde_json::from_slice(&latest)?;
    let Some(tag) = release["tag_name"]
        .as_str()
        .and_then(|tag| tag.strip_prefix('v'))
    else {
        return Ok(None);
    };
    if version(tag).is_none() || version(tag) <= version(env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let folder = updates(installed);
    if folder.join(format!("{tag}.failed")).exists() {
        return Ok(None);
    }
    let base = format!("https://github.com/{REPO}/releases/download/v{tag}");
    let manifest = fetch(&format!("{base}/Pulse-update.json"), 4096)?;
    let signature = fetch(&format!("{base}/Pulse-update.sig"), 64)?;
    let hash = manifest_digest(PUBLIC_KEY, tag, &manifest, &signature)?;
    let exe = fetch(&format!("{base}/Pulse-update.exe"), MAX_EXE)?;
    if digest(&exe) != hash {
        return Err(invalid("Update hash mismatch"));
    }
    fs::create_dir_all(&folder)?;
    fs::write(folder.join(format!("{tag}.json")), manifest)?;
    fs::write(folder.join(format!("{tag}.sig")), signature)?;
    fs::write(folder.join(format!("{tag}.exe")), exe)?;
    Ok(Some(tag.to_owned()))
}

fn remove_old_runners(installed: &Path) {
    if let Ok(files) = fs::read_dir(updates(installed)) {
        for file in files.flatten() {
            if file
                .file_name()
                .to_str()
                .and_then(|name| {
                    name.strip_prefix("runner-")?
                        .strip_suffix(".exe")?
                        .parse::<u32>()
                        .ok()
                })
                .is_some()
            {
                let _ = fs::remove_file(file.path());
            }
        }
    }
}

pub fn acknowledge_startup() {
    let Some(installed) = running_in_managed_install() else {
        return;
    };
    let Some(pid) = env::args_os().skip(1).find_map(|arg| {
        arg.to_str()?
            .strip_prefix("--update-ready=")?
            .parse::<u32>()
            .ok()
    }) else {
        return;
    };
    let _ = fs::write(
        updates(&installed).join(format!("ready-{pid}")),
        env!("CARGO_PKG_VERSION"),
    );
}

fn hand_off(installed: &Path, tag: &str) -> io::Result<()> {
    let pid = std::process::id().to_string();
    let runner = updates(installed).join(format!("runner-{pid}.exe"));
    fs::copy(installed, &runner)?;
    // The runner must survive the UI's job shutdown.
    Command::new(runner)
        .args(["--apply-update", tag, &pid])
        .spawn()?;
    Ok(())
}

pub fn apply(tag: &str, parent: &str) -> io::Result<()> {
    if !is_unprivileged() {
        return Err(invalid("Pulse updates must run as the signed-in user"));
    }
    let installed = managed_exe().ok_or_else(|| invalid("Install path missing"))?;
    let folder = updates(&installed);
    let pid = parent
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid != 0)
        .ok_or_else(|| invalid("Invalid process ID"))?;
    let expected_runner = folder.join(format!("runner-{pid}.exe"));
    if env::current_exe()?.canonicalize()? != expected_runner.canonicalize()?
        || version(tag).is_none()
        || version(tag) <= version(env!("CARGO_PKG_VERSION"))
    {
        return Err(invalid("Invalid update handoff"));
    }
    let candidate = folder.join(format!("{tag}.exe"));
    let manifest = fs::read(folder.join(format!("{tag}.json")))?;
    let signature = fs::read(folder.join(format!("{tag}.sig")))?;
    let hash = manifest_digest(PUBLIC_KEY, tag, &manifest, &signature)?;
    if fs::metadata(&candidate)?.len() > MAX_EXE as u64 || digest(&fs::read(&candidate)?) != hash {
        return Err(invalid("Staged update hash mismatch"));
    }
    wait_for_parent(pid)?;

    let backup = folder.join("Pulse.previous.exe");
    let runner_id = std::process::id();
    let ready = folder.join(format!("ready-{runner_id}"));
    let _ = fs::remove_file(&ready);
    if let Err(error) = replace(&installed, &candidate, Some(&backup)) {
        if !installed.exists() && backup.exists() {
            fs::rename(&backup, &installed)?;
        }
        if installed.exists() {
            let _ = Command::new(&installed).arg("--tray").spawn();
        }
        let _ = fs::write(
            folder.join(format!("{tag}.failed")),
            b"Could not replace the executable",
        );
        return Err(error);
    }
    let healthy = match Command::new(&installed)
        .arg("--tray")
        .arg(format!("--update-ready={runner_id}"))
        .spawn()
    {
        Ok(mut child) => {
            if wait_for_window(&mut child, &ready, tag) {
                true
            } else {
                let _ = child.kill();
                let _ = child.wait();
                false
            }
        }
        Err(_) => false,
    };
    let _ = fs::remove_file(&ready);
    if !healthy {
        replace(&installed, &backup, None)?;
        let _ = fs::write(
            folder.join(format!("{tag}.failed")),
            b"New version did not start",
        );
        Command::new(&installed).arg("--tray").spawn()?;
    }
    for extension in ["json", "sig"] {
        let _ = fs::remove_file(folder.join(format!("{tag}.{extension}")));
    }
    Ok(())
}

fn wait_for_parent(pid: u32) -> io::Result<()> {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let process = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            Ok(())
        } else {
            Err(error)
        };
    }
    let _process = unsafe { OwnedHandle::from_raw_handle(process) };
    if unsafe { WaitForSingleObject(process, 15_000) } == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Pulse did not exit for update",
        ))
    }
}

fn replace(installed: &Path, candidate: &Path, backup: Option<&Path>) -> io::Result<()> {
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let active = wide(installed);
    let candidate = wide(candidate);
    let backup = backup.map(wide);
    let result = unsafe {
        ReplaceFileW(
            active.as_ptr(),
            candidate.as_ptr(),
            backup.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn wait_for_window(child: &mut Child, ready: &Path, tag: &str) -> bool {
    let class = crate::engine::wide("PulseWindow");
    let title = crate::engine::wide("Pulse");
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            return false;
        }
        let window = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
        let mut pid = 0;
        if !window.is_null() {
            unsafe { GetWindowThreadProcessId(window, &mut pid) };
            if pid == child.id() && fs::read_to_string(ready).is_ok_and(|value| value == tag) {
                thread::sleep(Duration::from_secs(1));
                return matches!(child.try_wait(), Ok(None));
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn rejects_prereleases_wrong_versions_and_modified_manifests() {
    use ed25519_dalek::{Signer, SigningKey};

    assert_eq!(version("1.10.0"), Some([1, 10, 0]));
    assert!(version("1.10.0-rc.1").is_none());
    assert!(version("01.10.0").is_none());
    let signer = SigningKey::from_bytes(&[7; 32]);
    let key = signer.verifying_key().to_bytes();
    let hash = digest(b"test artifact");
    let manifest =
        serde_json::to_vec(&serde_json::json!({"version": "1.10.0", "sha256": hash})).unwrap();
    let sig = signer.sign(&manifest).to_bytes();
    assert_eq!(
        manifest_digest(&key, "1.10.0", &manifest, &sig).unwrap(),
        hash
    );
    assert!(manifest_digest(&key, "1.11.0", &manifest, &sig).is_err());
    let mut changed = manifest;
    changed.push(b' ');
    assert!(manifest_digest(&key, "1.10.0", &changed, &sig).is_err());
}
