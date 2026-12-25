//! `std::io::Error` → Node 형식 오류 문구(설계 D-15).
//!
//! 파일 kind 의 실패 문구는 서버를 거쳐 모델이 읽는다. Rust 기본 표기(`No such file or directory (os error 2)`)를
//! 그대로 내면 같은 실패에 TS 와 다른 글자가 나가므로, Node 가 내는 `CODE: 설명, syscall '경로'` 꼴을 만든다.
//! 설명은 libuv `uv_strerror` 의 글자다(Node 24.22.2 에서 확인).

use std::io;

/// 번호가 macOS·Linux 에서 같은 errno(1~34, 11 제외 — macOS 는 EDEADLK·Linux 는 EAGAIN).
/// 이름·설명은 Node 24.22.2 `util.getSystemErrorName`·`getSystemErrorMessage` 로 생성해 대조했다(libuv `uv-errno` 가 아는 것만).
const COMMON: [(i32, &str, &str); 30] = [
    (1, "EPERM", "operation not permitted"),
    (2, "ENOENT", "no such file or directory"),
    (3, "ESRCH", "no such process"),
    (4, "EINTR", "interrupted system call"),
    (5, "EIO", "i/o error"),
    (6, "ENXIO", "no such device or address"),
    (7, "E2BIG", "argument list too long"),
    (8, "ENOEXEC", "exec format error"),
    (9, "EBADF", "bad file descriptor"),
    (12, "ENOMEM", "not enough memory"),
    (13, "EACCES", "permission denied"),
    (14, "EFAULT", "bad address in system call argument"),
    (16, "EBUSY", "resource busy or locked"),
    (17, "EEXIST", "file already exists"),
    (18, "EXDEV", "cross-device link not permitted"),
    (19, "ENODEV", "no such device"),
    (20, "ENOTDIR", "not a directory"),
    (21, "EISDIR", "illegal operation on a directory"),
    (22, "EINVAL", "invalid argument"),
    (23, "ENFILE", "file table overflow"),
    (24, "EMFILE", "too many open files"),
    (25, "ENOTTY", "inappropriate ioctl for device"),
    (26, "ETXTBSY", "text file is busy"),
    (27, "EFBIG", "file too large"),
    (28, "ENOSPC", "no space left on device"),
    (29, "ESPIPE", "invalid seek"),
    (30, "EROFS", "read-only file system"),
    (31, "EMLINK", "too many links"),
    (32, "EPIPE", "broken pipe"),
    (34, "ERANGE", "result too large"),
];

/// 플랫폼마다 번호가 다른 errno(macOS 35 이상). Windows 는 아래 [`WIN32`].
#[cfg(target_os = "macos")]
const PLATFORM: [(i32, &str, &str); 35] = [
    (35, "EAGAIN", "resource temporarily unavailable"),
    (37, "EALREADY", "connection already in progress"),
    (38, "ENOTSOCK", "socket operation on non-socket"),
    (39, "EDESTADDRREQ", "destination address required"),
    (40, "EMSGSIZE", "message too long"),
    (41, "EPROTOTYPE", "protocol wrong type for socket"),
    (42, "ENOPROTOOPT", "protocol not available"),
    (43, "EPROTONOSUPPORT", "protocol not supported"),
    (44, "ESOCKTNOSUPPORT", "socket type not supported"),
    (45, "ENOTSUP", "operation not supported on socket"),
    (47, "EAFNOSUPPORT", "address family not supported"),
    (48, "EADDRINUSE", "address already in use"),
    (49, "EADDRNOTAVAIL", "address not available"),
    (50, "ENETDOWN", "network is down"),
    (51, "ENETUNREACH", "network is unreachable"),
    (53, "ECONNABORTED", "software caused connection abort"),
    (54, "ECONNRESET", "connection reset by peer"),
    (55, "ENOBUFS", "no buffer space available"),
    (56, "EISCONN", "socket is already connected"),
    (57, "ENOTCONN", "socket is not connected"),
    (
        58,
        "ESHUTDOWN",
        "cannot send after transport endpoint shutdown",
    ),
    (60, "ETIMEDOUT", "connection timed out"),
    (61, "ECONNREFUSED", "connection refused"),
    (62, "ELOOP", "too many symbolic links encountered"),
    (63, "ENAMETOOLONG", "name too long"),
    (64, "EHOSTDOWN", "host is down"),
    (65, "EHOSTUNREACH", "host is unreachable"),
    (66, "ENOTEMPTY", "directory not empty"),
    (78, "ENOSYS", "function not implemented"),
    (79, "EFTYPE", "inappropriate file type or format"),
    (84, "EOVERFLOW", "value too large for defined data type"),
    (89, "ECANCELED", "operation canceled"),
    (92, "EILSEQ", "illegal byte sequence"),
    (96, "ENODATA", "no data available"),
    (100, "EPROTO", "protocol error"),
];
/// Linux — 11 과 35 이상(Node 18.19 의 `util.getSystemErrorMap` 을 Linux 에서 돌려 얻음, x86_64·aarch64 공통 번호).
#[cfg(target_os = "linux")]
const PLATFORM: [(i32, &str, &str); 37] = [
    (11, "EAGAIN", "resource temporarily unavailable"),
    (36, "ENAMETOOLONG", "name too long"),
    (38, "ENOSYS", "function not implemented"),
    (39, "ENOTEMPTY", "directory not empty"),
    (40, "ELOOP", "too many symbolic links encountered"),
    (49, "EUNATCH", "protocol driver not attached"),
    (61, "ENODATA", "no data available"),
    (64, "ENONET", "machine is not on the network"),
    (71, "EPROTO", "protocol error"),
    (75, "EOVERFLOW", "value too large for defined data type"),
    (84, "EILSEQ", "illegal byte sequence"),
    (88, "ENOTSOCK", "socket operation on non-socket"),
    (89, "EDESTADDRREQ", "destination address required"),
    (90, "EMSGSIZE", "message too long"),
    (91, "EPROTOTYPE", "protocol wrong type for socket"),
    (92, "ENOPROTOOPT", "protocol not available"),
    (93, "EPROTONOSUPPORT", "protocol not supported"),
    (94, "ESOCKTNOSUPPORT", "socket type not supported"),
    (95, "ENOTSUP", "operation not supported on socket"),
    (97, "EAFNOSUPPORT", "address family not supported"),
    (98, "EADDRINUSE", "address already in use"),
    (99, "EADDRNOTAVAIL", "address not available"),
    (100, "ENETDOWN", "network is down"),
    (101, "ENETUNREACH", "network is unreachable"),
    (103, "ECONNABORTED", "software caused connection abort"),
    (104, "ECONNRESET", "connection reset by peer"),
    (105, "ENOBUFS", "no buffer space available"),
    (106, "EISCONN", "socket is already connected"),
    (107, "ENOTCONN", "socket is not connected"),
    (
        108,
        "ESHUTDOWN",
        "cannot send after transport endpoint shutdown",
    ),
    (110, "ETIMEDOUT", "connection timed out"),
    (111, "ECONNREFUSED", "connection refused"),
    (112, "EHOSTDOWN", "host is down"),
    (113, "EHOSTUNREACH", "host is unreachable"),
    (114, "EALREADY", "connection already in progress"),
    (121, "EREMOTEIO", "remote I/O error"),
    (125, "ECANCELED", "operation canceled"),
];
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
const PLATFORM: [(i32, &str, &str); 0] = [];

/// Windows — `raw_os_error()` 는 Win32 오류 번호다. libuv `uv_translate_sys_error`(src/win/error.c)가 errno 이름으로 바꾸고
/// Node 는 그 이름·`uv_strerror` 글자를 쓴다. 표에 없는 번호는 libuv 처럼 `UNKNOWN`.
#[cfg(windows)]
const WIN32: [(i32, &str); 100] = [
    (998, "EACCES"),
    (10013, "EACCES"),
    (740, "EACCES"),
    (1920, "EACCES"),
    (1227, "EADDRINUSE"),
    (10048, "EADDRINUSE"),
    (10049, "EADDRNOTAVAIL"),
    (10047, "EAFNOSUPPORT"),
    (10035, "EAGAIN"),
    (10037, "EALREADY"),
    (1004, "EBADF"),
    (6, "EBADF"),
    (33, "EBUSY"),
    (231, "EBUSY"),
    (32, "EBUSY"),
    (995, "ECANCELED"),
    (10004, "ECANCELED"),
    (1113, "ECHARSET"),
    (1236, "ECONNABORTED"),
    (10053, "ECONNABORTED"),
    (1225, "ECONNREFUSED"),
    (10061, "ECONNREFUSED"),
    (64, "ECONNRESET"),
    (10054, "ECONNRESET"),
    (183, "EEXIST"),
    (80, "EEXIST"),
    (111, "EFAULT"),
    (10014, "EFAULT"),
    (1232, "EHOSTUNREACH"),
    (10065, "EHOSTUNREACH"),
    (122, "EINVAL"),
    (13, "EINVAL"),
    (87, "EINVAL"),
    (1464, "EINVAL"),
    (10022, "EINVAL"),
    (10046, "EINVAL"),
    (1102, "EIO"),
    (1111, "EIO"),
    (23, "EIO"),
    (1166, "EIO"),
    (1165, "EIO"),
    (1393, "EIO"),
    (1129, "EIO"),
    (1101, "EIO"),
    (31, "EIO"),
    (1106, "EIO"),
    (1117, "EIO"),
    (1104, "EIO"),
    (205, "EIO"),
    (110, "EIO"),
    (1103, "EIO"),
    (156, "EIO"),
    (10056, "EISCONN"),
    (1921, "ELOOP"),
    (4, "EMFILE"),
    (10024, "EMFILE"),
    (10040, "EMSGSIZE"),
    (206, "ENAMETOOLONG"),
    (1231, "ENETUNREACH"),
    (10051, "ENETUNREACH"),
    (10055, "ENOBUFS"),
    (161, "ENOENT"),
    (267, "ENOENT"),
    (203, "ENOENT"),
    (2, "ENOENT"),
    (123, "ENOENT"),
    (15, "ENOENT"),
    (4392, "ENOENT"),
    (126, "ENOENT"),
    (3, "ENOENT"),
    (11001, "ENOENT"),
    (11004, "ENOENT"),
    (8, "ENOMEM"),
    (14, "ENOMEM"),
    (82, "ENOSPC"),
    (112, "ENOSPC"),
    (277, "ENOSPC"),
    (1100, "ENOSPC"),
    (39, "ENOSPC"),
    (2250, "ENOTCONN"),
    (10057, "ENOTCONN"),
    (145, "ENOTEMPTY"),
    (10038, "ENOTSOCK"),
    (50, "ENOTSUP"),
    (109, "EOF"),
    (5, "EPERM"),
    (1314, "EPERM"),
    (230, "EPIPE"),
    (232, "EPIPE"),
    (233, "EPIPE"),
    (10058, "EPIPE"),
    (10043, "EPROTONOSUPPORT"),
    (19, "EROFS"),
    (121, "ETIMEDOUT"),
    (10060, "ETIMEDOUT"),
    (17, "EXDEV"),
    (1, "EISDIR"),
    (208, "E2BIG"),
    (10044, "ESOCKTNOSUPPORT"),
    (193, "EFTYPE"),
];

/// [`WIN32`] 의 이름 가운데 [`COMMON`] 에 없는 것의 `uv_strerror` 글자(Node 26.15 `util.getSystemErrorMap`).
#[cfg(windows)]
const WIN32_DESC: [(&str, &str); 24] = [
    ("EADDRINUSE", "address already in use"),
    ("EADDRNOTAVAIL", "address not available"),
    ("EAFNOSUPPORT", "address family not supported"),
    ("EAGAIN", "resource temporarily unavailable"),
    ("EALREADY", "connection already in progress"),
    ("ECANCELED", "operation canceled"),
    ("ECHARSET", "invalid Unicode character"),
    ("ECONNABORTED", "software caused connection abort"),
    ("ECONNREFUSED", "connection refused"),
    ("ECONNRESET", "connection reset by peer"),
    ("EHOSTUNREACH", "host is unreachable"),
    ("EISCONN", "socket is already connected"),
    ("ELOOP", "too many symbolic links encountered"),
    ("EMSGSIZE", "message too long"),
    ("ENAMETOOLONG", "name too long"),
    ("ENETUNREACH", "network is unreachable"),
    ("ENOBUFS", "no buffer space available"),
    ("ENOTCONN", "socket is not connected"),
    ("ENOTEMPTY", "directory not empty"),
    ("ENOTSOCK", "socket operation on non-socket"),
    ("ENOTSUP", "operation not supported on socket"),
    ("EOF", "end of file"),
    ("EPROTONOSUPPORT", "protocol not supported"),
    ("ETIMEDOUT", "connection timed out"),
];

/// errno(Windows 는 Win32 오류 번호) → Node 의 `(code, 설명)`. 모르는 번호는 `None`.
#[cfg(not(windows))]
fn lookup(errno: i32) -> Option<(&'static str, &'static str)> {
    COMMON
        .iter()
        .chain(PLATFORM.iter())
        .find(|(n, _, _)| *n == errno)
        .map(|(_, code, desc)| (*code, *desc))
}

/// errno(Windows 는 Win32 오류 번호) → Node 의 `(code, 설명)`. 모르는 번호는 libuv 처럼 `UNKNOWN`.
#[cfg(windows)]
fn lookup(errno: i32) -> Option<(&'static str, &'static str)> {
    let name = WIN32
        .iter()
        .find(|(n, _)| *n == errno)
        .map_or("UNKNOWN", |(_, name)| *name);
    let desc = COMMON
        .iter()
        .find(|(_, c, _)| *c == name)
        .map(|(_, _, d)| *d)
        .or_else(|| WIN32_DESC.iter().find(|(c, _)| *c == name).map(|(_, d)| *d))
        .unwrap_or("unknown error");
    Some((name, desc))
}

/// Node `err.code` — 표에 있는 errno 의 이름(`EXDEV` 등), 없으면 `None`. 브라우저 다운로드 저장이 복사 갈래를 가른다
/// (`ErrorKind` 는 `EPERM`·`EACCES` 를 함께 `PermissionDenied` 로 묶어 쓰지 않는다).
pub fn code(err: &io::Error) -> Option<&'static str> {
    let errno = err.raw_os_error()?;
    lookup(errno)
        .map(|(code, _)| code)
        .filter(|c| *c != "UNKNOWN")
}

/// Node 형식 문구. `path` 가 없는 호출 자리(예: 폴더를 `read`)는 `, syscall` 로 끝난다.
/// 표에 없는 errno 는 Node 가 모르는 errno 에 쓰는 `Unknown system error -N` 꼴이다.
pub fn format(err: &io::Error, syscall: &str, path: Option<&str>) -> String {
    let errno = err.raw_os_error().unwrap_or(0);
    let (code, desc) = match lookup(errno) {
        Some((code, desc)) => (code.to_owned(), desc.to_owned()),
        None => {
            let unknown = format!("Unknown system error -{errno}");
            (unknown.clone(), unknown)
        }
    };
    match path {
        Some(p) => format!("{code}: {desc}, {syscall} '{p}'"),
        None => format!("{code}: {desc}, {syscall}"),
    }
}

/// Node 는 NUL 이 든 경로를 시스템 호출 전에 거절한다(`ERR_INVALID_ARG_VALUE`). 그 문구를 만든다.
pub fn null_bytes(path: &str) -> String {
    format!(
        "The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received {}",
        received(path)
    )
}

/// 자식 프로세스 인자에 NUL 이 있을 때 Node `execFile` 이 던지는 `ERR_INVALID_ARG_VALUE` 문구(`arg` 는 `args[4]` 꼴).
pub fn null_bytes_arg(arg: &str, value: &str) -> String {
    format!(
        "The argument '{arg}' must be a string without null bytes. Received {}",
        received(value)
    )
}

/// `Received` 뒤의 글자 — `util.inspect` 결과를 UTF-16 128 단위에서 자른다.
fn received(value: &str) -> String {
    let mut inspected = inspect_string(value);
    // Node 는 inspect 결과를 UTF-16 128 단위에서 자른다. 대리 쌍 한가운데는 자를 수 없어 그 글자를 뺀다.
    if inspected.encode_utf16().count() > 128 {
        let mut units = 0;
        let cut = inspected
            .char_indices()
            .find(|(_, c)| {
                units += c.len_utf16();
                units > 128
            })
            .map_or(inspected.len(), |(i, _)| i);
        inspected.truncate(cut);
        inspected.push_str("...");
    }
    inspected
}

/// `util.inspect(문자열)` — 따옴표 고르기, 제어 문자 이스케이프, 긴 문자열의 줄 나눔(`+\n  `)까지 Node 와 같게.
fn inspect_string(s: &str) -> String {
    // Node: 길이 > kMinLineWidth(16) 이고 > breakLength(80) - 4 일 때 줄마다 나눈다 — 뒤 조건이 앞을 포함한다.
    if s.encode_utf16().count() > 76 && s.contains('\n') {
        let mut lines = Vec::new();
        let mut rest = s;
        while let Some(i) = rest.find('\n') {
            lines.push(&rest[..=i]);
            rest = &rest[i + 1..];
        }
        if !rest.is_empty() {
            lines.push(rest);
        }
        return lines
            .iter()
            .map(|l| quote(l))
            .collect::<Vec<_>>()
            .join(" +\n  ");
    }
    quote(s)
}

fn quote(s: &str) -> String {
    let (open, escape_single) = if !s.contains('\'') {
        ('\'', true)
    } else if !s.contains('"') {
        ('"', false)
    } else if !s.contains('`') && !s.contains("${") {
        ('`', false)
    } else {
        ('\'', true)
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(open);
    for c in s.chars() {
        match c {
            '\'' if escape_single => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || (0x7f..0xa0).contains(&(c as u32)) => {
                out.push_str(&format!("\\x{:02X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(open);
    out
}

#[cfg(test)]
mod tests {
    use super::{format, null_bytes};
    use std::io::Error;

    #[cfg(not(windows))]
    #[test]
    fn known_errno_with_and_without_path() {
        let e = Error::from_raw_os_error(2);
        assert_eq!(
            format(&e, "open", Some("/w/a")),
            "ENOENT: no such file or directory, open '/w/a'"
        );
        let e = Error::from_raw_os_error(21);
        assert_eq!(
            format(&e, "read", None),
            "EISDIR: illegal operation on a directory, read"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn unknown_errno_uses_node_unknown_form() {
        let e = Error::from_raw_os_error(1000);
        assert_eq!(
            format(&e, "open", Some("/w/a")),
            "Unknown system error -1000: Unknown system error -1000, open '/w/a'"
        );
    }

    /// Windows — Win32 오류 번호를 libuv 표로 옮긴 이름과 `uv_strerror` 글자. 표에 없는 번호는 libuv 처럼 `UNKNOWN`.
    #[cfg(windows)]
    #[test]
    fn win32_errors_use_libuv_names() {
        let f = |n: i32, path: Option<&str>| format(&Error::from_raw_os_error(n), "open", path);
        assert_eq!(
            f(2, Some("C:\\w\\a")),
            "ENOENT: no such file or directory, open 'C:\\w\\a'"
        );
        assert_eq!(f(5, None), "EPERM: operation not permitted, open");
        assert_eq!(f(145, None), "ENOTEMPTY: directory not empty, open");
        assert_eq!(f(1000, None), "UNKNOWN: unknown error, open");
        assert_eq!(super::code(&Error::from_raw_os_error(1000)), None);
    }

    /// 기대값은 Node 24.22.2 의 `fs.promises.readFile(<경로>)` 문구다.
    #[test]
    fn null_bytes_matches_node_inspect() {
        let pre = "The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received ";
        assert_eq!(null_bytes("/w/a\0b"), format!("{pre}'/w/a\\x00b'"));
        assert_eq!(null_bytes("/w/it's\0"), format!("{pre}\"/w/it's\\x00\""));
        assert_eq!(null_bytes("/w/a\"b'c\0"), format!("{pre}`/w/a\"b'c\\x00`"));
        assert_eq!(
            null_bytes("/w/a\"b'c`\0"),
            format!("{pre}'/w/a\"b\\'c`\\x00'")
        );
        assert_eq!(
            null_bytes("/w/\u{1b}\u{7f}\u{85}\\\t\0"),
            format!("{pre}'/w/\\x1B\\x7F\\x85\\\\\\t\\x00'")
        );
        let long = format!("/w/{}\0", "x".repeat(150));
        assert_eq!(
            null_bytes(&long),
            format!("{pre}'/w/{}...", "x".repeat(124))
        );
        let lines = format!("/w/{}\n{}\0/q", "y".repeat(40), "z".repeat(40));
        let want = format!(
            "{pre}'/w/{}\\n' +\n  '{}\\x00/q'",
            "y".repeat(40),
            "z".repeat(40)
        );
        assert_eq!(null_bytes(&lines), want);
    }

    /// Node 24.22.2(macOS)에서 `util.getSystemErrorName(-n)` 이 이름을 아는 errno 전부(1..=200 을 훑어 얻음).
    #[cfg(target_os = "macos")]
    const NODE_KNOWN_MACOS: [i32; 65] = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 13, 14, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
        29, 30, 31, 32, 34, 35, 37, 38, 39, 40, 41, 42, 43, 44, 45, 47, 48, 49, 50, 51, 53, 54, 55,
        56, 57, 58, 60, 61, 62, 63, 64, 65, 66, 78, 79, 84, 89, 92, 96, 100,
    ];

    /// Node 가 이름을 아는 errno 는 `Unknown system error` 가 나오지 않고, 모르는 번호는 Node 와 같이 그 꼴이다.
    #[cfg(target_os = "macos")]
    #[test]
    fn table_matches_node_known_errno_on_macos() {
        let unknown =
            |n: i32| format(&Error::from_raw_os_error(n), "x", None).starts_with("Unknown");
        let missing: Vec<i32> = NODE_KNOWN_MACOS
            .iter()
            .copied()
            .filter(|n| unknown(*n))
            .collect();
        assert_eq!(missing, Vec::<i32>::new());
        let extra: Vec<i32> = (1..=200)
            .filter(|n| !NODE_KNOWN_MACOS.contains(n) && !unknown(*n))
            .collect();
        assert_eq!(extra, Vec::<i32>::new());
        // 글자 대조(Node 24.22.2 `util.getSystemErrorName`·`getSystemErrorMessage`).
        for (n, want) in [
            (35, "EAGAIN: resource temporarily unavailable, x"),
            (45, "ENOTSUP: operation not supported on socket, x"),
            (19, "ENODEV: no such device, x"),
            (60, "ETIMEDOUT: connection timed out, x"),
            (79, "EFTYPE: inappropriate file type or format, x"),
            (100, "EPROTO: protocol error, x"),
            (11, "Unknown system error -11: Unknown system error -11, x"),
            (70, "Unknown system error -70: Unknown system error -70, x"),
            (
                102,
                "Unknown system error -102: Unknown system error -102, x",
            ),
        ] {
            assert_eq!(format(&Error::from_raw_os_error(n), "x", None), want);
        }
    }
    /// macOS 의 번호를 그대로 쓰던 자리 — 심링크 고리(40)를 몰라 "확인하는 사이 바뀌었다"는 거절이 원시 오류로 나갔다.
    #[cfg(target_os = "linux")]
    #[test]
    fn table_uses_linux_numbers_on_linux() {
        for (n, want) in [
            (11, "EAGAIN: resource temporarily unavailable, x"),
            (36, "ENAMETOOLONG: name too long, x"),
            (39, "ENOTEMPTY: directory not empty, x"),
            (40, "ELOOP: too many symbolic links encountered, x"),
            (95, "ENOTSUP: operation not supported on socket, x"),
            (110, "ETIMEDOUT: connection timed out, x"),
            (35, "Unknown system error -35: Unknown system error -35, x"),
            (62, "Unknown system error -62: Unknown system error -62, x"),
        ] {
            assert_eq!(format(&Error::from_raw_os_error(n), "x", None), want);
        }
    }
}
