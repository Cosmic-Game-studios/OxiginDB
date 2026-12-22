//! Order-preserving B-tree keys. The final eight bytes of each posting
//! are the stable row ID (tie-breaker). SQL NULL sorts before other values.
use super::*;
use std::{
    iter::{Peekable, Rev},
    ops::Bound,
};

pub(crate) struct Bounds(pub(super) Vec<u8>, pub(super) Vec<u8>);
pub(super) fn tree(root: u64) -> Vec<u8> {
    let mut key = Vec::with_capacity(32);
    key.push(1);
    key.extend(root.to_be_bytes());
    key
}
pub(super) fn row_key(root: u64, id: u64) -> Vec<u8> {
    let mut key = tree(root);
    key.extend(id.to_be_bytes());
    key
}
fn after(mut k: Vec<u8>) -> Vec<u8> {
    while let Some(last) = k.pop() {
        if last < 255 {
            k.push(last + 1);
            break;
        }
    }
    k
}
fn text(k: &mut Vec<u8>, s: &str) {
    for &byte in s.as_bytes() {
        k.push(byte);
        if byte == 0 {
            k.push(255)
        }
    }
}
fn value(root: u64, v: &Value) -> Vec<u8> {
    let mut k = tree(root);
    match v {
        Value::Null => k.push(0),
        Value::Bool(b) => k.push(1 + u8::from(*b)),
        Value::Int(i) => {
            k.push(3);
            k.extend(((*i as u64) ^ (1 << 63)).to_be_bytes());
        }
        Value::Real(x) => {
            k.push(4);
            let bits = if x.0 == 0.0 { 0 } else { x.0.to_bits() };
            let ord = if bits >> 63 == 0 {
                bits ^ (1 << 63)
            } else {
                !bits
            };
            k.extend(ord.to_be_bytes())
        }
        Value::Text(s) => {
            k.push(5);
            text(&mut k, s);
            k.extend([0, 0]);
        }
    }
    k
}
pub(super) fn posting(root: u64, v: &Value, id: u64) -> Vec<u8> {
    let mut k = value(root, v);
    k.extend(id.to_be_bytes());
    k
}

impl Bounds {
    pub(super) fn prefix(lo: Vec<u8>) -> Self {
        let hi = after(lo.clone());
        Self(lo, hi)
    }
    pub(super) fn rows(root: u64) -> Self {
        Self::prefix(tree(root))
    }
    pub(super) fn equal(root: u64, v: &Value) -> Self {
        Self::prefix(value(root, v))
    }
    fn new(root: u64, lo: &Bound<Value>, hi: &Bound<Value>) -> Self {
        use Bound::*;
        let low = match lo {
            Included(v) => value(root, v),
            Excluded(v) => after(value(root, v)),
            Unbounded => tree(root),
        };
        let high = match hi {
            Included(v) => after(value(root, v)),
            Excluded(v) => value(root, v),
            Unbounded => after(tree(root)),
        };
        Self(low, high)
    }
}
pub(super) fn row_id(k: &[u8]) -> Db<u64> {
    if k.len() < 17 {
        return Err("Truncated row pointer.".into());
    }
    Ok(u64::from_be_bytes(k[k.len() - 8..].try_into().unwrap()))
}
pub(super) fn encode(row: &Row, out: &mut Vec<u8>) -> Db<()> {
    out.clear();
    for cell in row {
        if *cell == Value::Null {
            out.push(0);
            continue;
        }
        out.push(1);
        match cell {
            Value::Null => unreachable!(),
            Value::Int(n) => out.extend(n.to_le_bytes()),
            Value::Real(n) => out.extend(n.0.to_le_bytes()),
            Value::Bool(b) => out.push(u8::from(*b)),
            Value::Text(s) => {
                out.extend(u32::try_from(s.len()).map_err(err)?.to_le_bytes());
                out.extend(s.as_bytes())
            }
        }
    }
    Ok(())
}
pub(super) fn decode(bytes: &[u8], r: &Relation) -> Db<Row> {
    let mut row = Vec::with_capacity(r.columns.len());
    decode_into(bytes, r, &[], &mut row)?;
    Ok(row)
}
// An empty mask means every field. Keep original column positions so bound
// expressions need no rewriting. Skipped text is still validated as UTF-8.
fn decode_into(mut bytes: &[u8], r: &Relation, mask: &[bool], row: &mut Row) -> Db<()> {
    const BAD: &str = "Damaged Paged row.";
    row.clear();
    for (i, col) in r.columns.iter().enumerate() {
        let v = match bytes.split_off_first().ok_or(BAD)? {
            0 if col.nullable => Value::Null,
            1 => match col.ty {
                DataType::Int => Value::Int(i64::from_le_bytes(
                    bytes.split_off(..8).ok_or(BAD)?.try_into().unwrap(),
                )),
                DataType::Real => {
                    let n =
                        f64::from_le_bytes(bytes.split_off(..8).ok_or(BAD)?.try_into().unwrap());
                    if !n.is_finite() {
                        return Err(BAD.into());
                    }
                    Value::Real(n.into())
                }
                DataType::Bool => Value::Bool(match bytes.split_off_first().ok_or(BAD)? {
                    0 => false,
                    1 => true,
                    _ => return Err(BAD.into()),
                }),
                DataType::Text => {
                    let n =
                        u32::from_le_bytes(bytes.split_off(..4).ok_or(BAD)?.try_into().unwrap());
                    let text = std::str::from_utf8(bytes.split_off(..n as usize).ok_or(BAD)?)
                        .map_err(err)?;
                    if mask.is_empty() || mask[i] {
                        Value::Text(text.into())
                    } else {
                        Value::Null
                    }
                }
            },
            _ => return Err(BAD.into()),
        };
        row.push(v)
    }
    if !bytes.is_empty() {
        return Err(BAD.into());
    }
    Ok(())
}

impl Tx<'_> {
    pub(crate) fn visit_masked(
        &self,
        name: &str,
        mask: &[bool],
        mut emit: impl FnMut(u64, &Row) -> Db<bool>,
    ) -> Db<()> {
        let t = self.relation(name)?;
        if mask.len() != t.columns.len() {
            return Err("Invalid column mask.".into());
        }
        let mut row = Vec::with_capacity(t.columns.len());
        for entry in self.data.range(&Bounds::rows(t.root))? {
            let (k, v) = entry.map_err(err)?;
            decode_into(v.value(), t, mask, &mut row)?;
            if !emit(row_id(k.value())?, &row)? {
                break;
            }
        }
        Ok(())
    }
    pub(crate) fn row_by_id(&self, name: &str, id: u64) -> Db<Row> {
        self.fetch(self.relation(name)?, id)
    }
    /// Validate the complete posting set in the same snapshot as the rows.
    /// Every (value, id) key is canonical, and a tree cannot contain the same
    /// key twice. Equal cardinality then rules out missing rows as well.
    pub(crate) fn verify_index(
        &self,
        name: &str,
        column: usize,
        index_name: Option<&str>,
    ) -> Db<()> {
        let t = self.relation(name)?;
        let index = t
            .indexes
            .iter()
            .find(|i| i.name.as_deref() == index_name && i.col == column)
            .ok_or("Missing or mismatched index definition.")?;
        let mut count = 0;
        let mut previous = Vec::new();
        for item in self.data.range(&Bounds::rows(index.root))? {
            let (k, v) = item.map_err(err)?;
            let id = row_id(k.value())?;
            let row = self.fetch(t, id)?;
            let value = row.get(column).ok_or("Invalid column in disk index.")?;
            if !v.value().is_empty() || k.value() != posting(index.root, value, id) {
                return Err(format!("Index verification failed on '{name}'."));
            }
            if index.unique && *value != Value::Null {
                let prefix = &k.value()[..k.value().len() - 8];
                if previous == prefix {
                    return Err(format!("Duplicate unique key on '{name}'."));
                }
                previous.clear();
                previous.extend_from_slice(prefix);
            }
            count += 1;
        }
        if count != t.count {
            return Err(format!("Index row count mismatch on '{name}'."));
        }
        Ok(())
    }
    pub(crate) fn bounds(
        &self,
        name: &str,
        col: usize,
        lo: &Bound<Value>,
        hi: &Bound<Value>,
    ) -> Db<Bounds> {
        Ok(Bounds::new(self.relation(name)?.index(col)?.root, lo, hi))
    }
    pub(crate) fn get(&self, name: &str, key: &Value) -> Db<Option<Row>> {
        let t = self.relation(name)?;
        let b = Bounds::equal(t.primary()?.root, key);
        self.data
            .range(&b)?
            .next()
            .transpose()
            .map_err(err)?
            .map(|(k, _)| self.fetch(t, row_id(k.value())?))
            .transpose()
    }
    pub(crate) fn prefix(
        &self,
        name: &str,
        prefix: &str,
        mut visitor: impl FnMut(&Row) -> Db<bool>,
    ) -> Db<()> {
        let t = self.relation(name)?;
        let mut start = tree(t.primary()?.root);
        start.push(5);
        text(&mut start, prefix);
        self.visit(name, Some(&Bounds::prefix(start)), false, |_, row| {
            visitor(row)
        })
        .map(|_| ())
    }
    pub(super) fn fetch(&self, t: &Relation, id: u64) -> Db<Row> {
        let row = self
            .data
            .lookup(&row_key(t.root, id))?
            .ok_or("Dangling index entry.")?;
        decode(row.value(), t)
    }
    pub(crate) fn index_count(&self, b: &Bounds) -> Db<i64> {
        self.data.range(b)?.try_fold(0i64, |n, entry| {
            entry.map_err(err)?;
            Ok(n + 1)
        })
    }

    // Retain insertion order for un-ordered ranges, including IEEE sums.
    // Probe at most 128 KiB of IDs before switching to a sequential scan.
    pub(crate) fn visit_candidates(
        &self,
        name: &str,
        b: &Bounds,
        mut emit: impl FnMut(u64, &Row) -> Db<bool>,
    ) -> Db<bool> {
        let t = self.relation(name)?;
        let budget = (t.count / 8).clamp(64, 16384);
        let mut ids = Vec::new();
        for entry in self.data.range(b)? {
            let (k, _) = entry.map_err(err)?;
            if ids.len() == budget {
                return self.visit(name, None, false, emit);
            }
            ids.push(row_id(k.value())?);
        }
        ids.sort_unstable();
        for id in ids {
            if !emit(id, &self.fetch(t, id)?)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    pub(crate) fn visit(
        &self,
        name: &str,
        span: Option<&Bounds>,
        descending: bool,
        emit: impl FnMut(u64, &Row) -> Db<bool>,
    ) -> Db<bool> {
        self.visit_page(name, span, descending, 0, usize::MAX, emit)
    }

    /// Push a page down only when each cursor entry contributes one result
    /// in this order. A false return means the visitor or LIMIT stopped us.
    pub(crate) fn visit_page(
        &self,
        name: &str,
        span: Option<&Bounds>,
        descending: bool,
        mut skip: usize,
        mut limit: usize,
        mut emit: impl FnMut(u64, &Row) -> Db<bool>,
    ) -> Db<bool> {
        let t = self.relation(name)?;
        if limit == 0 {
            return Ok(false);
        }
        if skip > 0 && skip >= t.count {
            return Ok(true);
        }
        let mut rows;
        let b = if let Some(bounds) = span {
            bounds
        } else {
            rows = Bounds::rows(t.root);
            // IDs start at zero and are never reused. If every allocated
            // ID is live, the row at this rank is known without a scan.
            if skip > 0 && t.next == t.count as u64 {
                rows.0 = row_key(t.root, skip as u64);
                skip = 0;
            }
            &rows
        };
        if b.0 >= b.1 {
            return Ok(true);
        }
        let mut deliver = |key: &[u8], encoded: Option<&[u8]>| -> Db<bool> {
            let id = row_id(key)?;
            let row = match encoded {
                Some(bytes) => decode(bytes, t)?,
                None => self.fetch(t, id)?,
            };
            limit -= 1;
            Ok(emit(id, &row)? && limit != 0)
        };
        let mut cursor = self.data.range(b)?;
        if descending && span.is_some() {
            // Visit equal keys in insertion order, including NULL, even on a
            // backwards scan. Reseek a duplicate run instead of buffering it.
            let mut cursor = cursor.rev().peekable();
            while let Some(item) = cursor.next() {
                let (k, _) = item.map_err(err)?;
                let k = k.value();
                if k.len() < 17 {
                    return Err("Truncated row pointer.".into());
                }
                let key = &k[..k.len() - 8];
                let same = |c: &mut Peekable<Rev<Cursor<'_>>>| {
                    matches!(c.peek(), Some(Ok((p, _)))
                        if p.value().len() == k.len() && p.value().starts_with(key))
                };
                // A whole skipped run needs no forward seek. When OFFSET
                // cuts a run in two, apply its remaining skip from the
                // *front* of that run to preserve the stable tie order.
                let inside = skip;
                if skip > 0 {
                    skip -= 1;
                    while skip > 0 && same(&mut cursor) {
                        cursor.next();
                        skip -= 1;
                    }
                }
                if same(&mut cursor) {
                    let group = Bounds::prefix(key.to_vec());
                    let mut forward = self.data.range(&group)?;
                    for entry in forward.by_ref().take(inside) {
                        entry.map_err(err)?;
                    }
                    for entry in forward {
                        let (p, _) = entry.map_err(err)?;
                        if !deliver(p.value(), None)? {
                            return Ok(false);
                        }
                    }
                    while same(&mut cursor) {
                        cursor.next();
                    }
                } else if inside == 0 && !deliver(k, None)? {
                    return Ok(false);
                }
            }
        } else {
            // Do not let Iterator::skip discard I/O errors in the prefix.
            for entry in cursor.by_ref().take(skip) {
                entry.map_err(err)?;
            }
            for item in cursor {
                let (k, v) = item.map_err(err)?;
                if !deliver(k.value(), span.is_none().then(|| v.value()))? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
#[test]
fn page_does_not_fetch_or_decode_outside_its_window() -> Db<()> {
    let dir = tempfile::tempdir().map_err(err)?;
    let db = Database::create_paged(dir.path().join("page.oxdb"), 1 << 20)?;
    db.execute(
        "CREATE TABLE t(id INT PRIMARY KEY, label TEXT);
         CREATE INDEX labels ON t(label);
         INSERT INTO t VALUES (1,NULL),(2,NULL),(3,NULL),(4,NULL),(5,NULL);
         DELETE FROM t WHERE id=2",
    )?;
    // Tripwires in an uncommitted test snapshot. A skipped lookup would
    // encounter a dangling posting. A scan past LIMIT would do the same.
    let w = db.disk.as_ref().unwrap().db.begin_write().map_err(err)?;
    {
        let mut tx = Tx::new(Map::Writer(w.open_table(DATA).map_err(err)?))?;
        let root = tx.relation("t")?.root;
        let bounds = tx.bounds("t", 1, &Bound::Unbounded, &Bound::Unbounded)?;
        for id in [0, 4] {
            tx.data.remove(&row_key(root, id))?;
        }
        let page = |tx: &Tx<'_>, span, desc| {
            let mut ids = Vec::new();
            let exhausted = tx.visit_page("t", span, desc, 1, 2, |id, _| {
                ids.push(id);
                Ok(true)
            })?;
            assert!(!exhausted);
            assert_eq!(ids, [2, 3]);
            Ok::<_, String>(())
        };
        page(&tx, Some(&bounds), false)?;
        page(&tx, Some(&bounds), true)?;
        assert!(
            tx.visit("t", Some(&bounds), false, |_, _| Ok(true))
                .is_err()
        );
        // The hole left by DELETE forces the sparse table cursor. Decode
        // would fail on either of the two deliberately invalid payloads.
        for id in [0, 4] {
            tx.data.insert(&row_key(root, id), &[])?;
        }
        page(&tx, None, false)?;
        assert!(tx.visit("t", None, false, |_, _| Ok(true)).is_err());
    }
    w.abort().map_err(err)
}
