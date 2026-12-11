use std::path::{Path, PathBuf};

fn base_config() -> PathBuf { dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")) }
fn base_data() -> PathBuf { dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")) }

/// Base config directory (Laiyu branding; legacy name was "enmulator"):
///   macOS ~/Library/Application Support/laiyu, Linux ~/.config/laiyu,
///   Windows %APPDATA%\laiyu
pub fn config_dir() -> PathBuf { base_config().join("laiyu") }

/// Base data directory:
///   macOS ~/Library/Application Support/laiyu, Linux ~/.local/share/laiyu,
///   Windows %APPDATA%\laiyu (dirs::data_dir is Roaming on Windows)
pub fn data_dir() -> PathBuf { base_data().join("laiyu") }

/// Move `old` to `new` only when old exists and new does not. Never merges
/// into or deletes an existing new directory. Returns true if moved.
pub fn migrate_dir(old: &Path, new: &Path) -> bool {
    if !old.is_dir() || new.exists() { return false; }
    if let Some(parent) = new.parent() { let _ = std::fs::create_dir_all(parent); }
    std::fs::rename(old, new).is_ok()
}

/// One-time rebrand migration enmulator -> laiyu for config and data bases.
/// Must run before any config/device load creates the new directories.
pub fn migrate_legacy_dirs() {
    migrate_dir(&base_config().join("enmulator"), &config_dir());
    // On Windows/macOS config and data bases coincide; second call no-ops.
    migrate_dir(&base_data().join("enmulator"), &data_dir());
}

fn tree_stats(path: &Path) -> (u64, u64) {
    let mut files = 0u64; let mut bytes = 0u64;
    if let Ok(md) = std::fs::metadata(path) {
        if md.is_file() { return (1, md.len()); }
    }
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() { let (f,b)=tree_stats(&e.path()); files+=f; bytes+=b; }
    }
    (files, bytes)
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? { let e=e?; copy_tree(&e.path(), &dst.join(e.file_name()))?; }
        Ok(())
    } else {
        if let Some(parent)=dst.parent() { std::fs::create_dir_all(parent)?; }
        std::fs::copy(src, dst)?; Ok(())
    }
}

/// Move every entry of `old` into `new` without overwriting existing entries.
/// Cross-drive safe: copy, verify file count + bytes, only then remove the
/// source entry. Returns true when old is fully drained (or absent/equal).
pub fn migrate_dir_contents(old: &Path, new: &Path) -> bool {
    if old == new || !old.is_dir() { return true; }
    if std::fs::create_dir_all(new).is_err() { return false; }
    let mut complete = true;
    let entries: Vec<_> = match std::fs::read_dir(old) { Ok(r)=>r.flatten().collect(), Err(_)=>return false };
    for entry in entries {
        let src = entry.path();
        let dst = new.join(entry.file_name());
        if dst.exists() { complete = false; continue; }
        // Fast path: same-filesystem rename.
        if std::fs::rename(&src, &dst).is_ok() { continue; }
        let before = tree_stats(&src);
        match copy_tree(&src, &dst) {
            Ok(()) if tree_stats(&dst) == before => {
                let removed = if src.is_dir() { std::fs::remove_dir_all(&src) } else { std::fs::remove_file(&src) };
                if removed.is_err() { complete = false; }
            }
            _ => { complete = false; }
        }
    }
    complete
}

pub fn config_file() -> PathBuf {
    let dir = config_dir();
    std::fs::create_dir_all(&dir).ok();
    dir.join("config.json")
}

pub fn proxies_file() -> PathBuf {
    let dir = config_dir();
    std::fs::create_dir_all(&dir).ok();
    dir.join("proxies.json")
}

pub fn devices_dir() -> PathBuf {
    let dir = data_dir().join("devices");
    std::fs::create_dir_all(&dir).ok();
    dir
}

pub fn profiles_dir() -> PathBuf {
    let dir = config_dir().join("profiles");
    std::fs::create_dir_all(&dir).ok();
    dir
}

/// Return the exe-relative bundle resource directory.
/// Layout per platform after `tauri bundle`:
///   macOS   — App.app/Contents/Resources/
///   Windows — install_dir/             (alongside exe)
///   Linux   — install_dir/             (alongside exe)
pub fn resource_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;

    // macOS: exe is in Contents/MacOS/, resources in Contents/Resources/
    let macos_resources = exe_dir.join("../Resources");
    if macos_resources.exists() {
        return Some(macos_resources.canonicalize().unwrap_or(macos_resources));
    }

    // Windows / Linux: resources are alongside the exe
    Some(exe_dir.to_path_buf())
}

/// Copy bundled default profiles to the user config dir on first run.
/// We re-copy any profile that is missing (not just on first run) so new
/// profiles added in updates are automatically available.
pub fn ensure_default_profiles() {
    let dest = profiles_dir();

    // Locate the bundled profiles directory
    let src = find_bundled_profiles();

    let src = match src {
        Some(p) => p,
        None => return, // Nothing to copy (dev environment without profiles)
    };

    if !src.exists() {
        return;
    }

    let entries = match std::fs::read_dir(&src) {
        Ok(e) => e,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().map_or(false, |e| e == "json") {
            if let Some(name) = path.file_name() {
                let target = dest.join(name);
                // Only copy if the file doesn't exist yet — preserve user edits
                if !target.exists() {
                    let _ = std::fs::copy(&path, &target);
                }
            }
        }
    }
}

/// True if `dir` exists and contains at least one `.json` profile file.
fn has_profiles(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries.flatten().any(|e| {
                e.path().extension().map_or(false, |ext| ext == "json")
            })
        })
        .unwrap_or(false)
}

fn find_bundled_profiles() -> Option<PathBuf> {
    // 1. Alongside the exe / in the bundle resource dir (production)
    if let Some(res) = resource_dir() {
        let p = res.join("profiles");
        if has_profiles(&p) {
            return Some(p);
        }
    }

    // 2. Dev: CWD is src-tauri/ → ../profiles
    let dev1 = PathBuf::from("../profiles");
    if has_profiles(&dev1) {
        return Some(dev1);
    }

    // 3. Dev: CWD is project root → profiles/
    let dev2 = PathBuf::from("profiles");
    if has_profiles(&dev2) {
        return Some(dev2);
    }

    None
}

#[cfg(test)]
mod migration_tests {
    use super::*;
    fn tmp(name:&str)->PathBuf{ let d=std::env::temp_dir().join(format!("laiyu-mig-{}-{}",name,std::process::id())); let _=std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap(); d }
    #[test] fn migrate_dir_moves_only_when_new_absent(){
        let base=tmp("dir"); let old=base.join("enmulator"); let new=base.join("laiyu");
        std::fs::create_dir_all(old.join("devices")).unwrap();
        std::fs::write(old.join("config.json"),"{}").unwrap();
        assert!(migrate_dir(&old,&new));
        assert!(new.join("config.json").exists() && !old.exists());
        // both exist: no-op, nothing deleted
        std::fs::create_dir_all(&old).unwrap(); std::fs::write(old.join("x"),"1").unwrap();
        assert!(!migrate_dir(&old,&new));
        assert!(old.join("x").exists() && new.join("config.json").exists());
        let _=std::fs::remove_dir_all(&base);
    }
    #[test] fn migrate_contents_moves_and_never_overwrites(){
        let base=tmp("contents"); let old=base.join("old"); let new=base.join("new");
        std::fs::create_dir_all(old.join("dev1")).unwrap();
        std::fs::write(old.join("devices.json"),"[]").unwrap();
        std::fs::write(old.join("dev1/userdata.img"),vec![7u8;4096]).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("devices.json"),"keep").unwrap();
        assert!(!migrate_dir_contents(&old,&new)); // devices.json conflict
        assert_eq!(std::fs::read_to_string(new.join("devices.json")).unwrap(),"keep");
        assert!(old.join("devices.json").exists()); // source kept
        assert_eq!(std::fs::metadata(new.join("dev1/userdata.img")).unwrap().len(),4096);
        assert!(!old.join("dev1").exists()); // moved entry drained
        let _=std::fs::remove_dir_all(&base);
    }
}
