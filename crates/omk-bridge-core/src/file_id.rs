//! 파일 하나의 정체(`dev`·`ino`) — 검사한 파일과 연 파일이 같은지 보는 자리(`scoped_file`·브라우저 다운로드 저장)가 같이 쓴다.
//! Windows 의 `dev`·`ino` 는 볼륨 일련번호·파일 인덱스다(libuv 와 같다).

use std::io;

/// `(dev, ino)`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileId(u64, u64);

/// 파일 하나를 한 번 본 것 — 종류·권한(`meta`), 정체, 링크 수.
pub(crate) struct Seen {
    pub(crate) meta: std::fs::Metadata,
    pub(crate) id: FileId,
    pub(crate) links: u64,
}

#[cfg(unix)]
fn seen(meta: std::fs::Metadata) -> Seen {
    use std::os::unix::fs::MetadataExt;
    Seen {
        id: FileId(meta.dev(), meta.ino()),
        links: meta.nlink(),
        meta,
    }
}
#[cfg(unix)]
pub(crate) fn lstat(path: &str) -> io::Result<Seen> {
    std::fs::symlink_metadata(path).map(seen)
}
#[cfg(unix)]
pub(crate) fn fstat(file: &std::fs::File) -> io::Result<Seen> {
    file.metadata().map(seen)
}

/// Windows — 볼륨 일련번호·파일 인덱스·링크 수는 안정판 std 로 읽을 수 없어(`windows_by_handle` 불안정) `winapi-util` 로
/// 읽는다(`GetFileInformationByHandle`). 링크를 따라가지 않고 연 핸들 하나에서 종류까지 함께 읽는다 — 경로로 두 번 보면 그 사이에
/// 바뀔 수 있다. 여는 방식은 std 의 `symlink_metadata` 와 같다(접근 권한 0, 폴더도 연다).
#[cfg(windows)]
pub(crate) fn lstat(path: &str) -> io::Result<Seen> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    fstat(&file)
}
#[cfg(windows)]
pub(crate) fn fstat(file: &std::fs::File) -> io::Result<Seen> {
    let info = winapi_util::file::information(file)?;
    Ok(Seen {
        meta: file.metadata()?,
        id: FileId(info.volume_serial_number(), info.file_index()),
        links: info.number_of_links(),
    })
}
