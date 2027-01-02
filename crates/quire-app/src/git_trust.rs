// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE: &str = "git-trust.toml";
pub const ID_FILE: &str = "quire-trust";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoDirs {
    root: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

impl RepoDirs {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    pub fn outside_root(&self) -> Vec<&Path> {
        let mut v: Vec<&Path> = Vec::new();
        for d in [self.git_dir(), self.common_dir()] {
            if !d.starts_with(&self.root) && !v.contains(&d) {
                v.push(d);
            }
        }
        v
    }
}

const SHA1_HEX_DIGITS: usize = 40;
const SHA256_HEX_DIGITS: usize = 64;
const LARGEST_POINTER_FILE: u64 = 4096;

fn read_pointer_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut b = Vec::new();
    std::fs::File::open(path)?.take(LARGEST_POINTER_FILE + 1).read_to_end(&mut b)?;
    if b.len() as u64 > LARGEST_POINTER_FILE {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "too large"));
    }
    Ok(b)
}

#[cfg_attr(unix, expect(clippy::unnecessary_wraps, reason = "None on Windows, for bytes that aren't UTF-8"))]
fn path_from_bytes(b: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(b)))
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(b).ok().map(PathBuf::from)
    }
}

fn path_on_the_only_line(mut b: &[u8]) -> Option<PathBuf> {
    while let [rest @ .., b'\n' | b'\r'] = b {
        b = rest;
    }
    if b.is_empty() || b.iter().any(|c| matches!(c, b'\n' | b'\r' | 0)) {
        return None;
    }
    path_from_bytes(b)
}

fn exists_or_dangles(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn has_a_head_git_accepts(dir: &Path) -> bool {
    let head = dir.join("HEAD");
    let Ok(meta) = std::fs::symlink_metadata(&head) else { return false };
    if meta.file_type().is_symlink() && std::fs::read_link(&head).is_ok_and(|t| t.starts_with("refs")) {
        return true;
    }
    let Ok(b) = read_pointer_file(&head) else { return false };
    if let Some(rest) = b.strip_prefix(b"ref:") {
        return rest.trim_ascii_start().starts_with(b"refs/");
    }
    let hex_digits = b.iter().take_while(|c| c.is_ascii_hexdigit()).count();
    hex_digits == SHA1_HEX_DIGITS || hex_digits == SHA256_HEX_DIGITS
}

fn git_folder(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    if !has_a_head_git_accepts(dir) {
        return None;
    }
    let common = match read_pointer_file(&dir.join("commondir")) {
        Ok(b) => dir.join(path_on_the_only_line(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => dir.to_path_buf(),
        Err(_) => return None,
    };
    if !common.join("objects").is_dir() || !common.join("refs").is_dir() {
        return None;
    }
    Some((dir.canonicalize().ok()?, common.canonicalize().ok()?))
}

fn gitfile_target(dot: &Path) -> Option<PathBuf> {
    let b = read_pointer_file(dot).ok()?;
    let path = path_on_the_only_line(b.strip_prefix(b"gitdir: ")?)?;
    Some(dot.parent()?.join(path))
}

fn looks_like_a_bare_repository(dir: &Path) -> bool {
    exists_or_dangles(&dir.join("HEAD")) && (exists_or_dangles(&dir.join("objects")) || exists_or_dangles(&dir.join("refs")))
}

pub fn find_repo(dir: &Path) -> Option<RepoDirs> {
    let start = dir.canonicalize().ok()?;
    for d in start.ancestors() {
        let dot = d.join(".git");
        let (git_dir, common_dir) = match std::fs::symlink_metadata(&dot) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if looks_like_a_bare_repository(d) {
                    return None;
                }
                continue;
            }
            Err(_) => return None,
            Ok(_) => {
                let target = std::fs::metadata(&dot).ok()?;
                if target.is_dir() {
                    git_folder(&dot)?
                } else if target.is_file() {
                    git_folder(&gitfile_target(&dot)?)?
                } else {
                    return None;
                }
            }
        };
        return Some(RepoDirs { root: d.to_path_buf(), git_dir, common_dir });
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    root: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    id: String,
}

impl Entry {
    fn has_the_paths_of(&self, r: &RepoDirs) -> bool {
        self.root == r.root && self.git_dir == r.git_dir && self.common_dir == r.common_dir
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default)]
    trusted: Vec<Entry>,
    #[serde(flatten)]
    other: toml::Table,
}

const HEADER: &str = "# Git repositories trusted on this computer: Quire runs git only in these.\n\
                      # Remove an entry (or use \"Stop trusting this repository\" in Quire's Git tab) to stop.\n\n";

fn id_in_git_folder(repo: &RepoDirs) -> Option<String> {
    let b = read_pointer_file(&repo.git_dir.join(ID_FILE)).ok()?;
    let id = std::str::from_utf8(&b).ok()?.trim();
    (!id.is_empty()).then(|| id.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustStore {
    path: Option<PathBuf>,
}

impl Default for TrustStore {
    fn default() -> Self {
        Self { path: crate::settings::config_dir().filter(|_| !cfg!(test)).map(|d| d.join(FILE)) }
    }
}

impl TrustStore {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: Some(path.into()) }
    }

    fn load(&self) -> Result<TrustFile, String> {
        let Some(path) = &self.path else { return Ok(TrustFile::default()) };
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| format!("{} can't be read: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TrustFile::default()),
            Err(e) => Err(format!("{} can't be read: {e}", path.display())),
        }
    }

    fn save(&self, file: &TrustFile) -> Result<(), String> {
        let path = self.path.as_ref().ok_or("Quire has no settings folder on this computer to remember that in")?;
        let body = toml::to_string(file).map_err(|e| format!("Couldn't write the list of trusted repositories: {e}"))?;
        quire_base::fs::write_atomic(path, format!("{HEADER}{body}").as_bytes(), quire_base::fs::Options::STATE)
            .map_err(|e| format!("Couldn't write {}: {e}", path.display()))
    }

    pub fn is_trusted(&self, repo: &RepoDirs) -> bool {
        let Some(id) = id_in_git_folder(repo) else { return false };
        self.load().is_ok_and(|f| f.trusted.iter().any(|e| e.has_the_paths_of(repo) && e.id == id))
    }

    pub fn trust(&self, repo: &RepoDirs) -> Result<(), String> {
        if self.path.is_none() {
            return Err("Quire has no settings folder on this computer to remember that in".into());
        }
        let mut f = self.load()?;
        if self.is_trusted(repo) {
            return Ok(());
        }
        let id = quire_sync::FileId::random().map_err(|e| format!("Couldn't make a random id: {e}"))?.0;
        let id_path = repo.git_dir.join(ID_FILE);
        quire_base::fs::write_atomic(&id_path, format!("{id}\n").as_bytes(), quire_base::fs::Options::STATE)
            .map_err(|e| format!("Couldn't write {}: {e}", id_path.display()))?;
        f.trusted.retain(|e| !e.has_the_paths_of(repo));
        f.trusted.push(Entry { root: repo.root.clone(), git_dir: repo.git_dir.clone(), common_dir: repo.common_dir.clone(), id });
        self.save(&f)
    }

    pub fn untrust(&self, repo: &RepoDirs) -> Result<(), String> {
        let mut f = self.load()?;
        let (gone, kept): (Vec<Entry>, Vec<Entry>) = std::mem::take(&mut f.trusted).into_iter().partition(|e| e.has_the_paths_of(repo));
        f.trusted = kept;
        if gone.is_empty() {
            return Ok(());
        }
        self.save(&f)?;
        if id_in_git_folder(repo).is_some_and(|id| gone.iter().any(|e| e.id == id)) {
            crate::dropped::leftover(std::fs::remove_file(repo.git_dir.join(ID_FILE)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_git_dir(dir: &Path) {
        std::fs::create_dir_all(dir.join("objects")).unwrap();
        std::fs::create_dir_all(dir.join("refs/heads")).unwrap();
        std::fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    #[test]
    fn repositories_are_found_without_git() {
        let t = tempfile::tempdir().unwrap();
        let top = t.path().canonicalize().unwrap();
        std::fs::create_dir_all(top.join("plain/notes")).unwrap();
        assert_eq!(find_repo(&top.join("plain/notes")), None);
        fake_git_dir(&top.join("r/.git"));
        std::fs::create_dir_all(top.join("r/notes/daily")).unwrap();
        let r = find_repo(&top.join("r/notes/daily")).unwrap();
        assert_eq!((r.root(), r.git_dir(), r.common_dir()), (&*top.join("r"), &*top.join("r/.git"), &*top.join("r/.git")));
        assert_eq!(r.outside_root(), Vec::<&Path>::new());
        let wt = top.join("r/.git/worktrees/w");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join("HEAD"), "ref: refs/heads/w\n").unwrap();
        std::fs::write(wt.join("commondir"), "../..\n").unwrap();
        std::fs::create_dir_all(top.join("w")).unwrap();
        std::fs::write(top.join("w/.git"), format!("gitdir: {}\n", wt.display())).unwrap();
        let w = find_repo(&top.join("w")).unwrap();
        assert_eq!((w.root(), w.git_dir(), w.common_dir()), (&*top.join("w"), &*wt, &*top.join("r/.git")));
        assert_eq!(w.outside_root(), [&*wt, &*top.join("r/.git")]);
        std::fs::create_dir_all(top.join("r/sub")).unwrap();
        fake_git_dir(&top.join("r/.git/modules/sub"));
        std::fs::write(top.join("r/sub/.git"), "gitdir: ../.git/modules/sub\n").unwrap();
        assert_eq!(find_repo(&top.join("r/sub")).unwrap().git_dir(), top.join("r/.git/modules/sub"));
        std::fs::write(top.join("r/.git/modules/sub/HEAD"), format!("{}\n", "a".repeat(40))).unwrap();
        assert!(find_repo(&top.join("r/sub")).is_some(), "a detached HEAD");
        fake_git_dir(&top.join("r/notes/daily"));
        assert_eq!(find_repo(&top.join("r/notes/daily")), None, "git would use this folder as a repository");
        assert_eq!(find_repo(&top.join("r/notes")).unwrap().root(), top.join("r"));
    }

    #[test]
    fn find_repo_fails_closed() {
        let t = tempfile::tempdir().unwrap();
        let top = t.path().canonicalize().unwrap();
        fake_git_dir(&top.join("r/.git"));
        let case = |name: &str, make: &dyn Fn(&Path)| {
            let d = top.join("r").join(name);
            std::fs::create_dir_all(&d).unwrap();
            make(&d);
            assert_eq!(find_repo(&d), None, "{name}");
        };
        case("no-refs", &|d| {
            std::fs::create_dir_all(d.join(".git/objects")).unwrap();
            std::fs::write(d.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        });
        case("junk-head", &|d| {
            fake_git_dir(&d.join(".git"));
            std::fs::write(d.join(".git/HEAD"), "junk\n").unwrap();
        });
        case("empty-dot-git", &|d| std::fs::create_dir_all(d.join(".git")).unwrap());
        for (name, text) in [
            ("two-spaces", "gitdir:  ../../.git\n"),
            ("trailing-space", "gitdir: ../../.git \n"),
            ("no-space", "gitdir:../../.git\n"),
            ("two-lines", "gitdir: ../../.git\nmore\n"),
            ("empty", "gitdir: \n"),
        ] {
            case(name, &|d| std::fs::write(d.join(".git"), text).unwrap());
        }
        case("commondir-dir", &|d| {
            fake_git_dir(&d.join(".git"));
            std::fs::create_dir_all(d.join(".git/commondir")).unwrap();
        });
        case("commondir-empty", &|d| {
            fake_git_dir(&d.join(".git"));
            std::fs::write(d.join(".git/commondir"), "\n").unwrap();
        });
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            case("dangling-dot-git", &|d| symlink(d.join("nowhere"), d.join(".git")).unwrap());
            let d = top.join("r/unborn");
            std::fs::create_dir_all(d.join(".git/objects")).unwrap();
            std::fs::create_dir_all(d.join(".git/refs/heads")).unwrap();
            symlink("refs/heads/not-born-yet", d.join(".git/HEAD")).unwrap();
            assert_eq!(find_repo(&d).unwrap().root(), d, "found as its own repository, not the one above");
            case("bare-dangling-head", &|d| {
                std::fs::create_dir_all(d.join("refs")).unwrap();
                symlink("refs/heads/not-born-yet", d.join("HEAD")).unwrap();
            });
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let d = top.join("r/bytes");
            fake_git_dir(&d.join(".git"));
            let raw = std::ffi::OsStr::from_bytes(b"other\xff");
            fake_git_dir(&top.join("r").join(raw));
            std::fs::write(d.join(".git/commondir"), b"../../other\xff\n").unwrap();
            assert_eq!(find_repo(&d).unwrap().common_dir(), top.join("r").join(raw));
        }
        case("bare-head-file", &|d| {
            std::fs::write(d.join("HEAD"), "x").unwrap();
            std::fs::create_dir_all(d.join("objects")).unwrap();
        });
    }

    #[test]
    fn trust_is_kept_per_repository() {
        let t = tempfile::tempdir().unwrap();
        let top = t.path().canonicalize().unwrap();
        fake_git_dir(&top.join("a/.git"));
        fake_git_dir(&top.join("b/.git"));
        let (a, b) = (find_repo(&top.join("a")).unwrap(), find_repo(&top.join("b")).unwrap());
        let store = TrustStore::at(top.join("cfg").join(FILE));
        assert!(!store.is_trusted(&a));
        store.trust(&a).unwrap();
        store.trust(&a).unwrap();
        assert!(store.is_trusted(&a) && !store.is_trusted(&b));
        let text = std::fs::read_to_string(top.join("cfg").join(FILE)).unwrap();
        assert_eq!(text.matches("[[trusted]]").count(), 1, "{text}");
        let id = std::fs::read_to_string(top.join("a/.git").join(ID_FILE)).unwrap();
        assert!(text.contains(id.trim()));
        assert!(TrustStore::at(top.join("cfg").join(FILE)).is_trusted(&a), "another window agrees");
        std::fs::remove_dir_all(top.join("a/.git")).unwrap();
        fake_git_dir(&top.join("a/.git"));
        let replaced = find_repo(&top.join("a")).unwrap();
        assert_eq!(replaced, a);
        assert!(!store.is_trusted(&replaced));
        std::fs::write(top.join("a/.git").join(ID_FILE), "guessed\n").unwrap();
        assert!(!store.is_trusted(&replaced));
        store.trust(&replaced).unwrap();
        assert!(store.is_trusted(&replaced));
        let text = std::fs::read_to_string(top.join("cfg").join(FILE)).unwrap();
        assert_eq!(text.matches("[[trusted]]").count(), 1, "{text}");
        store.untrust(&a).unwrap();
        assert!(!store.is_trusted(&a));
        assert!(!top.join("a/.git").join(ID_FILE).exists());
        let nowhere_to_keep_it = TrustStore::default();
        assert!(!nowhere_to_keep_it.is_trusted(&a));
        assert!(nowhere_to_keep_it.trust(&a).is_err());
        assert!(!top.join("a/.git").join(ID_FILE).exists());
        std::fs::write(top.join("cfg").join(FILE), "not = [toml").unwrap();
        assert!(!store.is_trusted(&a));
        assert!(store.trust(&a).is_err());
        assert_eq!(std::fs::read_to_string(top.join("cfg").join(FILE)).unwrap(), "not = [toml");
    }
}
