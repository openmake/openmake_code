//! 받은 꾸러미를 두는 자리.

use std::path::{Path, PathBuf};

/// 꾸러미를 두는 자리의 끝 — 확인 창이 이 꼴로 꾸러미의 스킬을 알아본다([`store`]).
pub const PLACE: &str = "openmake-code/bundles";

/// 꾸러미를 두는 자리.
pub fn store(home: &str, local_app_data: Option<&str>) -> PathBuf {
    match local_app_data.filter(|_| cfg!(windows)) {
        Some(dir) => Path::new(dir).join("openmake-code").join("bundles"),
        None => Path::new(home).join(".local/share/openmake-code/bundles"),
    }
}
