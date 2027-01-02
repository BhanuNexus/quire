// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]

use libfuzzer_sys::fuzz_target;
use quire_sync::compact::{Manifest, parse_name, parse_part};
use quire_sync::protocol::Revision;

fuzz_target!(|data: &[u8]| {
    if let Ok(r) = serde_json::from_slice::<Revision>(data) {
        let again = serde_json::to_vec(&r).expect("a revision serialises");
        let back = serde_json::from_slice::<Revision>(&again).expect("what was written reads back");
        assert_eq!(back, r);
    }
    if let Ok(m) = serde_json::from_slice::<Manifest>(data) {
        let again = serde_json::to_vec(&m).expect("a manifest serialises");
        assert_eq!(serde_json::from_slice::<Manifest>(&again).expect("what was written reads back"), m);
    }
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = parse_name(s);
        let _ = parse_part(s);
    }
});
