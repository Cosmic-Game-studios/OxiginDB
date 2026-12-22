use crate::{
    Role,
    wire::{Error, Result, frame},
};
use oxigindb::{DataType, Database, QueryResult, SqlBatch, Statement, Value};

pub const MAX_ROWS: usize = 10_000;
pub const MAX_COLS: usize = 512;
pub const MAX_BYTES: usize = 4 * 1024 * 1024;

pub fn too_large() -> Error {
    Error(
        "54000",
        "Result exceeds 10,000 rows, 512 columns or 4 MiB. Use LIMIT and OFFSET.".into(),
    )
}

fn check_text(value: &str, used: usize) -> Result<()> {
    if value.len() > MAX_BYTES.saturating_sub(used) {
        return Err(too_large());
    }
    if value.as_bytes().contains(&0) {
        return Err(Error(
            "22021",
            "Text with a zero byte cannot be sent in this protocol.".into(),
        ));
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: DataType,
}

pub fn oid_size(ty: DataType) -> (u32, i16) {
    match ty {
        DataType::Int => (20, 8),
        DataType::Real => (701, 8),
        DataType::Bool => (16, 1),
        DataType::Text => (25, -1),
    }
}

pub fn native(cell: &Value) -> Option<DataType> {
    match cell {
        Value::Int(_) => Some(DataType::Int),
        Value::Real(_) => Some(DataType::Real),
        Value::Text(_) => Some(DataType::Text),
        Value::Bool(_) => Some(DataType::Bool),
        Value::Null => None,
    }
}

fn rows(out: &mut Vec<u8>, result: &QueryResult) -> Result<()> {
    let count = result.columns.len();
    if count > MAX_COLS || result.rows.len() > MAX_ROWS {
        return Err(too_large());
    }
    // Native results carry values, not the declared type of every expression.
    // Use PostgreSQL text if the result cannot establish a single concrete type.
    let mut types = vec![None; count];
    for row in &result.rows {
        if row.len() != count {
            return Err(Error("XX000", "Unexpected result width.".into()));
        }
        for (ty, cell) in types.iter_mut().zip(row) {
            let Some(pair) = native(cell) else { continue };
            *ty = Some(if ty.is_some_and(|old| old != pair) {
                DataType::Text
            } else {
                pair
            });
        }
    }

    let fields = result
        .columns
        .iter()
        .zip(types)
        .map(|(name, ty)| Field {
            name: name.clone(),
            ty: ty.unwrap_or(DataType::Text),
        })
        .collect::<Vec<_>>();
    describe(out, &fields, &[])?;
    data(out, result, &fields, &[])?;
    Ok(())
}

pub fn describe(out: &mut Vec<u8>, fields: &[Field], binary: &[bool]) -> Result<()> {
    let mut body = Vec::new();
    body.extend_from_slice(&(fields.len() as i16).to_be_bytes());
    for (i, Field { name, ty }) in fields.iter().enumerate() {
        check_text(name, body.len() + 19)?;
        body.extend_from_slice(name.as_bytes());
        body.extend_from_slice(&[0; 7]); // terminator, table OID and column number
        let (oid, size) = oid_size(*ty);
        body.extend_from_slice(&oid.to_be_bytes());
        body.extend_from_slice(&size.to_be_bytes());
        body.extend_from_slice(&(-1i32).to_be_bytes());
        let format = i16::from(binary.get(i).copied().unwrap_or(false));
        body.extend_from_slice(&format.to_be_bytes());
    }
    frame(out, b'T', &body);
    Ok(())
}

/// Return row boundaries for a portal that fetches a chunk at a time.
pub fn data(
    out: &mut Vec<u8>,
    result: &QueryResult,
    fields: &[Field],
    binary: &[bool],
) -> Result<Vec<usize>> {
    if result.rows.len() > MAX_ROWS {
        return Err(too_large());
    }
    let changed = || {
        Error(
            "0A000",
            "Result schema changed. Close and prepare the statement again.".into(),
        )
    };
    if result.columns.iter().ne(fields.iter().map(|f| &f.name)) {
        return Err(changed());
    }
    let mut ends = vec![out.len()];
    let mut body = Vec::new();
    for row in &result.rows {
        if row.len() != fields.len() {
            return Err(changed());
        }
        body.clear();
        body.extend_from_slice(&(fields.len() as i16).to_be_bytes());
        for (i, cell) in row.iter().enumerate() {
            if !binary.is_empty() && native(cell).is_some_and(|t| t != fields[i].ty) {
                return Err(changed());
            }
            let number;
            let bytes: &[u8] = match cell {
                Value::Null => {
                    body.extend_from_slice(&(-1i32).to_be_bytes());
                    continue;
                }
                Value::Text(text) => {
                    check_text(text, out.len() + body.len() + 9)?;
                    text.as_bytes()
                }
                Value::Int(n) if binary.get(i) == Some(&true) => &n.to_be_bytes(),
                Value::Real(n) if binary.get(i) == Some(&true) => &n.0.to_be_bytes(),
                Value::Bool(v) if binary.get(i) == Some(&true) => &[u8::from(*v)],
                Value::Bool(true) => b"t",
                Value::Bool(false) => b"f",
                _ => {
                    number = cell.to_string();
                    number.as_bytes()
                }
            };
            body.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
            body.extend_from_slice(bytes);
        }
        if out.len() + body.len() + 5 > MAX_BYTES {
            return Err(too_large());
        }
        frame(out, b'D', &body);
        ends.push(out.len());
    }
    Ok(ends)
}

pub fn execute(db: &Database, role: Role, bytes: &[u8]) -> Result<Vec<u8>> {
    let sql = std::str::from_utf8(bytes).map_err(|_| Error("22021", "Send UTF8 SQL.".into()))?;
    let mut batch = match SqlBatch::parse(sql) {
        Ok(batch) => batch,
        Err(msg) if msg == "Enter a SQL statement." => return Ok(b"I\0\0\0\x04".to_vec()),
        Err(msg) => return Err(Error("42601", msg)),
    };
    batch.cap_select_rows(MAX_ROWS + 1);
    let [statement] = batch.statements() else {
        return Err(Error(
            "0A000",
            "Send one statement per simple query. No batch was executed.".into(),
        ));
    };
    if matches!(
        statement,
        Statement::Begin | Statement::Commit | Statement::Rollback
    ) {
        return Err(Error(
            "0A000",
            "Session transactions are unavailable. Each statement commits individually.".into(),
        ));
    }
    if role == Role::Viewer && !batch.is_read_only() {
        return Err(Error("42501", "The viewer role can only read data.".into()));
    }
    if let Statement::Select(q) = statement
        && q.fields.len() > MAX_COLS
    {
        return Err(too_large());
    }
    let result = batch.execute(db).map_err(|msg| Error("P0001", msg))?;
    let mut out = Vec::new();
    if !result.columns.is_empty() {
        rows(&mut out, &result)?;
    }
    let mut tag = match statement {
        Statement::Select(_) => format!("SELECT {}", result.rows.len()),
        Statement::ShowTables => "SHOW".into(),
        Statement::Describe(_) => "DESCRIBE".into(),
        Statement::Explain(_) => "EXPLAIN".into(),
        Statement::CreateTable { .. } => "CREATE TABLE".into(),
        Statement::DropTable { .. } => "DROP TABLE".into(),
        Statement::CreateIndex { .. } => "CREATE INDEX".into(),
        Statement::DropIndex { .. } => "DROP INDEX".into(),
        Statement::Insert { .. } => format!("INSERT 0 {}", result.affected),
        Statement::Update { .. } => format!("UPDATE {}", result.affected),
        Statement::Delete { .. } => format!("DELETE {}", result.affected),
        Statement::Begin | Statement::Commit | Statement::Rollback => unreachable!(),
    };
    tag.push('\0');
    frame(&mut out, b'C', tag.as_bytes());
    if out.len() + 6 > MAX_BYTES {
        return Err(too_large());
    }
    Ok(out)
}
