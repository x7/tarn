use rquickjs::{Array, ArrayBuffer, Ctx, FromJs, IntoJs, Object, TypedArray, Value};

use crate::natives::view;

const NUMBER: u8 = 0x10;
const DATE: u8 = 0x20;
const TEXT: u8 = 0x30;
const BYTES: u8 = 0x40;
const LIST: u8 = 0x50;
const END: u8 = 0;
const DEPTH_LIMIT: usize = 64;

fn ordered(value: f64) -> [u8; 8] {
    let bits = (value + 0.0).to_bits();
    let flipped = match bits >> 63 {
        0 => bits | 1 << 63,
        _ => !bits,
    };

    flipped.to_be_bytes()
}

fn restored(bytes: [u8; 8]) -> f64 {
    let bits = u64::from_be_bytes(bytes);

    f64::from_bits(match bits >> 63 {
        0 => !bits,
        _ => bits & !(1 << 63),
    })
}

fn put_units(out: &mut Vec<u8>, bytes: impl Iterator<Item = u8>) {
    for byte in bytes {
        match byte {
            0 => out.extend([1, 1]),
            1 => out.extend([1, 2]),
            0xff => out.extend([0xfe, 2]),
            0xfe => out.extend([0xfe, 1]),
            _ => out.push(byte),
        }
    }

    out.push(END);
}

fn take_units(data: &[u8], at: &mut usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let byte = *data.get(*at)?;
        *at += 1;
        if byte == END {
            return Some(out);
        }

        if !matches!(byte, 1 | 0xfe) {
            out.push(byte);
            continue;
        }

        let second = *data.get(*at)?;
        *at += 1;
        out.push(match (byte, second) {
            (1, 1) => 0,
            (1, _) => 1,
            (_, 2) => 0xff,
            _ => 0xfe,
        });
    }
}

pub fn pack_number(value: f64) -> Vec<u8> {
    [&[NUMBER][..], &ordered(value)].concat()
}

pub fn read_number(key: &[u8]) -> Option<f64> {
    let bytes = key.strip_prefix(&[NUMBER])?;

    Some(restored(bytes.try_into().ok()?))
}

#[cfg(test)]
pub fn pack_text(text: &[u8]) -> Vec<u8> {
    let mut out = vec![TEXT];
    put_units(&mut out, text.iter().copied());

    out
}

fn put(out: &mut Vec<u8>, value: &Value, depth: usize) -> Option<()> {
    if depth > DEPTH_LIMIT {
        return None;
    }

    if let Some(number) = value.as_number() {
        out.push(NUMBER);
        out.extend(ordered(number));
        return (!number.is_nan()).then_some(());
    }

    if let Some(text) = value.as_string() {
        let text = text.to_string().ok()?;
        out.push(TEXT);
        put_units(out, text.encode_utf16().flat_map(u16::to_be_bytes));
        return Some(());
    }

    if let Some(list) = value.as_array() {
        out.push(LIST);
        for item in list.iter::<Value>() {
            put(out, &item.ok()?, depth + 1)?;
        }

        out.push(END);
        return Some(());
    }

    let object = value.as_object()?;
    if let Some(bytes) = object.as_typed_array::<u8>().map(|bytes| view(bytes).to_vec()) {
        out.push(BYTES);
        put_units(out, bytes.into_iter());
        return Some(());
    }

    let time: f64 = object.get("__time").ok()?;
    out.push(DATE);
    out.extend(ordered(time));

    (!time.is_nan()).then_some(())
}

fn take<'js>(ctx: &Ctx<'js>, data: &[u8], at: &mut usize) -> Option<Value<'js>> {
    let kind = *data.get(*at)?;
    *at += 1;
    match kind {
        NUMBER | DATE => {
            let bytes: [u8; 8] = data.get(*at..*at + 8)?.try_into().ok()?;
            *at += 8;
            let number = restored(bytes);
            if kind == NUMBER {
                return number.into_js(ctx).ok();
            }

            let time = Object::new(ctx.clone()).ok()?;
            time.set("__time", number).ok()?;

            Some(time.into_value())
        }
        TEXT => {
            let units: Vec<u16> = take_units(data, at)?.chunks_exact(2).map(|pair| u16::from_be_bytes([pair[0], pair[1]])).collect();

            String::from_utf16_lossy(&units).into_js(ctx).ok()
        }
        BYTES => ArrayBuffer::new(ctx.clone(), take_units(data, at)?).ok().map(ArrayBuffer::into_value),
        LIST => {
            let list = Array::new(ctx.clone()).ok()?;
            let mut idx = 0;
            while *data.get(*at)? != END {
                list.set(idx, take(ctx, data, at)?).ok()?;
                idx += 1;
            }

            *at += 1;

            Some(list.into_value())
        }
        _ => None,
    }
}

pub struct Key(pub Vec<u8>);

impl<'js> FromJs<'js> for Key {
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Key> {
        let mut out = Vec::new();
        put(&mut out, &value, 0).ok_or_else(|| rquickjs::Error::new_from_js(value.type_name(), "key"))?;

        Ok(Key(out))
    }
}

pub fn unpack<'js>(ctx: Ctx<'js>, data: TypedArray<'js, u8>) -> Option<Value<'js>> {
    take(&ctx, view(&data), &mut 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_keys_sort_like_the_real_ones() {
        let numbers = [f64::NEG_INFINITY, -1000.5, -1.0, -0.001, 0.0, 0.5, 1.0, 2.0, 1e300, f64::INFINITY];
        let packed = numbers.map(pack_number);
        assert!(packed.is_sorted());
        assert!(packed.iter().zip(numbers).all(|(key, number)| read_number(key) == Some(number)));
        let words: [&[u8]; 7] = [b"", b"\0", b"\0\0", b"\x01", b"a", b"a\0", b"ab"];
        assert!(words.map(pack_text).is_sorted());
        assert!(packed[9] < pack_text(b""));

        for word in [&[0, 1, 2, 0xfe, 0xff, 0xfd, 0][..], b"\xff\xff"] {
            let mut data = Vec::new();
            put_units(&mut data, word.iter().copied());
            assert_eq!(take_units(&data, &mut 0).unwrap(), word);
            assert!(!data.contains(&0xff), "0xff closes a range");
        }
    }
}
