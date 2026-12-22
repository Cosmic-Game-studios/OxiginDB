//! Derived read accelerators. Nothing stored here participates in durability.
//! Values are pinned only by the owning table and active readers. Contention
//! or insufficient space selects the ordinary execution path.
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

const TOTAL: usize = 128 * 1024 * 1024;
static USED: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct Reservation(usize);

impl Reservation {
    pub fn new(bytes: usize) -> Option<Self> {
        if bytes > TOTAL / 2 {
            return None;
        }
        #[allow(deprecated)] // MSRV predates AtomicUsize::try_update.
        USED.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            n.checked_add(bytes).filter(|n| *n <= TOTAL)
        })
        .ok()?;
        Some(Self(bytes))
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        USED.fetch_sub(self.0, Ordering::Relaxed);
    }
}

pub(crate) struct Cache<K, V>(Mutex<VecDeque<(K, Arc<V>)>>);
impl<K, V> Default for Cache<K, V> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}
impl<K, V> PartialEq for Cache<K, V> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl<K, V> std::fmt::Debug for Cache<K, V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cache")
    }
}
impl<K: Eq, V> Cache<K, V> {
    pub fn invalidate(&mut self, keys: &[K]) {
        self.0
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(k, _)| !keys.contains(k));
    }
    pub fn clear(&mut self) {
        self.0.get_mut().unwrap_or_else(|e| e.into_inner()).clear();
    }
    pub fn obtain<E>(
        &self,
        key: K,
        build: impl FnOnce() -> Result<Option<V>, E>,
    ) -> Result<Option<Arc<V>>, E> {
        let Ok(mut entries) = self.0.try_lock() else {
            return Ok(None);
        };
        if let Some(i) = entries.iter().position(|(k, _)| *k == key) {
            let hit = entries.remove(i).unwrap();
            let shared = hit.1.clone();
            entries.push_front(hit);
            return Ok(Some(shared));
        }
        if entries.len() >= 4 {
            entries.pop_back();
        }
        let Some(value) = build()? else {
            return Ok(None);
        };
        let shared = Arc::new(value);
        entries.push_front((key, shared.clone()));
        Ok(Some(shared))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_nonblocking() {
        let mut c = Cache::default();
        for n in 0..7 {
            let value = c.obtain(n, || Ok::<_, ()>(Some(n))).unwrap().unwrap();
            assert_eq!(n, *value);
        }
        assert_eq!(c.0.lock().unwrap().len(), 4);
        assert!(c.obtain::<()>(6, || panic!()).unwrap().is_some());
        let guard = c.0.lock().unwrap();
        assert!(c.obtain::<()>(6, || panic!()).unwrap().is_none());
        drop(guard);
        c.clear();
        assert!(c.0.lock().unwrap().is_empty());
        assert!(Reservation::new(TOTAL).is_none());
    }
}
