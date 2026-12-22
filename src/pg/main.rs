//! A loopback-only PostgreSQL v3 endpoint for native OxiginDB SQL.
mod extended;
mod plan;
mod sql;
#[cfg(test)]
mod tests;
mod wire;

use oxigindb::{Database, RELEASE};
use std::{env, fmt::Write, net::Ipv4Addr, path::PathBuf, process::ExitCode, sync::Arc};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::Semaphore};

const HELP: &str = "OxiginPG --db FILE [--port 7434]
OxiginPG --generate-password

Open an existing OxiginDB file on 127.0.0.1. Use database oxigindb.
viewer   Read-only. Set OXIGIN_PG_VIEWER_PASSWORD.
writer   Read and write. Disabled unless OXIGIN_PG_WRITER_PASSWORD is set.
Use separate generated passwords. Local cleartext transport, no TLS.
Send one OxiginDB statement per simple query, or a prepared SELECT.
Authenticate in 10 seconds. Reconnect after one hour or the session budget.
See POSTGRES.md for supported parameters and limits.";

struct Credentials {
    viewer: String,
    writer: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Viewer,
    Writer,
}

impl Credentials {
    fn new(viewer: String, writer: Option<String>) -> Result<Self, String> {
        for password in std::iter::once(&viewer).chain(&writer) {
            if password.len() != 64 || !password.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(
                    "Each password must be 64 hex characters. Use OxiginPG --generate-password."
                        .into(),
                );
            }
            let (left, right) = password.split_at(32);
            if left.eq_ignore_ascii_case(right) {
                return Err(
                    "Repeated patterns are unsafe. Use OxiginPG --generate-password.".into(),
                );
            }
        }
        if writer
            .as_ref()
            .is_some_and(|s| s.eq_ignore_ascii_case(&viewer))
        {
            return Err("Generate different viewer and writer passwords.".into());
        }
        Ok(Self { viewer, writer })
    }

    fn from_env() -> Result<Self, String> {
        let viewer = env::var("OXIGIN_PG_VIEWER_PASSWORD")
            .map_err(|_| "Set OXIGIN_PG_VIEWER_PASSWORD. Use OxiginPG --generate-password.")?;
        let writer = env::var_os("OXIGIN_PG_WRITER_PASSWORD")
            .map(|v| {
                v.into_string()
                    .map_err(|_| "Invalid OXIGIN_PG_WRITER_PASSWORD.")
            })
            .transpose()?;
        Self::new(viewer, writer)
    }

    fn verify(&self, user: &str, supplied: &[u8]) -> Option<Role> {
        let (role, secret) = match user {
            "viewer" => (Some(Role::Viewer), self.viewer.as_str()),
            "writer" if self.writer.is_some() => (Some(Role::Writer), self.writer.as_deref()?),
            _ => (None, self.viewer.as_str()),
        };
        if bool::from(secret.as_bytes().ct_eq(supplied)) {
            role
        } else {
            None
        }
    }
}

struct Server {
    db: Database,
    credentials: Credentials,
    queries: Arc<Semaphore>,
}

fn generate_password() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| "Cannot generate a password from the operating system.")?;
    let mut password = String::with_capacity(64);
    for byte in bytes {
        write!(password, "{byte:02x}").map_err(|_| "Cannot format the password.")?;
    }
    Ok(password)
}

async fn run() -> Result<(), String> {
    let mut path = None;
    let mut port = 7434;
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-V" | "--version") => {
                println!("OxiginPG {RELEASE}");
                return Ok(());
            }
            Some("-h" | "--help") => {
                println!("OxiginPG {RELEASE}\n{HELP}");
                return Ok(());
            }
            Some("--generate-password") if path.is_none() && args.len() == 0 => {
                println!("{}", generate_password()?);
                return Ok(());
            }
            Some("--db") if path.is_none() => path = Some(PathBuf::from(args.next().ok_or(HELP)?)),
            Some("--port") => {
                port = args
                    .next()
                    .and_then(|v| v.to_str()?.parse::<u16>().ok())
                    .ok_or(HELP)?
            }
            _ => return Err(HELP.into()),
        }
    }
    let path = path.ok_or(HELP)?;
    let credentials = Credentials::from_env()?;
    let mode = if credentials.writer.is_some() {
        "viewer and writer"
    } else {
        "viewer only"
    };
    let db = Database::open_existing(path)?;
    let server = Arc::new(Server {
        db,
        credentials,
        queries: Arc::new(Semaphore::new(4)),
    });
    let clients = Arc::new(Semaphore::new(16));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|e| format!("Cannot listen on 127.0.0.1:{port} ({e}). Choose another --port."))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    println!(
        "OxiginPG {RELEASE}\nListening on {addr} (database oxigindb, {mode})\nLocal cleartext connection. Simple queries and prepared SELECTs. Press Ctrl+C to stop."
    );
    loop {
        let (stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let accepted = tokio::time::Instant::now();
        let Ok(slot) = clients.clone().try_acquire_owned() else {
            // Do not queue more tasks when all connection slots are occupied.
            continue;
        };
        let server = server.clone();
        tokio::spawn(async move {
            let _slot = slot;
            wire::serve(stream, server, accepted).await;
        });
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    #[cfg(all(feature = "updates", windows, target_arch = "x86_64", not(test)))]
    oxigindb::updates::start();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("OxiginPG: {message}");
            ExitCode::FAILURE
        }
    }
}
