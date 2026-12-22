use super::{
    Cells, Column, DataType, MAX_BATCH, Plan, Result, Row, Source, TablePlan, Value, dialect,
};
use std::collections::{BTreeMap, BTreeSet};

const METADATA: &str =
    "Unexpected source metadata. Verify schema permissions and the supported database version.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Codec {
    Integer,
    Single,
    Double,
    Boolean,
    Text,
    AsText,
}

impl Codec {
    fn for_type(source: Source, ty: &str) -> Option<Self> {
        use Source::*;
        Some(match (source, ty) {
            (MySql, "tinyint" | "smallint" | "mediumint" | "int" | "bigint")
            | (Postgres, "int2" | "int4" | "int8") => Self::Integer,
            (MySql, "float") | (Postgres, "float4") => Self::Single,
            (MySql, "double") | (Postgres, "float8") => Self::Double,
            (Postgres, "bool") => Self::Boolean,
            (MySql, "tinytext" | "mediumtext" | "longtext") | (_, "varchar" | "text") => Self::Text,
            (MySql, "bigint unsigned" | "decimal" | "datetime")
            | (Postgres, "numeric" | "uuid" | "jsonb" | "timetz" | "timestamptz")
            | (_, "json" | "time" | "timestamp" | "date") => Self::AsText,
            _ => return None,
        })
    }

    fn target(self) -> DataType {
        match self {
            Self::Integer => DataType::Int,
            Self::Single | Self::Double => DataType::Real,
            Self::Boolean => DataType::Bool,
            Self::Text | Self::AsText => DataType::Text,
        }
    }

    fn value(self, wire: &str) -> Option<Value> {
        match self {
            Self::Integer => wire.parse().ok().map(Value::Int),
            Self::Single | Self::Double => {
                // A shortest round-tripping float4 string must first round
                // to f32, then widen to the target REAL without another loss.
                let n = if self == Self::Single {
                    f64::from(wire.parse::<f32>().ok()?)
                } else {
                    wire.parse::<f64>().ok()?
                };
                if !n.is_finite()
                    || (n == 0.0
                        && wire
                            .split(['E', 'e'])
                            .next()?
                            .bytes()
                            .any(|b| matches!(b, b'1'..=b'9')))
                {
                    return None;
                }
                Some(Value::Real(n.into()))
            }
            Self::Boolean => match wire {
                "true" | "t" => Some(Value::Bool(true)),
                "false" | "f" => Some(Value::Bool(false)),
                _ => None,
            },
            Self::Text | Self::AsText => Some(Value::Text(wire.into())),
        }
    }
}

pub struct Scan {
    pub table: String,
    pub sql: String,
    codecs: Vec<Codec>,
}

impl Scan {
    pub fn decode(&self, cells: Cells<'_>) -> Result<(Row, usize)> {
        if cells.len() != self.codecs.len() {
            return Err(format!(
                "Column count changed in '{}'. Run a fresh preview.",
                self.table
            ));
        }
        let mut size = 32 * cells.len();
        let mut row = Vec::with_capacity(cells.len());
        for (i, (&value, codec)) in cells.iter().zip(&self.codecs).enumerate() {
            let Some(text) = value else {
                row.push(Value::Null);
                continue;
            };
            if codec.target() == DataType::Text {
                size = size.saturating_add(text.len());
                if size > MAX_BATCH {
                    return Err(format!(
                        "A row in '{}' exceeds 16 MiB. Reduce the size of large values before migration.",
                        self.table
                    ));
                }
            }
            row.push(codec.value(text).ok_or_else(||format!("Cannot convert column {} in '{}'. Check numeric range, finite values and source types.",i+1,self.table))?);
        }
        Ok((row, size))
    }
}

struct Entry {
    plan: TablePlan,
    codecs: Vec<Codec>,
}

pub struct Catalog {
    source: Source,
    entries: BTreeMap<String, Entry>,
    warnings: BTreeSet<String>,
    budget: usize,
}

impl Catalog {
    pub fn new(source: Source) -> Self {
        let scope = if source == Source::Postgres {
            "Only tables in the public schema are included. Other schemas and standalone sequences are outside this snapshot."
        } else {
            "Only visible objects in the selected MySQL database are inspected. Use an account that can see every table, column, index, constraint and trigger."
        };
        let warnings=BTreeSet::from([scope.into(),
            "Keep the schema unchanged during migration. The destination uses OxiginDB types, widths and constraints. Stored routines, grants and source storage settings are outside this snapshot.".into()]);
        Self {
            source,
            entries: BTreeMap::new(),
            warnings,
            budget: MAX_BATCH,
        }
    }

    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.budget = self
            .budget
            .checked_sub(bytes)
            .ok_or("Source metadata exceeds 16 MiB. Migrate a smaller database.")?;
        Ok(())
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    pub fn table(&mut self, row: Cells<'_>) -> Result<()> {
        let &[Some(name), Some(status)] = row else {
            return Err(METADATA.into());
        };
        super::identifier(name)?;
        let issue = match status {
            "ok" => None,
            "view" => Some("views and materialized views are not supported"),
            "engine" => Some("only InnoDB can provide the required snapshot"),
            "foreign" => Some("foreign tables are not supported"),
            "partition" => Some("partitioned and inherited tables are not supported"),
            "constraint" => Some(
                "foreign keys, check constraints or exclusion constraints cannot be reproduced",
            ),
            "trigger" | "rule" => Some("triggers and rules cannot be reproduced"),
            "rls" => Some("row-level security can hide rows"),
            "privilege" => Some("the account needs SELECT on the entire table"),
            _ => return Err(METADATA.into()),
        };
        if let Some(reason) = issue {
            return Err(format!(
                "Cannot snapshot '{name}' because {reason}. Prepare a compatible staging database."
            ));
        }
        if self.entries.len() >= 4096 {
            return Err("A migration supports at most 4096 tables.".into());
        }
        self.charge(name.len() + 32)?;
        let plan = TablePlan {
            name: name.into(),
            columns: vec![],
            indexes: vec![],
        };
        if self
            .entries
            .insert(
                name.into(),
                Entry {
                    plan,
                    codecs: vec![],
                },
            )
            .is_some()
        {
            return Err(METADATA.into());
        }
        Ok(())
    }

    pub fn column(&mut self, row: Cells<'_>) -> Result<()> {
        let &[
            Some(table),
            Some(name),
            Some(ty),
            Some(nullable),
            Some(flag),
            Some(collation),
        ] = row
        else {
            return Err(METADATA.into());
        };
        super::identifier(name)?;
        if !self.entries.contains_key(table) {
            return Err(METADATA.into());
        }
        let codec=Codec::for_type(self.source,ty).ok_or_else(||{
            let safe=if ty.len()<64 && ty.chars().all(|c|c.is_ascii_alphanumeric()||c=='_'){ty}else{"unknown"};
            format!("Unsupported type '{safe}' in '{table}.{name}'. Convert it explicitly in a staging table before migration.")
        })?;
        let nullable = match nullable {
            "1" => true,
            "0" => false,
            _ => return Err(METADATA.into()),
        };
        let mut warnings = Vec::new();
        match flag{
            "plain"=>{},
            "default"=>warnings.push(format!("{table}.{name} preserves existing values only. Defaults, identity sequences and auto-increment behavior are not recreated.")),
            "generated"=>return Err(format!("Materialize generated, hidden or automatically updated column '{table}.{name}' in a staging table.")),
            _=>return Err(METADATA.into()),
        }
        if !collation.is_empty() {
            if collation.len() > 255 || collation.contains(char::is_control) {
                return Err(METADATA.into());
            }
            warnings.push(format!("{table}.{name} uses collation '{collation}'. OxiginDB uses exact UTF-8 comparison. Equality, ordering and uniqueness can differ."));
        }
        if codec == Codec::AsText {
            warnings.push(format!("{table}.{name} converts {ty} to server-rendered TEXT in a UTC session. Ordering and comparisons become lexical."));
        }
        self.charge(name.len() + 48 + warnings.iter().map(String::len).sum::<usize>())?;
        self.warnings.extend(warnings);
        let t = self.entries.get_mut(table).ok_or(METADATA)?;
        if t.plan.columns.len() >= 4096 {
            return Err(format!("Table '{table}' exceeds 4096 columns."));
        }
        t.plan.columns.push(Column {
            name: name.into(),
            ty: codec.target(),
            nullable,
            primary: false,
        });
        t.codecs.push(codec);
        Ok(())
    }

    pub fn index(&mut self, row: Cells<'_>) -> Result<()> {
        let &[Some(table), Some(name), Some(column), Some(kind)] = row else {
            return Err(METADATA.into());
        };
        super::identifier(name)?;
        self.charge(name.len() + column.len() + 24)?;
        let t = &mut self.entries.get_mut(table).ok_or(METADATA)?.plan;
        if kind == "unsupported" {
            return Err(format!(
                "Index '{name}' on '{table}' cannot be reproduced. Use visible, complete single-column ascending B-tree indexes with default semantics."
            ));
        }
        let col = t
            .columns
            .iter_mut()
            .find(|c| c.name == column)
            .ok_or(METADATA)?;
        match kind {
            "primary" if !col.nullable && !col.primary => col.primary = true,
            "primary" => {
                return Err(format!(
                    "Table '{table}' requires one non-null primary key column."
                ));
            }
            "index" | "unique" => {
                if t.indexes.len() >= 4096 {
                    return Err(format!("Table '{table}' exceeds 4096 indexes."));
                }
                t.indexes
                    .push((name.into(), column.into(), kind == "unique"));
            }
            _ => return Err(METADATA.into()),
        }
        Ok(())
    }

    pub fn finish(self) -> Result<(Plan, Vec<Scan>)> {
        if self.entries.is_empty() {
            return Err("No source tables found. Check the selected database, source schema and permissions.".into());
        }
        let mut tables = Vec::new();
        let mut scans = Vec::new();
        for (name, Entry { mut plan, codecs }) in self.entries {
            if codecs.is_empty() {
                return Err(format!(
                    "No visible columns in '{name}'. Check source permissions."
                ));
            }
            plan.indexes.sort();
            let mut columns = Vec::new();
            for (col, codec) in plan.columns.iter().zip(&codecs) {
                let id = dialect::quote(self.source, &col.name)?;
                columns.push(match (self.source, codec) {
                    (Source::Postgres, _) => format!("{id}::text"),
                    (Source::MySql, Codec::AsText) => {
                        format!("CAST({id} AS CHAR CHARACTER SET utf8mb4)")
                    }
                    _ => id,
                });
            }
            let sql = format!(
                "SELECT {} FROM {}",
                columns.join(", "),
                dialect::table(self.source, &name)?
            );
            scans.push(Scan {
                table: name,
                sql,
                codecs,
            });
            tables.push(plan);
        }
        Ok((
            Plan {
                source: self.source,
                tables,
                warnings: self.warnings.into_iter().collect(),
            },
            scans,
        ))
    }
}
