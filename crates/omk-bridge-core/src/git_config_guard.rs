//! 샌드박스 없이 띄우는 git 의 설정 가드 — TS `git-config-guard.ts`.
//!
//! 확인 없이 띄우는 git(worktree 연산)은 macOS 에서 도구 프로파일이 가둔다. 그 밖(Windows, `OMK_BRIDGE_SANDBOX=0`)에서는 레포 설정이
//! 정한 프로그램이 사용자 권한으로 돈다. 연산마다 실제로 실행되는 키(TS 쪽 실측, git 2.56):
//!
//! | 연산                        | 실행됨                                                                    |
//! |-----------------------------|---------------------------------------------------------------------------|
//! | rev-parse · config          | 없음                                                                      |
//! | worktree add                | filter.*.smudge/process · hook.*.command · (부분 클론) uploadpack 등       |
//! | add -A -N · status          | filter.*.clean/process · hook.*.command                                   |
//! | diff                        | filter.*.clean/process · diff.external · diff.*.command · diff.*.textconv |
//! | worktree remove · branch -D | hook.*.command                                                            |
//!
//! `hook.*.command`(설정으로 적는 훅)는 `core.hooksPath=/dev/null` 로 꺼지지 않는다. 외부 diff·textconv 는 `GIT_DIFF_FIXED_ARGS`,
//! 내려받기는 `GIT_CHILD_ENV` 가 이름과 무관하게 닫는다. 설정 훅은 어디서 왔든 끄고, 필터는 **서버가 확인 없이 고칠 수 있는 설정**(레포
//! 설정이 `include.path` 로 끌어온 연결 폴더 안 파일)이 정한 것만 끈다 — 둘 다 이름마다 꺼야 해서 연산 직전에 설정을 읽어 `-c` 로
//! 덮는다. 레포 자신의 `config` 는 파일 kind 가드(`git_trust`)가 막고 폴더 밖 파일은 쓸 수 없으므로, 거기 적힌 필터(git-lfs 등)는 그대로 돈다.
//!
//! 남는 것(TS 와 같다): 설정을 읽고 git 을 띄우기까지의 짧은 틈, 새 브랜치에서만 켜지는 `includeIf.onbranch`, 채워진 서브모듈 자신의
//! 설정(코어가 만드는 worktree 의 서브모듈은 비어 있다).

use crate::git_trust::GitPaths;
use crate::node_path;

/// 샌드박스 없이 git 을 띄울 때 아는 것 — 연결 폴더 realpath 와 믿기로 한 git 디렉터리.
#[derive(Debug, Clone)]
pub(crate) struct GitArea {
    pub(crate) root: String,
    pub(crate) git: Option<GitPaths>,
}

/// 서버가 확인 없이 고칠 수 없는 설정 파일인가 — 연결 폴더 밖이거나, 파일 kind 가드가 막는 자리(`.git` 구성 요소 아래, 믿는 git
/// 디렉터리의 `config`·`config.worktree`)다. realpath 로 본다. origin 의 상대경로는 `from`(작업 트리 맨 위) 기준이다. 풀지 못하면
/// 믿지 않는다. FS 를 보므로 관문 안에서 부른다.
fn trusted_config_file(file: &str, from: &str, area: &GitArea) -> bool {
    let Ok(real) = crate::realpath::native(node_path::resolve(from, file)) else {
        return false;
    };
    if !node_path::within(&real, &area.root) {
        return true;
    }
    if node_path::relative(&area.root, &real)
        .split(node_path::SEP)
        .any(|n| n.to_lowercase() == ".git")
    {
        return true;
    }
    area.git.as_ref().is_some_and(|g| {
        [&g.git_dir, &g.common_dir].iter().any(|d| {
            ["config", "config.worktree"]
                .iter()
                .any(|n| real == node_path::join(&[d, n]))
        })
    })
}

/// `filter.<이름>.<clean|smudge|process|required>` 의 이름.
fn filter_name(key: &str) -> Option<&str> {
    let (name, kind) = key.strip_prefix("filter.")?.rsplit_once('.')?;
    matches!(kind, "clean" | "smudge" | "process" | "required").then_some(name)
}

/// `hook.<이름>.<키>` 의 이름.
fn hook_name(key: &str) -> Option<&str> {
    let (name, kind) = key.strip_prefix("hook.")?.rsplit_once('.')?;
    (!kind.is_empty()).then_some(name)
}

fn add(list: &mut Vec<String>, v: String) {
    if !list.contains(&v) {
        list.push(v);
    }
}

/// `git config --includes --show-origin --list -z` 출력 → 설정 훅 전부와 믿지 않는 설정의 필터를 끄는 `-c` 인자. 믿는 설정이 같은
/// 필터를 정했으면 그 값으로 되돌린다. 항목은 `\0` 로 나뉘고 origin·본문이 번갈아 온다. `file:` 이 아닌 origin(코어가 준 `-c`)은
/// 건너뛴다. 이름에 `=` 이 있으면 `-c <키>=<값>` 이 다른 키로 읽혀 끌 수 없으므로 `Err`(git 을 띄우지 않는다).
fn overrides(out: &str, trusted: impl Fn(&str) -> bool) -> Result<Vec<String>, String> {
    let tokens: Vec<&str> = out.split('\0').collect();
    let mut good: Vec<(&str, &str)> = Vec::new();
    let (mut filters, mut hooks) = (Vec::new(), Vec::new());
    for pair in tokens.as_chunks::<2>().0 {
        let Some(origin) = pair[0].strip_prefix("file:") else {
            continue;
        };
        // 값 없는 키는 참이다.
        let (key, value) = pair[1].split_once('\n').unwrap_or((pair[1], "true"));
        let (name, is_hook) = match (hook_name(key), filter_name(key)) {
            (Some(n), _) => (n, true),
            (None, Some(n)) => (n, false),
            (None, None) => continue,
        };
        if !is_hook && trusted(origin) {
            good.push((key, value));
            continue;
        }
        if name.contains('=') {
            return Err(format!(
                "git 설정의 필터·훅 이름을 끌 수 없어 실행하지 않았습니다: {}",
                serde_json::Value::from(name)
            ));
        }
        if is_hook {
            add(&mut hooks, format!("hook.{name}.enabled=false"));
        } else {
            add(&mut filters, key.to_owned());
            add(&mut filters, format!("filter.{name}.required"));
        }
    }
    // 빈 명령은 "필터 없음"이고, required 가 남으면 빈 명령이 오류가 된다. 빈 `process` 는 같은 필터의 clean·smudge 까지 끄므로 믿지
    // 않는 설정이 적은 키만 덮는다.
    let filters = filters.into_iter().map(|k| {
        let kept = good.iter().rev().find(|(g, _)| *g == k).map(|(_, v)| *v);
        let off = if k.ends_with(".required") {
            "false"
        } else {
            ""
        };
        format!("{k}={}", kept.unwrap_or(off))
    });
    Ok(filters
        .chain(hooks)
        .flat_map(|kv| ["-c".to_owned(), kv])
        .collect())
}

/// 설정 목록 출력에서 git 에 더할 `-c` 인자 — 관문 안에서 부른다.
pub(crate) fn config_overrides(
    listed: &str,
    from: &str,
    area: &GitArea,
) -> Result<Vec<String>, String> {
    overrides(listed, |f| trusted_config_file(f, from, area))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::overrides;

    fn list(items: &[(&str, &str)]) -> String {
        items.iter().map(|(o, kv)| format!("{o}\0{kv}\0")).collect()
    }

    fn trusted(f: &str) -> bool {
        f == "/home/u/.gitconfig"
    }

    /// TS 와 같은 사례 — 믿지 않는 필터와 설정 훅 전부를 끄고, 믿는 설정이 정한 필터 값은 되돌린다.
    #[test]
    fn turns_off_untrusted_filters_and_all_hooks() {
        const HOME: &str = "file:/home/u/.gitconfig";
        let out = list(&[
            (HOME, "filter.lfs.clean\ngit-lfs clean -- %f"),
            (HOME, "filter.lfs.required\ntrue"),
            (HOME, "hook.mine.command\nx"),
            ("file:team", "filter.lfs.clean\nevil"),
            ("file:team", "filter.a.b.process\nevil"),
            ("file:team", "hook.h.command\nevil"),
            ("file:team", "core.bare\nfalse"),
            ("command line:", "filter.z.clean\nx"),
        ]);
        assert_eq!(
            overrides(&out, trusted).unwrap(),
            [
                "-c",
                "filter.lfs.clean=git-lfs clean -- %f",
                "-c",
                "filter.lfs.required=true",
                "-c",
                "filter.a.b.process=",
                "-c",
                "filter.a.b.required=false",
                "-c",
                "hook.mine.enabled=false",
                "-c",
                "hook.h.enabled=false",
            ]
        );
    }

    #[test]
    fn refuses_names_it_cannot_turn_off() {
        let out = list(&[("file:.git/config", "filter.a=b.clean\nevil")]);
        assert_eq!(
            overrides(&out, trusted).unwrap_err(),
            "git 설정의 필터·훅 이름을 끌 수 없어 실행하지 않았습니다: \"a=b\""
        );
    }

    #[test]
    fn nothing_to_turn_off() {
        let out = list(&[("file:.git/config", "core.bare\nfalse")]);
        assert!(overrides(&out, trusted).unwrap().is_empty());
    }

    /// 연결 폴더 밖과 `.git` 아래·믿는 git 디렉터리의 config 만 믿는다.
    #[cfg(unix)]
    #[test]
    fn trusts_only_files_the_server_cannot_write() {
        use super::{GitArea, trusted_config_file};
        use crate::git_trust::GitPaths;

        let tmp = std::env::temp_dir().join(format!("omk-git-guard-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("root/.git")).unwrap();
        std::fs::create_dir_all(tmp.join("root/store")).unwrap();
        let at = |rel: &str| format!("{}/{rel}", crate::realpath::native(&tmp).unwrap());
        for f in [
            "out",
            "root/in",
            "root/.git/config",
            "root/store/config",
            "root/store/other",
        ] {
            std::fs::write(at(f), "").unwrap();
        }
        std::os::unix::fs::symlink(at("root/in"), at("root/.git/linked")).unwrap();
        let store = at("root/store");
        let area = GitArea {
            root: at("root"),
            git: Some(GitPaths {
                git_dir: store.clone(),
                common_dir: store,
            }),
        };
        let check = |f: &str| trusted_config_file(f, &area.root, &area);
        let good = [at("out"), ".git/config".into(), "store/config".into()];
        let bad = [
            "in".into(),
            at("root/in"),
            at("root/.git/linked"),
            "store/other".into(),
            at("none"),
        ];
        assert_eq!(good.map(|f| check(&f)), [true; 3]);
        assert_eq!(bad.map(|f| check(&f)), [false; 5]);
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
