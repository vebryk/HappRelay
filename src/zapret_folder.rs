use std::{
    env, fs, io,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, ExitStatus},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct FolderChange {
    script: PathBuf,
    child: Child,
}

impl FolderChange {
    pub fn choose() -> io::Result<Self> {
        let windows = env::var_os("SystemRoot").ok_or_else(|| io::Error::other("SystemRoot"))?;
        let powershell =
            PathBuf::from(windows).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let script = env::temp_dir().join(format!(
            "Pulse-Zapret-{}-{}.ps1",
            std::process::id(),
            timestamp.as_nanos(),
        ));
        fs::write(&script, include_bytes!("../Install.ps1"))?;
        let child = Command::new(powershell)
            .creation_flags(0x0800_0000)
            .args(["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .args(["-ChooseZapret", "-NonInteractive"])
            .spawn();
        match child {
            Ok(child) => Ok(Self { script, child }),
            Err(error) => {
                let _ = fs::remove_file(script);
                Err(error)
            }
        }
    }

    pub fn poll(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        if status.is_some() {
            let _ = fs::remove_file(&self.script);
        }
        Ok(status)
    }
}
