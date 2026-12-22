//! Connection-local prepared statements and bound portals. The extended path
//! accepts only reads, since the engine cannot transact across messages.
use crate::{
    Role,
    plan::{PARAMS, Plan},
    sql,
    wire::{Error, Result, frame, protocol},
};
use oxigindb::{Database, Value};
use std::collections::HashMap;

const STATEMENTS: usize = 32;
const PORTALS: usize = 8;
const MAX_NAME: usize = 128;
const MAX_PARSE: usize = 32768;

struct Message<'a>(&'a [u8]);
impl<'a> Message<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n).ok_or_else(protocol)?;
        self.0 = rest;
        Ok(head)
    }
    fn count(&mut self) -> Result<usize> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize)
    }
    fn word(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn string(&mut self, max: usize) -> Result<&'a str> {
        let n = self.0.iter().position(|b| *b == 0).ok_or_else(protocol)?;
        if n > max {
            return Err(Error(
                "54000",
                format!("String exceeds the {max}-byte protocol limit."),
            ));
        }
        std::str::from_utf8(&self.take(n + 1)?[..n])
            .map_err(|_| Error("22021", "Expected UTF8.".into()))
    }
    fn end(&self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(protocol())
        }
    }
    fn formats(&mut self, n: usize) -> Result<Vec<bool>> {
        let count = self.count()?;
        if count == 0 {
            return Ok(vec![false; n]);
        }
        if count != 1 && count != n {
            return Err(protocol());
        }
        let mut formats = Vec::with_capacity(n);
        for _ in 0..count {
            formats.push(match self.count()? {
                0 => false,
                1 => true,
                _ => return Err(protocol()),
            });
        }
        formats.resize(n, formats[0]);
        Ok(formats)
    }
    fn value(&mut self, oid: u32, binary: bool) -> Result<Value> {
        let n = self.word()?;
        if n == u32::MAX {
            return Ok(Value::Null);
        }
        let data = self.take(n as usize)?;
        let bad = || {
            Error(
                if binary { "22P03" } else { "22P02" },
                format!("Invalid parameter value for OID {oid}."),
            )
        };
        let number = if binary && !matches!(oid, 25 | 1043) {
            match oid {
                16 => {
                    return match data {
                        [0] => Ok(Value::Bool(false)),
                        [1] => Ok(Value::Bool(true)),
                        _ => Err(bad()),
                    };
                }
                20 => {
                    return Ok(Value::Int(i64::from_be_bytes(
                        data.try_into().map_err(|_| bad())?,
                    )));
                }
                21 => {
                    return Ok(Value::Int(
                        i16::from_be_bytes(data.try_into().map_err(|_| bad())?).into(),
                    ));
                }
                23 => {
                    return Ok(Value::Int(
                        i32::from_be_bytes(data.try_into().map_err(|_| bad())?).into(),
                    ));
                }
                700 => f32::from_be_bytes(data.try_into().map_err(|_| bad())?) as f64,
                701 => f64::from_be_bytes(data.try_into().map_err(|_| bad())?),
                _ => return Err(bad()),
            }
        } else {
            let s = std::str::from_utf8(data).map_err(|_| bad())?;
            if data.contains(&0) {
                return Err(bad());
            }
            match oid {
                16 => {
                    return match s.to_ascii_lowercase().as_str() {
                        "true" | "t" | "1" | "yes" | "on" => Ok(Value::Bool(true)),
                        "false" | "f" | "0" | "no" | "off" => Ok(Value::Bool(false)),
                        _ => Err(bad()),
                    };
                }
                20 => return Ok(Value::Int(s.parse::<i64>().map_err(|_| bad())?)),
                21 => return Ok(Value::Int(s.parse::<i16>().map_err(|_| bad())?.into())),
                23 => return Ok(Value::Int(s.parse::<i32>().map_err(|_| bad())?.into())),
                25 | 1043 => return Ok(Value::Text(s.into())),
                700 => s.parse::<f32>().map_err(|_| bad())? as f64,
                701 => s.parse::<f64>().map_err(|_| bad())?,
                _ => return Err(bad()),
            }
        };
        if !number.is_finite() {
            return Err(bad());
        }
        Ok(Value::Real(number.into()))
    }
}

#[derive(Default)]
pub struct Extended {
    plans: HashMap<String, Plan>,
    portals: HashMap<String, Portal>,
}

struct Portal {
    statement: String,
    params: Vec<Value>,
    binary: Vec<bool>,
    cursor: Option<Cursor>,
    done: bool,
}

struct Cursor {
    bytes: Vec<u8>,
    ends: Vec<usize>,
    position: usize,
}

fn absent_plan() -> Error {
    Error(
        "26000",
        "Unknown prepared statement. Parse the SELECT again.".into(),
    )
}
fn absent_portal() -> Error {
    Error("34000", "Unknown portal. Bind the statement again.".into())
}

impl Extended {
    pub fn sync(&mut self) {
        self.portals.clear();
    }
    pub fn simple(&mut self) {
        self.sync();
        self.plans.remove("");
    }
    fn close_plan(&mut self, name: &str) {
        self.plans.remove(name);
        self.portals.retain(|_, p| p.statement != name);
    }

    pub fn handle(&mut self, db: &Database, role: Role, kind: u8, body: &[u8]) -> Result<Vec<u8>> {
        let mut msg = Message(body);
        let mut out = Vec::new();
        match kind {
            b'P' => {
                let name = msg.string(MAX_NAME)?;
                if name.is_empty() {
                    self.close_plan(name);
                } else if self.plans.contains_key(name) {
                    return Err(Error(
                        "42P05",
                        "Close the existing statement before parsing it again.".into(),
                    ));
                }
                if self.plans.len() >= STATEMENTS {
                    return Err(Error(
                        "54000",
                        "Close a prepared statement first. Session limit is 32.".into(),
                    ));
                }
                let sql = msg.string(MAX_PARSE)?;
                let n = msg.count()?;
                if n > PARAMS {
                    return Err(protocol());
                }
                let oids = (0..n).map(|_| msg.word()).collect::<Result<Vec<_>>>()?;
                msg.end()?;
                let plan = Plan::parse(db, role, sql, oids)?;
                self.plans.insert(name.into(), plan);
                frame(&mut out, b'1', &[]);
            }
            b'B' => {
                let name = msg.string(MAX_NAME)?;
                if name.is_empty() {
                    self.portals.remove("");
                } else if self.portals.contains_key(name) {
                    return Err(Error(
                        "42P03",
                        "A portal with that name already exists.".into(),
                    ));
                }
                if self.portals.len() >= PORTALS {
                    return Err(Error(
                        "54000",
                        "At most eight active portals per session.".into(),
                    ));
                }
                let statement = msg.string(MAX_NAME)?;
                let plan = self.plans.get(statement).ok_or_else(absent_plan)?;
                let formats = msg.formats(plan.oids.len())?;
                if msg.count()? != plan.oids.len() {
                    return Err(protocol());
                }
                let params = plan
                    .oids
                    .iter()
                    .zip(formats)
                    .map(|(&oid, binary)| msg.value(oid, binary))
                    .collect::<Result<Vec<_>>>()?;
                let binary = msg.formats(plan.fields.len())?;
                msg.end()?;
                self.portals.insert(
                    name.into(),
                    Portal {
                        statement: statement.into(),
                        params,
                        binary,
                        cursor: None,
                        done: false,
                    },
                );
                frame(&mut out, b'2', &[]);
            }
            b'D' | b'C' => {
                let object = msg.take(1)?[0];
                let name = msg.string(MAX_NAME)?;
                msg.end()?;
                if !matches!(object, b'S' | b'P') {
                    return Err(protocol());
                }
                if kind == b'C' {
                    if object == b'S' {
                        self.close_plan(name);
                    } else {
                        self.portals.remove(name);
                    }
                    frame(&mut out, b'3', &[]);
                } else if object == b'S' {
                    let plan = self.plans.get(name).ok_or_else(absent_plan)?;
                    let mut params = (plan.oids.len() as u16).to_be_bytes().to_vec();
                    for oid in &plan.oids {
                        params.extend_from_slice(&oid.to_be_bytes());
                    }
                    frame(&mut out, b't', &params);
                    sql::describe(&mut out, &plan.fields, &[])?;
                } else {
                    let portal = self.portals.get(name).ok_or_else(absent_portal)?;
                    let plan = self.plans.get(&portal.statement).ok_or_else(absent_plan)?;
                    sql::describe(&mut out, &plan.fields, &portal.binary)?;
                }
            }
            b'E' => {
                let name = msg.string(MAX_NAME)?;
                let limit = msg.word()? as usize;
                msg.end()?;
                if limit > i32::MAX as usize {
                    return Err(protocol());
                }
                let retained: usize = self
                    .portals
                    .values()
                    .filter_map(|p| p.cursor.as_ref())
                    .map(|cur| cur.bytes.len())
                    .sum();
                let portal = self.portals.get_mut(name).ok_or_else(absent_portal)?;
                if portal.done {
                    return Err(Error(
                        "55000",
                        "Portal completed. Bind the query again.".into(),
                    ));
                }
                let mut cursor = match portal.cursor.take() {
                    Some(cur) => cur,
                    None => {
                        let plan = self.plans.get(&portal.statement).ok_or_else(absent_plan)?;
                        let (bytes, ends) = plan.execute(db, &portal.params, &portal.binary)?;
                        if limit > 0
                            && limit < ends.len() - 1
                            && retained + bytes.len() > sql::MAX_BYTES
                        {
                            return Err(Error(
                                "54000",
                                "Suspended portals exceed the 4 MiB session budget.".into(),
                            ));
                        }
                        Cursor {
                            bytes,
                            ends,
                            position: 0,
                        }
                    }
                };
                let count = cursor.ends.len() - 1;
                let end = if limit == 0 {
                    count
                } else {
                    count.min(cursor.position + limit)
                };
                if cursor.position == 0 && end == count {
                    out = std::mem::take(&mut cursor.bytes)
                } else {
                    out.extend_from_slice(
                        &cursor.bytes[cursor.ends[cursor.position]..cursor.ends[end]],
                    );
                }
                if end < count {
                    cursor.position = end;
                    portal.cursor = Some(cursor);
                    frame(&mut out, b's', &[]);
                } else {
                    portal.done = true;
                    frame(&mut out, b'C', format!("SELECT {count}\0").as_bytes());
                }
            }
            _ => return Err(protocol()),
        }
        Ok(out)
    }
}
