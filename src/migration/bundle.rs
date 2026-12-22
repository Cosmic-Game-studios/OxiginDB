//! Version 1 accepts typed rows only. No SQL, source paths or commands are
//! interpreted from a bundle. Unknown fields and incomplete streams fail.
use super::{
    Column, DataType, MAX_BATCH, MAX_BYTES, MAX_ITEMS, Plan, Row, Sink, Source, TablePlan,
    Transfer, Value, row_size,
};
use serde::de::{Error, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read};

const LINE_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    version: u32,
    #[serde(deserialize_with = "objects")]
    tables: Vec<TablePlan>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    name: String,
    ty: DataType,
    nullable: bool,
    primary: bool,
}

pub(super) fn columns<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Column>, D::Error> {
    let fields: Vec<Field> = objects(d)?;
    Ok(fields
        .into_iter()
        .map(|f| Column {
            name: f.name,
            ty: f.ty,
            nullable: f.nullable,
            primary: f.primary,
        })
        .collect())
}

// Serde structs also accept positional arrays by default. Schema objects
// require named fields so changing field order cannot change their meaning.
pub(super) fn objects<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    struct Object<T>(T);
    impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Named<T>(std::marker::PhantomData<T>);
            impl<'de, T: Deserialize<'de>> Visitor<'de> for Named<T> {
                type Value = Object<T>;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("a schema object")
                }
                fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                    T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
                }
            }
            d.deserialize_map(Named(std::marker::PhantomData))
        }
    }
    let items: Vec<Object<T>> = bounded(d)?;
    Ok(items.into_iter().map(|item| item.0).collect())
}

pub(super) fn bounded<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    struct Limited<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Limited<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a bounded array")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = vec![];
            while let Some(item) = seq.next_element()? {
                if out.len() == MAX_ITEMS {
                    return Err(A::Error::custom("Too many elements."));
                }
                out.push(item);
            }
            Ok(out)
        }
    }
    d.deserialize_seq(Limited(std::marker::PhantomData))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    table: String,
    #[serde(deserialize_with = "rows")]
    rows: Vec<Row>,
}

#[derive(Deserialize)]
struct Cells(#[serde(deserialize_with = "bounded")] Vec<Cell>);

struct Cell(Value);

impl<'de> Deserialize<'de> for Cell {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Typed;
        impl<'de> Visitor<'de> for Typed {
            type Value = Cell;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a typed value or Null")
            }
            fn visit_str<E: Error>(self, tag: &str) -> Result<Cell, E> {
                if tag == "Null" {
                    Ok(Cell(Value::Null))
                } else {
                    Err(E::custom("Invalid tag."))
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Cell, A::Error> {
                let value = match map.next_key::<String>()?.as_deref() {
                    Some("Int") => Value::Int(map.next_value()?),
                    Some("Bool") => Value::Bool(map.next_value()?),
                    Some("Text") => Value::Text(map.next_value()?),
                    Some("Real") => {
                        let number: serde_json::Number = map.next_value()?;
                        let real = number
                            .as_f64()
                            .ok_or_else(|| A::Error::custom("Invalid REAL."))?;
                        let integer = number
                            .as_i64()
                            .map(i128::from)
                            .or_else(|| number.as_u64().map(i128::from));
                        if integer.is_some_and(|n| n != real as i128) {
                            return Err(A::Error::custom("Inexact integer for REAL."));
                        }
                        Value::Real(real.into())
                    }
                    _ => return Err(A::Error::custom("Invalid tag.")),
                };
                if map.next_key::<String>()?.is_some() {
                    return Err(A::Error::custom("Extra tag."));
                }
                Ok(Cell(value))
            }
        }
        d.deserialize_any(Typed)
    }
}

fn rows<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Row>, D::Error> {
    struct Rows;
    impl<'de> Visitor<'de> for Rows {
        type Value = Vec<Row>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a bounded array of typed rows")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            let mut bytes = 0usize;
            while let Some(Cells(cells)) = seq.next_element()? {
                let row = cells.into_iter().map(|c| c.0).collect::<Row>();
                bytes = bytes.saturating_add(row_size(&row));
                if out.len() == MAX_BATCH || bytes > MAX_BYTES {
                    return Err(A::Error::custom("Too many rows or bytes."));
                }
                out.push(row);
            }
            Ok(out)
        }
    }
    d.deserialize_seq(Rows)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct End {
    end: bool,
    #[serde(deserialize_with = "bounded")]
    counts: Vec<u64>,
}

// JSON parsers can silently widen an oversized integer to f64, or round a
// nonzero decimal to zero, before a type-specific visitor sees the token.
// Check just those two boundaries. Serde still validates the JSON grammar.
fn numeric_bounds(mut bytes: &[u8]) -> bool {
    let mut quoted = false;
    while let Some((&byte, rest)) = bytes.split_first() {
        if byte == b'"' {
            quoted = !quoted;
        } else if quoted && byte == b'\\' {
            bytes = rest.get(1..).unwrap_or_default();
            continue;
        } else if !quoted && (byte == b'-' || byte.is_ascii_digit()) {
            let end = bytes
                .iter()
                .position(|c| !matches!(c, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
                .unwrap_or(bytes.len());
            let Ok(token) = std::str::from_utf8(&bytes[..end]) else {
                return false;
            };
            if !token.contains(['.', 'e', 'E']) {
                if token.len() >= 19
                    && token.parse::<i64>().is_err()
                    && token.parse::<u64>().is_err()
                {
                    return false;
                }
            } else if (token.len() > 300 || token.contains(['e', 'E']))
                && token.parse::<f64>() == Ok(0.0)
                && token
                    .bytes()
                    .take_while(|c| !matches!(c, b'e' | b'E'))
                    .any(|c| matches!(c, b'1'..=b'9'))
            {
                return false;
            }
            bytes = &bytes[end..];
            continue;
        }
        bytes = rest;
    }
    true
}

fn read(mut reader: impl BufRead, sink: &mut Transfer<'_>) -> Result<(), String> {
    let mut line = Vec::new();
    let mut number = 0u64;
    let mut done = false;
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take((LINE_LIMIT + 1) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| "Cannot read import bundle.")?;
        if n == 0 {
            break;
        }
        number += 1;
        if done {
            return Err("Unexpected data after bundle footer.".into());
        }
        if n > LINE_LIMIT {
            return Err(format!("Bundle line {number} exceeds 32 MiB."));
        }
        // Never forward serde's input excerpts or arbitrary source data.
        let invalid = || format!("Invalid bundle record at line {number}.");
        if line.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') || !numeric_bounds(&line) {
            return Err(invalid());
        }
        if number == 1 {
            let header: Header = serde_json::from_slice(&line).map_err(|_| invalid())?;
            if header.version != 1 {
                return Err("Unsupported import bundle version.".into());
            }
            sink.plan(Plan {
                source: Source::Bundle,
                tables: header.tables,
                warnings: vec![],
            })?;
        } else if let Ok(batch) = serde_json::from_slice::<Batch>(&line) {
            sink.rows(&batch.table, batch.rows)?;
        } else {
            let end: End = serde_json::from_slice(&line).map_err(|_| invalid())?;
            if !end.end || end.counts != sink.counts {
                return Err("Bundle footer counts differ from the transferred rows.".into());
            }
            done = true;
        }
    }
    if !done {
        return Err("Missing import bundle footer.".into());
    }
    Ok(())
}

pub(super) fn snapshot(sink: &mut Transfer<'_>) -> Result<(), String> {
    let path = std::env::var_os("OXIGIN_IMPORT_BUNDLE")
        .ok_or("Set OXIGIN_IMPORT_BUNDLE on the import host.")?;
    // Reject FIFOs before opening, then check the opened handle as well.
    if !std::fs::metadata(&path).is_ok_and(|m| m.is_file()) {
        return Err("Expected an existing regular import bundle file.".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ
    }
    let file = options
        .open(path)
        .map_err(|_| "Cannot open the configured import bundle.")?;
    file.try_lock_shared()
        .map_err(|_| "Cannot lock the import bundle for a consistent read.")?;
    let identity = || {
        let meta = file
            .metadata()
            .map_err(|_| "Cannot inspect the import bundle.")?;
        if !meta.is_file() {
            return Err("Expected a regular import bundle file.");
        }
        Ok((
            meta.len(),
            meta.modified()
                .map_err(|_| "Cannot inspect the bundle modification time.")?,
        ))
    };
    let before = identity()?;
    read(BufReader::new(&file), sink)?;
    if identity()? != before {
        return Err("Import bundle changed during the read.".into());
    }
    Ok(())
}
