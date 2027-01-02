// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

fn main() {
    if quire_ai_engine::handle_args("quire-ai-engine") {
        return;
    }
    #[cfg(feature = "models")]
    quire_ai_engine::serve(quire_ai_engine::models::RealBackend::new(), None);
    #[cfg(not(feature = "models"))]
    quire_ai_engine::serve(quire_ai_engine::fake::NoModels, None);
}
