// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::Command;
use crate::workspace::{UiRequest, Workspace};

#[derive(Debug, Default)]
pub struct OnboardingState {
    asked_this_run: bool,
}

const BYTES_PER_GB: u64 = 1 << 30;

pub fn memory_gb() -> Option<u64> {
    static GB: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *GB.get_or_init(|| memory_bytes().map(|b| (b + BYTES_PER_GB / 2) / BYTES_PER_GB))
}

fn memory_bytes() -> Option<u64> {
    if cfg!(target_os = "linux") {
        parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
    } else if cfg!(target_os = "macos") {
        #[expect(clippy::disallowed_methods, reason = "reads the memory size on macOS (sysctl), with fixed arguments")]
        let out = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "hw.memsize"]).output().ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    } else if cfg!(windows) {
        windows_memory()
    } else {
        None
    }
}

fn parse_meminfo(info: &str) -> Option<u64> {
    let kb: u64 = info.lines().find_map(|l| l.strip_prefix("MemTotal:"))?.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kb * 1024)
}

fn windows_memory() -> Option<u64> {
    let run = |program: &str, args: &[&str]| -> Option<String> {
        #[expect(clippy::disallowed_methods, reason = "reads the memory size on Windows (PowerShell, then wmic), with fixed arguments")]
        let mut cmd = std::process::Command::new(program);
        cmd.args(args).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let out = cmd.output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    run(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", "(Get-CimInstance -ClassName Win32_ComputerSystem).TotalPhysicalMemory"],
    )
    .as_deref()
    .and_then(parse_powershell_bytes)
    .or_else(|| run("wmic", &["ComputerSystem", "get", "TotalPhysicalMemory", "/value"]).as_deref().and_then(parse_wmic_bytes))
}

fn parse_powershell_bytes(out: &str) -> Option<u64> {
    out.lines().map(str::trim).find(|l| !l.is_empty())?.parse().ok().filter(|&b| b > 0)
}

fn parse_wmic_bytes(out: &str) -> Option<u64> {
    out.lines()
        .find_map(|l| l.trim().trim_matches('\0').strip_prefix("TotalPhysicalMemory="))
        .map(|v| v.chars().filter(char::is_ascii_digit).collect::<String>())?
        .parse()
        .ok()
        .filter(|&b| b > 0)
}

pub(crate) fn tick(ws: &mut Workspace) {
    let tour_done = ws.settings.tour_done;
    let has_vault = ws.vault().is_some();
    if ws.features.onboarding.asked_this_run || ws.settings.onboarding.ai_done || !tour_done || !has_vault {
        return;
    }
    ws.features.onboarding.asked_this_run = true;
    ws.request_ui(UiRequest::Feature(Command::AiSetup));
}

impl Workspace {
    pub fn onboarding_no_ai(&mut self) {
        self.finish_onboarding("off");
    }

    pub fn onboarding_provider(&mut self) {
        let device = matches!(self.settings.onboarding.ai_choice.as_str(), "device" | "both");
        self.finish_onboarding(if device { "both" } else { "cloud" });
    }

    pub fn onboarding_pack(&mut self, choice: &crate::ai::pack::PackChoice) {
        let cloud = matches!(self.settings.onboarding.ai_choice.as_str(), "cloud" | "both");
        self.finish_onboarding(if cloud { "both" } else { "device" });
        self.pack_turn_on(choice);
    }

    fn finish_onboarding(&mut self, choice: &str) {
        let o = &mut self.settings.onboarding;
        o.ai_done = true;
        o.ai_choice = choice.into();
        self.save_settings();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;
    use crate::ai::pack::PackChoice;
    use crate::vault::Vault;

    #[test]
    fn the_ai_question_comes_once_after_the_tour_until_it_is_answered() {
        let started = |tour_done: bool, ai_done: bool| {
            let mut ws = Workspace::new(Settings { tour_done, ..Settings::default() });
            ws.settings.onboarding.ai_done = ai_done;
            ws.attach_vault(Vault::in_memory(&[("A.md", "# A\n")]));
            tick(&mut ws);
            ws
        };
        let mut ws = started(false, false);
        assert!(ws.take_ui_requests().is_empty(), "not during the tour");
        ws.settings.tour_done = true;
        tick(&mut ws);
        assert_eq!(ws.take_ui_requests(), vec![UiRequest::Feature(Command::AiSetup)]);
        tick(&mut ws);
        assert!(ws.take_ui_requests().is_empty(), "once");
        assert_eq!(started(true, false).take_ui_requests(), vec![UiRequest::Feature(Command::AiSetup)], "left unanswered last time");
        assert!(started(true, true).take_ui_requests().is_empty(), "answered");
    }

    #[test]
    fn choices_change_only_what_they_say() {
        let mut ws = Workspace::new(Settings::default());
        let before = ws.settings.clone();
        ws.onboarding_no_ai();
        assert_eq!(ws.settings.ai_provider, before.ai_provider);
        assert_eq!(ws.settings.ai_local, before.ai_local, "No AI turns nothing on");
        assert_eq!((ws.settings.onboarding.ai_done, ws.settings.onboarding.ai_choice.as_str()), (true, "off"));
        ws.onboarding_pack(&PackChoice::default());
        assert_eq!(ws.settings.onboarding.ai_choice, "device");
        assert!(ws.settings.ai_local.pack && !ws.features.ai.busy(), "nothing was ticked, so nothing downloads");
        ws.onboarding_provider();
        assert_eq!(ws.settings.onboarding.ai_choice, "both", "a provider is added to the device choice");
        assert!(ws.settings.ai_local.pack, "and the capability stays as it was");
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn reads_memory_from_each_systems_output() {
        assert_eq!(parse_meminfo("MemTotal:       16303516 kB\nMemFree: 1 kB\n"), Some(16_303_516 * 1024));
        assert_eq!(parse_powershell_bytes("17079209984\r\n"), Some(17_079_209_984));
        assert_eq!(parse_powershell_bytes("\r\n  8589934592  \r\n"), Some(8_589_934_592));
        assert_eq!(parse_powershell_bytes("Get-CimInstance : Access denied\r\n"), None);
        assert_eq!(parse_powershell_bytes(""), None);
        assert_eq!(parse_wmic_bytes("\r\r\n\r\r\nTotalPhysicalMemory=17079209984\r\r\n\r\r\n\r\r\n"), Some(17_079_209_984));
        assert_eq!(parse_wmic_bytes("TotalPhysicalMemory=34359738368\0\n"), Some(34_359_738_368));
        assert_eq!(parse_wmic_bytes("No Instance(s) Available.\r\n"), None);
        assert_eq!(parse_wmic_bytes("TotalPhysicalMemory=\r\n"), None);
    }
}
