use std::{env, fs, path::PathBuf};

pub fn service_root() -> PathBuf {
    let executable_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
        .unwrap_or_default();
    if executable_dir.join("profiles.txt").is_file() {
        return executable_dir;
    }
    if let Some(program_files) = env::var_os("ProgramFiles").map(PathBuf::from) {
        for name in ["Pulse", "HappRelay"] {
            let root = program_files.join(name);
            if root.join("profiles.txt").is_file() {
                return root;
            }
        }
    }
    executable_dir
}

pub fn find_core(relative: &str) -> Option<PathBuf> {
    let configured = fs::read_to_string(service_root().join("happ-path.txt"))
        .ok()
        .map(|contents| PathBuf::from(contents.trim_start_matches('\u{feff}').trim()))
        .filter(|dir| dir.is_absolute());
    let default_locations = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(env::var_os)
        .map(|dir| PathBuf::from(dir).join("Happ"));

    configured
        .into_iter()
        .chain(default_locations)
        .chain(env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs/Happ")))
        .chain([PathBuf::from(r"D:\Happ")])
        .map(|dir| dir.join(relative))
        .find(|exe| exe.is_file())
}
