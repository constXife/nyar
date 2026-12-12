use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSession {
    pub server_url: String,
    pub access_token: String,
    pub handle: String,
}

fn session_file_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return Some(PathBuf::from(xdg).join("nyar").join("session.json"));
    }
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("nyar")
                .join("session.json")
        })
}

pub fn load_session() -> Option<SavedSession> {
    let path = session_file_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed: SavedSession = serde_json::from_str(&raw).ok()?;
    if parsed.server_url.trim().is_empty() || parsed.access_token.trim().is_empty() {
        return None;
    }
    Some(parsed)
}

pub fn save_session(session: &SavedSession) -> Result<(), String> {
    let Some(path) = session_file_path() else {
        return Err("unable to resolve config directory".into());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let json = serde_json::to_string_pretty(session).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn clear_session() {
    if let Some(path) = session_file_path() {
        let _ = std::fs::remove_file(path);
    }
}

/// Waits for a single loopback OIDC callback `GET /callback?token=...&handle=...`
/// from the local browser and returns `(access_token, handle)`.
pub async fn wait_for_oidc_loopback(listener: TcpListener) -> Result<(String, String), String> {
    let (mut stream, _) = tokio::time::timeout(Duration::from_secs(300), listener.accept())
        .await
        .map_err(|_| "OIDC sign-in timed out waiting for browser callback".to_string())?
        .map_err(|e| format!("loopback accept failed: {e}"))?;

    let mut buf = [0u8; 4096];
    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| format!("failed to read loopback request: {e}"))?;
    let req_head = String::from_utf8_lossy(&buf[..n]);
    let request_line = req_head.lines().next().unwrap_or("");
    let path_and_query = request_line.split_whitespace().nth(1).unwrap_or("/");

    let parsed = parse_callback_query(path_and_query);
    let (status_line, body) = match &parsed {
        Ok(_) => (
            "HTTP/1.1 200 OK",
            "<!doctype html><html><body style=\"font-family:system-ui,sans-serif;background:#0e1015;color:#eceef4;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\"><div style=\"text-align:center\"><h2>Signed in to nyar</h2><p style=\"color:#9ba3b4\">You can close this tab and return to the app.</p></div></body></html>",
        ),
        Err(_) => (
            "HTTP/1.1 400 Bad Request",
            "<!doctype html><html><body style=\"font-family:system-ui,sans-serif;background:#0e1015;color:#f25c5c;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\"><p>Invalid nyar sign-in callback.</p></body></html>",
        ),
    };

    let response = format!(
        "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;

    parsed
}

fn parse_callback_query(path_and_query: &str) -> Result<(String, String), String> {
    let query = path_and_query
        .split_once('?')
        .map(|(_, q)| q)
        .ok_or_else(|| "missing query parameters in OIDC callback".to_string())?;

    let mut token = None;
    let mut handle = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let decoded = percent_decode(v);
            match k {
                "token" => token = Some(decoded),
                "handle" => handle = Some(decoded),
                _ => {}
            }
        }
    }

    let token = token
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| "missing token in OIDC callback".to_string())?;
    let handle = handle
        .filter(|h| !h.trim().is_empty())
        .unwrap_or_else(|| "user".to_string());
    Ok((token, handle))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                    && let Ok(val) = u8::from_str_radix(hex, 16)
                {
                    out.push(val);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
