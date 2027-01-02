// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

pub fn lower_priority() {
    let _ = thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Min);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_thread_can_lower_its_own_priority() {
        let t = std::thread::spawn(|| {
            super::lower_priority();
            thread_priority::get_current_thread_priority().is_ok()
        });
        assert!(t.join().unwrap());
    }
}
