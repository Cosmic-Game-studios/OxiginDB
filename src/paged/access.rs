//! Choose a necessary span for the left side only. A candidate is never
//! obtained by descending into OR or NOT. All residuals remain bound.
use super::*;
use crate::paged::Bounds;
use ordered::Span;

const CANDIDATES: usize = 8;
const SAMPLE: usize = 64;

pub(super) struct Access {
    pub bounds: Bounds,
    pub column: usize,
    pub descending: Option<bool>,
    pub exact: bool,
    pub point: bool,
    pub empty: bool,
    pub compared: usize,
}
fn unique(t: &Table, col: usize) -> bool {
    t.primary == Some(col) || t.indexes.values().any(|i| i.col == col && i.unique)
}

fn point(span: &Span) -> bool {
    matches!((&span.lo,&span.hi),(Bound::Included(a),Bound::Included(b)) if a==b)
        || matches!(&span.hi, Bound::Included(Value::Null))
}

fn candidate(p: &Predicate<'_>, t: &Table, cols: &mut Vec<usize>) -> Option<usize> {
    if let Predicate::And(a, b) = p {
        return candidate(a, t, cols).or_else(|| candidate(b, t, cols));
    }
    let i = ordered::indexed_column(p, t)?;
    if let Some((_, v)) = p.equality()
        && *v != Value::Null
        && unique(t, i)
    {
        return Some(i);
    }
    if cols.len() < CANDIDATES && !cols.contains(&i) {
        cols.push(i)
    }
    None
}

fn access(
    tx: &Tx<'_>,
    name: &str,
    scan: &Scan<'_>,
    col: usize,
    order: Option<(usize, bool)>,
) -> Db<Option<Access>> {
    let span = Span::new(scan, col);
    let descending = order.filter(|(i, _)| *i == col).map(|p| p.1);
    if !span.bounded() && descending.is_none() {
        return Ok(None);
    }
    Ok(Some(Access {
        bounds: tx.bounds(name, col, &span.lo, &span.hi)?,
        column: col,
        descending,
        exact: span.exact,
        point: point(&span),
        empty: span.empty,
        compared: 0,
    }))
}

pub(super) fn choose(
    tx: &Tx<'_>,
    name: &str,
    scan: &Scan<'_>,
    order: Option<(usize, bool)>,
) -> Db<Option<Access>> {
    let table = scan.table;
    let Some(p) = scan.predicate.as_ref() else {
        return match order {
            Some((i, _)) => access(tx, name, scan, i, order),
            None => Ok(None),
        };
    };
    if !matches!(p, Predicate::And(..)) {
        if let Some(i) = ordered::indexed_column(p, table)
            && let Some(path) = access(tx, name, scan, i, order)?
        {
            return Ok(Some(path));
        }
        return match order {
            Some((i, _)) => access(tx, name, scan, i, order),
            None => Ok(None),
        };
    }
    let mut cols = Vec::new();
    if let Some(i) = candidate(p, table, &mut cols) {
        // A non-null equality on a unique index admits at most one row.
        return access(tx, name, scan, i, order);
    }
    if let Some((i, _)) = order
        && !cols.contains(&i)
        && cols.len() < CANDIDATES
    {
        cols.push(i)
    }
    let mut best = None;
    let mut score = (usize::MAX, true, true, usize::MAX);
    let mut compared = 0;
    for &i in &cols {
        let Some(path) = access(tx, name, scan, i, order)? else {
            continue;
        };
        if cols.len() == 1 || path.empty {
            return Ok(Some(path));
        }
        // Compare exact cardinalities for short spans. Large spans tie at
        // SAMPLE+1. A tie favors a sort-free path, then a point seek.
        let n = tx.sample_count(&path.bounds, SAMPLE + 1)?;
        compared += 1;
        let cost = (n, path.descending.is_none(), !path.point, i);
        if cost < score {
            best = Some(path);
            score = cost;
        }
        if n == 0 {
            break;
        }
    }
    if let Some(b) = &mut best {
        b.compared = compared;
    }
    Ok(best)
}
