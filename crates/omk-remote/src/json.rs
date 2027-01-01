//! 받은 JSON 과 보낼 JSON 의 꼴. 값은 쓰지 않고, 받아도 되는지만 본다.

use std::fmt;
use std::marker::PhantomData;

use serde::de::value::MapAccessDeserializer;
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::ID_MAX;

/// JSON 객체 하나를 `T` 로 읽는다. `T` 를 그대로 읽으면 칸의 차례가 맞는 배열도 받는다.
pub(crate) struct Object<T>(pub(crate) T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Object<T>, D::Error> {
        struct Only<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Only<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("객체")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Object<T>, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(Only(PhantomData))
    }
}

/// JSON 값 하나이고 수가 모두 정수 표기인가.
pub(crate) fn is_one(text: &str) -> bool {
    serde_json::from_str::<One>(text).is_ok() && is_all_digits(text)
}

/// JSON 인 글의 수가 모두 숫자로만 적은 0 이상 [`ID_MAX`] 이하의 정수인가. 소수점, 지수, `-` 는 안 된다 — 폰 쪽도 같은 것만 받는다.
///
/// 읽은 값이 아니라 글에서 본다. `1.0` 과 `-0` 은 읽고 나면 정수와 가릴 수 없고, 수를 어떻게 읽는지는 `serde_json` 의 기능에 따라 달라진다.
fn is_all_digits(json: &str) -> bool {
    let in_number = |b: &u8| b.is_ascii_digit() || b"+-.eE".contains(b);
    let mut rest = json.as_bytes();
    while let Some((&b, after)) = rest.split_first() {
        rest = match b {
            b'"' => after_string(after),
            b'-' | b'0'..=b'9' => {
                let len = rest.iter().take_while(|b| in_number(b)).count();
                let (number, after) = rest.split_at(len);
                if !is_plain(number) {
                    return false;
                }
                after
            }
            _ => after,
        };
    }
    true
}

/// 여는 따옴표 다음부터 본다. 닫는 따옴표의 뒤.
fn after_string(mut rest: &[u8]) -> &[u8] {
    loop {
        rest = match rest {
            [b'\\', _, after @ ..] => after,
            [b'"', after @ ..] => return after,
            [_, after @ ..] => after,
            [] => return rest,
        };
    }
}

/// `u64` 로 읽히는 것은 숫자뿐이다 — JSON 의 수는 `+` 로 시작하지 않는다.
fn is_plain(number: &[u8]) -> bool {
    let n = std::str::from_utf8(number).ok();
    n.and_then(|s| s.parse::<u64>().ok())
        .is_some_and(|n| n <= ID_MAX)
}

struct One;

impl<'de> Deserialize<'de> for One {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<One, D::Error> {
        d.deserialize_any(Any)
    }
}

struct Any;

impl<'de> Visitor<'de> for Any {
    type Value = One;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON 값")
    }

    fn visit_unit<E>(self) -> Result<One, E> {
        Ok(One)
    }

    fn visit_bool<E>(self, _: bool) -> Result<One, E> {
        Ok(One)
    }

    fn visit_str<E>(self, _: &str) -> Result<One, E> {
        Ok(One)
    }

    // 수는 `is_all_digits` 가 글에서 본다.
    fn visit_u64<E>(self, _: u64) -> Result<One, E> {
        Ok(One)
    }

    fn visit_i64<E>(self, _: i64) -> Result<One, E> {
        Ok(One)
    }

    fn visit_f64<E>(self, _: f64) -> Result<One, E> {
        Ok(One)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut all: A) -> Result<One, A::Error> {
        while all.next_element::<One>()?.is_some() {}
        Ok(One)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut all: A) -> Result<One, A::Error> {
        while all.next_entry::<IgnoredAny, One>()?.is_some() {}
        Ok(One)
    }
}

/// 물음에서 보일 것의 틀(규격 5.1절). 이것이 전부이고, 한 칸이라도 다르면 폰이 단추를 내지 않는다.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Shown {
    v: u64,
    id: u64,
    title: String,
    body: String,
    // `null` 은 되지만 칸이 없으면 안 된다.
    #[serde(deserialize_with = "Option::deserialize")]
    command: Option<Object<Command>>,
    #[serde(deserialize_with = "Option::deserialize")]
    detail: Option<Object<Detail>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[allow(dead_code, reason = "꼴만 본다")]
struct Command {
    text: String,
    notes: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    skill: Option<String>,
    folder: String,
    sandbox: bool,
    sandbox_note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Detail {
    notes: Vec<String>,
    lines: Vec<String>,
    blocks: Vec<Object<Block>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Block {
    mark: String,
    text: String,
}

/// `id` 의 물음을 보일 바이트인가. 명령과 파일 변경 가운데 딱 하나만 차 있다.
pub(crate) fn is_shown(bytes: &[u8], id: u64) -> bool {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| serde_json::from_str::<Object<Shown>>(text).ok())
        .is_some_and(|Object(s)| {
            s.v == 1 && s.id == id && s.command.is_some() != s.detail.is_some()
        })
}
