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

/// JSON 값 하나인가. 정수는 0 이상 [`ID_MAX`] 이하여야 한다 — 넘으면 JavaScript 의 수가 말없이 다른 값이 된다.
pub(crate) fn is_one(text: &str) -> bool {
    serde_json::from_str::<One>(text).is_ok()
}

struct One;

impl<'de> Deserialize<'de> for One {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<One, D::Error> {
        d.deserialize_any(Any)
    }
}

struct Any;

fn need<E: serde::de::Error>(ok: bool) -> Result<One, E> {
    ok.then_some(One).ok_or_else(|| E::custom("정수의 범위"))
}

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

    fn visit_u64<E: serde::de::Error>(self, n: u64) -> Result<One, E> {
        need(n <= ID_MAX)
    }

    fn visit_i64<E: serde::de::Error>(self, n: i64) -> Result<One, E> {
        need(u64::try_from(n).is_ok_and(|n| n <= ID_MAX))
    }

    /// `1e20` 처럼 적은 정수도 정수다. 소수는 정수의 칸이 아니다.
    fn visit_f64<E: serde::de::Error>(self, n: f64) -> Result<One, E> {
        need(n.fract() != 0.0 || (0.0..=ID_MAX as f64).contains(&n))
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
