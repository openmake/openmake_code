//! Node `path.win32`(Node 26.15 `lib/path.js`)의 어휘적 경로 함수 — Windows 에서 TS 코어가 쓰는 `path` 다.
//! 드라이브 문자(`C:`)·UNC(`\\서버\공유`)·장치 경로(`\\.\`·`\\?\`)·예약 이름(`CON:` 등)·`/` 와 `\` 를 모두 구분자로 보는 것까지
//! 원문의 글자 처리를 그대로 옮긴다. 구분자·`.`·`:`·드라이브 문자는 ASCII 라 바이트 위치가 UTF-16 위치와 같은 글자 경계다.
//! 대소문자를 무시하는 곳(`relative`·드라이브 비교)만 UTF-16 단위로 본다(Node 의 `toLowerCase` 길이 비교).

/// Node `path.win32.sep`.
pub const SEP: char = '\\';

fn is_sep(b: u8) -> bool {
    b == b'/' || b == b'\\'
}

fn is_device_root(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

/// Node `WINDOWS_RESERVED_NAMES`(위 첨자 ¹²³ 포함).
const RESERVED_NAMES: [&str; 28] = [
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
];

/// Node `isWindowsReservedName(path, colonIndex)` — `path.slice(0, colonIndex).toUpperCase()` 가 예약 이름인가.
/// `colon` 이 `None`(JS 의 -1)이면 JS `slice(0, -1)` 처럼 마지막 UTF-16 단위를 뗀다 — 마지막 글자가 서로게이트 쌍이면
/// 홀로 남은 서로게이트가 섞여 어떤 예약 이름과도 같지 않다.
fn is_reserved_name(path: &str, colon: Option<usize>) -> bool {
    let device = match colon {
        Some(i) => &path[..i],
        None => match path.chars().next_back() {
            None => return false,
            Some(c) if c.len_utf16() == 2 => return false,
            Some(c) => &path[..path.len() - c.len_utf8()],
        },
    };
    let up = device.to_uppercase();
    RESERVED_NAMES.contains(&up.as_str())
}

/// Node `normalizeString(path, allowAboveRoot, '\\', isPathSeparator)` — `.`·`..` 를 접는다. 길이는 바이트로 세지만
/// 쓰는 곳(마지막 구간 길이로 자르기·2 와의 비교)에서 UTF-16 으로 센 것과 결과가 같다(구분자가 있으면 3 단위 이상).
fn normalize_string(path: &str, allow_above_root: bool) -> String {
    let b = path.as_bytes();
    let mut res = String::new();
    let mut last_segment_length: usize = 0;
    let mut last_slash: isize = -1;
    let mut dots: i32 = 0;
    let mut code: u8 = 0;
    let mut i: usize = 0;
    while i <= b.len() {
        if i < b.len() {
            code = b[i];
        } else if is_sep(code) {
            break;
        } else {
            code = b'/';
        }
        if is_sep(code) {
            if last_slash == i as isize - 1 || dots == 1 {
                // 아무것도 하지 않는다
            } else if dots == 2 {
                let rb = res.as_bytes();
                if rb.len() < 2
                    || last_segment_length != 2
                    || rb[rb.len() - 1] != b'.'
                    || rb[rb.len() - 2] != b'.'
                {
                    if rb.len() > 2 {
                        let last_slash_index = rb.len() as isize - last_segment_length as isize - 1;
                        if last_slash_index == -1 {
                            res.clear();
                            last_segment_length = 0;
                        } else {
                            res.truncate(last_slash_index as usize);
                            last_segment_length = match res.rfind('\\') {
                                Some(k) => res.len() - 1 - k,
                                None => res.len(),
                            };
                        }
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    } else if !rb.is_empty() {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    }
                }
                if allow_above_root {
                    res.push_str(if res.is_empty() { ".." } else { "\\.." });
                    last_segment_length = 2;
                }
            } else {
                let seg = &path[(last_slash + 1) as usize..i];
                if !res.is_empty() {
                    res.push('\\');
                }
                res.push_str(seg);
                last_segment_length = (i as isize - last_slash - 1) as usize;
            }
            last_slash = i as isize;
            dots = 0;
        } else if code == b'.' && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
        i += 1;
    }
    res
}

/// 루트 앞머리 — `\\서버\공유` 꼴 UNC 를 찾으면 `(첫 구간 끝, 둘째 구간 시작, 둘째 구간 끝)`. 원문의 j·last 걸음 그대로.
fn unc_parts(b: &[u8]) -> Option<(usize, usize, usize)> {
    let len = b.len();
    let mut j = 2;
    let mut last = j;
    while j < len && !is_sep(b[j]) {
        j += 1;
    }
    if !(j < len && j != last) {
        return None;
    }
    let first_end = j;
    last = j;
    while j < len && is_sep(b[j]) {
        j += 1;
    }
    if !(j < len && j != last) {
        return None;
    }
    last = j;
    while j < len && !is_sep(b[j]) {
        j += 1;
    }
    if j == len || j != last {
        Some((first_end, last, j))
    } else {
        None
    }
}

fn cwd_string() -> String {
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Node `path.win32.resolve(...args)`. 뒤에서부터 절대 경로가 될 때까지 잇는다. 드라이브만 정해지고 절대가 아니면
/// 그 드라이브의 현재 폴더(환경 `=C:`, 없으면 프로세스 현재 폴더 — 드라이브가 다르면 그 드라이브 루트)를 쓴다.
pub fn resolve_args(args: &[&str]) -> String {
    let mut resolved_device = String::new();
    let mut resolved_tail = String::new();
    let mut resolved_absolute = false;
    let mut i = args.len() as isize - 1;
    while i >= -1 {
        let path: String = if i >= 0 {
            let p = args[i as usize];
            if p.is_empty() {
                i -= 1;
                continue;
            }
            p.to_owned()
        } else if resolved_device.is_empty() {
            let cwd = cwd_string();
            // 현재 폴더 빠른 길 — 인자가 없거나 `''`·`.` 하나뿐이고 현재 폴더가 구분자로 시작할 때.
            let fast =
                args.is_empty() || (args.len() == 1 && (args[0].is_empty() || args[0] == "."));
            if fast && cwd.as_bytes().first().copied().is_some_and(is_sep) {
                return if cfg!(windows) {
                    cwd
                } else {
                    cwd.replace('/', "\\")
                };
            }
            cwd
        } else {
            let env = std::env::var(format!("={resolved_device}")).ok();
            let mut p = env.unwrap_or_else(cwd_string);
            let pb = p.as_bytes();
            let head_differs = pb.get(..2).map(|h| h.to_ascii_lowercase())
                != Some(resolved_device.as_bytes().to_ascii_lowercase());
            if head_differs && pb.get(2) == Some(&b'\\') {
                p = format!("{resolved_device}\\");
            }
            p
        };

        let b = path.as_bytes();
        let len = b.len();
        let mut root_end = 0;
        let mut device = String::new();
        let mut is_absolute = false;
        let code = b[0];
        if len == 1 {
            if is_sep(code) {
                root_end = 1;
                is_absolute = true;
            }
        } else if is_sep(code) {
            is_absolute = true;
            if is_sep(b[1]) {
                if let Some((first_end, second_start, second_end)) = unc_parts(b) {
                    let first = &path[2..first_end];
                    if first != "." && first != "?" {
                        device = format!("\\\\{first}\\{}", &path[second_start..second_end]);
                        root_end = second_end;
                    } else {
                        device = format!("\\\\{first}");
                        root_end = 4;
                    }
                }
            } else {
                root_end = 1;
            }
        } else if is_device_root(code) && b[1] == b':' {
            device = path[..2].to_owned();
            root_end = 2;
            if len > 2 && is_sep(b[2]) {
                is_absolute = true;
                root_end = 3;
            }
        }

        if !device.is_empty() {
            if !resolved_device.is_empty() {
                if device.to_lowercase() != resolved_device.to_lowercase() {
                    i -= 1;
                    continue;
                }
            } else {
                resolved_device = device;
            }
        }

        if resolved_absolute {
            if !resolved_device.is_empty() {
                break;
            }
        } else {
            resolved_tail = format!("{}\\{resolved_tail}", &path[root_end..]);
            resolved_absolute = is_absolute;
            if is_absolute && !resolved_device.is_empty() {
                break;
            }
        }
        i -= 1;
    }

    let tail = normalize_string(&resolved_tail, !resolved_absolute);
    if resolved_absolute {
        format!("{resolved_device}\\{tail}")
    } else {
        let out = format!("{resolved_device}{tail}");
        if out.is_empty() { ".".to_owned() } else { out }
    }
}

/// Node `path.win32.resolve(base, rel)` — POSIX 판 [`super::posix::resolve`] 와 같은 두 인자 꼴.
pub fn resolve(base: &str, rel: &str) -> String {
    resolve_args(&[base, rel])
}

/// Node `path.win32.normalize`.
pub fn normalize(path: &str) -> String {
    let b = path.as_bytes();
    let len = b.len();
    if len == 0 {
        return ".".to_owned();
    }
    let mut root_end = 0;
    let mut device: Option<String> = None;
    let mut is_absolute = false;
    let code = b[0];
    if len == 1 {
        return if code == b'/' {
            "\\".to_owned()
        } else {
            path.to_owned()
        };
    }
    if is_sep(code) {
        is_absolute = true;
        if is_sep(b[1]) {
            if let Some((first_end, second_start, second_end)) = unc_parts(b) {
                let first = &path[2..first_end];
                if first == "." || first == "?" {
                    device = Some(format!("\\\\{first}"));
                    root_end = 4;
                    let colon = path.find(':');
                    // `\\?\COM1:` 처럼 예약 장치 — `path.slice(4, colonIndex + 1)`(콜론이 4 앞이거나 없으면 빈 글자).
                    let possible = match colon {
                        Some(c) if c + 1 > 4 => &path[4..c + 1],
                        _ => "",
                    };
                    let pl = possible.len();
                    let reserved = if pl == 0 {
                        false
                    } else {
                        is_reserved_name(possible, Some(pl - 1))
                    };
                    if reserved {
                        device = Some(format!("\\\\?\\{possible}"));
                        root_end = 4 + pl;
                    }
                } else if second_end == len {
                    return format!("\\\\{first}\\{}\\", &path[second_start..]);
                } else {
                    device = Some(format!("\\\\{first}\\{}", &path[second_start..second_end]));
                    root_end = second_end;
                }
            }
        } else {
            root_end = 1;
        }
    } else if let Some(colon) = path.find(':').filter(|c| *c > 0) {
        if is_device_root(code) && colon == 1 {
            device = Some(path[..2].to_owned());
            root_end = 2;
            if len > 2 && is_sep(b[2]) {
                is_absolute = true;
                root_end = 3;
            }
        } else if is_reserved_name(path, Some(colon)) {
            device = Some(path[..colon + 1].to_owned());
            root_end = colon + 1;
        }
    }

    let mut tail = if root_end < len {
        normalize_string(&path[root_end..], !is_absolute)
    } else {
        String::new()
    };
    if tail.is_empty() && !is_absolute {
        tail = ".".to_owned();
    }
    if !tail.is_empty() && is_sep(b[len - 1]) {
        tail.push('\\');
    }
    if !is_absolute && device.is_none() && path.contains(':') {
        // CVE-2024-36139 — 드라이브가 없는 상대 경로가 접힌 뒤 절대 경로처럼 읽히지 않게 `.\` 를 붙인다.
        let tb = tail.as_bytes();
        if tb.len() >= 2 && is_device_root(tb[0]) && tb[1] == b':' {
            return format!(".\\{tail}");
        }
        for (idx, _) in path.match_indices(':') {
            if idx == len - 1 || is_sep(b[idx + 1]) {
                return format!(".\\{tail}");
            }
        }
    }
    if is_reserved_name(path, path.find(':')) {
        return format!(".\\{}{tail}", device.as_deref().unwrap_or(""));
    }
    match device {
        None if is_absolute => format!("\\{tail}"),
        None => tail,
        Some(d) if is_absolute => format!("{d}\\{tail}"),
        Some(d) => format!("{d}{tail}"),
    }
}

/// Node `path.win32.isAbsolute`.
pub fn is_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    match b.first() {
        None => false,
        Some(&c) => is_sep(c) || (b.len() > 2 && is_device_root(c) && b[1] == b':' && is_sep(b[2])),
    }
}

/// Node `path.win32.join(...parts)`.
pub fn join(parts: &[&str]) -> String {
    let parts: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    let Some(first) = parts.first() else {
        return ".".to_owned();
    };
    let mut joined = parts.join("\\");
    // 첫 인자가 `\\서버` 꼴(구분자 정확히 둘 + 다른 글자)이 아니면 앞의 구분자 여럿을 하나로 — UNC 로 오인하지 않게.
    let fb = first.as_bytes();
    let mut needs_replace = true;
    let mut slash_count = 0;
    if is_sep(fb[0]) {
        slash_count += 1;
        if fb.len() > 1 && is_sep(fb[1]) {
            slash_count += 1;
            if fb.len() > 2 {
                if is_sep(fb[2]) {
                    slash_count += 1;
                } else {
                    needs_replace = false;
                }
            }
        }
    }
    if needs_replace {
        let jb = joined.as_bytes();
        while slash_count < jb.len() && is_sep(jb[slash_count]) {
            slash_count += 1;
        }
        if slash_count >= 2 {
            joined = format!("\\{}", &joined[slash_count..]);
        }
    }
    // 예약 장치 이름(`COM1:` 등)이 든 구간이 있으면 정규화하지 않고 `/` 만 `\` 로 바꾼다.
    let has_reserved = joined
        .split('\\')
        .filter(|p| !p.is_empty())
        .any(|p| p.find(':').is_some_and(|c| is_reserved_name(p, Some(c))));
    if has_reserved {
        return joined.replace('/', "\\");
    }
    normalize(&joined)
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn from_utf16(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

/// Node `path.win32.relative(from, to)` — 대소문자를 무시하고 견주되 결과의 글자는 `to` 의 원래 글자다.
pub fn relative(from: &str, to: &str) -> String {
    if from == to {
        return String::new();
    }
    let from_orig = resolve_args(&[from]);
    let to_orig = resolve_args(&[to]);
    if from_orig == to_orig {
        return String::new();
    }
    let from_lc = from_orig.to_lowercase();
    let to_lc = to_orig.to_lowercase();
    if from_lc == to_lc {
        return String::new();
    }
    let (fo, to16, f, t) = (
        utf16(&from_orig),
        utf16(&to_orig),
        utf16(&from_lc),
        utf16(&to_lc),
    );
    if fo.len() != f.len() || to16.len() != t.len() {
        // 소문자로 바꾸며 길이가 바뀌는 글자 — 구간 단위로 견준다.
        let mut fs: Vec<&str> = from_orig.split('\\').collect();
        let mut ts: Vec<&str> = to_orig.split('\\').collect();
        if fs.last() == Some(&"") {
            fs.pop();
        }
        if ts.last() == Some(&"") {
            ts.pop();
        }
        let length = fs.len().min(ts.len());
        let mut i = 0;
        while i < length && fs[i].to_lowercase() == ts[i].to_lowercase() {
            i += 1;
        }
        if i == 0 {
            return to_orig;
        }
        if i == length {
            if ts.len() > length {
                return ts[i..].join("\\");
            }
            if fs.len() > length {
                return format!("{}..", "..\\".repeat(fs.len() - 1 - i));
            }
            return String::new();
        }
        return format!("{}{}", "..\\".repeat(fs.len() - i), ts[i..].join("\\"));
    }

    const BS: u16 = b'\\' as u16;
    let mut from_start = 0;
    while from_start < f.len() && f[from_start] == BS {
        from_start += 1;
    }
    let mut from_end = f.len();
    while from_end > from_start + 1 && f[from_end - 1] == BS {
        from_end -= 1;
    }
    let from_len = from_end - from_start;
    let mut to_start = 0;
    while to_start < t.len() && t[to_start] == BS {
        to_start += 1;
    }
    let mut to_end = t.len();
    while to_end > to_start + 1 && t[to_end - 1] == BS {
        to_end -= 1;
    }
    let to_len = to_end - to_start;

    let length = from_len.min(to_len);
    let mut last_common_sep: isize = -1;
    let mut i = 0;
    while i < length {
        let fc = f[from_start + i];
        if fc != t[to_start + i] {
            break;
        } else if fc == BS {
            last_common_sep = i as isize;
        }
        i += 1;
    }
    if i != length {
        if last_common_sep == -1 {
            return to_orig;
        }
    } else {
        if to_len > length {
            if t[to_start + i] == BS {
                return from_utf16(&to16[to_start + i + 1..]);
            }
            if i == 2 {
                return from_utf16(&to16[to_start + i..]);
            }
        }
        if from_len > length {
            if f[from_start + i] == BS {
                last_common_sep = i as isize;
            } else if i == 2 {
                last_common_sep = 3;
            }
        }
        if last_common_sep == -1 {
            last_common_sep = 0;
        }
    }
    let mut out = String::new();
    let mut k = from_start + (last_common_sep + 1) as usize;
    while k <= from_end {
        if k == from_end || f[k] == BS {
            out.push_str(if out.is_empty() { ".." } else { "\\.." });
        }
        k += 1;
    }
    let mut to_start = to_start + last_common_sep as usize;
    if !out.is_empty() {
        return format!("{out}{}", from_utf16(&to16[to_start..to_end]));
    }
    if to16.get(to_start) == Some(&BS) {
        to_start += 1;
    }
    from_utf16(&to16[to_start..to_end])
}

/// Node `path.win32.dirname`.
pub fn dirname(path: &str) -> String {
    let b = path.as_bytes();
    let len = b.len();
    if len == 0 {
        return ".".to_owned();
    }
    let code = b[0];
    if len == 1 {
        return if is_sep(code) {
            path.to_owned()
        } else {
            ".".to_owned()
        };
    }
    let mut root_end: isize = -1;
    let mut offset = 0;
    if is_sep(code) {
        root_end = 1;
        offset = 1;
        if is_sep(b[1]) {
            // `\\서버\공유` 뿐이면 그대로, 뒤에 더 있으면 공유 뒤 구분자까지를 루트로 본다.
            let mut j = 2;
            let mut last = j;
            while j < len && !is_sep(b[j]) {
                j += 1;
            }
            if j < len && j != last {
                last = j;
                while j < len && is_sep(b[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    last = j;
                    while j < len && !is_sep(b[j]) {
                        j += 1;
                    }
                    if j == len {
                        return path.to_owned();
                    }
                    if j != last {
                        root_end = j as isize + 1;
                        offset = j + 1;
                    }
                }
            }
        }
    } else if is_device_root(code) && b[1] == b':' {
        root_end = if len > 2 && is_sep(b[2]) { 3 } else { 2 };
        offset = root_end as usize;
    }
    let mut end: isize = -1;
    let mut matched_slash = true;
    let mut i = len;
    while i > offset {
        i -= 1;
        if is_sep(b[i]) {
            if !matched_slash {
                end = i as isize;
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    if end == -1 {
        if root_end == -1 {
            return ".".to_owned();
        }
        end = root_end;
    }
    path[..end as usize].to_owned()
}

/// Node `path.win32.basename(p)`(접미사 없는 꼴).
pub fn basename(path: &str) -> String {
    let b = path.as_bytes();
    let mut start = 0;
    if b.len() >= 2 && is_device_root(b[0]) && b[1] == b':' {
        start = 2;
    }
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    let mut i = b.len();
    while i > start {
        i -= 1;
        if is_sep(b[i]) {
            if !matched_slash {
                start = i + 1;
                break;
            }
        } else if end.is_none() {
            matched_slash = false;
            end = Some(i + 1);
        }
    }
    match end {
        None => String::new(),
        Some(e) => path[start..e].to_owned(),
    }
}

/// Node `path.win32.extname`.
pub fn extname(path: &str) -> String {
    let p = path.as_bytes();
    let mut start = 0;
    let mut start_part = 0;
    if p.len() >= 2 && p[1] == b':' && is_device_root(p[0]) {
        start = 2;
        start_part = 2;
    }
    let (mut start_dot, mut end) = (None, None);
    let mut matched_slash = true;
    let mut pre_dot_state = 0;
    let mut i = p.len();
    while i > start {
        i -= 1;
        if is_sep(p[i]) {
            if !matched_slash {
                start_part = i + 1;
                break;
            }
            continue;
        }
        if end.is_none() {
            matched_slash = false;
            end = Some(i + 1);
        }
        if p[i] == b'.' {
            if start_dot.is_none() {
                start_dot = Some(i);
            } else if pre_dot_state != 1 {
                pre_dot_state = 1;
            }
        } else if start_dot.is_some() {
            pre_dot_state = -1;
        }
    }
    match (start_dot, end) {
        (Some(dot), Some(end))
            if pre_dot_state != 0
                && !(pre_dot_state == 1 && dot + 1 == end && dot == start_part + 1) =>
        {
            path[dot..end].to_owned()
        }
        _ => String::new(),
    }
}

/// `p` 가 `dir` 자신이거나 그 안인가 — 적은 꼴(`/`·끝의 `\`)은 맞춰 보고, 대소문자는 가린다. `C:\` 처럼 뿌리인 것도 폴더로 본다.
pub fn within(p: &str, dir: &str) -> bool {
    let plain = |p: &str| normalize(p).trim_end_matches('\\').to_owned();
    let (p, dir) = (plain(p), plain(dir));
    p.strip_prefix(&dir)
        .is_some_and(|r| r.is_empty() || r.starts_with('\\'))
}

/// libuv 가 Windows realpath 끝에 하는 것 — `\\?\C:\…` 는 `C:\…`, `\\?\UNC\서버\…` 는 `\\서버\…` 로(장치 경로는 그대로).
/// `std::fs::canonicalize` 가 돌려주는 verbatim 꼴을 Node `fs.realpathSync.native`·`fs.promises.realpath` 의 글자로 맞춘다.
pub fn strip_verbatim(p: &str) -> String {
    if let Some(rest) = p.strip_prefix("\\\\?\\UNC\\") {
        return format!("\\\\{rest}");
    }
    if let Some(rest) = p.strip_prefix("\\\\?\\") {
        let rb = rest.as_bytes();
        if rb.len() >= 2 && is_device_root(rb[0]) && rb[1] == b':' {
            return rest.to_owned();
        }
    }
    p.to_owned()
}

#[cfg(test)]
mod tests {
    use super::{
        basename, dirname, extname, is_absolute, join, normalize, relative, resolve, resolve_args,
        strip_verbatim, within,
    };

    /// 기대값은 Node 26.15 `path.win32` 실행 결과다(macOS 에서 생성 — 현재 폴더가 끼지 않는 입력만).
    #[test]
    fn normalize_matches_node() {
        let cases: [(&str, &str); 22] = [
            ("", "."),
            ("/", "\\"),
            ("a", "a"),
            ("C:", "C:."),
            ("C:\\", "C:\\"),
            ("c:/x/", "c:\\x\\"),
            ("C:\\a\\..\\b", "C:\\b"),
            ("C:\\a\\..\\..\\b", "C:\\b"),
            ("C:a\\..\\..\\b", "C:..\\b"),
            ("\\\\server\\share", "\\\\server\\share\\"),
            ("\\\\server\\share\\a\\..\\b", "\\\\server\\share\\b"),
            ("//server/share/x/", "\\\\server\\share\\x\\"),
            ("\\\\?\\C:\\x\\..\\y", "\\\\?\\C:\\y"),
            ("\\\\.\\PHYSICALDRIVE0", "\\\\.\\PHYSICALDRIVE0"),
            ("CONx", ".\\CONx"),
            ("a\\CONx", "a\\CONx"),
            ("COM1:x", ".\\COM1:x"),
            ("a:b", "a:b"),
            ("a\\..\\c:x", ".\\c:x"),
            ("x:/..:/y", "x:\\..:\\y"),
            ("..\\..\\a", "..\\..\\a"),
            ("a/b/../../..", ".."),
        ];
        for (input, want) in cases {
            assert_eq!(normalize(input), want, "{input:?}");
        }
    }

    #[test]
    fn resolve_join_relative_match_node() {
        assert_eq!(resolve("C:\\a", "b\\..\\c"), "C:\\a\\c");
        assert_eq!(resolve("C:\\a", "\\x"), "C:\\x");
        assert_eq!(resolve("C:\\a\\", ""), "C:\\a");
        assert_eq!(resolve("C:\\", "."), "C:\\");
        assert_eq!(resolve("C:\\a", "..\\..\\..\\x"), "C:\\x");
        assert_eq!(resolve("C:\\a", "c:b"), "c:\\a\\b");
        assert_eq!(resolve("\\\\s\\sh\\a", "..\\..\\b"), "\\\\s\\sh\\b");
        assert_eq!(resolve_args(&["C:\\work\\repo", "D:\\x\\y"]), "D:\\x\\y");
        assert_eq!(resolve_args(&["c:/work/repo/"]), "c:\\work\\repo");

        assert_eq!(join(&[]), ".");
        assert_eq!(join(&["", ""]), ".");
        assert_eq!(join(&["C:\\a", "..\\..\\.."]), "C:\\");
        assert_eq!(join(&["//server", "share"]), "\\\\server\\share\\");
        assert_eq!(join(&["\\\\\\a", "b"]), "\\a\\b");
        assert_eq!(join(&["C:\\x", "COM1:"]), "C:\\x\\COM1:");
        assert_eq!(join(&["a", "b/c", "..", "d\\"]), "a\\b\\d\\");

        assert_eq!(relative("C:\\a\\B", "c:\\A\\b\\c"), "c");
        assert_eq!(
            relative("C:\\orandea\\test\\aaa", "C:\\orandea\\impl\\bbb"),
            "..\\..\\impl\\bbb"
        );
        assert_eq!(relative("C:\\", "C:\\foo"), "foo");
        assert_eq!(relative("C:\\foo\\bar", "C:\\"), "..\\..");
        assert_eq!(relative("C:\\foo", "D:\\foo"), "D:\\foo");
        assert_eq!(relative("C:\\İ\\a", "C:\\i\u{307}\\b"), "..\\b");
        assert_eq!(relative("\\\\s\\sh\\a", "\\\\s\\sh\\a\\b"), "b");
        assert_eq!(relative("C:\\a", "C:\\a"), "");
        assert_eq!(relative("C:\\A", "c:\\a"), "");
    }

    #[test]
    fn dirname_basename_extname_is_absolute_match_node() {
        for (input, want) in [
            ("", "."),
            ("\\", "\\"),
            ("a", "."),
            ("C:", "C:"),
            ("C:\\", "C:\\"),
            ("C:\\a", "C:\\"),
            ("C:a\\b", "C:a"),
            ("C:\\a\\b\\", "C:\\a"),
            ("\\\\s\\sh", "\\\\s\\sh"),
            ("\\\\s\\sh\\x", "\\\\s\\sh\\"),
            ("\\\\s\\sh\\x\\y", "\\\\s\\sh\\x"),
            ("/a/b", "/a"),
        ] {
            assert_eq!(dirname(input), want, "dirname {input:?}");
        }
        for (input, want) in [
            ("C:\\a\\b\\", "b"),
            ("C:", ""),
            ("C:\\", ""),
            ("a/b.txt", "b.txt"),
            ("C:x", "x"),
        ] {
            assert_eq!(basename(input), want, "basename {input:?}");
        }
        for (input, want) in [
            ("C:.x", ""),
            ("C:\\a\\b.tar.gz", ".gz"),
            ("a\\.env", ""),
            ("a\\..", ""),
            ("x.\\", "."),
        ] {
            assert_eq!(extname(input), want, "extname {input:?}");
        }
        for (input, want) in [
            ("", false),
            ("C:", false),
            ("C:x", false),
            ("C:\\", true),
            ("c:/", true),
            ("\\x", true),
            ("/x", true),
            ("x\\y", false),
        ] {
            assert_eq!(is_absolute(input), want, "isAbsolute {input:?}");
        }
    }

    /// libuv `fs__realpath_handle` 의 접두 처리.
    #[test]
    fn strip_verbatim_like_libuv() {
        assert_eq!(strip_verbatim("\\\\?\\C:\\work"), "C:\\work");
        assert_eq!(
            strip_verbatim("\\\\?\\UNC\\srv\\share\\x"),
            "\\\\srv\\share\\x"
        );
        assert_eq!(strip_verbatim("\\\\?\\Volume{0}\\x"), "\\\\?\\Volume{0}\\x");
        assert_eq!(strip_verbatim("C:\\work"), "C:\\work");
    }

    #[test]
    fn within_sees_folders_however_they_are_written() {
        for (p, dir, want) in [
            ("C:\\u\\me", "C:\\u\\me", true),
            ("C:\\u\\me\\.ssh", "C:\\u\\me", true),
            ("C:\\u\\me/.ssh", "C:\\u/me\\", true),
            ("C:\\u\\me", "C:\\", true),
            ("C:\\", "C:\\", true),
            (".openmake/keys", ".openmake", true),
            ("\\\\srv\\share\\x", "\\\\srv\\share\\", true),
            ("C:\\u\\me2", "C:\\u\\me", false),
            ("C:\\u", "C:\\u\\me", false),
            ("D:\\u\\me", "C:\\", false),
            ("C:\\dev\\null", "/dev", false),
            ("C:\\U\\me", "C:\\u", false),
        ] {
            assert_eq!(within(p, dir), want, "{p:?} in {dir:?}");
        }
    }
}
