//! All row, schema and index changes are private to the same write
//! transaction. Never advance a mutable index while rewriting its keys.
use super::*;

impl Tx<'_> {
    fn erase_tree(&mut self, root: u64) -> Db<()> {
        let Map::Writer(t) = &mut self.data else {
            return Err("Read-only transaction.".into());
        };
        let b = Bounds::rows(root);
        t.retain_in(b.0.as_slice()..b.1.as_slice(), |_, _| false)
            .map_err(err)
    }
    pub(super) fn ddl(&mut self, s: &Statement) -> Db<QueryResult> {
        let mut state = self.layout()?;
        let mut undo = Vec::new();
        let result = state.apply(s, &mut undo)?;
        if undo.is_empty() {
            return Ok(result);
        }
        self.catalog.compiled.take();
        match s {
            Statement::CreateTable { table, .. } => {
                let t = &state.tables[table];
                let mut indexes = vec![];
                if let Some(col) = t.primary {
                    indexes.push(Index {
                        root: self.catalog.allocate()?,
                        col,
                        unique: true,
                        name: None,
                    });
                }
                let root = self.catalog.allocate()?;
                self.catalog.tables.insert(
                    table.clone(),
                    Relation {
                        root,
                        columns: t.columns.clone(),
                        indexes,
                        next: 0,
                        count: 0,
                        totals: vec![(0, 0); t.columns.len()],
                    },
                );
            }
            Statement::DropTable { table, .. } => {
                let t = self.catalog.tables.remove(table).ok_or("Unknown table.")?;
                self.erase_tree(t.root)?;
                for i in t.indexes {
                    self.erase_tree(i.root)?;
                }
            }
            Statement::CreateIndex {
                name,
                table,
                unique,
                ..
            } => {
                let col = state.tables[table].indexes[name].col;
                let index = Index {
                    root: self.catalog.allocate()?,
                    name: Some(name.clone()),
                    unique: *unique,
                    col,
                };
                let t = self.relation(table)?.clone();
                let mut range = Bounds::rows(t.root);
                while let Some(rows) = self.chunk(&t, &mut range)? {
                    for (id, row) in rows {
                        self.add_posting(&index, &row[col], id)?;
                    }
                }
                self.catalog
                    .tables
                    .get_mut(table)
                    .unwrap()
                    .indexes
                    .push(index);
            }
            Statement::DropIndex { name, .. } => {
                let root = self
                    .catalog
                    .tables
                    .values_mut()
                    .find_map(|r| {
                        let pos = r
                            .indexes
                            .iter()
                            .position(|i| i.name.as_ref() == Some(name))?;
                        Some(r.indexes.remove(pos).root)
                    })
                    .ok_or("Missing index.")?;
                self.erase_tree(root)?;
            }
            _ => return Err("Expected schema change.".into()),
        }
        Ok(result)
    }

    pub(super) fn add_posting(&mut self, i: &Index, v: &Value, id: u64) -> Db<()> {
        if i.unique
            && *v != Value::Null
            && self
                .data
                .range(&Bounds::equal(i.root, v))?
                .next()
                .transpose()
                .map_err(err)?
                .is_some()
        {
            return Err(match i.name.as_ref() {
                None => "Duplicate primary key.".into(),
                Some(n) => format!("Duplicate value for unique index '{n}'."),
            });
        }
        self.data.insert(&posting(i.root, v, id), &[])
    }
    pub(super) fn insert(
        &mut self,
        table: &str,
        columns: &[String],
        rows: &[Row],
    ) -> Db<QueryResult> {
        let mut r = self.relation(table)?.clone();
        let mut s = State::default();
        r.define(table, &mut s)?;
        let t = &s.tables[table];
        let mapping = insert_columns(t, columns)?;
        let mut bytes = Vec::new();
        for (n, row) in rows.iter().enumerate() {
            let values = typed_row(t, &mapping, row, n)?;
            let id = r.next;
            r.next = id.checked_add(1).ok_or("No more row IDs available.")?;
            for i in &r.indexes {
                self.add_posting(i, &values[i.col], id)?;
            }
            encode(&values, &mut bytes)?;
            self.data.insert(&row_key(r.root, id), &bytes)?;
            r.account(&values, 1);
            r.count += 1;
        }
        self.catalog.tables.insert(table.into(), r);
        Ok(QueryResult {
            plan: format!("Paged INSERT · {table}"),
            affected: rows.len(),
            ..Default::default()
        })
    }
    fn chunk(&self, r: &Relation, range: &mut Bounds) -> Db<Option<Vec<(u64, Row)>>> {
        let mut bytes = 0;
        let mut out = Vec::new();
        for item in self.data.range(range)? {
            let (key, v) = item.map_err(err)?;
            bytes += v.value().len();
            out.push((row_id(key.value())?, decode(v.value(), r)?));
            if out.len() >= 256 || bytes >= 256 * 1024 {
                break;
            }
        }
        if let Some((id, _)) = out.last() {
            range.0 = row_key(r.root, id + 1);
            Ok(Some(out))
        } else {
            Ok(None)
        }
    }
    pub(super) fn modify(
        &mut self,
        table: &str,
        filter: Option<&Expr>,
        assignments: Option<&Vec<(String, Value)>>,
    ) -> Db<QueryResult> {
        let mut r = self.relation(table)?.clone();
        let mut s = State::default();
        r.define(table, &mut s)?;
        let t = &s.tables[table];
        let mut replacements = Vec::new();
        if let Some(a) = assignments {
            let columns = t.mapping(a.iter().map(|(name, _)| name))?;
            if columns.is_empty() {
                return Err("UPDATE requires at least one assignment.".into());
            }
            for (i, (_, v)) in columns.into_iter().zip(a) {
                replacements.push((i, t.typed(i, v)?));
            }
        }
        let (point, accepts) = query::disk::mutation(table, t, filter)?;
        let mut range = Bounds::rows(r.root);
        if let Some((col, key)) = point {
            let b = Bounds::equal(r.index(col)?.root, &key);
            if let Some((key, _)) = self.data.range(&b)?.next().transpose().map_err(err)? {
                range = Bounds::prefix(row_key(r.root, row_id(key.value())?));
            } else {
                range.1.clone_from(&range.0);
            }
        }
        let mut affected = 0;
        let mut bytes = Vec::new();
        while range.0 < range.1
            && let Some(rows) = self.chunk(&r, &mut range)?
        {
            for (id, mut row) in rows {
                if !accepts(&row) {
                    continue;
                }
                r.account(&row, -1);
                if assignments.is_some() {
                    for (col, new) in &replacements {
                        if &row[*col] != new {
                            for i in r.indexes.iter().filter(|idx| idx.col == *col) {
                                self.data.remove(&posting(i.root, &row[*col], id))?;
                                self.add_posting(i, new, id)?;
                            }
                        }
                        row[*col] = new.clone();
                    }
                    r.account(&row, 1);
                    encode(&row, &mut bytes)?;
                    self.data.put(&row_key(r.root, id), &bytes)?;
                } else {
                    for i in &r.indexes {
                        self.data.remove(&posting(i.root, &row[i.col], id))?;
                    }
                    self.data.remove(&row_key(r.root, id))?;
                    r.count -= 1;
                }
                affected += 1;
            }
        }
        self.catalog.tables.insert(table.into(), r);
        let op = if assignments.is_some() {
            "UPDATE"
        } else {
            "DELETE"
        };
        Ok(QueryResult {
            plan: format!("Paged {op} · {table}"),
            affected,
            ..Default::default()
        })
    }
}
pub(super) fn insert_columns(t: &Table, columns: &[String]) -> Db<Vec<usize>> {
    let mapping = if columns.is_empty() {
        (0..t.columns.len()).collect::<Vec<_>>()
    } else {
        t.mapping(columns.iter())?
    };
    for (i, col) in t.columns.iter().enumerate() {
        if !col.nullable && !mapping.contains(&i) {
            return Err(format!("Missing required column '{}'.", col.name));
        }
    }
    Ok(mapping)
}
pub(super) fn typed_row(t: &Table, mapping: &[usize], row: &Row, n: usize) -> Db<Row> {
    if row.len() != mapping.len() {
        return Err(format!(
            "Row {} has {} values. Expected {}.",
            n + 1,
            row.len(),
            mapping.len()
        ));
    }
    let mut values = vec![Value::Null; t.columns.len()];
    for (&i, v) in mapping.iter().zip(row) {
        values[i] = t.typed(i, v)?;
    }
    Ok(values)
}
