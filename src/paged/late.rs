//! Late materialization for bounded, unindexed ORDER BY. Keep only the
//! requested sort keys and a stable physical row ID until the last page.
use super::*;

fn mentions(p: &Predicate<'_>, mask: &mut [bool]) {
    let mark = |term: &Term<'_>, mask: &mut [bool]| {
        if let Term::Col(i) = term {
            mask[*i] = true
        }
    };
    match p {
        Predicate::Compare(a, _, b) => {
            mark(a, mask);
            mark(b, mask);
        }
        Predicate::IsNull(a, _) => mark(a, mask),
        Predicate::And(a, b) | Predicate::Or(a, b) => {
            mentions(a, mask);
            mentions(b, mask);
        }
        Predicate::Not(p) => mentions(p, mask),
    }
}

// This is used only on a single-table scan. A hidden ORDER BY expression
// can refer to an unprojected column, and GROUP BY can contain hidden keys.
pub(super) fn mask(scan: &Scan<'_>, out: &Output, late: bool) -> Vec<bool> {
    let mut mask = vec![false; scan.table.columns.len()];
    if let Some(p) = &scan.predicate {
        mentions(p, &mut mask)
    }
    if late {
        for &(i, _) in &out.order {
            mask[out.fields[i].col.unwrap()] = true
        }
    } else {
        for i in out
            .fields
            .iter()
            .filter_map(|f| f.col)
            .chain(out.groups.iter().copied())
        {
            mask[i] = true
        }
    }
    mask
}

struct Candidate<'a> {
    order: &'a [(usize, bool)],
    keys: Row,
    id: u64,
}

fn cmp(order: &[(usize, bool)], mut compare: impl FnMut(usize) -> Ordering) -> Ordering {
    for (pos, &(_, desc)) in order.iter().enumerate() {
        let ord = compare(pos);
        if !ord.is_eq() {
            return if desc { ord.reverse() } else { ord };
        }
    }
    Ordering::Equal
}

impl Ord for Candidate<'_> {
    fn cmp(&self, b: &Self) -> Ordering {
        cmp(self.order, |k| self.keys[k].cmp(&b.keys[k])).then_with(|| self.id.cmp(&b.id))
    }
}
impl PartialOrd for Candidate<'_> {
    fn partial_cmp(&self, b: &Self) -> Option<Ordering> {
        Some(self.cmp(b))
    }
}
impl PartialEq for Candidate<'_> {
    fn eq(&self, b: &Self) -> bool {
        self.cmp(b).is_eq()
    }
}
impl Eq for Candidate<'_> {}

pub(super) fn top(
    tx: &Tx<'_>,
    name: &str,
    scan: &Scan<'_>,
    out: &Output,
    q: &Select,
) -> Db<Vec<Row>> {
    let k = q.offset.saturating_add(q.limit.unwrap());
    if q.offset >= tx.count(name)? {
        return Ok(vec![]);
    }
    let columns = out
        .order
        .iter()
        .map(|(i, _)| out.fields[*i].col.unwrap())
        .collect::<Vec<_>>();
    let mut best: BinaryHeap<Candidate<'_>> = BinaryHeap::new();
    let mut used = 0;
    tx.visit_masked(name, &mask(scan, out, true), |id, row| {
        if !scan.accepts(Record(row, &[])) {
            return Ok(true);
        }
        if best.len() == k {
            let worst = best.peek().unwrap();
            // The input is in ascending physical ID order. A later tie
            // cannot displace an earlier one.
            if !cmp(&out.order, |j| row[columns[j]].cmp(&worst.keys[j])).is_lt() {
                return Ok(true);
            }
            let removed = best.pop().unwrap();
            used -= 64
                + columns.len() * size_of::<Value>()
                + removed.keys.iter().map(extra).sum::<usize>();
        }
        charge(&mut used, 64 + columns.len() * size_of::<Value>())?;
        for &i in &columns {
            charge(&mut used, extra(&row[i]))?;
        }
        let keys = columns.iter().map(|&i| row[i].clone()).collect::<Row>();
        best.push(Candidate {
            order: &out.order,
            keys,
            id,
        });
        Ok(true)
    })?;
    if best.len() <= q.offset {
        return Ok(vec![]);
    }
    let mut winners = best.into_vec();
    if q.offset > 0 {
        winners.select_nth_unstable(q.offset);
    }
    let page = &mut winners[q.offset..];
    page.sort_unstable();
    let ids = page.iter().map(|c| c.id).collect::<Vec<_>>();
    drop(winners);
    let mut result = Vec::with_capacity(ids.len());
    used = ids.capacity() * size_of::<u64>();
    for id in ids {
        let row = tx.row_by_id(name, id)?;
        charge(&mut used, 64 + out.names.len() * size_of::<Value>())?;
        for f in &out.fields[..out.names.len()] {
            charge(&mut used, extra(&row[f.col.unwrap()]))?;
        }
        result.push(out.project(Record(&row, &[])));
    }
    Ok(result)
}
