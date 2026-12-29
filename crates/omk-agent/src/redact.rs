//! 가릴 값의 목록 — 모델·세션 파일로 가는 글에서 지운다. 확인 창에 보이는 글은 가리지 않는다(D21).

use std::fmt;

use omk_api::REDACT_MIN_BYTES;

pub(crate) const REDACTED: &str = "[REDACTED]";

/// 가릴 값들 — 앞뒤 공백을 뗀 것을 긴 것부터, 같은 값은 한 번만. `Debug`는 개수만 보인다.
#[derive(Clone, Default)]
pub struct Redactor(Vec<String>);

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Redactor({})", self.0.len())
    }
}

impl Redactor {
    pub fn new(secrets: impl IntoIterator<Item = String>) -> Redactor {
        let mut values: Vec<String> = secrets
            .into_iter()
            .map(|v| v.trim().to_owned())
            .filter(|v| v.len() >= REDACT_MIN_BYTES)
            .collect();
        values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        values.dedup();
        Redactor(values)
    }

    /// 값을 `[REDACTED]`로 바꾼다 — 왼쪽부터 한 번만 훑어, 바꿔 넣은 글 안을 다시 바꾸지 않는다.
    pub fn hide(&self, text: &str) -> String {
        if self.0.is_empty() {
            return text.to_owned();
        }
        // 값마다 다음에 나올 자리 — 지나친 것만 다시 찾아, 값이 많이 나와도 글의 길이에 비례한다.
        let mut next: Vec<Option<usize>> = self.0.iter().map(|v| text.find(v.as_str())).collect();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        // 가장 먼저 나오는 값 — 같은 자리면 긴 것(목록의 앞)이다.
        while let Some((start, i)) = next
            .iter()
            .enumerate()
            .filter_map(|(i, n)| n.map(|n| (n, i)))
            .min()
        {
            out.push_str(&text[at..start]);
            out.push_str(REDACTED);
            at = start + self.0[i].len();
            for (n, v) in next.iter_mut().zip(&self.0) {
                if n.is_some_and(|n| n < at) {
                    *n = text[at..].find(v.as_str()).map(|found| at + found);
                }
            }
        }
        out.push_str(&text[at..]);
        out
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::Redactor;

    #[test]
    fn hides_every_value_longest_first() {
        let r = Redactor::new([
            "omk_test_SYNTH_A1".to_owned(),
            "omk_test_SYNTH".to_owned(),
            "omk_test_SYNTH_A1".to_owned(),
            "short".to_owned(),
        ]);
        assert_eq!(
            r.hide("a omk_test_SYNTH_A1 b omk_test_SYNTH c short"),
            "a [REDACTED] b [REDACTED] c short"
        );
        assert_eq!(format!("{r:?}"), "Redactor(2)");
        assert!(!format!("{r:?}").contains("SYNTH"));
    }

    #[test]
    fn the_replacement_is_not_hidden_again() {
        // 값이 `[REDACTED]`의 일부여도 글이 불어나지 않는다.
        let r = Redactor::new(["REDACTED".to_owned()]);
        assert_eq!(r.hide("x REDACTED y"), "x [REDACTED] y");
        assert_eq!(Redactor::default().hide("그대로"), "그대로");
        let r = Redactor::new(["aaaaaa".to_owned(), "가나다라".to_owned()]);
        assert_eq!(
            r.hide("가나다라aaaaaaaaaaaaa가나다"),
            "[REDACTED][REDACTED][REDACTED]a가나다"
        );
    }
}
