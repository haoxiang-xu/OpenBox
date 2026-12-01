use std::io::{self, Write};

use serde::{
    Serialize, Serializer,
    ser::{SerializeMap, SerializeSeq},
};
use serde_json::{Value, ser::Formatter};
use sha2::{Digest, Sha256};

struct PythonJson {
    spaced: bool,
}

impl Formatter for PythonJson {
    fn begin_array_value<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first {
            Ok(())
        } else if self.spaced {
            w.write_all(b", ")
        } else {
            w.write_all(b",")
        }
    }

    fn begin_object_key<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.begin_array_value(w, first)
    }

    fn begin_object_value<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(if self.spaced { b": " } else { b":" })
    }

    fn write_f64<W: Write + ?Sized>(&mut self, w: &mut W, value: f64) -> io::Result<()> {
        // Use the serializer's shortest round-trip digits, then apply Python's
        // decimal/scientific notation rules. Rust Debug rounds ties differently.
        let shortest = serde_json::to_string(&value).expect("finite JSON number");
        let unsigned = shortest.strip_prefix('-').unwrap_or(&shortest);
        let (coefficient, exponent) = unsigned.split_once('e').map_or((unsigned, 0), |(c, e)| {
            (c, e.parse::<i16>().expect("JSON float exponent"))
        });
        let decimal = coefficient.find('.').unwrap_or(coefficient.len()) as i16;
        let digits: String = coefficient.chars().filter(|c| *c != '.').collect();
        let leading = digits.bytes().take_while(|byte| *byte == b'0').count();
        let significant = digits[leading..].trim_end_matches('0');
        if value.is_sign_negative() {
            w.write_all(b"-")?;
        }
        if significant.is_empty() {
            return w.write_all(b"0.0");
        }
        let decimal = decimal + exponent - leading as i16;
        let scientific = decimal - 1;
        if !(-4..16).contains(&scientific) {
            w.write_all(&significant.as_bytes()[..1])?;
            if significant.len() > 1 {
                write!(w, ".{}", &significant[1..])?;
            }
            write!(w, "e{scientific:+03}")
        } else if decimal <= 0 {
            write!(w, "0.{}{significant}", "0".repeat((-decimal) as usize))
        } else if decimal as usize >= significant.len() {
            write!(
                w,
                "{significant}{}.0",
                "0".repeat(decimal as usize - significant.len())
            )
        } else {
            let (integer, fraction) = significant.split_at(decimal as usize);
            write!(w, "{integer}.{fraction}")
        }
    }
}

// serde_json is compiled with preserve_order in some workspace configurations.
struct Sorted<'a>(&'a Value);

impl Serialize for Sorted<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(value) => {
                let mut fields = value.iter().collect::<Vec<_>>();
                fields.sort_unstable_by(|a, b| a.0.cmp(b.0));
                let mut map = s.serialize_map(Some(fields.len()))?;
                for (key, child) in fields {
                    map.serialize_entry(key, &Sorted(child))?;
                }
                map.end()
            }
            Value::Array(value) => {
                let mut array = s.serialize_seq(Some(value.len()))?;
                for child in value {
                    array.serialize_element(&Sorted(child))?;
                }
                array.end()
            }
            other => other.serialize(s),
        }
    }
}

pub(crate) fn canonical(value: &Value) -> String {
    let mut bytes = Vec::new();
    Sorted(value)
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut bytes,
            PythonJson { spaced: false },
        ))
        .expect("writing JSON to memory");
    String::from_utf8(bytes).expect("serializer writes UTF-8")
}

struct Counter {
    unicode: bool,
    length: u64,
}

impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = if self.unicode {
            bytes.iter().filter(|byte| *byte & 0xc0 != 0x80).count()
        } else {
            bytes.len()
        };
        self.length += count as u64;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn length(value: &Value, spaced: bool) -> u64 {
    let mut counter = Counter {
        unicode: spaced,
        length: 0,
    };
    value
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut counter,
            PythonJson { spaced },
        ))
        .expect("counting JSON bytes");
    counter.length
}

pub(crate) fn compact_bytes(value: &Value) -> u64 {
    length(value, false)
}

pub(crate) fn spaced_chars(value: &Value) -> u64 {
    length(value, true)
}

pub(crate) fn sha256(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn source_digest(values: &[&Value]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"[");
    for (index, value) in values.iter().enumerate() {
        if index != 0 {
            hash.update(b",");
        }
        hash.update(canonical(value));
    }
    hash.update(b"]");
    format!("{:x}", hash.finalize())
}
