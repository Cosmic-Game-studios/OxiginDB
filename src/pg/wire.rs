use crate::{Credentials, Role, Server, extended::Extended, sql};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

const STARTUP: usize = 8192;
const MAX_SQL: usize = 128 * 1024;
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
    while let Some(key) = fields.next() {
        let value = fields.next().ok_or_else(protocol)?;
        match key {
            "user" if user.is_none() && !value.is_empty() => user = Some(value),
            "database" if database.is_none() => database = Some(value),
            "user" | "database" | "" => return Err(protocol()),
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

async fn authenticate(socket: &mut TcpStream, credentials: &Credentials) -> Result<Option<Role>> {
    let mut probes = 0;
    let params = loop {
        let mut body = payload(socket, STARTUP - 4).await?;
        if body.len() < 4 {
            return Err(protocol());
        }
        let version = u32::from_be_bytes(body[..4].try_into().unwrap());
        match version {
            SSL | GSS if body.len() == 4 && probes < 2 => {
                probes += 1;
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
    let password = payload(socket, 1024).await?;
    let supplied = password.strip_suffix(&[0]).ok_or_else(protocol)?;
    let role = credentials
        .verify(user, supplied)
        .ok_or_else(|| Error("28P01", "Password authentication failed.".into()))?;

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

async fn session(socket: &mut TcpStream, server: Arc<Server>) -> Result<()> {
    let Some(role) = timeout(
        Duration::from_secs(10),
        authenticate(socket, &server.credentials),
    )
    .await
    .map_err(|_| Error("08001", "Authentication timed out.".into()))??
    else {
        return Ok(());
    };
    let mut skip_until_sync = false;
    let mut extended = Extended::default();
    loop {
        let (kind, mut body) = timeout(Duration::from_secs(120), async {
            let kind = socket.read_u8().await?;
            let body = payload(socket, MAX_SQL + 1).await?;
            Ok::<_, Error>((kind, body))
        })
        .await
        .map_err(|_| Error("08006", "Idle connection closed.".into()))??;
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
        timeout(Duration::from_secs(15), socket.write_all(&out))
            .await
            .map_err(|_| Error("08006", "Write timeout.".into()))??;
    }
}

pub async fn serve(mut socket: TcpStream, server: Arc<Server>) {
    let _ = socket.set_nodelay(true);
    if let Err(error) = session(&mut socket, server).await
        && error.0 != "08006"
    {
        let _ = timeout(Duration::from_secs(2), socket.write_all(&error.bytes(true))).await;
    }
}
