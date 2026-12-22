//! Decode a single endpoint of a non-null posting range. The row ID suffix
//! breaks ties in insertion order. See keys.rs for the forward encoding.
use super::*;

const BAD: &str = "Invalid Paged index endpoint.";

fn text(encoded: &[u8], reserve: impl FnOnce(usize) -> Db<()>) -> Db<String> {
    let bytes = encoded.strip_suffix(&[0, 0]).ok_or(BAD)?;
    if !bytes.contains(&0) {
        reserve(bytes.len())?;
        return Ok(std::str::from_utf8(bytes).map_err(|_| BAD)?.to_owned());
    }
    // Each escaped NUL adds exactly one extra byte. Charge the decoded
    // length before allocating, including for repeated projections.
    let len = bytes.len() - bytes.iter().filter(|&&b| b == 0).count();
    reserve(len)?;
    let mut decoded = Vec::with_capacity(len);
    let mut input = bytes.iter().copied();
    while let Some(b) = input.next() {
        if b == 0 && input.next() != Some(255) {
            return Err(BAD.into());
        }
        decoded.push(b);
    }
    String::from_utf8(decoded).map_err(|_| BAD.into())
}

impl Tx<'_> {
    pub(crate) fn edge(
        &self,
        name: &str,
        col: usize,
        bounds: &Bounds,
        high: bool,
        reserve: impl FnOnce(usize) -> Db<()>,
    ) -> Db<Value> {
        if bounds.0 >= bounds.1 {
            return Ok(Value::Null);
        }
        let mut range = self.data.range(bounds)?;
        let entry = if high {
            range.next_back()
        } else {
            range.next()
        };
        let Some((key, payload)) = entry.transpose().map_err(err)? else {
            return Ok(Value::Null);
        };
        let t = self.relation(name)?;
        let key = key.value();
        if key.len() < 18 || !payload.value().is_empty() {
            return Err(BAD.into());
        }
        // Nine-byte tree prefix, type tag and encoded value, eight-byte row ID.
        let data = &key[9..key.len() - 8];
        let number = |bytes: &[u8]| -> Db<u64> {
            Ok(u64::from_be_bytes(bytes.try_into().map_err(|_| BAD)?))
        };
        const SIGN: u64 = 1 << 63;
        match (t.columns.get(col).ok_or(BAD)?.ty, data) {
            (DataType::Bool, [b @ 1..=2]) => Ok(Value::Bool(*b == 2)),
            (DataType::Int, [3, bytes @ ..]) => Ok(Value::Int((number(bytes)? ^ SIGN) as i64)),
            (DataType::Text, [5, bytes @ ..]) => text(bytes, reserve).map(Value::Text),
            (DataType::Real, [4, bytes @ ..]) => {
                let bits = number(bytes)?;
                let n = f64::from_bits(if bits & SIGN == 0 { !bits } else { bits ^ SIGN });
                if !n.is_finite() {
                    return Err(BAD.into());
                }
                if n != 0.0 {
                    return Ok(Value::Real(n.into()));
                }
                // Posting keys collapse -0.0 and +0.0. Both MIN and MAX must
                // retain the first matching physical value, even on a tie.
                let zero = Bounds::prefix(key[..key.len() - 8].to_vec());
                let (first, _) = self
                    .data
                    .range(&zero)?
                    .next()
                    .transpose()
                    .map_err(err)?
                    .ok_or(BAD)?;
                let id = row_id(first.value())?;
                match self.fetch(t, id)?.get(col) {
                    Some(Value::Real(x)) if x.0 == 0.0 => Ok(Value::Real(*x)),
                    _ => Err(BAD.into()),
                }
            }
            _ => Err(BAD.into()),
        }
    }
}
