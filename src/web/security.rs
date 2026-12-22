//! Local role credentials and browser-session lifecycle. The service is
//! loopback only, so all failed form sign-ins share a small sliding window.
use super::{App, IDLE, Server, Session, matches_secret, secret};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const ABSOLUTE: Duration = Duration::from_secs(8 * 3600);
const WINDOW: Duration = Duration::from_secs(60);
const FAILURES: usize = 5;

#[derive(Default)]
pub struct Attempts(VecDeque<Instant>);

impl Attempts {
    // Check and account under the same lock, including concurrent submissions.
    pub fn check(
        &mut self,
        admin: &str,
        viewer: &str,
        supplied: &str,
        now: Instant,
    ) -> Result<Option<bool>, u64> {
        while self
            .0
            .front()
            .is_some_and(|at| now.duration_since(*at) >= WINDOW)
        {
            self.0.pop_front();
        }
        if self.0.len() >= FAILURES {
            let wait = (self.0[0] + WINDOW).duration_since(now);
            return Err(wait.as_secs() + u64::from(wait.subsec_nanos() != 0));
        }
        let write = matches_secret(admin, supplied);
        let read = matches_secret(viewer, supplied);
        if write || read {
            Ok(Some(write))
        } else {
            self.0.push_back(now);
            Ok(None)
        }
    }
}

pub struct Tokens {
    pub admin: String,
    pub viewer: String,
}

impl Tokens {
    pub fn new(admin: Option<String>, viewer: Option<String>) -> Result<Self, String> {
        let role = |s: Option<String>| match s {
            None => secret(),
            Some(value) if value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit()) => {
                Ok(value)
            }
            Some(_) => Err(
                "Browser tokens must contain 64 hexadecimal characters. Use --generate-key.".into(),
            ),
        };
        let admin = role(admin)?;
        let viewer = role(viewer)?;
        if matches_secret(&admin, &viewer) {
            return Err("Use different Admin and Viewer tokens.".into());
        }
        Ok(Self { admin, viewer })
    }

    pub fn load(hidden: bool) -> Result<Self, String> {
        let read = |key| {
            if hidden {
                std::env::var_os(key)
                    .map(|s| s.into_string().map_err(|_| format!("Invalid {key}.")))
                    .transpose()
            } else {
                Ok(None)
            }
        };
        Self::new(read("OXIGIN_ADMIN_TOKEN")?, read("OXIGIN_VIEWER_TOKEN")?)
    }
}

impl Server {
    /// A request may have waited for its body or another tab. Recheck under
    /// the session lock before processing it and only then extend idle time.
    pub fn touch(&self, current: &Arc<Session>) -> Option<usize> {
        let mut sessions = self.sessions.lock().ok()?;
        let now = Instant::now();
        sessions.retain(|_, (expiry, s)| *expiry > now && s.deadline > now);
        let (expiry, _) = sessions
            .values_mut()
            .find(|(_, s)| Arc::ptr_eq(s, current))?;
        *expiry = (now + IDLE).min(current.deadline);
        Some(sessions.len())
    }

    pub fn cleanup(app: &App) {
        let weak = Arc::downgrade(app);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(WINDOW).await;
                let Some(server) = weak.upgrade() else { return };
                // Releasing the last database handle can involve file I/O.
                let _ = tokio::task::spawn_blocking(move || {
                    server.keys.prune();
                    if let Ok(mut sessions) = server.sessions.lock() {
                        let now = Instant::now();
                        sessions.retain(|_, (expiry, s)| *expiry > now && s.deadline > now);
                    }
                })
                .await;
            }
        });
    }
}
