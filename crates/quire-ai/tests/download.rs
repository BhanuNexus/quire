// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![cfg(feature = "client")]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use quire_ai::catalog::{Catalog, CatalogEntry, Purpose};
use quire_ai::download::{
    Control, DownloadError, Downloader, Installed1, Manifest, install_from_files, install_from_files_if, partial_bytes, sha256_file,
    verify_for_load,
};

#[derive(Clone, Copy)]
enum Behaviour {
    Ok,
    DropAfterBytes(usize),
    WrongBytesOfTheSameLength,
    FourKibEvery50Ms,
    IgnoreRange,
    Status(u16),
}

#[expect(clippy::unwrap_used, reason = "a test helper: any failure should fail the test")]
fn server(body: Vec<u8>, plan: Vec<Behaviour>) -> (String, mpsc::Receiver<(String, Option<String>)>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for (stream, b) in l.incoming().zip(plan) {
            let mut s = stream.unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap_or_default().to_string();
            let mut range = None;
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h == "\r\n" || h.is_empty() {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("range:") {
                    range = Some(v.trim().to_string());
                }
            }
            tx.send((path, range.clone())).unwrap();
            if let Behaviour::Status(code) = b {
                let _ = write!(s, "HTTP/1.1 {code} Gone\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                continue;
            }
            let data: Vec<u8> = match b {
                Behaviour::WrongBytesOfTheSameLength => body.iter().map(|x| x ^ 0xff).collect(),
                _ => body.clone(),
            };
            let start = match (b, &range) {
                (Behaviour::IgnoreRange, _) | (_, None) => None,
                (_, Some(r)) => r.trim_start_matches("bytes=").trim_end_matches('-').parse::<usize>().ok(),
            };
            let (status, slice) = match start {
                Some(st) if st >= data.len() => {
                    let _ = write!(s, "HTTP/1.1 416 Range Not Satisfiable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                    continue;
                }
                Some(st) => ("206 Partial Content", &data[st..]),
                None => ("200 OK", &data[..]),
            };
            let _ = write!(
                s,
                "HTTP/1.1 {status}\r\ncontent-type: application/octet-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                slice.len()
            );
            match b {
                Behaviour::DropAfterBytes(n) => {
                    let _ = s.write_all(&slice[..n.min(slice.len())]);
                    let _ = s.flush();
                    drop(s);
                }
                Behaviour::FourKibEvery50Ms => {
                    for chunk in slice.chunks(4096) {
                        if s.write_all(chunk).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                _ => {
                    let _ = s.write_all(slice);
                }
            }
        }
    });
    (addr, rx)
}

#[expect(clippy::unwrap_used, reason = "a test helper: any failure should fail the test")]
fn sha(bytes: &[u8]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("x");
    std::fs::write(&p, bytes).unwrap();
    sha256_file(&p).unwrap()
}

#[expect(clippy::unwrap_used, reason = "a test helper: any failure should fail the test")]
fn entry(id: &str, url: &str, body: &[u8]) -> CatalogEntry {
    let mut c = Catalog::parse(&format!(
        "format = 1\n[[model]]\nid = \"{id}\"\npurpose = \"embed\"\nlabel = \"Test\"\nlicence = \"MIT\"\nram_mb = 1\n[[model.files]]\nname = \"model.bin\"\nurl = \"{url}\"\nsha256 = \"{}\"\nsize = {}\n",
        sha(body),
        body.len()
    ))
    .unwrap();
    c.models.remove(0)
}

#[expect(clippy::unwrap_used, reason = "a test helper: any failure should fail the test")]
fn data(n: usize) -> Vec<u8> {
    (0..n).map(|i| u8::try_from(i * 7 % 251).unwrap()).collect()
}

fn installed(models: &Path, e: &CatalogEntry) -> bool {
    Manifest::load(models).is_installed(models, e)
}

#[test]
fn resumes_with_range_after_a_dropped_connection() {
    let body = data(300_000);
    let (addr, seen) = server(body.clone(), vec![Behaviour::DropAfterBytes(120_000), Behaviour::Ok]);
    let e = entry("m", &format!("{addr}/org/model/resolve/abc/model.bin"), &body);
    let models = tempfile::tempdir().unwrap();
    let d = Downloader::new("");
    let mut last = 0;
    let r = d.fetch(&e, models.path(), &Control::new(), &mut |p| {
        if let quire_ai::download::Progress::Bytes { done, .. } = p {
            last = done;
        }
    });
    assert!(matches!(r, Err(DownloadError::ConnectionLost { .. })), "{r:?}");
    assert!(r.unwrap_err().to_string().contains("What arrived is kept"));
    assert_eq!(partial_bytes(models.path(), &e), 120_000, "what arrived is kept");
    assert!(!installed(models.path(), &e));
    d.fetch(&e, models.path(), &Control::new(), &mut |p| {
        if let quire_ai::download::Progress::Bytes { done, .. } = p {
            last = done;
        }
    })
    .unwrap();
    assert_eq!(last, 300_000);
    assert_eq!(seen.recv().unwrap().1, None);
    assert_eq!(seen.recv().unwrap().1.as_deref(), Some("bytes=120000-"), "the second request resumes");
    assert!(installed(models.path(), &e));
    assert_eq!(std::fs::read(models.path().join("m/model.bin")).unwrap(), body);
    assert!(!models.path().join("m/model.bin.part").exists());
    d.fetch(&e, models.path(), &Control::new(), &mut |_| {}).expect("installed: nothing is fetched, the server has no more answers");
}

#[test]
fn a_server_that_ignores_range_restarts_cleanly() {
    let body = data(100_000);
    let (addr, _seen) = server(body.clone(), vec![Behaviour::DropAfterBytes(30_000), Behaviour::IgnoreRange]);
    let e = entry("m", &format!("{addr}/model.bin"), &body);
    let models = tempfile::tempdir().unwrap();
    let d = Downloader::new("");
    assert!(d.fetch(&e, models.path(), &Control::new(), &mut |_| {}).is_err());
    d.fetch(&e, models.path(), &Control::new(), &mut |_| {}).unwrap();
    assert_eq!(std::fs::read(models.path().join("m/model.bin")).unwrap(), body);
}

#[test]
fn a_wrong_hash_is_retried_once_then_rejected() {
    let body = data(50_000);
    let (addr, seen) = server(body.clone(), vec![Behaviour::WrongBytesOfTheSameLength, Behaviour::WrongBytesOfTheSameLength]);
    let e = entry("m", &format!("{addr}/model.bin"), &body);
    let models = tempfile::tempdir().unwrap();
    let r = Downloader::new("").fetch(&e, models.path(), &Control::new(), &mut |_| {});
    assert_eq!(r, Err(DownloadError::Checksum { model: "Test".into(), file: "model.bin".into() }));
    assert!(r.unwrap_err().to_string().contains("changed or was removed"));
    assert_eq!(seen.try_iter().count(), 2, "one retry");
    assert!(!models.path().join("m/model.bin").exists() && !models.path().join("m/model.bin.part").exists());
    assert!(!installed(models.path(), &e));
}

#[test]
fn a_file_gone_at_its_source_stops_at_once_with_one_message() {
    for code in [404, 410] {
        let body = data(50_000);
        let (addr, seen) = server(body.clone(), vec![Behaviour::DropAfterBytes(20_000), Behaviour::Status(code), Behaviour::Ok]);
        let e = entry("m", &format!("{addr}/model.bin"), &body);
        let models = tempfile::tempdir().unwrap();
        let d = Downloader::new("");
        assert!(d.fetch(&e, models.path(), &Control::new(), &mut |_| {}).is_err());
        assert!(models.path().join("m/model.bin.part").exists());
        let r = d.fetch(&e, models.path(), &Control::new(), &mut |_| {});
        assert_eq!(r, Err(DownloadError::Gone { model: "Test".into(), file: "model.bin".into() }), "{code}");
        assert_eq!(
            r.unwrap_err().to_string(),
            "Quire can't download Test: the file at its source changed or was removed. An update of Quire will fix this."
        );
        assert_eq!(seen.try_iter().count(), 2, "{code}: no retry");
        assert!(!models.path().join("m/model.bin.part").exists() && !installed(models.path(), &e));
    }
}

#[test]
fn a_swapped_model_file_is_refused_before_it_loads() {
    let body = data(60_000);
    let (addr, _seen) = server(body.clone(), vec![Behaviour::Ok]);
    let e = entry("m", &format!("{addr}/model.bin"), &body);
    let models = tempfile::tempdir().unwrap();
    Downloader::new("").fetch(&e, models.path(), &Control::new(), &mut |_| {}).unwrap();
    let file = models.path().join("m/model.bin");
    let stamp = |m: &Path| Manifest::load(m).models["m"].stamps["model.bin"];
    let recorded = stamp(models.path());
    assert_eq!(recorded.size, 60_000, "the download records its stamp");
    assert_eq!(verify_for_load(models.path(), &e), Ok(()));
    let later = std::time::SystemTime::now() + Duration::from_hours(1);
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(later).unwrap();
    assert_eq!(verify_for_load(models.path(), &e), Ok(()));
    assert_ne!(stamp(models.path()).mtime_ms, recorded.mtime_ms, "touched, same bytes: accepted and the new time recorded");
    let mut same_size_other_bytes = body;
    same_size_other_bytes[100] ^= 0xff;
    std::fs::write(&file, &same_size_other_bytes).unwrap();
    let err = verify_for_load(models.path(), &e).unwrap_err();
    assert!(err.contains("changed on this computer") && err.contains("download it again"), "{err}");
    std::fs::remove_file(&file).unwrap();
    assert!(verify_for_load(models.path(), &e).is_err());
    assert!(verify_for_load(tempfile::tempdir().unwrap().path(), &e).unwrap_err().contains("isn't installed"));
}

#[test]
fn pause_keeps_the_part_and_cancel_deletes_it() {
    let body = data(400_000);
    let (addr, _seen) = server(body.clone(), vec![Behaviour::FourKibEvery50Ms, Behaviour::FourKibEvery50Ms]);
    let e = entry("m", &format!("{addr}/model.bin"), &body);
    let models = tempfile::tempdir().unwrap();
    let d = Downloader::new("");
    let ctl = Control::new();
    let r = d.fetch(&e, models.path(), &ctl, &mut |p| {
        if matches!(p, quire_ai::download::Progress::Bytes { done, .. } if done > 20_000) {
            ctl.pause();
        }
    });
    assert_eq!(r, Err(DownloadError::Paused));
    assert!(partial_bytes(models.path(), &e) > 20_000);
    let ctl = Control::new();
    let started = std::time::Instant::now();
    let r = d.fetch(&e, models.path(), &ctl, &mut |p| {
        if matches!(p, quire_ai::download::Progress::Bytes { done, .. } if done > 60_000) {
            ctl.cancel();
        }
    });
    assert_eq!(r, Err(DownloadError::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(5), "cancel is prompt");
    assert_eq!(partial_bytes(models.path(), &e), 0, "cancel deletes what arrived");
}

#[test]
fn mirrors_keep_path_and_hash_and_unpinned_models_never_download() {
    let body = data(10_000);
    let (mirror, seen) = server(body.clone(), vec![Behaviour::Ok]);
    let e = entry("m", "https://huggingface.co/org/repo/resolve/abc/model.bin", &body);
    let models = tempfile::tempdir().unwrap();
    Downloader::new(&format!("{mirror}/")).fetch(&e, models.path(), &Control::new(), &mut |_| {}).unwrap();
    assert_eq!(seen.recv().unwrap().0, "/org/repo/resolve/abc/model.bin");
    let mut unpinned = e;
    unpinned.files[0].sha256.clear();
    assert_eq!(Downloader::new("").fetch(&unpinned, models.path(), &Control::new(), &mut |_| {}), Err(DownloadError::NotPinned));
}

#[test]
fn install_from_file_matches_by_hash() {
    let body = data(20_000);
    let e = entry("bge", "https://example.org/model.bin", &body);
    let catalog = Catalog { format: 1, models: vec![e.clone()] };
    let tmp = tempfile::tempdir().unwrap();
    let good = tmp.path().join("downloaded.bin");
    let other = tmp.path().join("other.bin");
    std::fs::write(&good, &body).unwrap();
    std::fs::write(&other, b"nope").unwrap();
    let models = tmp.path().join("models");
    let r = install_from_files(&catalog, &[good, other.clone()], &models);
    assert_eq!(r[0], Installed1::Ok { id: "bge".into(), file: "model.bin".into() });
    assert_eq!(r[1], Installed1::Unknown { path: other });
    assert!(installed(&models, &e));
    quire_ai::download::delete(&models, "bge").unwrap();
    assert!(!installed(&models, &e) && !models.join("bge").exists());
    let good = tmp.path().join("downloaded.bin");
    let r = install_from_files_if(&catalog, &[good], &models, &mut |e| Err(format!("{} refused", e.id)));
    assert!(matches!(&r[0], Installed1::Failed { error, .. } if error == "bge refused"), "{r:?}");
    assert!(!models.join("bge").exists() && !installed(&models, &e), "refused before copying: nothing is left behind");
}

#[test]
fn the_engine_is_unpacked_and_checked_against_its_binary_hash() {
    let binary = b"#!/bin/sh\necho engine\n".to_vec();
    let gz_bytes = gzip(&binary);
    let (addr, _seen) = server(gz_bytes.clone(), vec![Behaviour::Ok, Behaviour::Ok]);
    let mut e = quire_ai::catalog::engine_entry("0.9.0", "test-target", &format!("{} {} {}", sha(&gz_bytes), gz_bytes.len(), sha(&binary)));
    e.files[0].url = format!("{addr}/quire-ai-engine-test-target.gz");
    assert_eq!(e.purpose, Purpose::Engine);
    let models = tempfile::tempdir().unwrap();
    Downloader::new("").fetch(&e, models.path(), &Control::new(), &mut |_| {}).unwrap();
    let bin = models.path().join("engine").join(quire_ai::engine::ENGINE_BIN);
    assert_eq!(std::fs::read(&bin).unwrap(), binary);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&bin).unwrap().permissions().mode() & 0o111, 0o111, "executable");
    }
    let models2 = tempfile::tempdir().unwrap();
    let mut not_the_pinned_binary = e.clone();
    not_the_pinned_binary.other.insert(quire_ai::catalog::BINARY_SHA256.into(), "0".repeat(64).into());
    let r = Downloader::new("").fetch(&not_the_pinned_binary, models2.path(), &Control::new(), &mut |_| {});
    assert!(matches!(r, Err(DownloadError::Checksum { .. })), "{r:?}");
    assert!(!models2.path().join("engine").join(quire_ai::engine::ENGINE_BIN).exists());
}

#[test]
fn downloading_the_engine_again_replaces_the_one_from_another_version() {
    let models = tempfile::tempdir().unwrap();
    let bin = models.path().join("engine").join(quire_ai::engine::ENGINE_BIN);
    let mut pinned = Vec::new();
    for (version, binary) in [("0.9.0", b"old engine".as_slice()), ("0.10.0", b"new engine".as_slice())] {
        let gz_bytes = gzip(binary);
        let (addr, _seen) = server(gz_bytes.clone(), vec![Behaviour::Ok]);
        let pin = format!("{} {} {}", sha(&gz_bytes), gz_bytes.len(), sha(binary));
        let mut e = quire_ai::catalog::engine_entry(version, "test-target", &pin);
        e.files[0].url = format!("{addr}/quire-ai-engine-test-target.gz");
        assert!(!installed(models.path(), &e), "{version} is not here yet");
        Downloader::new("").fetch(&e, models.path(), &Control::new(), &mut |_| {}).unwrap();
        assert_eq!(std::fs::read(&bin).unwrap(), binary);
        assert!(installed(models.path(), &e));
        pinned.push(e);
    }
    assert!(!installed(models.path(), &pinned[0]), "the old one is gone");
}

#[test]
fn a_download_while_offline_says_so_in_plain_words() {
    let nobody_listens = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let e = entry("m", &format!("http://{nobody_listens}/model.bin"), &data(10));
    let models = tempfile::tempdir().unwrap();
    let r = Downloader::new("").fetch(&e, models.path(), &Control::new(), &mut |_| {});
    let words = r.unwrap_err().to_string();
    assert_eq!(words, format!("Quire couldn't reach {nobody_listens}. Nothing was lost: try again when you're online."));
}

#[expect(clippy::unwrap_used, reason = "a test helper: any failure should fail the test")]
fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}
