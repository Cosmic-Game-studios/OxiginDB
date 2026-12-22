//! Injective, independent encoding for comparison. No digest collisions,
//! floating-point rounding or ambiguity from delimiters and embedded NULs.
use super::{Database, File, Plan, Report, Row, Value};
use std::io::{self, BufRead, BufReader, Write};

pub(super) fn record(w: &mut impl Write, table: usize, position: u64, row: &Row) -> io::Result<()> {
    w.write_all(&(table as u64).to_le_bytes())?;
    w.write_all(&position.to_le_bytes())?;
    w.write_all(&(row.len() as u64).to_le_bytes())?;
    for cell in row {
        match cell {
            Value::Null => w.write_all(&[0])?,
            Value::Bool(v) => w.write_all(&[1, u8::from(*v)])?,
            Value::Int(v) => {
                w.write_all(&[2])?;
                w.write_all(&v.to_le_bytes())?;
            }
            Value::Real(v) => {
                w.write_all(&[3])?;
                w.write_all(&v.0.to_bits().to_le_bytes())?;
            }
            Value::Text(s) => {
                w.write_all(&[4])?;
                w.write_all(&(s.len() as u64).to_le_bytes())?;
                w.write_all(s.as_bytes())?;
            }
        }
    }
    Ok(())
}

// Compare the reopened row stream directly with the source spool, even when
// a field is much larger than the reader's buffer.
struct Compare(BufReader<File>);
impl Write for Compare {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let expected = self.0.fill_buf()?;
        let n = expected.len().min(data.len());
        if expected[..n] != data[..n] {
            return Err(io::Error::other("Row mismatch."));
        }
        self.0.consume(n);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn verify(
    db: &Database,
    plan: &Plan,
    counts: &[u64],
    spool: File,
) -> Result<Report, String> {
    let disk = db.disk.as_ref().ok_or("Expected a Paged database.")?;
    let mut compare = Compare(BufReader::new(spool));
    disk.read(|tx| {
        let layout = tx.layout()?;
        let mismatch = "Destination schema differs from the reviewed plan.";
        if layout.tables.len() != plan.tables.len() || counts.len() != plan.tables.len() {
            return Err(mismatch.into());
        }
        let mut report = Report {
            tables: plan.tables.len(),
            rows: 0,
            indexes: 0,
        };
        for (i, t) in plan.tables.iter().enumerate() {
            let actual = layout.tables.get(&t.name).ok_or(mismatch)?;
            if actual.columns != t.columns || actual.indexes.len() != t.indexes.len() {
                return Err(mismatch.into());
            }
            let mut seen = 0u64;
            tx.visit(&t.name, None, false, |_, row| {
                record(&mut compare, i, seen, row)
                    .map_err(|_| "Destination row verification failed.")?;
                seen = seen.checked_add(1).ok_or("Too many rows in destination.")?;
                Ok(true)
            })?;
            if seen != counts[i] || seen != tx.count(&t.name)? as u64 {
                return Err("Destination row count verification failed.".into());
            }
            if let Some(col) = actual.primary {
                tx.verify_index(&t.name, col, None)?;
            }
            for (name, column, unique) in &t.indexes {
                let index = actual.indexes.get(name).ok_or(mismatch)?;
                if index.unique != *unique || actual.columns[index.col].name != *column {
                    return Err(mismatch.into());
                }
                tx.verify_index(&t.name, index.col, Some(name))?;
                report.indexes += 1;
            }
            report.rows = report
                .rows
                .checked_add(seen)
                .ok_or("Too many migrated rows.")?;
        }
        if !compare
            .0
            .fill_buf()
            .map_err(|_| "Cannot read verification data.")?
            .is_empty()
        {
            return Err("Source verification data contains additional rows.".into());
        }
        Ok(report)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Column, DataType, Statement,
        migration::{Source, TablePlan},
    };
    use std::io::Seek;

    fn spool(rows: &[Row]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        for (i, row) in rows.iter().enumerate() {
            record(&mut file, 0, i as u64, row).unwrap();
        }
        file.rewind().unwrap();
        file
    }

    #[test]
    fn verification_detects_equal_counts_with_changed_payload_order_or_schema() -> Result<(), String>
    {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proof.oxdb");
        let db = Database::create_paged(&path, super::super::CACHE)?;
        let t = TablePlan {
            name: "t".into(),
            columns: vec![Column {
                name: "x".into(),
                ty: DataType::Real,
                primary: false,
                nullable: true,
            }],
            indexes: vec![("by_x".into(), "x".into(), false)],
        };
        let source = vec![vec![Value::Real((-0.0).into())], vec![Value::Null]];
        db.execute_parsed(&[
            Statement::CreateTable {
                table: t.name.clone(),
                columns: t.columns.clone(),
                if_not_exists: false,
            },
            Statement::Insert {
                table: t.name.clone(),
                columns: vec![],
                rows: source.clone(),
            },
            Statement::CreateIndex {
                name: "by_x".into(),
                table: t.name.clone(),
                column: "x".into(),
                unique: false,
                if_not_exists: false,
            },
        ])?;
        drop(db);
        let db = Database::open_existing(path)?;
        let mut plan = Plan {
            source: Source::Bundle,
            tables: vec![t],
            warnings: vec![],
        };
        verify(&db, &plan, &[2], spool(&source))?;
        assert!(verify(&db, &plan, &[3], spool(&source)).is_err());
        assert!(verify(&db, &plan, &[2], spool(&source[..1])).is_err());
        let mut extra = source.clone();
        extra.push(vec![Value::Null]);
        assert!(verify(&db, &plan, &[2], spool(&extra)).is_err());
        let mut changed = source.clone();
        changed[0][0] = Value::Real(0.0.into());
        assert_eq!(source, changed); // SQL equality hides the changed sign bit.
        assert!(verify(&db, &plan, &[2], spool(&changed)).is_err());
        let mut swapped = source.clone();
        swapped.reverse();
        assert!(verify(&db, &plan, &[2], spool(&swapped)).is_err());
        plan.tables[0].indexes[0].2 = true;
        assert!(verify(&db, &plan, &[2], spool(&source)).is_err());
        Ok(())
    }
}
