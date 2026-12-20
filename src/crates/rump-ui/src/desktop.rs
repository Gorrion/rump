use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
const MANAGED_MARKER: &str = "X-Rump-Managed=true";

/// Install the user desktop entry and icon so KDE/GNOME can associate the
/// `rump` Wayland app_id with its MPRIS player in the taskbar preview.
pub fn ensure_desktop_entry() {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            tracing::warn!(error = %err, "could not resolve rump-ui executable path");
            return;
        }
    };
    match ensure_in(&data_home(), &exe) {
        Ok(true) => tracing::info!("installed ~/.local/share/applications/rump.desktop"),
        Ok(false) => {}
        Err(err) => tracing::warn!(error = %err, "could not install rump desktop entry"),
    }
}

fn data_home() -> PathBuf {
    match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".local/share"),
    }
}

fn ensure_in(data_home: &Path, exe: &Path) -> io::Result<bool> {
    let desktop_path = data_home.join("applications/rump.desktop");
    if let Ok(existing) = fs::read_to_string(&desktop_path) {
        if !existing.contains(MANAGED_MARKER) {
            return Ok(false);
        }
    }

    let mut changed = false;
    let contents = desktop_entry_contents(exe);
    let desktop_changed = fs::read_to_string(&desktop_path)
        .map(|existing| existing != contents)
        .unwrap_or(true);
    if desktop_changed {
        fs::create_dir_all(desktop_path.parent().unwrap_or(data_home))?;
        fs::write(&desktop_path, contents)?;
        changed = true;
    }

    let icon_path = data_home.join("icons/hicolor/512x512/apps/rump.png");
    let icon_changed = fs::read(&icon_path)
        .map(|existing| existing != ICON_PNG)
        .unwrap_or(true);
    if icon_changed {
        if let Some(parent) = icon_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&icon_path, ICON_PNG)?;
        changed = true;
    }
    Ok(changed)
}

fn desktop_entry_contents(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Rump\n\
         Comment=Minimal audio player frontend\n\
         Exec={}\n\
         Icon=rump\n\
         Terminal=false\n\
         Categories=AudioVideo;Audio;Player;\n\
         StartupNotify=true\n\
         StartupWMClass=rump\n\
         {MANAGED_MARKER}\n",
        quote_exec(exe)
    )
}

fn quote_exec(exe: &Path) -> String {
    let raw = exe.to_string_lossy();
    if !raw.is_empty()
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "/._-+".contains(ch))
    {
        return raw.into_owned();
    }
    let mut quoted = String::with_capacity(raw.len() + 2);
    quoted.push('"');
    for ch in raw.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_managed_entry_and_icon_once() {
        let dir = tempfile::tempdir().unwrap();
        let exe = Path::new("/opt/rump/rump-ui");
        assert!(ensure_in(dir.path(), exe).unwrap());
        assert!(!ensure_in(dir.path(), exe).unwrap());

        let desktop = fs::read_to_string(dir.path().join("applications/rump.desktop")).unwrap();
        assert!(desktop.contains("Exec=/opt/rump/rump-ui"));
        assert!(desktop.contains("Icon=rump"));
        assert!(desktop.contains("StartupWMClass=rump"));
        assert!(desktop.contains(MANAGED_MARKER));

        let icon = fs::read(dir.path().join("icons/hicolor/512x512/apps/rump.png")).unwrap();
        assert_eq!(icon, ICON_PNG);

        let updated = Path::new("/opt/rump 2/rump-ui");
        assert!(ensure_in(dir.path(), updated).unwrap());
        let desktop = fs::read_to_string(dir.path().join("applications/rump.desktop")).unwrap();
        assert!(desktop.contains("Exec=\"/opt/rump 2/rump-ui\""));
    }

    #[test]
    fn leaves_unmanaged_entry_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("applications");
        fs::create_dir_all(&apps).unwrap();
        let path = apps.join("rump.desktop");
        fs::write(&path, "[Desktop Entry]\nName=Custom\n").unwrap();

        assert!(!ensure_in(dir.path(), Path::new("/bin/rump-ui")).unwrap());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "[Desktop Entry]\nName=Custom\n"
        );
        assert!(!dir.path().join("icons").exists());
    }
}
