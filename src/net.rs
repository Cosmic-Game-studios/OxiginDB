//! One authenticated, newline-delimited JSON request per loopback connection.
use crate::{Database, Output};
use serde::{Deserialize, Serialize};
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::Arc,
    thread,
    time::Duration,
};
use subtle::ConstantTimeEq;

const CLIENTS: usize = 16;
const REQUEST: usize = 4 * 1024 * 1024;
const RESPONSE: usize = 16 * 1024 * 1024;
const IDLE: Duration = Duration::from_secs(10);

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

fn receive(stream: &TcpStream, limit: usize) -> Result<Vec<u8>, String> {
    let mut line = Vec::new();
    BufReader::new(stream)
        .take(limit as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|e| format!("Read failed. {e}"))?;
    if line.len() > limit || line.last() != Some(&b'\n') {
        return Err("Incomplete or oversized JSON line.".into());
    }
    Ok(line)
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
        if sql.len() > REQUEST {
            return Err("Request exceeds 4 MiB.".into());
        }
        let data = encode(
            &Request {
                token: self.token.clone(),
                sql: sql.to_owned(),
            },
            REQUEST,
        )
        .map_err(|_| "Request exceeds 4 MiB.")?;
        let mut stream = TcpStream::connect_timeout(&self.address, IDLE)
            .map_err(|e| format!("Cannot connect to {}. {e}", self.address))?;
        stream
            .set_write_timeout(Some(IDLE))
            .map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .map_err(|e| e.to_string())?;
        let uncertain = "Unknown transaction status. Check for changes before retrying.";
        stream
            .write_all(&data)
            .map_err(|e| format!("{e} {uncertain}"))?;
        let bytes = receive(&stream, RESPONSE).map_err(|e| format!("{e} {uncertain}"))?;
        match serde_json::from_slice(&bytes)
            .map_err(|_| format!("Invalid response. {uncertain}"))?
        {
            Reply::Success(result) => Ok(result),
            Reply::Failure { error } => Err(error),
        }
    }
}

fn handle(stream: &TcpStream, db: &Database, token: &str) -> Result<Output, String> {
    let line = receive(stream, REQUEST)?;
    let req: Request = serde_json::from_slice(&line).map_err(|_| "Invalid request.")?;
    if !bool::from(token.as_bytes().ct_eq(req.token.as_bytes())) {
        return Err("Invalid session token.".into());
    }
    db.execute(&req.sql).map(Output::from)
}

fn respond(mut stream: TcpStream, result: Result<Output, String>) -> io::Result<()> {
    let reply = match result {
        Ok(result) => Reply::Success(result),
        Err(error) => Reply::Failure { error },
    };
    let bytes = encode(&reply, RESPONSE).or_else(|_| encode(&Reply::Failure{
        error: "Response exceeds 16 MiB. Check for changes before retrying. Use LIMIT to reduce the number of rows.".into(),
    }, RESPONSE))?;
    stream.write_all(&bytes)
}

fn generate_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("Unable to generate a session token. {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn serve(port: u16, database: Database) -> Result<(), String> {
    let addr = address(port);
    let listener = TcpListener::bind(addr).map_err(|e| format!("Cannot listen on {addr}. {e}"))?;
    let token = generate_token()?;
    let db = Arc::new(database);
    eprintln!(
        "OxiginDB {}  ·  {addr}  ·  Press Ctrl+C to stop",
        oxigindb::RELEASE
    );
    eprintln!("Run the following commands in another PowerShell window. Keep this token private.");
    eprintln!("$env:OXIGIN_TOKEN = '{token}'");
    eprintln!(".\\oxigindb.exe connect --port {port}");
    for socket in listener.incoming() {
        let stream = match socket {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Connection failed. {e}")),
        };
        if stream.set_read_timeout(Some(IDLE)).is_err()
            || stream.set_write_timeout(Some(IDLE)).is_err()
        {
            continue;
        }
        // Only the accept loop adds references, exactly one per live worker.
        if Arc::strong_count(&db) > CLIENTS {
            let _ = respond(stream, Err("Connection limit reached.".into()));
            continue;
        }
        let db = Arc::clone(&db);
        let token = token.clone();
        if let Err(e) = thread::Builder::new()
            .name("oxigin-client".into())
            .spawn(move || {
                let result = handle(&stream, &db, &token);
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

    #[test]
    fn framing_counts_newline_and_escapes() {
        let text = "a\nb";
        assert_eq!(encode(&text, 7).unwrap(), b"\"a\\nb\"\n");
        assert!(encode(&text, 6).is_err());
    }

    #[test]
    fn authenticated_roundtrip() {
        let listener = TcpListener::bind(address(0)).unwrap();
        let token = generate_token().unwrap();
        let mut client = Client {
            address: listener.local_addr().unwrap(),
            token: generate_token().unwrap(),
        };
        let expected = token.clone();
        let worker = thread::spawn(move || {
            let db = Database::memory();
            for connection in listener.incoming().take(4) {
                let stream = connection.unwrap();
                stream.set_read_timeout(Some(IDLE)).unwrap();
                let result = handle(&stream, &db, &expected);
                respond(stream, result).unwrap();
            }
        });
        assert!(
            client
                .query("CREATE TABLE t (x INT)")
                .unwrap_err()
                .contains("session token")
        );
        client.token = token;
        assert!(client.query("SHOW TABLES").unwrap().rows.is_empty());
        client
            .query("CREATE TABLE t (x TEXT); INSERT INTO t VALUES ('Grün\nBlau')")
            .unwrap();
        assert_eq!(
            client.query("SELECT * FROM t").unwrap().rows[0][0],
            "Grün\nBlau"
        );
        worker.join().unwrap();
    }
}
