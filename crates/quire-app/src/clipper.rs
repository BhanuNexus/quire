// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Connecting browsers to Quire for the web clipper (`docs/design/0.15-clipper.md` §2).
//!
//! The extension talks to `quire-cli` through the browser's native messaging:
//! the browser starts the program named in a small file in its own folder,
//! and only for the extensions that file lists. So there is no port and no
//! token, and it works while Quire is closed. Those files are the setting:
//! the clipper is on for a browser when its file is there.

use std::path::{Path, PathBuf};

use serde_json::json;

pub const HOST: &str = "io.github.bhanunexus.quire";
/// Extension ids that may talk to Quire. The first is the one the `key` in
/// `extension/manifest.json` gives; a store adds its own.
pub const CHROME_IDS: &[&str] = &["gaaohjgepaccjfdbjbmamhldejpgomae"];
pub const FIREFOX_ID: &str = "clipper@quire.bhanunexus.github.io";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Chrome,
    Firefox,
}

/// A browser Quire can connect, and where its file goes.
#[derive(Debug, Clone)]
struct Browser {
    name: &'static str,
    family: Family,
    /// There when the browser has been used on this account.
    profile: PathBuf,
    manifest: PathBuf,
    /// Windows: the registry key that names the manifest.
    key: Option<String>,
}

/// Who a browser says is calling, when `args` are how a browser starts a
/// native host: `Some(true)` for Quire's own extension.
pub fn caller(args: &[String]) -> Option<bool> {
    let first = args.first()?;
    if let Some(id) = first.strip_prefix("chrome-extension://") {
        return Some(CHROME_IDS.contains(&id.trim_end_matches('/')));
    }
    // Firefox passes the manifest's path, then the extension's id.
    (args.len() == 2 && Path::new(first).file_name().is_some_and(|n| n.to_string_lossy() == format!("{HOST}.json")))
        .then(|| args[1] == FIREFOX_ID)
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
    // Firefox reads `Mozilla/`, which may not be there; its profiles are in `Firefox/`.
    let manifest = support.join("Mozilla/NativeMessagingHosts").join(format!("{HOST}.json"));
    all.push(Browser { name: "Firefox", family: Family::Firefox, profile: support.join("Firefox"), manifest, key: None });
    all
}

/// Windows browsers find the file through the registry. Brave and Vivaldi read Chrome's key.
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
        profile: PathBuf::new(),
        // Firefox passes this path to the host, which knows it by its name.
        manifest: dir.join(sub).join(format!("{HOST}.json")),
        key: Some(format!("HKCU\\Software\\{vendor}\\NativeMessagingHosts\\{HOST}")),
    })
    .into()
}

fn at(name: &'static str, family: Family, profile: PathBuf, hosts: &str) -> Browser {
    let manifest = profile.join(hosts).join(format!("{HOST}.json"));
    Browser { name, family, profile, manifest, key: None }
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

/// The program a browser starts: `quire-cli` next to this one, or the
/// `AppImage`, whose own start script passes a browser's call to it.
pub fn program() -> Result<PathBuf, String> {
    if Path::new("/.flatpak-info").exists() {
        return Err(
            "The Flatpak can't connect browsers, because it is kept apart from them. Use the .deb, the AppImage or the archive.".into()
        );
    }
    if let Some(image) = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file()) {
        return Ok(image);
    }
    let here = std::env::current_exe().map_err(|e| format!("Quire can't find its own program: {e}"))?;
    let cli = here.with_file_name(format!("quire-cli{}", std::env::consts::EXE_SUFFIX));
    if cli.is_file() { Ok(cli) } else { Err(format!("{} is missing, and the clipper needs it. Install Quire again.", cli.display())) }
}

/// Connect every browser used on this account. Their names, or why not.
pub fn connect() -> Result<Vec<&'static str>, String> {
    connect_to(&browsers(), &program()?)
}

fn connect_to(browsers: &[Browser], program: &Path) -> Result<Vec<&'static str>, String> {
    let mut done = Vec::new();
    for b in browsers.iter().filter(|b| b.key.is_some() || b.profile.is_dir()) {
        let text = manifest(b.family, program);
        quire_base::fs::write_atomic(&b.manifest, text.as_bytes(), quire_base::fs::Options::STATE)
            .map_err(|e| format!("Couldn't connect {}: {e}", b.name))?;
        if let Some(key) = &b.key {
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

/// Turn the clipper off in every browser.
pub fn disconnect() -> Result<(), String> {
    disconnect_from(&browsers())
}

fn disconnect_from(browsers: &[Browser]) -> Result<(), String> {
    for b in browsers.iter().filter(|b| b.manifest.is_file()) {
        if let Some(key) = &b.key {
            registry(&["delete", key, "/f"]).map_err(|e| format!("Couldn't disconnect {}: {e}", b.name))?;
        }
        std::fs::remove_file(&b.manifest).map_err(|e| format!("Couldn't disconnect {}: {e}", b.name))?;
    }
    Ok(())
}

/// The browsers that are connected.
pub fn connected() -> Vec<&'static str> {
    browsers().iter().filter(|b| b.manifest.is_file()).map(|b| b.name).collect()
}

/// Point connected browsers at where Quire is now (an update can move it).
pub fn refresh() -> Result<(), String> {
    let on: Vec<Browser> = browsers().into_iter().filter(|b| b.manifest.is_file()).collect();
    if on.is_empty() {
        return Ok(());
    }
    let program = program()?;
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
        assert_eq!(caller(&args(&[&format!("chrome-extension://{}/", CHROME_IDS[0]), "--parent-window=0"])), Some(true));
        assert_eq!(caller(&args(&["chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/"])), Some(false));
        let path = format!("/home/me/.mozilla/native-messaging-hosts/{HOST}.json");
        assert_eq!(caller(&args(&[&path, FIREFOX_ID])), Some(true));
        assert_eq!(caller(&args(&[&path, "other@example.org"])), Some(false));
        assert_eq!(caller(&args(&["capture", "/vault", "hello"])), None);
        assert_eq!(caller(&[]), None);
    }

    /// The id in the code is the one the extension's key gives.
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
