//! 허락의 기록 — 폴더·꾸러미마다 무엇을 허락했는지. 파일이 깨지면 허락이 없는 것으로 본다.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use omk_bridge_conn::device_id::sha256_hex;
use serde_json::{Value, json};

use crate::agent_config::inside;
use crate::private_file;

pub(crate) const FILE: &str = "trust.json";
const FILE_MAX: u64 = 1 << 20;
const TREE_FILES_MAX: usize = 2_000;
/// 폴더까지 센 항목의 상한 — 빈 폴더만 많은 것도 끝없이 훑지 않는다.
pub(crate) const TREE_ENTRIES_MAX: usize = 2 * TREE_FILES_MAX;
const TREE_BYTES_MAX: u64 = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Text {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FolderTrust {
    pub(crate) path: String,
    pub(crate) text: Option<Text>,
    pub(crate) perms: Option<String>,
    pub(crate) decided: String,
    /// 허락한 글의 본문 — 바뀌면 알리기만 한다.
    pub(crate) body: Option<String>,
    pub(crate) mcp: BTreeMap<String, String>,
    /// 쓰지 않기로 한 서버 — 항목이 그대로인 동안 다시 묻지 않는다.
    pub(crate) refused: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BundleTrust {
    pub(crate) version: String,
    pub(crate) digest: String,
    pub(crate) mcp: BTreeMap<String, String>,
    pub(crate) refused: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Trust {
    folders: BTreeMap<String, FolderTrust>,
    bundles: BTreeMap<String, BundleTrust>,
}

/// 홈이나 `~/.openmake` 가 작업 폴더 안(또는 같음)인가. 그러면 모델의 명령이 `trust.json` 을 고칠 수 있어, 폴더가 스스로를
/// 믿게 하지 못하게 읽지도 쓰지도 않는다.
pub(crate) fn within(base: &Path, home: &str, folder: &str) -> bool {
    inside(Path::new(home), folder) || inside(base, folder)
}

/// 없으면 빈 것. 읽지 못하면 Err(까닭).
pub(crate) fn load(base: &Path) -> Result<Trust, String> {
    match private_file::read_text(base, FILE, FILE_MAX, true)? {
        None => Ok(Trust::default()),
        Some(text) => parse(&text),
    }
}

/// 다시 읽어 `change`를 적용하고 바꿔 넣는다(`providers.rs` 의 `update` 와 같은 규칙). 잠그지 않는다 — 두 창이 꼭 겹치면
/// 한쪽의 답이 빠지고, 빠진 것은 답이 없는 것이라 다음에 다시 묻는다. 없던 허락이 생기지는 않는다.
pub(crate) fn update(base: &Path, change: impl FnOnce(&mut Trust)) -> Result<(), String> {
    let mut trust = load(base)?;
    change(&mut trust);
    let text = serialize(&trust);
    parse(&text)?;
    private_file::private_dir(base)?;
    private_file::replace(base, FILE, &text)
}

/// 폴더의 키 — 실제 경로 sha256의 앞 12자.
pub(crate) fn folder_key(real_path: &str) -> String {
    sha256_hex(real_path.as_bytes())[..12].to_owned()
}

impl Trust {
    /// 그 폴더의 기록 — 키는 경로 해시의 앞부분이라, 적힌 경로까지 같아야 그 폴더의 것이다.
    fn folder(&self, path: &str) -> Option<&FolderTrust> {
        let found = self.folders.get(&folder_key(path))?;
        (found.path == path).then_some(found)
    }

    /// 고칠 기록 — 다른 폴더의 것이 그 자리에 있으면 비우고 시작한다(남의 허락을 물려받지 않는다).
    fn folder_mut(&mut self, path: &str) -> &mut FolderTrust {
        let found = self.folders.entry(folder_key(path)).or_default();
        if found.path != path {
            *found = FolderTrust {
                path: path.to_owned(),
                ..FolderTrust::default()
            };
        }
        found
    }

    /// 글 확장의 답 — 적힌 `perms`가 다르면 None(다시 묻는다). 빈 값은 허락이 아니다.
    pub(crate) fn text(&self, path: &str, perms: &str) -> Option<Text> {
        if perms.is_empty() {
            return None;
        }
        let folder = self.folder(path)?;
        (folder.perms.as_deref() == Some(perms))
            .then_some(folder.text)
            .flatten()
    }

    pub(crate) fn asked_before(&self, path: &str) -> bool {
        self.folder(path).is_some_and(|f| f.text.is_some())
    }

    /// 마지막 답이 허락인가 — 지금 있는 확장의 권한과 견주지 않는다.
    pub(crate) fn allowed(&self, path: &str) -> bool {
        self.folder(path)
            .is_some_and(|f| f.text == Some(Text::Allow))
    }

    pub(crate) fn set_text(&mut self, path: &str, t: Text, perms: &str, now: &str) {
        let folder = self.folder_mut(path);
        folder.text = Some(t);
        folder.perms = Some(perms.to_owned());
        folder.decided = now.to_owned();
    }

    pub(crate) fn body(&self, path: &str) -> Option<&str> {
        self.folder(path)?.body.as_deref()
    }

    pub(crate) fn set_body(&mut self, path: &str, body: &str) {
        self.folder_mut(path).body = Some(body.to_owned());
    }

    pub(crate) fn mcp_refused(&self, path: &str, server: &str, digest: &str) -> bool {
        let found = self.folder(path).and_then(|f| f.refused.get(server));
        found.is_some_and(|d| d == digest)
    }

    pub(crate) fn refuse_mcp(&mut self, path: &str, server: &str, digest: &str) {
        let folder = self.folder_mut(path);
        folder.mcp.remove(server);
        folder.refused.insert(server.to_owned(), digest.to_owned());
    }

    pub(crate) fn bundle_mcp_refused(&self, name: &str, server: &str, digest: &str) -> bool {
        let found = self.bundles.get(name).and_then(|b| b.refused.get(server));
        found.is_some_and(|d| d == digest)
    }

    pub(crate) fn refuse_bundle_mcp(&mut self, name: &str, server: &str, digest: &str) {
        if let Some(b) = self.bundles.get_mut(name) {
            b.mcp.remove(server);
            b.refused.insert(server.to_owned(), digest.to_owned());
        }
    }

    pub(crate) fn mcp_allowed(&self, path: &str, server: &str, digest: &str) -> bool {
        !digest.is_empty()
            && self
                .folder(path)
                .and_then(|f| f.mcp.get(server))
                .is_some_and(|d| d == digest)
    }

    pub(crate) fn allow_mcp(&mut self, path: &str, server: &str, digest: &str) {
        let folder = self.folder_mut(path);
        folder.refused.remove(server);
        folder.mcp.insert(server.to_owned(), digest.to_owned());
    }

    pub(crate) fn bundle(&self, name: &str) -> Option<&BundleTrust> {
        self.bundles.get(name)
    }

    pub(crate) fn bundle_mcp_allowed(&self, name: &str, server: &str, digest: &str) -> bool {
        !digest.is_empty()
            && self
                .bundles
                .get(name)
                .and_then(|b| b.mcp.get(server))
                .is_some_and(|d| d == digest)
    }

    /// 적히지 않은 꾸러미의 서버는 적지 않는다.
    pub(crate) fn allow_bundle_mcp(&mut self, name: &str, server: &str, digest: &str) {
        if let Some(b) = self.bundles.get_mut(name) {
            b.refused.remove(server);
            b.mcp.insert(server.to_owned(), digest.to_owned());
        }
    }

    pub(crate) fn folders(&self) -> impl Iterator<Item = &FolderTrust> {
        self.folders.values()
    }

    pub(crate) fn bundles(&self) -> impl Iterator<Item = (&String, &BundleTrust)> {
        self.bundles.iter()
    }

    /// 그 폴더의 답을 모두 지운다. 지웠으면 참.
    pub(crate) fn forget_folder(&mut self, path: &str) -> bool {
        self.folder(path).is_some() && self.folders.remove(&folder_key(path)).is_some()
    }

    pub(crate) fn forget_bundle(&mut self, name: &str) -> bool {
        self.bundles.remove(name).is_some()
    }

    pub(crate) fn set_bundle(&mut self, name: &str, b: BundleTrust) {
        self.bundles.insert(name.to_owned(), b);
    }
}

/// 키를 정렬하고 공백 없이 다시 쓴 JSON의 sha256.
pub(crate) fn digest(v: &Value) -> String {
    sha256_hex(canonical(v).as_bytes())
}

fn canonical(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("{}:{}", json!(k), canonical(&map[*k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(list) => {
            let parts: Vec<String> = list.iter().map(canonical).collect();
            format!("[{}]", parts.join(","))
        }
        other => other.to_string(),
    }
}

/// 권한 목록의 sha256 — 항목을 정렬해 `<바이트 수>:<항목>`으로 이은 글. 줄바꿈이 든 항목 하나가 항목 둘로 읽히지 않는다.
pub(crate) fn perms_digest(lines: &[String]) -> String {
    let mut lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    lines.sort_unstable();
    let text: String = lines.iter().map(|l| format!("{}:{l}", l.len())).collect();
    sha256_hex(text.as_bytes())
}

/// 폴더의 모든 파일 — `<상대 경로>\0<내용의 sha256>\n`을 경로순으로 이은 글의 sha256.
/// 링크·특수 파일·UTF-8이 아닌 이름은 Err. 수와 크기의 상한은 읽는 동안 센다.
pub(crate) fn tree_digest(dir: &Path) -> Result<String, String> {
    let unreadable = |_| "폴더를 읽지 못했습니다".to_owned();
    if !std::fs::symlink_metadata(dir).map_err(unreadable)?.is_dir() {
        return Err("폴더가 아닙니다(링크는 쓰지 않습니다)".to_owned());
    }
    // 깊은 폴더가 스택을 다 쓰지 않게 되부르지 않는다.
    let mut folders = vec![(String::new(), dir.to_owned())];
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut seen = 0;
    while let Some((above, folder)) = folders.pop() {
        for entry in std::fs::read_dir(folder).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            seen += 1;
            if seen > TREE_ENTRIES_MAX {
                return Err(format!("파일이 너무 많습니다(상한 {TREE_FILES_MAX}개)"));
            }
            let name = entry.file_name();
            let name = name.to_str().ok_or("파일 이름이 UTF-8이 아닙니다")?;
            let rel = format!("{above}{name}");
            // 링크를 따라가지 않는 종류다.
            let kind = entry.file_type().map_err(unreadable)?;
            if kind.is_dir() {
                folders.push((format!("{rel}/"), entry.path()));
            } else if kind.is_file() {
                files.push((rel, entry.path()));
            } else {
                return Err("링크나 특수 파일이 있습니다".to_owned());
            }
        }
    }
    if files.len() > TREE_FILES_MAX {
        return Err(format!("파일이 너무 많습니다(상한 {TREE_FILES_MAX}개)"));
    }
    files.sort();
    let mut left = TREE_BYTES_MAX;
    let mut joined = String::new();
    for (rel, path) in &files {
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|f| f.take(left + 1).read_to_end(&mut bytes))
            .map_err(|_| "파일을 읽지 못했습니다".to_owned())?;
        left = left
            .checked_sub(bytes.len() as u64)
            .ok_or("폴더가 너무 큽니다(상한 64MiB)")?;
        joined.push_str(&format!("{rel}\0{}\n", sha256_hex(&bytes)));
    }
    Ok(sha256_hex(joined.as_bytes()))
}

fn parse(text: &str) -> Result<Trust, String> {
    let v: Value = serde_json::from_str(text)
        .map_err(|e| format!("JSON 이 아닙니다({}행 {}열)", e.line(), e.column()))?;
    let obj = v.as_object().ok_or("객체가 아닙니다")?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "version" | "folders" | "bundles") {
            return Err(format!("모르는 키입니다: {key}"));
        }
    }
    match obj.get("version").and_then(Value::as_u64) {
        Some(1) => {}
        Some(n) if n > 1 => return Err("더 새로운 판이 쓴 파일입니다".to_owned()),
        None if !obj.contains_key("version") => {}
        _ => return Err("version 은 1 이상의 정수여야 합니다".to_owned()),
    }
    let mut trust = Trust::default();
    if let Some(folders) = obj.get("folders") {
        let folders = folders.as_object().ok_or("folders가 객체가 아닙니다")?;
        for (key, value) in folders {
            trust.folders.insert(key.clone(), parse_folder(value)?);
        }
    }
    if let Some(bundles) = obj.get("bundles") {
        let bundles = bundles.as_object().ok_or("bundles가 객체가 아닙니다")?;
        for (name, value) in bundles {
            trust.bundles.insert(name.clone(), parse_bundle(value)?);
        }
    }
    Ok(trust)
}

fn text_of(v: &Value, key: &str) -> Result<Option<String>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("{key}가 글이 아닙니다")),
    }
}

fn mcp_of(v: &Value, key: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    if let Some(mcp) = v.get(key) {
        let mcp = mcp
            .as_object()
            .ok_or_else(|| format!("{key}가 객체가 아닙니다"))?;
        for (name, digest) in mcp {
            out.insert(
                name.clone(),
                digest.as_str().ok_or("digest가 글이 아닙니다")?.to_owned(),
            );
        }
    }
    Ok(out)
}

fn parse_folder(v: &Value) -> Result<FolderTrust, String> {
    let obj = v.as_object().ok_or("폴더 항목이 객체가 아닙니다")?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "path" | "text" | "perms" | "decided" | "body" | "mcp" | "refused"
        ) {
            return Err(format!("모르는 키입니다: {key}"));
        }
    }
    Ok(FolderTrust {
        path: text_of(v, "path")?.unwrap_or_default(),
        text: match text_of(v, "text")?.as_deref() {
            None => None,
            Some("allow") => Some(Text::Allow),
            Some("deny") => Some(Text::Deny),
            Some(_) => return Err("text 값이 맞지 않습니다".to_owned()),
        },
        perms: text_of(v, "perms")?,
        decided: text_of(v, "decided")?.unwrap_or_default(),
        body: text_of(v, "body")?,
        mcp: mcp_of(v, "mcp")?,
        refused: mcp_of(v, "refused")?,
    })
}

fn parse_bundle(v: &Value) -> Result<BundleTrust, String> {
    let obj = v.as_object().ok_or("꾸러미 항목이 객체가 아닙니다")?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "version" | "digest" | "mcp" | "refused") {
            return Err(format!("모르는 키입니다: {key}"));
        }
    }
    Ok(BundleTrust {
        version: text_of(v, "version")?.unwrap_or_default(),
        digest: text_of(v, "digest")?.unwrap_or_default(),
        mcp: mcp_of(v, "mcp")?,
        refused: mcp_of(v, "refused")?,
    })
}

fn serialize(trust: &Trust) -> String {
    let folders: serde_json::Map<String, Value> = trust
        .folders
        .iter()
        .map(|(key, f)| {
            (
                key.clone(),
                json!({
                    "path": f.path,
                    "text": f.text.map(|t| match t { Text::Allow => "allow", Text::Deny => "deny" }),
                    "perms": f.perms,
                    "decided": f.decided,
                    "body": f.body,
                    "mcp": f.mcp,
                    "refused": f.refused,
                }),
            )
        })
        .collect();
    let bundles: serde_json::Map<String, Value> = trust
        .bundles
        .iter()
        .map(|(name, b)| {
            (
                name.clone(),
                json!({"version": b.version, "digest": b.digest, "mcp": b.mcp, "refused": b.refused}),
            )
        })
        .collect();
    let mut text = serde_json::to_string_pretty(
        &json!({"version": 1, "folders": folders, "bundles": bundles}),
    )
    .unwrap_or_default();
    text.push('\n');
    text
}

#[cfg(test)]
#[path = "trust_tests.rs"]
mod tests;
