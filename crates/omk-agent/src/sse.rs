//! SSE 해석 — `data:` 줄만 쓴다. 조각 경계가 줄이나 글자 한가운데여도 된다.

#[derive(Default)]
pub(crate) struct Events {
    /// 아직 끝나지 않은 줄.
    line: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
    started: bool,
}

impl Events {
    /// 조각 하나를 넣고 완성된 이벤트의 data 를 돌려준다. 크기 상한은 전송이 본문 전체에 건다.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                self.end_line(line.trim_ascii_end(), &mut out);
            }
        }
        out
    }

    /// 스트림이 끝났다 — 마지막 이벤트 뒤의 빈 줄을 빼먹는 서버가 있어 남은 것을 준다. 도중에 끊긴 것일 수 있다.
    pub(crate) fn rest(&mut self) -> Option<Vec<u8>> {
        self.push(b"\n\n").pop()
    }

    fn end_line(&mut self, line: &[u8], out: &mut Vec<Vec<u8>>) {
        let first = !std::mem::replace(&mut self.started, true);
        let bom = line.strip_prefix(b"\xef\xbb\xbf").filter(|_| first);
        let line = bom.unwrap_or(line);
        if line.is_empty() {
            if std::mem::take(&mut self.has_data) {
                out.push(std::mem::take(&mut self.data));
            }
        } else if let Some(v) = line.strip_prefix(b"data:") {
            if self.has_data {
                self.data.push(b'\n');
            }
            self.has_data = true;
            self.data
                .extend_from_slice(v.strip_prefix(b" ").unwrap_or(v));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::Events;

    #[test]
    fn any_split_gives_the_same_events() {
        let src = ": 주석\r\ndata: {\"a\":\"가😀\"}\r\n\r\nevent: x\ndata:1\ndata: 2\n\n\n\ndata: [DONE]\n\n";
        let want: Vec<Vec<u8>> = ["{\"a\":\"가😀\"}", "1\n2", "[DONE]"]
            .iter()
            .map(|s| s.as_bytes().to_vec())
            .collect();
        for n in 1..=src.len() {
            let mut e = Events::default();
            let got: Vec<_> = src.as_bytes().chunks(n).flat_map(|c| e.push(c)).collect();
            assert_eq!(got, want, "{n}");
        }
    }

    #[test]
    fn an_unfinished_event_is_not_reported() {
        let mut e = Events::default();
        assert!(e.push(b"data: {\"a\":1}\n").is_empty());
        assert_eq!(e.rest().unwrap(), b"{\"a\":1}");
        assert_eq!(e.rest(), None);
        assert!(e.push(b"data: [DONE]").is_empty());
        assert_eq!(e.rest().unwrap(), b"[DONE]");
    }

    #[test]
    fn a_mark_before_the_first_line_is_skipped() {
        let mut e = Events::default();
        assert_eq!(e.push("\u{feff}data: 1\n\n".as_bytes()), [b"1"]);
        assert!(e.push("\u{feff}data: 1\n\n".as_bytes()).is_empty());
    }
}
