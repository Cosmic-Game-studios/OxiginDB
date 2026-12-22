use crate::{Credentials, Role, Server, extended::Extended, sql};
use std::{collections::HashSet, io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, timeout, timeout_at},
};

const STARTUP: usize = 8192;
const MAX_SQL: usize = 128 * 1024;
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(120);
const SESSION_TIME: Duration = Duration::from_secs(3600);
const SESSION_MESSAGES: usize = 100_000;
const SESSION_BYTES: usize = 256 * 1024 * 1024;
const V3: u32 = 196608;
const SSL: u32 = 80877103;
const GSS: u32 = 80877104;
const CANCEL: u32 = 80877102;
const READY: &[u8] = b"Z\0\0\0\x05I";

#[derive(Debug)]
pub struct Error(pub &'static str, pub String);
pub type Result<T> = std::result::Result<T, Error>;

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Error("08006", "Connection lost.".into())
    }
}

pub fn protocol() -> Error {
    Error("08P01", "Malformed or oversized protocol message.".into())
}

pub fn frame(out: &mut Vec<u8>, kind: u8, payload: &[u8]) {
    out.push(kind);
    out.extend_from_slice(&((payload.len() + 4) as u32).to_be_bytes());
    out.extend_from_slice(payload);
}

impl Error {
    fn bytes(&self, fatal: bool) -> Vec<u8> {
        let severity = if fatal { "FATAL" } else { "ERROR" };
        let text: String = self
            .1
            .chars()
            .take(2048)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let body = format!("S{severity}\0V{severity}\0C{}\0M{text}\0\0", self.0);
        let mut out = Vec::new();
        frame(&mut out, b'E', body.as_bytes());
        out
    }
}

async fn payload(socket: &mut TcpStream, max: usize) -> Result<Vec<u8>> {
    let len = socket.read_u32().await? as usize;
    let n = len
        .checked_sub(4)
        .filter(|n| *n <= max)
        .ok_or_else(protocol)?;
    let mut body = vec![0; n];
    socket.read_exact(&mut body).await?;
    Ok(body)
}

fn startup(parameters: &[u8]) -> Result<&str> {
    let text = std::str::from_utf8(parameters).map_err(|_| protocol())?;
    let mut fields = text.strip_suffix("\0\0").ok_or_else(protocol)?.split('\0');
    let mut user = None;
    let mut database = None;
    let mut keys = HashSet::new();
    while let Some(key) = fields.next() {
        if key.is_empty() || !keys.insert(key) {
            return Err(protocol());
        }
        let value = fields.next().ok_or_else(protocol)?;
        match key {
            "user" if !value.is_empty() => user = Some(value),
            "database" => database = Some(value),
            "user" => return Err(protocol()),
            "client_encoding"
                if value.eq_ignore_ascii_case("UTF8") || value.eq_ignore_ascii_case("UTF-8") => {}
            "client_encoding" => return Err(Error("22023", "Only UTF8 is supported.".into())),
            // These common client preferences have no effect on native SQL types.
            "application_name" | "DateStyle" | "TimeZone" | "extra_float_digits" => {}
            "options" if value.is_empty() => {}
            _ => {
                return Err(Error(
                    "0A000",
                    "Unsupported startup parameter. Use a basic UTF8 connection.".into(),
                ));
            }
        }
    }
    if database != Some("oxigindb") {
        return Err(Error("3D000", "Connect to database oxigindb.".into()));
    }
    user.ok_or_else(protocol)
}

fn auth_timeout() -> Error {
    Error("08001", "Authentication timed out.".into())
}

async fn authenticate(
    socket: &mut TcpStream,
    credentials: &Credentials,
    deadline: Instant,
) -> Result<Option<Role>> {
    if Instant::now() >= deadline {
        return Err(auth_timeout());
    }
    let mut ssl_seen = false;
    let mut gss_seen = false;
    let params = loop {
        let mut body = payload(socket, STARTUP - 4).await?;
        if body.len() < 4 {
            return Err(protocol());
        }
        let version = u32::from_be_bytes(body[..4].try_into().unwrap());
        match version {
            SSL | GSS if body.len() == 4 => {
                let seen = if version == SSL {
                    &mut ssl_seen
                } else {
                    &mut gss_seen
                };
                if std::mem::replace(seen, true) {
                    return Err(protocol());
                }
                socket.write_all(b"N").await?;
            }
            CANCEL => return Ok(None),
            V3 => break body.split_off(4),
            _ => return Err(Error("0A000", "Use PostgreSQL wire protocol 3.0.".into())),
        }
    };
    let user = startup(&params)?;
    socket.write_all(b"R\0\0\0\x08\0\0\0\x03").await?;
    if socket.read_u8().await? != b'p' {
        return Err(protocol());
    }
    let password = payload(socket, 65).await?;
    let supplied = password.strip_suffix(&[0]).ok_or_else(protocol)?;
    if supplied.contains(&0) {
        return Err(protocol());
    }
    let role = credentials
        .verify(user, supplied)
        .ok_or_else(|| Error("28P01", "Password authentication failed.".into()))?;
    // A buffered future can finish on the first poll even at timeout.
    if Instant::now() >= deadline {
        return Err(auth_timeout());
    }

    let mut reply = Vec::new();
    frame(&mut reply, b'R', &0u32.to_be_bytes());
    for (key, value) in [
        (
            "server_version",
            concat!("OxiginDB ", env!("CARGO_PKG_VERSION")),
        ),
        ("server_encoding", "UTF8"),
        ("client_encoding", "UTF8"),
        ("standard_conforming_strings", "on"),
        ("session_authorization", user),
        (
            "default_transaction_read_only",
            if role == Role::Viewer { "on" } else { "off" },
        ),
    ] {
        frame(&mut reply, b'S', format!("{key}\0{value}\0").as_bytes());
    }
    // No BackendKeyData: the engine cannot cancel an in-flight query.
    reply.extend_from_slice(READY);
    socket.write_all(&reply).await?;
    Ok(Some(role))
}

async fn query(
    server: Arc<Server>,
    role: Role,
    kind: u8,
    body: Vec<u8>,
    state: &mut Extended,
) -> Result<Vec<u8>> {
    // Bind, Describe and Close only touch bounded connection-local data.
    // In particular Close must still work when all SQL workers are busy.
    if matches!(kind, b'B' | b'D' | b'C') {
        return state.handle(&server.db, role, kind, &body);
    }
    // Hold the permit on the blocking worker, even if the socket disconnects.
    let permit = server.queries.clone().try_acquire_owned().map_err(|_| {
        Error(
            "53300",
            "All SQL workers are busy. Try again shortly.".into(),
        )
    })?;
    let mut session = std::mem::take(state);
    let result = tokio::task::spawn_blocking(move || {
        let _slot = permit;
        let response = if kind == b'Q' {
            sql::execute(&server.db, role, &body)
        } else {
            session.handle(&server.db, role, kind, &body)
        };
        (session, response)
    })
    .await;
    let (session, response) = result.map_err(|_| {
        Error(
            "XX000",
            "Query interrupted. Verify changes before retrying.".into(),
        )
    })?;
    *state = session;
    response
}

// Count all post-login messages, including flushes and frames ignored while
// recovering to Sync. Reserve enough space for one complete reply *before*
// dispatch so the byte limit cannot suppress confirmation of a committed write.
struct Budget {
    expires: Instant,
    messages: usize,
    bytes: usize,
}

impl Budget {
    fn new(accepted: Instant) -> Self {
        Self {
            expires: accepted + SESSION_TIME,
            messages: SESSION_MESSAGES,
            bytes: SESSION_BYTES,
        }
    }

    fn exhausted() -> Error {
        Error(
            "54000",
            "Session limit reached. Reconnect before sending another command.".into(),
        )
    }

    fn charge(&mut self, payload: usize) -> Result<()> {
        if self.messages == 0
            || Instant::now() >= self.expires
            || self.bytes < payload + 5 + sql::MAX_BYTES
        {
            return Err(Self::exhausted());
        }
        self.messages -= 1;
        self.bytes -= payload + 5;
        Ok(())
    }

    async fn read(&mut self, socket: &mut TcpStream) -> Result<(u8, Vec<u8>)> {
        if self.messages == 0 || self.bytes < 5 + sql::MAX_BYTES {
            return Err(Self::exhausted());
        }
        let deadline = self.expires.min(Instant::now() + READ_TIMEOUT);
        let (kind, body) = timeout_at(deadline, async {
            let kind = socket.read_u8().await?;
            // Validate the frame header before allocating a body or waiting for it.
            let max = match kind {
                b'X' | b'S' | b'H' => 0,
                b'D' | b'C' => 130, // object byte and a terminated name
                b'E' => 133,        // terminated name and a four-byte fetch count
                b'P' | b'B' | b'Q' => MAX_SQL + 1,
                _ => return Err(protocol()),
            };
            Ok((kind, payload(socket, max).await?))
        })
        .await
        .map_err(|_| {
            if Instant::now() >= self.expires {
                Self::exhausted()
            } else {
                Error("08006", "Idle connection closed.".into())
            }
        })??;
        self.charge(body.len())?;
        Ok((kind, body))
    }
}

async fn session(socket: &mut TcpStream, server: Arc<Server>, accepted: Instant) -> Result<()> {
    let deadline = accepted + AUTH_TIMEOUT;
    let Some(role) = timeout_at(
        deadline,
        authenticate(socket, &server.credentials, deadline),
    )
    .await
    .map_err(|_| auth_timeout())??
    else {
        return Ok(());
    };
    let mut skip_until_sync = false;
    let mut extended = Extended::default();
    let mut budget = Budget::new(accepted);
    loop {
        let (kind, mut body) = budget.read(socket).await?;
        let mut out = match kind {
            b'X' if body.is_empty() => return Ok(()),
            b'S' if body.is_empty() => {
                skip_until_sync = false;
                extended.sync();
                Vec::new()
            }
            _ if skip_until_sync => continue,
            b'H' if body.is_empty() => continue,
            b'Q' => {
                if body.pop() != Some(0) || body.contains(&0) {
                    return Err(protocol());
                }
                extended.simple();
                query(server.clone(), role, kind, body, &mut extended)
                    .await
                    .unwrap_or_else(|err| err.bytes(false))
            }
            b'P' | b'B' | b'E' | b'D' | b'C' => {
                query(server.clone(), role, kind, body, &mut extended)
                    .await
                    .unwrap_or_else(|err| {
                        // A failed extended exchange discards all messages up to Sync.
                        skip_until_sync = true;
                        err.bytes(false)
                    })
            }
            _ => return Err(protocol()),
        };
        if matches!(kind, b'Q' | b'S') {
            out.extend_from_slice(READY);
        }
        budget.bytes = budget
            .bytes
            .checked_sub(out.len())
            .ok_or_else(Budget::exhausted)?;
        timeout(Duration::from_secs(15), socket.write_all(&out))
            .await
            .map_err(|_| Error("08006", "Write timeout.".into()))??;
    }
}

pub async fn serve(mut socket: TcpStream, server: Arc<Server>, accepted: Instant) {
    if !socket.peer_addr().is_ok_and(|peer| peer.ip().is_loopback()) {
        return;
    }
    let _ = socket.set_nodelay(true);
    if let Err(error) = session(&mut socket, server, accepted).await
        && error.0 != "08006"
    {
        let _ = timeout(Duration::from_secs(2), socket.write_all(&error.bytes(true))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_caps_are_cumulative_and_reserve_the_whole_reply() {
        let mut budget = Budget::new(Instant::now());
        budget.bytes = sql::MAX_BYTES + 5 + 13;
        assert_eq!(budget.charge(14).unwrap_err().0, "54000");
        budget.charge(13).unwrap();
        assert_eq!(budget.bytes, sql::MAX_BYTES);
        assert_eq!(budget.charge(0).unwrap_err().0, "54000");
        let mut budget = Budget::new(Instant::now());
        budget.messages = 1;
        budget.charge(0).unwrap();
        assert_eq!(budget.charge(0).unwrap_err().0, "54000");
        let mut budget = Budget::new(Instant::now());
        budget.expires = Instant::now();
        assert_eq!(budget.charge(0).unwrap_err().0, "54000");
    }

    #[tokio::test]
    async fn expired_authentication_cannot_be_extended_by_buffered_input() {
        let listener = crate::TcpListener::bind((crate::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, _) = listener.accept().await.unwrap();
        let credentials = Credentials::new(crate::generate_password().unwrap(), None).unwrap();
        let mut frames = Vec::new();
        frame(
            &mut frames,
            0,
            b"\0\x03\0\0user\0viewer\0database\0oxigindb\0\0",
        );
        frame(
            &mut frames,
            b'p',
            format!("{}\0", credentials.viewer).as_bytes(),
        );
        client.write_all(&frames[1..]).await.unwrap();
        assert_eq!(
            authenticate(&mut socket, &credentials, Instant::now())
                .await
                .unwrap_err()
                .0,
            "08001"
        );
    }
}
