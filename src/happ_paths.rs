use std::{env, fs, path::PathBuf};

pub fn find_core(relative: &str) -> Option<PathBuf> {
    let configured = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("happ-path.txt")))
        .and_then(|file| fs::read_to_string(file).ok())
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
