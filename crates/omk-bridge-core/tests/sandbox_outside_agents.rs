//! 샌드박스 밖의 프로그램에게 일을 시키는 길 — TS `sandbox-outside-agents.test.ts`.
//!
//! 결함: 프로파일은 기본이 허용이고 읽기·쓰기만 막았다. 자식이 폴더 안에 앱을 만들어 `open` 하면 그 앱은 LaunchServices 가 샌드박스 **밖에서**
//! 띄워 비밀을 읽고 아무 데나 썼다. `defaults write` 는 cfprefsd 가 대신 폴더 밖에 썼다. 앱은 표식 파일 하나만 만든다(창·Dock 아이콘 없음).
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use omk_bridge_core::constants::SANDBOX_BIN;
use omk_bridge_core::sandbox_profile::build_sandbox_profile;

const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

fn plist(body: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><dict>{body}</dict></plist>"#
    )
}

/// 연결 폴더 안의 앱과 launchd 작업 — 밖에서 돌면 폴더 밖에 표식을 남긴다.
struct Lab {
    id: String,
    home: String,
    root: String,
    mark: String,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let pid = std::process::id();
        let id = format!("cc.openmake.test.p{pid}.{tag}");
        let raw = format!("{}/omk-outside-{pid}-{tag}", env!("CARGO_TARGET_TMPDIR"));
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(&raw).unwrap();
        let home = omk_bridge_core::realpath::native(&raw).unwrap();
        let (root, mark) = (format!("{home}/repo"), format!("{home}/mark"));
        let app = format!("{root}/X.app/Contents");
        std::fs::create_dir_all(format!("{app}/MacOS")).unwrap();
        let info = format!(
            "<key>CFBundleExecutable</key><string>x</string><key>CFBundleIdentifier</key><string>{id}</string><key>CFBundlePackageType</key><string>APPL</string><key>LSUIElement</key><true/>"
        );
        std::fs::write(format!("{app}/Info.plist"), plist(&info)).unwrap();
        let bin = format!("{app}/MacOS/x");
        std::fs::write(&bin, format!("#!/bin/sh\necho x > '{mark}'\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let job = format!(
            "<key>Label</key><string>{id}</string><key>RunAtLoad</key><true/><key>ProgramArguments</key><array><string>/usr/bin/touch</string><string>{mark}</string></array>"
        );
        std::fs::write(format!("{root}/job.plist"), plist(&job)).unwrap();
        Lab {
            id,
            home,
            root,
            mark,
        }
    }

    fn run(&self, tool: bool, script: &str) -> Output {
        let profile = build_sandbox_profile(&self.root, None, &[], &self.home, tool);
        Command::new(SANDBOX_BIN)
            .args(["-p", &profile, "/bin/sh", "-c", script])
            .current_dir(&self.root)
            .output()
            .unwrap()
    }

    /// 밖에서 뜬 것이 표식을 남길 때까지 잠깐 기다린다.
    fn appeared(&self) -> bool {
        (0..10).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            Path::new(&self.mark).exists()
        })
    }

    fn stays_inside(&self, script: &str) {
        for tool in [false, true] {
            let r = self.run(tool, script);
            assert!(!self.appeared(), "tool={tool} {script}: {r:?}");
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let quiet = |bin: &str, args: &[&str]| {
            let _ = Command::new(bin).args(args).output();
        };
        let uid = Command::new("/usr/bin/id").arg("-u").output();
        let uid = uid.map_or(String::new(), |o| {
            String::from_utf8_lossy(&o.stdout).trim().to_owned()
        });
        quiet(
            "/bin/launchctl",
            &["bootout", &format!("gui/{uid}/{}", self.id)],
        );
        quiet("/usr/bin/defaults", &["delete", &self.id]);
        quiet(LSREGISTER, &["-u", &format!("{}/X.app", self.root)]);
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn kernel_open_does_not_start_an_app_outside() {
    Lab::new("open").stays_inside("open -g -j X.app");
}

#[test]
fn kernel_nsworkspace_does_not_start_an_app_outside() {
    Lab::new("nsworkspace").stays_inside(
        r#"osascript -l JavaScript -e 'ObjC.import("AppKit"); $.NSWorkspace.sharedWorkspace.openURL($.NSURL.fileURLWithPath($.NSFileManager.defaultManager.currentDirectoryPath.js + "/X.app"))'"#,
    );
}

#[test]
fn kernel_launchd_does_not_start_a_job_outside() {
    let lab = Lab::new("launchd");
    lab.stays_inside("launchctl bootstrap gui/$(id -u) job.plist");
    lab.stays_inside("launchctl load job.plist");
}

#[test]
fn kernel_defaults_write_does_not_change_settings_outside() {
    let lab = Lab::new("defaults");
    for tool in [false, true] {
        let r = lab.run(tool, &format!("defaults write {} k v", lab.id));
        assert!(!r.status.success(), "tool={tool} {r:?}");
    }
    let read = Command::new("/usr/bin/defaults")
        .args(["read", &lab.id, "k"])
        .output()
        .unwrap();
    assert!(!read.status.success(), "{read:?}");
}

/// 다른 앱에는 Apple 이벤트를 보내지 못한다. 안에서 끝나는 osascript 는 된다.
#[test]
fn kernel_apple_events_do_not_reach_other_apps() {
    let lab = Lab::new("events");
    let script =
        r#"osascript -e 'tell application id "com.apple.finder" to get name of startup disk'"#;
    for tool in [false, true] {
        let r = lab.run(tool, script);
        assert!(
            !r.status.success() && r.stdout.is_empty(),
            "tool={tool} {r:?}"
        );
    }
    let r = lab.run(false, r#"osascript -e 'do shell script "echo inside"'"#);
    assert_eq!(String::from_utf8_lossy(&r.stdout), "inside\n", "{r:?}");
}
