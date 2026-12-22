//! One authenticated, newline-delimited JSON request per loopback connection.
use crate::{Database, Output};
use oxigindb::{SqlBatch, Statement};
use serde::{Deserialize, Serialize};
use std::{
    env,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const CLIENTS: usize = 16;
const QUERIES: usize = 4;
const SQL: usize = 128 * 1024;
const STATEMENTS: usize = 128;
const COLUMNS: usize = 512;
const ROWS: usize = 10_000;
const REQUEST: usize = 4 * 1024 * 1024;
const RESPONSE: usize = 16 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
const READ_ONLY: &str = "This token is read-only. No statements were executed.";
const SQL_LIMIT: &str = "Use at most 128 KiB of SQL and 128 statements per request.";
const RESULT_LIMIT: &str = "Result exceeds 10,000 rows or 512 columns. Check for changes before retrying. Use LIMIT and OFFSET.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    token: String,
    sql: String,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Reply {
    Success(Output),
    Failure { error: String },
}

fn address(port: u16) -> SocketAddr {
    (Ipv4Addr::LOCALHOST, port).into()
}

// A socket timeout applies to one system call. Recompute the remaining time
// for every chunk so a partial line cannot keep extending the auth window.
fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|t| !t.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "Transfer timed out."))
}

fn receive(mut stream: &TcpStream, limit: usize, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut buf = [0; 8192];
    while line.len() < limit {
        let count = buf.len().min(limit - line.len());
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        let n = match stream.read(&mut buf[..count]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if let Some(end) = buf[..n].iter().position(|&b| b == b'\n') {
            remaining(deadline)?;
            line.extend_from_slice(&buf[..=end]);
            return Ok(line);
        }
        line.extend_from_slice(&buf[..n]);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "Incomplete or oversized JSON line.",
    ))
}

fn send(mut stream: &TcpStream, mut data: &[u8]) -> io::Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    while !data.is_empty() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        match stream.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

// Bound the serialized buffer before writing even one byte to the connection.
struct Frame {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for Frame {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.limit - self.bytes.len() {
            return Err(io::Error::other("JSON line too long."));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(value: &impl Serialize, limit: usize) -> io::Result<Vec<u8>> {
    let mut f = Frame {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut f, value)?;
    f.write_all(b"\n")?;
    Ok(f.bytes)
}

pub struct Client {
    address: SocketAddr,
    token: String,
}

impl Client {
    pub fn new(port: u16) -> Result<Self, String> {
        let token = env::var("OXIGIN_TOKEN")
            .map_err(|_| "Set OXIGIN_TOKEN to the server session token.")?;
        if token.len() != 64 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("OXIGIN_TOKEN must contain 64 hexadecimal characters.".into());
        }
        Ok(Self {
            address: address(port),
            token,
        })
    }

    pub fn query(&self, sql: &str) -> Result<Output, String> {
        if sql.len() > SQL {
            return Err(SQL_LIMIT.into());
        }
        let data = encode(
            &Request {
                token: self.token.clone(),
                sql: sql.to_owned(),
            },
            REQUEST,
        )
        .map_err(|_| "Request exceeds 4 MiB.")?;
        let stream = TcpStream::connect_timeout(&self.address, TIMEOUT)
            .map_err(|e| format!("Cannot connect to {}. {e}", self.address))?;
        let uncertain = "Unknown transaction status. Check for changes before retrying.";
        send(&stream, &data).map_err(|e| format!("{e} {uncertain}"))?;
        let bytes = receive(&stream, RESPONSE, Instant::now() + Duration::from_secs(60))
            .map_err(|e| format!("{e} {uncertain}"))?;
        match serde_json::from_slice(&bytes)
            .map_err(|_| format!("Invalid response. {uncertain}"))?
        {
            Reply::Success(result) => Ok(result),
            Reply::Failure { error } => Err(error),
        }
    }
}

struct Credentials {
    reader: String,
    writer: Option<String>,
}

impl Credentials {
    fn new(reader: String, writer: Option<String>) -> Result<Self, String> {
        for token in std::iter::once(&reader).chain(&writer) {
            if token.len() != 64
                || !token.bytes().all(|c| c.is_ascii_hexdigit())
                || token[..32].eq_ignore_ascii_case(&token[32..])
            {
                return Err(
                    "Use independently generated 64-hex tokens. Run oxigindb --generate-token."
                        .into(),
                );
            }
        }
        if writer
            .as_ref()
            .is_some_and(|s| s.eq_ignore_ascii_case(&reader))
        {
            return Err("Use separate read and write tokens.".into());
        }
        Ok(Self { reader, writer })
    }

    fn from_env() -> Result<Self, String> {
        let reader = env::var("OXIGIN_TCP_READ_TOKEN").map_err(|_| {
            "Set OXIGIN_TCP_READ_TOKEN before starting the server. Generate it with oxigindb --generate-token."
        })?;
        let writer = env::var_os("OXIGIN_TCP_WRITE_TOKEN")
            .map(|s| {
                s.into_string()
                    .map_err(|_| "Invalid OXIGIN_TCP_WRITE_TOKEN.")
            })
            .transpose()?;
        Self::new(reader, writer)
    }

    fn can_write(&self, supplied: &str) -> Result<bool, String> {
        let supplied = supplied.as_bytes();
        let read = self.reader.as_bytes().ct_eq(supplied);
        let write = self
            .writer
            .as_deref()
            .unwrap_or(&self.reader)
            .as_bytes()
            .ct_eq(supplied);
        if !bool::from(read | write) {
            return Err("Invalid session token.".into());
        }
        Ok(self.writer.is_some() && bool::from(write))
    }
}

struct Server {
    credentials: Credentials,
    db: Database,
    queries: AtomicUsize,
}

struct Permit<'a>(&'a AtomicUsize);
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Server {
    fn handle(&self, stream: &TcpStream, deadline: Instant) -> Result<Output, String> {
        let line = receive(stream, REQUEST, deadline).map_err(|e| format!("Read failed. {e}"))?;
        let req: Request = serde_json::from_slice(&line).map_err(|_| "Invalid request.")?;
        let writer = self.credentials.can_write(&req.token)?;
        remaining(deadline).map_err(|_| "Authentication timed out.")?;
        self.execute(&req.sql, writer)
    }

    fn execute(&self, sql: &str, writer: bool) -> Result<Output, String> {
        if sql.len() > SQL {
            return Err(SQL_LIMIT.into());
        }
        // There are at most CLIENTS callers. Release on every return path,
        // including refusal, parse errors and unwinding.
        let active = self.queries.fetch_add(1, Ordering::Relaxed);
        let _slot = Permit(&self.queries);
        if active >= QUERIES {
            return Err("All SQL workers are busy. Try again shortly.".into());
        }
        let mut batch = SqlBatch::parse(sql)?;
        if batch.statements().len() > STATEMENTS {
            return Err(SQL_LIMIT.into());
        }
        if !writer && !batch.is_read_only() {
            return Err(READ_ONLY.into());
        }
        if batch.statements().iter().any(|s| {
            matches!(s,
                Statement::Select(q) | Statement::Explain(q) if q.fields.len() > COLUMNS
            )
        }) {
            return Err(RESULT_LIMIT.into());
        }
        // A sentinel row distinguishes a complete page from an oversized one.
        // Execute exactly the batch that passed the role and shape checks.
        batch.cap_select_rows(ROWS + 1);
        let result = batch.execute(&self.db)?;
        if result.rows.len() > ROWS || result.columns.len() > COLUMNS {
            return Err(RESULT_LIMIT.into());
        }
        Ok(Output::from(result))
    }
}

fn respond(stream: TcpStream, result: Result<Output, String>) -> io::Result<()> {
    let reply = match result {
        Ok(result) => Reply::Success(result),
        Err(error) => Reply::Failure { error },
    };
    let bytes = encode(&reply, RESPONSE).or_else(|_| encode(&Reply::Failure{
        error: "Response exceeds 16 MiB. Check for changes before retrying. Use LIMIT to reduce the number of rows.".into(),
    }, RESPONSE))?;
    send(&stream, &bytes)
}

pub fn generate_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("Unable to generate a session token. {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn serve(port: u16, open: impl FnOnce() -> Result<Database, String>) -> Result<(), String> {
    let credentials = Credentials::from_env()?;
    let addr = address(port);
    let listener = TcpListener::bind(addr).map_err(|e| format!("Cannot listen on {addr}. {e}"))?;
    let mode = if credentials.writer.is_some() {
        "read and write tokens"
    } else {
        "read-only"
    };
    let server = Arc::new(Server {
        credentials,
        db: open()?,
        queries: AtomicUsize::new(0),
    });
    eprintln!(
        "OxiginDB {}  ·  {addr}  ·  Press Ctrl+C to stop",
        oxigindb::RELEASE
    );
    eprintln!(
        "Local cleartext transport ({mode}). Set OXIGIN_TOKEN in the client before using oxigindb connect --port {port}."
    );
    for socket in listener.incoming() {
        let stream = match socket {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Connection failed. {e}")),
        };
        let deadline = Instant::now() + TIMEOUT;
        if !stream.peer_addr().is_ok_and(|peer| peer.ip().is_loopback()) {
            continue;
        }
        // Only the accept loop adds references, exactly one per live worker.
        if Arc::strong_count(&server) > CLIENTS {
            // Never block the accept loop on a client that is not reading.
            if stream.set_nonblocking(true).is_ok() {
                let _ = (&stream).write_all(b"{\"error\":\"Connection limit reached.\"}\n");
            }
            continue;
        }
        let server = Arc::clone(&server);
        if let Err(e) = thread::Builder::new()
            .name("oxigin-client".into())
            .spawn(move || {
                let result = server.handle(&stream, deadline);
                let _ = respond(stream, result);
            })
        {
            eprintln!("Cannot start a connection worker. {e}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        Server {
            credentials: Credentials::new(
                generate_token().unwrap(),
                Some(generate_token().unwrap()),
            )
            .unwrap(),
            db: Database::memory(),
            queries: AtomicUsize::new(0),
        }
    }

    #[test]
    fn tokens_must_be_distinct_and_writing_is_opt_in() {
        let token = generate_token().unwrap();
        for invalid in [
            String::new(),
            "a".repeat(64),
            "é".repeat(32),
            "z".repeat(64),
        ] {
            assert!(Credentials::new(invalid.clone(), None).is_err());
            assert!(Credentials::new(token.clone(), Some(invalid)).is_err());
        }
        assert!(Credentials::new(token.clone(), Some(token.to_uppercase())).is_err());
        let credentials = Credentials::new(token.clone(), None).unwrap();
        assert!(!credentials.can_write(&token).unwrap());
        assert!(credentials.can_write(&generate_token().unwrap()).is_err());
    }

    #[test]
    fn incomplete_requests_use_the_original_deadline() {
        let listener = TcpListener::bind(address(0)).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (socket, _) = listener.accept().unwrap();
        client.write_all(b"{}\n").unwrap();
        assert_eq!(
            receive(&socket, 3, Instant::now()).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            receive(&socket, 3, Instant::now() + TIMEOUT).unwrap(),
            b"{}\n"
        );
        client.write_all(b"ab").unwrap();
        assert_eq!(
            receive(&socket, 2, Instant::now() + TIMEOUT)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn sql_limits_checked_before_writes_and_slots_released_on_errors() {
        let s = server();
        let too_many = format!(
            "CREATE TABLE t(x INT);{}",
            "SHOW TABLES;".repeat(STATEMENTS)
        );
        assert_eq!(s.execute(&too_many, true).unwrap_err(), SQL_LIMIT);
        assert_eq!(
            s.execute(&" ".repeat(SQL + 1), true).unwrap_err(),
            SQL_LIMIT
        );
        assert!(s.execute("broken", false).is_err());
        assert_eq!(s.queries.load(Ordering::Relaxed), 0);
        s.queries.store(QUERIES, Ordering::Relaxed);
        assert!(
            s.execute("CREATE TABLE t(x INT)", true)
                .unwrap_err()
                .contains("busy")
        );
        assert!(s.db.schema().unwrap().tables.is_empty());
        s.queries.store(0, Ordering::Relaxed);
        s.db.execute(&format!(
            "CREATE TABLE t(x INT); INSERT INTO t VALUES {}(1)",
            "(1),".repeat(ROWS)
        ))
        .unwrap();
        assert_eq!(
            s.execute("SELECT * FROM t", false).unwrap_err(),
            RESULT_LIMIT
        );
        assert_eq!(
            s.execute("SELECT * FROM t LIMIT 2", false)
                .unwrap()
                .rows
                .len(),
            2
        );
    }

    #[test]
    fn framing_counts_newline_and_escapes() {
        let text = "a\nb";
        assert_eq!(encode(&text, 7).unwrap(), b"\"a\\nb\"\n");
        assert!(encode(&text, 6).is_err());
    }

    #[test]
    fn authenticated_roundtrip() {
        let listener = TcpListener::bind(address(0)).unwrap();
        let server = server();
        let mut client = Client {
            address: listener.local_addr().unwrap(),
            token: generate_token().unwrap(),
        };
        let token = server.credentials.reader.clone();
        let writer = server.credentials.writer.clone().unwrap();
        let worker = thread::spawn(move || {
            for connection in listener.incoming().take(6) {
                let stream = connection.unwrap();
                let result = server.handle(&stream, Instant::now() + TIMEOUT);
                respond(stream, result).unwrap();
            }
        });
        assert!(
            client
                .query("CREATE TABLE t (x INT)")
                .unwrap_err()
                .contains("session token")
        );
        client.token = token.clone();
        assert_eq!(
            client
                .query("SHOW TABLES; /* comment */ CREATE TABLE t(x INT)")
                .unwrap_err(),
            READ_ONLY
        );
        assert_eq!(
            client
                .query("BEGIN; CREATE TABLE t(x INT); ROLLBACK")
                .unwrap_err(),
            READ_ONLY
        );
        assert!(client.query("SHOW TABLES").unwrap().rows.is_empty());
        client.token = writer;
        client
            .query("CREATE TABLE t (x TEXT); INSERT INTO t VALUES ('Grün\nBlau')")
            .unwrap();
        client.token = token;
        assert_eq!(
            client.query("SELECT * FROM t").unwrap().rows[0][0],
            "Grün\nBlau"
        );
        worker.join().unwrap();
    }
}
