//! SSE 해석 — `data` 만 모은다. `id`·`retry` 는 쓰지 않는다(끊긴 스트림을 잇지 않는다).

use crate::error::McpError;

pub(crate) struct Decoder {
    max: usize,
    line: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
    /// `event:` 가 없거나 `message` 인 이벤트만 메시지다.
    other_event: bool,
    after_cr: bool,
    first_line: bool,
}

impl Decoder {
    /// `max` — 이벤트 하나(와 줄 하나)의 바이트 상한.
    pub(crate) fn new(max: usize) -> Decoder {
        Decoder {
            max,
            line: Vec::new(),
            data: Vec::new(),
            has_data: false,
            other_event: false,
            after_cr: false,
            first_line: true,
        }
    }

    /// 조각을 넣고 끝난 이벤트의 `data` 를 받는다. 줄 끝은 LF·CR·CRLF.
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>, McpError> {
        let mut out = Vec::new();
        for &b in chunk {
            let crlf = std::mem::replace(&mut self.after_cr, b == b'\r') && b == b'\n';
            if crlf {
                continue;
            }
            if b == b'\n' || b == b'\r' {
                let line = std::mem::take(&mut self.line);
                self.end_line(&line, &mut out)?;
            } else if self.line.len() >= self.max {
                return Err(McpError::MessageTooLarge);
            } else {
                self.line.push(b);
            }
        }
        Ok(out)
    }

    fn end_line(&mut self, line: &[u8], out: &mut Vec<Vec<u8>>) -> Result<(), McpError> {
        let mut line = line;
        if std::mem::take(&mut self.first_line) {
            line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
        }
        if line.is_empty() {
            let data = std::mem::take(&mut self.data);
            let has_data = std::mem::take(&mut self.has_data);
            let other = std::mem::take(&mut self.other_event);
            // 빈 `data` 는 옛 판이 스트림을 여는 표시로 보낸다.
            if has_data && !other && !data.is_empty() {
                out.push(data);
            }
            return Ok(());
        }
        let (field, value) = match line.iter().position(|b| *b == b':') {
            Some(i) => (&line[..i], &line[i + 1..]),
            None => (line, &[][..]),
        };
        let value = value.strip_prefix(b" ").unwrap_or(value);
        match field {
            b"data" => {
                if self.data.len() + value.len() + 1 > self.max {
                    return Err(McpError::MessageTooLarge);
                }
                if std::mem::replace(&mut self.has_data, true) {
                    self.data.push(b'\n');
                }
                self.data.extend_from_slice(value);
            }
            b"event" => self.other_event = !value.is_empty() && value != b"message",
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn decode(text: &str, step: usize) -> Vec<String> {
        let mut d = Decoder::new(1000);
        text.as_bytes()
            .chunks(step)
            .flat_map(|c| d.feed(c).unwrap())
            .map(|v| String::from_utf8(v).unwrap())
            .collect()
    }

    #[test]
    fn events_do_not_depend_on_chunks_or_line_endings() {
        let text = "\u{feff}: hi\nid: 1\ndata:\n\nevent: message\ndata: {\"가\":\ndata: 1}\n\nevent: other\ndata: x\n\nretry: 5\ndata:y\n\ndata: unfinished\n";
        for nl in ["\n", "\r", "\r\n"] {
            let text = text.replace('\n', nl);
            for step in 1..9 {
                assert_eq!(decode(&text, step), ["{\"가\":\n1}", "y"], "{nl:?} {step}");
            }
        }
    }

    #[test]
    fn caps_line_and_event() {
        assert_eq!(
            Decoder::new(10).feed(b"data: 0123456789"),
            Err(McpError::MessageTooLarge)
        );
        assert_eq!(
            Decoder::new(12).feed(b"data: 012345\ndata: 012345\n"),
            Err(McpError::MessageTooLarge)
        );
    }
}
