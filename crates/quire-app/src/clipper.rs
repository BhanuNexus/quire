// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};

use serde_json::json;

pub const HOST: &str = "io.github.bhanunexus.quire";
pub const CHROME_IDS: &[&str] = &["gaaohjgepaccjfdbjbmamhldejpgomae"];
pub const FIREFOX_ID: &str = "clipper@quire.bhanunexus.github.io";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Chrome,
    Firefox,
}

#[derive(Debug, Clone)]
struct Browser {
    name: &'static str,
    family: Family,
    profile_folder: PathBuf,
    manifest: PathBuf,
    registry_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    OurExtension,
    OtherExtension,
}

pub fn browser_caller(args: &[String]) -> Option<Caller> {
    let first = args.first()?;
    let is_ours = if let Some(id) = first.strip_prefix("chrome-extension://") {
        CHROME_IDS.contains(&id.trim_end_matches('/'))
    } else if args.len() == 2 && is_our_manifest(Path::new(first)) {
        let firefox_extension_id = &args[1];
        firefox_extension_id == FIREFOX_ID
    } else {
        return None;
    };
    Some(if is_ours { Caller::OurExtension } else { Caller::OtherExtension })
}

fn is_our_manifest(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name.to_string_lossy() == format!("{HOST}.json"))
}

fn browsers() -> Vec<Browser> {
    let Some(dirs) = directories::BaseDirs::new() else { return Vec::new() };
    let home = dirs.home_dir();
    if cfg!(windows) {
        let Some(config) = crate::settings::config_dir() else { return Vec::new() };
        return windows(&config.join("clipper"));
    }
    if cfg!(target_os = "macos") { macos(&home.join("Library/Application Support")) } else { linux(home, dirs.config_dir()) }
}

fn linux(home: &Path, config: &Path) -> Vec<Browser> {
    let mut all: Vec<Browser> = [
        ("Chrome", "google-chrome"),
        ("Chromium", "chromium"),
        ("Brave", "BraveSoftware/Brave-Browser"),
        ("Edge", "microsoft-edge"),
        ("Vivaldi", "vivaldi"),
    ]
    .map(|(name, dir)| at(name, Family::Chrome, config.join(dir), "NativeMessagingHosts"))
    .into();
    all.push(at("Firefox", Family::Firefox, home.join(".mozilla"), "native-messaging-hosts"));
    all
}

fn macos(support: &Path) -> Vec<Browser> {
    let mut all: Vec<Browser> = [
        ("Chrome", "Google/Chrome"),
        ("Chromium", "Chromium"),
        ("Brave", "BraveSoftware/Brave-Browser"),
        ("Edge", "Microsoft Edge"),
        ("Vivaldi", "Vivaldi"),
    ]
    .map(|(name, dir)| at(name, Family::Chrome, support.join(dir), "NativeMessagingHosts"))
    .into();
    let manifest = support.join("Mozilla/NativeMessagingHosts").join(format!("{HOST}.json"));
    all.push(Browser { name: "Firefox", family: Family::Firefox, profile_folder: support.join("Firefox"), manifest, registry_key: None });
    all
}

fn windows(dir: &Path) -> Vec<Browser> {
    [
        ("Chrome, Brave, Vivaldi", Family::Chrome, "chrome", "Google\\Chrome"),
        ("Chromium", Family::Chrome, "chromium", "Chromium"),
        ("Edge", Family::Chrome, "edge", "Microsoft\\Edge"),
        ("Firefox", Family::Firefox, "firefox", "Mozilla"),
    ]
    .map(|(name, family, sub, vendor)| Browser {
        name,
        family,
        profile_folder: PathBuf::new(),
        manifest: dir.join(sub).join(format!("{HOST}.json")),
        registry_key: Some(format!("HKCU\\Software\\{vendor}\\NativeMessagingHosts\\{HOST}")),
    })
    .into()
}

fn at(name: &'static str, family: Family, profile_folder: PathBuf, hosts: &str) -> Browser {
    let manifest = profile_folder.join(hosts).join(format!("{HOST}.json"));
    Browser { name, family, profile_folder, manifest, registry_key: None }
}

fn manifest(family: Family, program: &Path) -> String {
    let mut m = json!({
        "name": HOST,
        "description": "Saves web pages to Quire",
        "path": program,
        "type": "stdio",
    });
    match family {
        Family::Chrome => m["allowed_origins"] = CHROME_IDS.iter().map(|id| format!("chrome-extension://{id}/")).collect(),
        Family::Firefox => m["allowed_extensions"] = json!([FIREFOX_ID]),
    }
    format!("{m:#}\n")
}

pub fn running_appimage() -> Option<PathBuf> {
    let mounted_at = std::env::var_os("APPDIR").map(PathBuf::from)?;
    let image = std::env::var_os("APPIMAGE").map(PathBuf::from)?;
    appimage_of(&std::env::current_exe().ok()?, &mounted_at, image)
}

fn appimage_of(program: &Path, mounted_at: &Path, image: PathBuf) -> Option<PathBuf> {
    (!mounted_at.as_os_str().is_empty() && program.starts_with(mounted_at)).then_some(image)
}

fn native_host_program() -> Result<PathBuf, String> {
    if Path::new("/.flatpak-info").exists() {
        return Err(
            "The Flatpak can't connect browsers, because it is kept apart from them. Use the .deb, the AppImage or the archive.".into()
        );
    }
    if let Some(image) = running_appimage() {
        return Ok(image);
    }
    let here = std::env::current_exe().map_err(|e| format!("Quire can't find its own program: {e}"))?;
    let cli = here.with_file_name(format!("quire-cli{}", std::env::consts::EXE_SUFFIX));
    if cli.is_file() { Ok(cli) } else { Err(format!("{} is missing, and the clipper needs it. Install Quire again.", cli.display())) }
}

pub fn connect() -> Result<Vec<&'static str>, String> {
    connect_to(&browsers(), &native_host_program()?)
}

fn connect_to(browsers: &[Browser], program: &Path) -> Result<Vec<&'static str>, String> {
    let mut done = Vec::new();
    for b in browsers.iter().filter(|b| b.registry_key.is_some() || b.profile_folder.is_dir()) {
        let text = manifest(b.family, program);
        quire_base::fs::write_atomic(&b.manifest, text.as_bytes(), quire_base::fs::Options::STATE)
            .map_err(|e| format!("Couldn't connect {}: {e}", b.name))?;
        if let Some(key) = &b.registry_key {
            registry(&["add", key, "/ve", "/t", "REG_SZ", "/d", &b.manifest.to_string_lossy(), "/f"])
                .map_err(|e| format!("Couldn't connect {}: {e}", b.name))?;
        }
        done.push(b.name);
    }
    if done.is_empty() {
        Err("No supported browser was found. Quire works with Chrome, Chromium, Edge, Brave, Vivaldi and Firefox.".into())
    } else {
        Ok(done)
    }
}

pub fn disconnect() -> Result<(), String> {
    disconnect_from(&browsers())
}

fn disconnect_from(browsers: &[Browser]) -> Result<(), String> {
    for b in browsers.iter().filter(|b| b.manifest.is_file()) {
        if let Some(key) = &b.registry_key {
            registry(&["delete", key, "/f"]).map_err(|e| format!("Couldn't disconnect {}: {e}", b.name))?;
        }
        std::fs::remove_file(&b.manifest).map_err(|e| format!("Couldn't disconnect {}: {e}", b.name))?;
    }
    Ok(())
}

pub fn connected() -> Vec<&'static str> {
    browsers().iter().filter(|b| b.manifest.is_file()).map(|b| b.name).collect()
}

pub fn point_connected_browsers_at_this_install() -> Result<(), String> {
    let on: Vec<Browser> = browsers().into_iter().filter(|b| b.manifest.is_file()).collect();
    if on.is_empty() {
        return Ok(());
    }
    let program = native_host_program()?;
    let stale: Vec<Browser> =
        on.into_iter().filter(|b| std::fs::read_to_string(&b.manifest).ok() != Some(manifest(b.family, &program))).collect();
    if stale.is_empty() { Ok(()) } else { connect_to(&stale, &program).map(drop) }
}

#[expect(
    clippy::disallowed_methods,
    reason = "Windows' own registry tool, by its full path, with fixed arguments; unsafe registry calls are not allowed here"
)]
fn registry(args: &[&str]) -> Result<(), String> {
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from);
    let mut cmd = std::process::Command::new(root.join("System32").join("reg.exe"));
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_used_browsers_are_connected_and_only_to_our_extension() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".config");
        std::fs::create_dir_all(config.join("google-chrome")).unwrap();
        std::fs::create_dir_all(home.path().join(".mozilla")).unwrap();
        let all = linux(home.path(), &config);
        assert_eq!(connect_to(&all, Path::new("/opt/quire-cli")).unwrap(), ["Chrome", "Firefox"]);
        assert!(!config.join("chromium").exists());
        let read = |p: &str| -> serde_json::Value { serde_json::from_slice(&std::fs::read(home.path().join(p)).unwrap()).unwrap() };
        let chrome = read(".config/google-chrome/NativeMessagingHosts/io.github.bhanunexus.quire.json");
        assert_eq!(chrome["path"], "/opt/quire-cli");
        assert_eq!(chrome["allowed_origins"], json!([format!("chrome-extension://{}/", CHROME_IDS[0])]));
        let firefox = read(".mozilla/native-messaging-hosts/io.github.bhanunexus.quire.json");
        assert_eq!(firefox["allowed_extensions"], json!([FIREFOX_ID]));
        disconnect_from(&all).unwrap();
        assert!(all.iter().all(|b| !b.manifest.exists()));
        let unused = home.path().join("unused");
        assert!(connect_to(&linux(&unused, &unused), Path::new("/x")).is_err(), "no browser");
    }

    #[test]
    fn a_browsers_call_is_told_from_a_command() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            browser_caller(&args(&[&format!("chrome-extension://{}/", CHROME_IDS[0]), "--parent-window=0"])),
            Some(Caller::OurExtension)
        );
        assert_eq!(browser_caller(&args(&["chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/"])), Some(Caller::OtherExtension));
        let path = format!("/home/me/.mozilla/native-messaging-hosts/{HOST}.json");
        assert_eq!(browser_caller(&args(&[&path, FIREFOX_ID])), Some(Caller::OurExtension));
        assert_eq!(browser_caller(&args(&[&path, "other@example.org"])), Some(Caller::OtherExtension));
        assert_eq!(browser_caller(&args(&["capture", "/vault", "hello"])), None);
        assert_eq!(browser_caller(&[]), None);
    }

    #[test]
    fn an_appimage_inherited_from_another_app_is_not_ours() {
        let image = PathBuf::from("/home/me/Quire.AppImage");
        let ours = Path::new("/tmp/.mount_Quire1/usr/bin/quire");
        assert_eq!(appimage_of(ours, Path::new("/tmp/.mount_Quire1"), image.clone()), Some(image.clone()));
        assert_eq!(appimage_of(Path::new("/usr/bin/quire"), Path::new("/tmp/.mount_Other2"), image.clone()), None);
        assert_eq!(appimage_of(ours, Path::new(""), image), None);
    }

    #[test]
    fn the_extension_has_the_allowed_ids() {
        use base64::Engine as _;
        let text = include_str!("../../../extension/manifest.json");
        let m: serde_json::Value = serde_json::from_str(text).unwrap();
        let key = base64::engine::general_purpose::STANDARD.decode(m["key"].as_str().unwrap()).unwrap();
        let id: String =
            quire_base::enc::sha256_hex(&key)[..32].chars().map(|c| char::from(b'a' + c.to_digit(16).unwrap() as u8)).collect();
        assert_eq!(id, CHROME_IDS[0]);
        assert_eq!(m["browser_specific_settings"]["gecko"]["id"], FIREFOX_ID);
    }
}
