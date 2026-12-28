//! 확인 창에 보일 줄 단위 차이.

use std::collections::{HashMap, HashSet};

/// 바뀐 줄의 앞뒤로 보이는 같은 줄 수.
const CONTEXT: usize = 3;
/// 가장 긴 공통 줄을 찾는 표의 상한(칸). 넘으면 바뀐 수에 비례하는 길로 찾는다.
const TABLE_MAX: usize = 4_000_000;
/// 그 길에서 지우고 더하는 줄의 상한. 걸어온 자리를 이만큼의 제곱의 절반까지 담는다(32 MB).
const EDITS_MAX: usize = 4_000;
/// 그 길에서 견주는 줄의 상한 — 같은 줄이 되풀이되는 큰 파일에서 오래 걸리지 않게.
const STEPS_MAX: usize = 100_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Same(String),
    Removed(String),
    Added(String),
    /// 바뀌지 않아 보이지 않는 줄 수.
    Skipped(usize),
}

/// 두 글의 차이.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub lines: Vec<DiffLine>,
    /// 너무 많이 달라 줄마다 견주지 못했다 — 바뀐 구간을 통째로 지우고 더한 것으로 준다. 빠지는 줄은 없지만, 바뀌지 않은 줄이 섞여 있고
    /// 수도 그만큼 많다.
    pub rough: bool,
}

impl From<Vec<DiffLine>> for Diff {
    fn from(lines: Vec<DiffLine>) -> Diff {
        Diff {
            lines,
            rough: false,
        }
    }
}

#[derive(Clone, Copy)]
enum Op<'a> {
    Same(&'a str),
    Removed(&'a str),
    Added(&'a str),
}

/// `\n` 으로 나눈 줄을 견준다 — 끝의 줄바꿈이 생기거나 없어진 것도 빈 줄의 차이로 나온다.
pub fn diff(old: &str, new: &str) -> Diff {
    let a: Vec<&str> = old.split('\n').collect();
    let b: Vec<&str> = new.split('\n').collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (x, y) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let met = meets(x, y);
    let rough = met.is_none();
    let mut all: Vec<Op<'_>> = a[..head].iter().map(|s| Op::Same(s)).collect();
    let (mut i, mut j) = (0, 0);
    for (p, q) in met.unwrap_or_default() {
        all.extend(x[i..p].iter().map(|s| Op::Removed(s)));
        all.extend(y[j..q].iter().map(|s| Op::Added(s)));
        all.push(Op::Same(x[p]));
        (i, j) = (p + 1, q + 1);
    }
    all.extend(x[i..].iter().map(|s| Op::Removed(s)));
    all.extend(y[j..].iter().map(|s| Op::Added(s)));
    all.extend(a[a.len() - tail..].iter().map(|s| Op::Same(s)));
    Diff {
        lines: fold(&all),
        rough,
    }
}

/// 가장 긴 공통 줄의 짝 — 앞에서부터 (`a` 의 자리, `b` 의 자리). 상한 안에서 찾지 못하면 `None`.
fn meets(a: &[&str], b: &[&str]) -> Option<Vec<(usize, usize)>> {
    if fits(a.len(), b.len()) {
        return Some(table(a, b));
    }
    // 한쪽에만 있는 줄은 짝이 없다. 빼고 찾아도 공통 줄의 길이는 같다.
    let mut ids: HashMap<&str, usize> = HashMap::new();
    for s in a {
        let next = ids.len();
        ids.entry(s).or_insert(next);
    }
    let (at_b, y) = known(b, &ids);
    let both: HashSet<usize> = y.iter().copied().collect();
    ids.retain(|_, id| both.contains(id));
    let (at_a, x) = known(a, &ids);
    let met = if fits(x.len(), y.len()) {
        table(&x, &y)
    } else {
        walk(&x, &y)?
    };
    Some(met.into_iter().map(|(i, j)| (at_a[i], at_b[j])).collect())
}

/// `ids` 에 있는 줄의 자리와 번호.
fn known(lines: &[&str], ids: &HashMap<&str, usize>) -> (Vec<usize>, Vec<usize>) {
    let all = lines.iter().enumerate();
    all.filter_map(|(at, s)| Some((at, *ids.get(s)?))).unzip()
}

fn fits(a: usize, b: usize) -> bool {
    (a + 1).saturating_mul(b + 1) <= TABLE_MAX
}

/// 표를 다 채워 찾는다.
fn table<T: PartialEq>(a: &[T], b: &[T]) -> Vec<(usize, usize)> {
    let width = b.len() + 1;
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
    let mut met = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            met.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    met
}

/// 지우고 더하는 수를 하나씩 늘리며 가장 멀리 닿는 곳을 찾는다(Myers 의 O(ND)). 크기가 아니라 바뀐 수에 비례한다.
///
/// `far[d][n]` = `d` 번 지우고 더해 대각선 `k = 2n - d` 에서 가장 멀리 닿은 `a` 의 자리.
fn walk(a: &[usize], b: &[usize]) -> Option<Vec<(usize, usize)>> {
    let mut far: Vec<Vec<u32>> = Vec::new();
    let mut steps = 0;
    'found: loop {
        let d = far.len();
        steps += d;
        if d > EDITS_MAX || steps > STEPS_MAX {
            return None;
        }
        let mut row = Vec::with_capacity(d + 1);
        for n in 0..=d {
            let from = far.last().map_or(0, |last| start(last, n).0);
            // `b` 의 자리는 `x - k` 이고 0 보다 작아지지 않는다.
            let (mut x, mut y) = (from, from + d - 2 * n);
            while x < a.len() && y < b.len() && a[x] == b[y] {
                (x, y) = (x + 1, y + 1);
            }
            steps += x - from;
            row.push(u32::try_from(x).ok()?);
            if x >= a.len() && y >= b.len() {
                far.push(row);
                break 'found;
            }
        }
        far.push(row);
    }
    // 온 길을 거꾸로 밟는다.
    let mut met = Vec::new();
    let (mut x, mut y) = (a.len(), b.len());
    for d in (0..far.len()).rev() {
        let (from, down) = match d {
            0 => (0, false),
            _ => start(&far[d - 1], (x + d - y) / 2),
        };
        while x > from {
            (x, y) = (x - 1, y - 1);
            met.push((x, y));
        }
        if d > 0 {
            (x, y) = if down { (x, y - 1) } else { (x - 1, y) };
        }
    }
    met.reverse();
    Some(met)
}

/// 앞 걸음 `last` 에서 `n` 째 대각선에 들어서는 `a` 의 자리와, 더해서 왔는가(아니면 지워서).
fn start(last: &[u32], n: usize) -> (usize, bool) {
    let added = last.get(n).map(|x| *x as usize);
    let removed = n.checked_sub(1).map(|n| last[n] as usize + 1);
    match (added, removed) {
        (Some(x), Some(z)) if z > x => (z, false),
        (Some(x), _) => (x, true),
        (None, z) => (z.unwrap_or(0), false),
    }
}

/// 바뀐 줄에서 먼 같은 줄을 수로 줄인다.
fn fold(all: &[Op<'_>]) -> Vec<DiffLine> {
    let changed: Vec<usize> = (0..all.len())
        .filter(|i| !matches!(all[*i], Op::Same(_)))
        .collect();
    let mut out = Vec::new();
    let mut near = 0;
    let mut skipped = 0;
    for (i, op) in all.iter().enumerate() {
        while near < changed.len() && changed[near] + CONTEXT < i {
            near += 1;
        }
        if changed.get(near).is_some_and(|c| *c <= i + CONTEXT) {
            if skipped > 0 {
                out.push(DiffLine::Skipped(std::mem::take(&mut skipped)));
            }
            out.push(match op {
                Op::Same(s) => DiffLine::Same((*s).to_owned()),
                Op::Removed(s) => DiffLine::Removed((*s).to_owned()),
                Op::Added(s) => DiffLine::Added((*s).to_owned()),
            });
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
    #![allow(clippy::unwrap_used)]
    use super::{Diff, DiffLine, diff, stat, table, walk};

    fn shown(old: &str, new: &str) -> String {
        diff(old, new)
            .lines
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
        assert_eq!(stat(&diff("a\nb", "a\nc\nd").lines), "+2 -1");
    }

    #[test]
    fn line_ends_and_empty_files_are_changes_too() {
        assert_eq!(shown("a\n", "a"), " a|-|");
        assert_eq!(shown("a\r\nb", "a\nb"), "-a\r|+a| b|");
        assert_eq!(shown("", "a"), "-|+a|");
        assert_eq!(shown("a", "a"), "~1|");
    }

    fn numbered(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("{i}줄")).collect()
    }

    fn of(old: &[String], new: &[String]) -> Diff {
        diff(&old.join("\n"), &new.join("\n"))
    }

    /// 보인 줄만으로 두 쪽을 되살린다 — 건너뛴 줄이 없을 때.
    fn sides(d: &Diff) -> (Vec<&str>, Vec<&str>) {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for l in &d.lines {
            match l {
                DiffLine::Same(s) => {
                    old.push(s.as_str());
                    new.push(s.as_str());
                }
                DiffLine::Removed(s) => old.push(s),
                DiffLine::Added(s) => new.push(s),
                DiffLine::Skipped(_) => panic!("건너뛴 줄"),
            }
        }
        (old, new)
    }

    #[test]
    fn two_far_changes_in_a_long_file_are_two_changes() {
        let old = numbered(2_500);
        let mut new = old.clone();
        (new[1], new[2_498]) = ("위".into(), "아래".into());
        let want =
            " 1줄|-2줄|+위| 3줄| 4줄| 5줄|~2490| 2496줄| 2497줄| 2498줄|-2499줄|+아래| 2500줄|";
        assert_eq!(shown(&old.join("\n"), &new.join("\n")), want);
        assert!(!of(&old, &new).rough);
    }

    #[test]
    fn a_big_change_is_counted_as_it_is() {
        // 하나 걸러 바뀜.
        let old = numbered(10_000);
        let mut new = old.clone();
        for s in new.iter_mut().step_by(2) {
            s.push('+');
        }
        let d = of(&old, &new);
        assert_eq!((stat(&d.lines), d.rough), ("+5000 -5000".into(), false));
        // 모두 바뀜.
        for s in &mut new {
            s.push('*');
        }
        let d = of(&old, &new);
        assert_eq!((stat(&d.lines), d.rough), ("+10000 -10000".into(), false));
        assert_eq!(sides(&d).1, new);
        // 같은 줄만 많은 파일의 앞과 뒤에 더함.
        let old = vec![String::new(); 100_000];
        let mut new = old.clone();
        new.insert(99_000, "뒤".into());
        new.insert(1_000, "앞".into());
        new.push(String::new());
        let d = of(&old, &new);
        assert_eq!((stat(&d.lines), d.rough), ("+3 -0".into(), false));
        // 위의 것을 아래로 옮김.
        let old = numbered(9_000);
        let mut new = old.clone();
        new.rotate_left(100);
        let d = of(&old, &new);
        assert_eq!((stat(&d.lines), d.rough), ("+100 -100".into(), false));
    }

    /// 두 길은 같은 수를 낸다.
    #[test]
    fn both_ways_find_the_same_number_of_lines() {
        let mut seed = 7_u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            usize::try_from((seed >> 33) % n).unwrap()
        };
        for _ in 0..500 {
            let (n, m) = (next(14), next(14));
            let a: Vec<usize> = (0..n).map(|_| next(4)).collect();
            let b: Vec<usize> = (0..m).map(|_| next(4)).collect();
            let met = walk(&a, &b).unwrap();
            assert_eq!(met.len(), table(&a, &b).len(), "{a:?} {b:?}");
            assert!(met.iter().all(|(i, j)| a[*i] == b[*j]), "{a:?} {b:?}");
            assert!(met.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1));
        }
    }

    /// 상한을 넘으면 넘었다고 하고, 그래도 빠지는 줄은 없다.
    #[test]
    fn what_cannot_be_compared_line_by_line_says_so() {
        let old = numbered(6_000);
        let new: Vec<String> = old.iter().rev().cloned().collect();
        let d = of(&old, &new);
        assert!(d.rough);
        assert_eq!(
            sides(&d),
            (
                old.iter().map(String::as_str).collect(),
                new.iter().map(String::as_str).collect()
            )
        );
    }
}
