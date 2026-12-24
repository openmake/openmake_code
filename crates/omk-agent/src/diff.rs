//! 확인 창에 보일 줄 단위 차이.

/// 바뀐 줄의 앞뒤로 보이는 같은 줄 수.
const CONTEXT: usize = 3;
/// 가장 긴 공통 줄을 찾는 표의 상한(칸) — 넘으면 바뀐 구간을 통째로 지우고 더한 것으로 보인다(빠지는 줄은 없다).
const TABLE_MAX: usize = 4_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Same(String),
    Removed(String),
    Added(String),
    /// 바뀌지 않아 보이지 않는 줄 수.
    Skipped(usize),
}

/// `\n` 으로 나눈 줄을 견준다 — 끝의 줄바꿈이 생기거나 없어진 것도 빈 줄의 차이로 나온다.
pub(crate) fn diff(old: &str, new: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = old.split('\n').collect();
    let b: Vec<&str> = new.split('\n').collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let same = |s: &&str| DiffLine::Same((*s).to_owned());
    let mut all: Vec<DiffLine> = a[..head].iter().map(same).collect();
    middle(&a[head..a.len() - tail], &b[head..b.len() - tail], &mut all);
    all.extend(a[a.len() - tail..].iter().map(same));
    fold(all)
}

fn middle(a: &[&str], b: &[&str], out: &mut Vec<DiffLine>) {
    let width = b.len() + 1;
    let (mut i, mut j) = (0, 0);
    if (a.len() + 1).saturating_mul(width) <= TABLE_MAX {
        // `at(i, j)` = `a[i..]` 와 `b[j..]` 의 가장 긴 공통 줄 수.
        let mut table = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                table[i * width + j] = if a[i] == b[j] {
                    table[(i + 1) * width + j + 1] + 1
                } else {
                    table[(i + 1) * width + j].max(table[i * width + j + 1])
                };
            }
        }
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                out.push(DiffLine::Same(a[i].to_owned()));
                (i, j) = (i + 1, j + 1);
            } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
                out.push(DiffLine::Removed(a[i].to_owned()));
                i += 1;
            } else {
                out.push(DiffLine::Added(b[j].to_owned()));
                j += 1;
            }
        }
    }
    out.extend(a[i..].iter().map(|s| DiffLine::Removed((*s).to_owned())));
    out.extend(b[j..].iter().map(|s| DiffLine::Added((*s).to_owned())));
}

/// 바뀐 줄에서 먼 같은 줄을 수로 줄인다.
fn fold(all: Vec<DiffLine>) -> Vec<DiffLine> {
    let changed: Vec<usize> = (0..all.len())
        .filter(|i| !matches!(all[*i], DiffLine::Same(_)))
        .collect();
    let mut out = Vec::new();
    let mut near = 0;
    let mut skipped = 0;
    for (i, line) in all.into_iter().enumerate() {
        while near < changed.len() && changed[near] + CONTEXT < i {
            near += 1;
        }
        if changed.get(near).is_some_and(|c| *c <= i + CONTEXT) {
            if skipped > 0 {
                out.push(DiffLine::Skipped(std::mem::take(&mut skipped)));
            }
            out.push(line);
        } else {
            skipped += 1;
        }
    }
    if skipped > 0 {
        out.push(DiffLine::Skipped(skipped));
    }
    out
}

/// `+더한 줄 -지운 줄`.
pub(crate) fn stat(lines: &[DiffLine]) -> String {
    let count = |f: fn(&DiffLine) -> bool| lines.iter().filter(|l| f(l)).count();
    format!(
        "+{} -{}",
        count(|l| matches!(l, DiffLine::Added(_))),
        count(|l| matches!(l, DiffLine::Removed(_)))
    )
}

#[cfg(test)]
mod tests {
    use super::{DiffLine, diff, stat};

    fn shown(old: &str, new: &str) -> String {
        diff(old, new)
            .iter()
            .map(|l| match l {
                DiffLine::Same(s) => format!(" {s}|"),
                DiffLine::Removed(s) => format!("-{s}|"),
                DiffLine::Added(s) => format!("+{s}|"),
                DiffLine::Skipped(n) => format!("~{n}|"),
            })
            .collect()
    }

    #[test]
    fn changes_keep_three_lines_around_them() {
        let old: Vec<String> = (0..20).map(|i| i.to_string()).collect();
        let mut new = old.clone();
        new[5] = "x".into();
        new.insert(15, "y".into());
        assert_eq!(
            shown(&old.join("\n"), &new.join("\n")),
            "~2| 2| 3| 4|-5|+x| 6| 7| 8|~3| 12| 13| 14|+y| 15| 16| 17|~2|"
        );
        assert_eq!(stat(&diff("a\nb", "a\nc\nd")), "+2 -1");
    }

    #[test]
    fn line_ends_and_empty_files_are_changes_too() {
        assert_eq!(shown("a\n", "a"), " a|-|");
        assert_eq!(shown("a\r\nb", "a\nb"), "-a\r|+a| b|");
        assert_eq!(shown("", "a"), "-|+a|");
        assert_eq!(shown("a", "a"), "~1|");
    }

    /// 표의 상한을 넘어도 바뀐 줄이 빠지지 않는다.
    #[test]
    fn a_huge_change_is_shown_whole() {
        let side = |p: &str| {
            let v: Vec<String> = (0..2100).map(|i| format!("{p}{i}")).collect();
            v.join("\n")
        };
        assert_eq!(stat(&diff(&side("a"), &side("b"))), "+2100 -2100");
    }
}
