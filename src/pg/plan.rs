//! Replace parameter references with native bind slots. The only generated SQL
//! token is '?'. Parameter values never enter the SQL string.
use crate::{
    Role,
    sql::{self, Field, oid_size},
    wire::{Error, Result},
};
use oxigindb::{
    Agg, Column, DataType, Database, Expr, Operand, Prepared, Select, Statement, Value,
};

pub const PARAMS: usize = 128;
const MAX_METADATA: usize = 64 * 1024;
const SELECT_ONLY: &str = "Prepared queries support single-table SELECTs. Use a simple query for other native statements.";

pub struct Plan {
    query: Prepared,
    slots: Vec<usize>,
    pub oids: Vec<u32>,
    pub fields: Vec<Field>,
}

fn parameter_error() -> Error {
    Error(
        "42P02",
        "Use contiguous parameter numbers $1 through $128, with at most 128 references.".into(),
    )
}

fn translate(sql: &str) -> Result<(String, Vec<usize>)> {
    let b = sql.as_bytes();
    let mut cooked = String::with_capacity(sql.len());
    let mut slots = Vec::new();
    let (mut i, mut start) = (0, 0);
    while i < b.len() {
        match b[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < b.len() {
                    let c = b[i];
                    i += 1;
                    if c == quote {
                        if b.get(i) != Some(&quote) {
                            break;
                        }
                        i += 1;
                    }
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                i += 2;
                while i < b.len() && !matches!(b[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                i += sql[i..].find("*/").map_or(b.len() - i, |n| n + 2);
            }
            b'?' => return Err(parameter_error()),
            b'$' if !sql[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$') => {
                let begin = i;
                i += 1;
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                let n = sql[begin + 1..i]
                    .parse::<usize>()
                    .map_err(|_| parameter_error())?;
                if !(1..=PARAMS).contains(&n)
                    || slots.len() >= PARAMS
                    || sql[i..].starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$')
                {
                    return Err(parameter_error());
                }
                slots.push(n - 1);
                cooked.push_str(&sql[start..begin]);
                cooked.push('?');
                start = i;
            }
            _ => i += 1,
        }
    }
    cooked.push_str(&sql[start..]);
    Ok((cooked, slots))
}

fn input_type(oid: u32) -> Result<DataType> {
    match oid {
        16 => Ok(DataType::Bool),
        20 | 21 | 23 => Ok(DataType::Int),
        700 | 701 => Ok(DataType::Real),
        25 | 1043 => Ok(DataType::Text),
        _ => Err(Error(
            "0A000",
            format!(
                "Unsupported parameter type OID {oid}. Use bool, integer, float, text or varchar."
            ),
        )),
    }
}

struct Table<'a> {
    alias: &'a str,
    columns: &'a [Column],
}

impl Table<'_> {
    fn column(&self, name: &str) -> Result<DataType> {
        let short = match name.split_once('.') {
            Some((alias, c)) if alias == self.alias => c,
            _ => name,
        };
        self.columns
            .iter()
            .find(|c| c.name == short)
            .map(|c| c.ty)
            .ok_or_else(|| Error("42703", format!("Unknown column '{name}'.")))
    }

    fn projection(&self, select: &Select) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        let mut size = 0;
        let mut push = |name: String, ty: DataType| -> Result<()> {
            size += name.len() + 19;
            if fields.len() >= sql::MAX_COLS || size > MAX_METADATA {
                return Err(Error(
                    "54000",
                    "Prepared metadata exceeds 512 fields or 64 KiB.".into(),
                ));
            }
            fields.push(Field { name, ty });
            Ok(())
        };
        for p in &select.fields {
            let name = p.column.as_str();
            if p.agg.is_none() && (name == "*" || name.strip_suffix(".*") == Some(self.alias)) {
                for col in self.columns {
                    push(col.name.clone(), col.ty)?;
                }
                continue;
            }
            let ty = if p.agg == Some(Agg::Count) && name == "*" {
                DataType::Int
            } else {
                self.column(name)?
            };
            let output = match p.agg {
                Some(Agg::Count) => DataType::Int,
                Some(Agg::Sum | Agg::Avg) if !matches!(ty, DataType::Int | DataType::Real) => {
                    return Err(Error(
                        "42804",
                        "SUM and AVG require a numeric column.".into(),
                    ));
                }
                Some(Agg::Avg) => DataType::Real,
                _ => ty,
            };
            let label = p.alias.clone().unwrap_or_else(|| match p.agg {
                Some(agg) => format!("{}({name})", format!("{agg:?}").to_ascii_uppercase()),
                None => name.into(),
            });
            push(label, output)?;
        }
        Ok(fields)
    }

    // Collect the opposite operand's type at each native literal ordinal,
    // including fixed literals, in the same lexical order as Prepared.
    fn hints(&self, expr: &Expr, out: &mut Vec<Option<DataType>>) -> Result<()> {
        match expr {
            Expr::Compare(a, _, b) => {
                for (operand, other) in [(a, b), (b, a)] {
                    if matches!(operand, Operand::Literal(_)) {
                        out.push(match other {
                            Operand::Column(name) => Some(self.column(name)?),
                            Operand::Literal(v) => sql::native(v),
                        });
                    }
                }
            }
            Expr::IsNull(Operand::Literal(_), _) => out.push(None),
            Expr::IsNull(_, _) => {}
            Expr::Not(x) => self.hints(x, out)?,
            Expr::And(a, b) | Expr::Or(a, b) => {
                self.hints(a, out)?;
                self.hints(b, out)?;
            }
        }
        Ok(())
    }
}

impl Plan {
    pub fn parse(db: &Database, role: Role, sql: &str, mut oids: Vec<u32>) -> Result<Self> {
        let (cooked, slots) = translate(sql)?;
        let mut query = db.prepare(&cooked).map_err(|msg| {
            if msg.starts_with("Transaction control") {
                Error("0A000", SELECT_ONLY.into())
            } else {
                Error("42601", msg)
            }
        })?;
        query.cap_select_rows(sql::MAX_ROWS + 1);
        let select = match query.statement() {
            Statement::Select(q) if q.join.is_none() => q,
            Statement::Delete { .. }
            | Statement::Insert { .. }
            | Statement::Update { .. }
            | Statement::CreateIndex { .. }
            | Statement::CreateTable { .. }
            | Statement::DropIndex { .. }
            | Statement::DropTable { .. }
                if role == Role::Viewer =>
            {
                return Err(Error("42501", "The viewer role can only read data.".into()));
            }
            _ => return Err(Error("0A000", SELECT_ONLY.into())),
        };
        let count = slots.iter().max().map_or(0, |n| n + 1);
        if slots.len() != query.parameter_count()
            || oids.len() > count
            || (0..count).any(|i| !slots.contains(&i))
        {
            return Err(parameter_error());
        }
        oids.resize(count, 0);
        let schema = db.schema().map_err(|e| Error("P0001", e))?;
        let table = schema
            .tables
            .iter()
            .find(|t| t.name == select.from.table)
            .ok_or_else(|| Error("42P01", format!("Unknown table '{}'.", select.from.table)))?;
        let table = Table {
            alias: select.from.alias.as_deref().unwrap_or(&select.from.table),
            columns: &table.columns,
        };
        let fields = table.projection(select)?;
        let mut hints = Vec::new();
        if let Some(filter) = &select.filter {
            table.hints(filter, &mut hints)?;
        }
        for (&slot, &pos) in slots.iter().zip(query.parameter_positions()) {
            if let Some(expected) = hints.get(pos).copied().flatten() {
                if oids[slot] == 0 {
                    oids[slot] = oid_size(expected).0;
                }
                let ty = input_type(oids[slot])?;
                if ty != expected
                    && !matches!(
                        (expected, ty),
                        (DataType::Int, DataType::Real) | (DataType::Real, DataType::Int)
                    )
                {
                    return Err(Error(
                        "42804",
                        format!("Parameter {} does not match the column type.", slot + 1),
                    ));
                }
            }
        }
        for &oid in &oids {
            if oid == 0 {
                return Err(Error(
                    "42P18",
                    "Provide the parameter type or compare it to a typed column.".into(),
                ));
            }
            input_type(oid)?;
        }
        Ok(Self {
            query,
            slots,
            oids,
            fields,
        })
    }

    pub fn execute(
        &self,
        db: &Database,
        params: &[Value],
        binary: &[bool],
    ) -> Result<(Vec<u8>, Vec<usize>)> {
        let mut bytes = 0;
        let mut values = Vec::with_capacity(self.slots.len());
        for &slot in &self.slots {
            if let Value::Text(s) = &params[slot] {
                bytes += s.len();
                if bytes > 1024 * 1024 {
                    return Err(Error(
                        "54000",
                        "Repeated text parameters exceed 1 MiB.".into(),
                    ));
                }
            }
            values.push(params[slot].clone());
        }
        let result = self
            .query
            .execute(db, &values)
            .map_err(|msg| Error("P0001", msg))?;
        let mut out = Vec::new();
        let ends = sql::data(&mut out, &result, &self.fields, binary)?;
        if out.len() + 32 > sql::MAX_BYTES {
            return Err(sql::too_large());
        }
        Ok((out, ends))
    }
}
