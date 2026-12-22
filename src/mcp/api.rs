use crate::tools::Tool;
use serde_json::Value;
use std::{env, io::Read, time::Duration};

const MAX_REPLY: usize = 1024 * 1024;
const UNCERTAIN: &str = "The change may have committed. Verify the database before retrying.";

pub struct Client {
    http: ureq::Agent,
    port: u16,
    key: String,
}

impl Client {
    pub fn from_env() -> Result<Self, String> {
        let port = match env::var("OXIGIN_API_PORT") {
            Err(env::VarError::NotPresent) => 7433,
            other => other
                .ok()
                .and_then(|v| v.parse::<u16>().ok())
                .filter(|n| *n != 0)
                .ok_or("OXIGIN_API_PORT must be an integer from 1 to 65535.")?,
        };
        let key = env::var("OXIGIN_API_KEY")
            .map_err(|_| "Set OXIGIN_API_KEY in the MCP process environment.")?;
        Self::new(port, key)
    }

    fn new(port: u16, key: String) -> Result<Self, String> {
        if key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(
                "OXIGIN_API_KEY must contain 64 hexadecimal characters without a Bearer prefix."
                    .into(),
            );
        }
        let http = ureq::AgentBuilder::new()
            .try_proxy_from_env(false)
            .redirects(0)
            .timeout_connect(Duration::from_secs(2))
            .timeout(Duration::from_secs(20))
            .build();
        Ok(Self { http, port, key })
    }

    pub fn request(&self, tool: &Tool, args: &Value) -> Result<Value, String> {
        let url = format!("http://127.0.0.1:{}/api/v1/{}", self.port, tool.path);
        let method = if tool.is_get() { "GET" } else { "POST" };
        let req = self
            .http
            .request(method, &url)
            .set("Authorization", &format!("Bearer {}", self.key))
            .set("Accept", "application/json");
        let reply = if tool.is_get() {
            req.call()
        } else {
            req.set("Content-Type", "application/json")
                .send_string(&args.to_string())
        };
        // Avoid exposing request headers through transport error diagnostics.
        let response = match reply {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(ureq::Error::Transport(_)) => {
                let detail = if tool.write {
                    UNCERTAIN
                } else {
                    "Check the API process and OXIGIN_API_PORT."
                };
                return Err(format!(
                    "Cannot reach the local OxiginDB API on port {}. {detail}",
                    self.port
                ));
            }
        };
        let client_error = (400..500).contains(&response.status());
        self.decode(response).map_err(|e| {
            if tool.write && !client_error {
                format!("{e} {UNCERTAIN}")
            } else {
                e
            }
        })
    }

    fn decode(&self, response: ureq::Response) -> Result<Value, String> {
        let code = response.status();
        if (300..400).contains(&code) {
            return Err("API redirects are disabled. Check OXIGIN_API_PORT.".into());
        }
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(MAX_REPLY as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Incomplete API response.")?;
        if bytes.len() > MAX_REPLY {
            return Err(
                "API result exceeds 1 MiB. Select fewer fields or reduce limit or k.".into(),
            );
        }
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| format!("Invalid JSON from the API (HTTP {code})."))?;
        if let Some(message) = value["error"].as_str() {
            let safe = message.replace(&self.key, "[redacted]");
            return Err(format!(
                "HTTP {code}. {}",
                safe.chars().take(2048).collect::<String>()
            ));
        }
        if !(200..300).contains(&code) || !value.is_object() {
            return Err(format!(
                "Unexpected API response (HTTP {code}). Check the API and key scope."
            ));
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_limits_and_error_redaction() {
        assert!(Client::new(7433, "bad\nheader".into()).is_err());
        let key = "a".repeat(64);
        let client = Client::new(7433, key.clone()).unwrap();
        let decode =
            |code, text: &str| client.decode(ureq::Response::new(code, "test", text).unwrap());
        assert!(decode(302, "{}").unwrap_err().contains("redirect"));
        assert!(decode(200, "[]").is_err());
        assert!(
            decode(200, &"x".repeat(MAX_REPLY + 1))
                .unwrap_err()
                .contains("1 MiB")
        );
        let denied = decode(403, &format!(r#"{{"error":"Rejected {key}"}}"#)).unwrap_err();
        assert!(denied.contains("403") && !denied.contains(&key));
        assert_eq!(decode(200, r#"{"scope":"read"}"#).unwrap()["scope"], "read");
    }
}
