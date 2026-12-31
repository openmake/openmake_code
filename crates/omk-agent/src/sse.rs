//! SSE 해석 — `data:` 줄만 쓴다. 조각 경계가 줄이나 글자 한가운데여도 된다.

/// 답의 조각이라는 것 말고 다른 말이 없는 이벤트의 이름. 앞의 둘은 이름이 없는 것과 같다.
const EVENTS: &[&[u8]] = &[b"", b"message", b"chat.completion.chunk"];

#[derive(Default)]
pub(crate) struct Events {
    /// 아직 끝나지 않은 줄.
    line: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
    started: bool,
    /// 버린 것이 답일 수 있다 — LF 가 뒤따르지 않는 CR(줄의 끝으로 치는 서버면 뒤의 줄이 앞줄에 붙었다)이나 모르는 줄을 보았다. 이벤트의
    /// 이름이 모르는 것이어도 그렇다(`error` 따위로 답이 그쳤다고 할 수 있다).
    pub(crate) lost: bool,
}

impl Events {
    /// 조각 하나를 넣고 완성된 이벤트의 data 를 돌려준다. 크기 상한은 전송이 본문 전체에 건다.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                let ended = line.strip_suffix(b"\n").unwrap_or(&line);
                self.lost |= ended.strip_suffix(b"\r").unwrap_or(ended).contains(&b'\r');
                self.end_line(line.trim_ascii_end(), &mut out);
            }
        }
        out
    }

    /// 스트림이 끝났다 — 마지막 이벤트 뒤의 빈 줄을 빼먹는 서버가 있어 남은 것을 준다. 도중에 끊긴 것일 수 있다.
    pub(crate) fn rest(&mut self) -> Option<Vec<u8>> {
        self.lost |= self.line.ends_with(b"\r");
        self.push(b"\n\n").pop()
    }

    /// 끝나지 않은 줄이나 이벤트가 있다.
    pub(crate) fn half(&self) -> bool {
        self.has_data || !self.line.is_empty()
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
        } else {
            // 주석과, 이벤트의 이름표를 적는 줄이다. 이름이 무엇이든 `data` 는 읽는다.
            let mut two = line.splitn(2, |b| *b == b':');
            let name = two.next().unwrap_or(line);
            let v = two.next().unwrap_or_default().trim_ascii();
            self.lost |= match name {
                b"event" => !EVENTS.contains(&v),
                _ => ![&b""[..], b"id", b"retry"].contains(&name),
            };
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

    /// 줄을 CR 만으로 나누면 뒤의 줄이 앞줄에 붙어 버려진다. CRLF 는 어디서 끊겨 와도 줄의 끝이다.
    #[test]
    fn a_lone_cr_may_hide_an_answer() {
        for (src, lost) in [
            ("data: 1\r\n\r\ndata: 2\n\n", false),
            (": ping\r\ndata: 1\r\n\n", false),
            (": ping\rdata: 1\n\n", true),
            ("data: 1\r\rdata: 2\r\r", true),
            ("data: 1\r\n\rdata: 2\n\n", true),
            ("data: 1\r\r\n\r\n", true),
            ("event: a\rdata: 1\r\n\r\n", true),
            ("data: 1\n\ndata: 2\r", true),
        ] {
            for n in 1..=src.len() {
                let mut e = Events::default();
                src.as_bytes().chunks(n).for_each(|c| drop(e.push(c)));
                e.rest();
                assert_eq!(e.lost, lost, "{src:?} {n}");
            }
        }
    }

    #[test]
    fn an_unknown_line_may_be_an_answer() {
        for (line, lost) in [
            (": 주석", false),
            (":", false),
            ("event: message", false),
            ("event:", false),
            ("event", false),
            ("event:chat.completion.chunk", false),
            ("event: error", true),
            ("event: 모르는 이름", true),
            ("id: 7", false),
            ("id", false),
            ("retry: 10", false),
            ("", false),
            (" ", false),
            ("data", true),
            ("Data: 1", true),
            (" data: 1", true),
            ("data : 1", true),
            ("{\"a\": 1}", true),
            ("events: 1", true),
        ] {
            let mut e = Events::default();
            let got = e.push(format!("{line}\ndata: 1\n\n").as_bytes());
            assert_eq!((got, e.lost), (vec![b"1".to_vec()], lost), "{line:?}");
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
