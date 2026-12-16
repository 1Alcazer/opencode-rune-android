//! Embedded Two-Phase Commit (2PC) outbound HTTP mutation staging proxy.
//!
//! Captures mutating outbound calls (`POST`, `PUT`, `PATCH`, `DELETE`) into per-world staging
//! buffers during speculative branching or CoW turns, returning deterministic staged `202 Accepted`
//! acknowledgements without mutating external systems until Phase-2 commit.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

/// Two-phase commit status of an intercepted outbound HTTP mutation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationPhase {
    Staged,
    Committed,
    RolledBack,
    CommitFailed,
}

/// One intercepted outbound API call held in staging until world approval or branch victory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedMutation {
    pub id: u64,
    pub world_id: String,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body_utf8: String,
    pub phase: MutationPhase,
    pub upstream_status: Option<u16>,
    pub note: String,
}

/// Running local loopback HTTP staging proxy.
pub struct StagingProxy {
    port: u16,
    stop: Arc<AtomicBool>,
    next_id: Arc<AtomicU64>,
    active_world: Arc<Mutex<String>>,
    buffers: Arc<Mutex<BTreeMap<String, Vec<StagedMutation>>>>,
    read_log: Arc<Mutex<VecDeque<String>>>,
}

impl Drop for StagingProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl StagingProxy {
    /// Starts the 2PC staging HTTP server on `127.0.0.1:0`.
    pub fn start(initial_world_id: impl Into<String>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let _ = listener.set_nonblocking(true);

        let stop = Arc::new(AtomicBool::new(false));
        let next_id = Arc::new(AtomicU64::new(1));
        let active_world = Arc::new(Mutex::new(initial_world_id.into()));
        let buffers = Arc::new(Mutex::new(BTreeMap::new()));
        let read_log = Arc::new(Mutex::new(VecDeque::with_capacity(64)));

        let stop_bg = Arc::clone(&stop);
        let id_bg = Arc::clone(&next_id);
        let world_bg = Arc::clone(&active_world);
        let buf_bg = Arc::clone(&buffers);
        let log_bg = Arc::clone(&read_log);

        thread::Builder::new()
            .name("opencode-world-2pc-proxy".into())
            .spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let wid = world_bg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            handle_client(stream, wid, &id_bg, &buf_bg, &log_bg);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(15));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self { port, stop, next_id, active_world, buffers, read_log })
    }

    pub fn proxy_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Switches which world receives subsequent staged mutations.
    pub fn set_active_world(&self, world_id: impl Into<String>) {
        *self.active_world.lock().unwrap_or_else(|e| e.into_inner()) = world_id.into();
    }

    /// Captures or appends a mutation explicitly from an internal tool hook (without needing HTTP).
    pub fn stage_mutation(
        &self,
        world_id: impl Into<String>,
        method: impl Into<String>,
        url: impl Into<String>,
        headers: Vec<(String, String)>,
        body_utf8: impl Into<String>,
    ) -> StagedMutation {
        let wid = world_id.into();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let item = StagedMutation {
            id,
            world_id: wid.clone(),
            method: method.into(),
            url: url.into(),
            headers,
            body_utf8: body_utf8.into(),
            phase: MutationPhase::Staged,
            upstream_status: None,
            note: "Buffered by World 2PC staging proxy".into(),
        };
        self.buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(wid)
            .or_default()
            .push(item.clone());
        item
    }

    /// Returns a snapshot of staged mutations for `world_id`.
    pub fn mutations_for(&self, world_id: &str) -> Vec<StagedMutation> {
        self.buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(world_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Total number of mutations across all worlds still in `Staged` state.
    pub fn pending_count(&self) -> usize {
        self.buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .flatten()
            .filter(|m| m.phase == MutationPhase::Staged)
            .count()
    }

    /// Phase 2 Commit: flushes all `Staged` mutations for `world_id` against upstream targets
    /// (unless `url` uses synthetic `staged://` / `mock://` test scheme, which settles locally).
    pub fn commit_world(&self, world_id: &str) -> Vec<StagedMutation> {
        let pending = {
            let guard = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(world_id).cloned().unwrap_or_default()
        };
        let mut updated = Vec::with_capacity(pending.len());
        let agent = ureq::Agent::new_with_defaults();
        for mut item in pending {
            if item.phase != MutationPhase::Staged {
                updated.push(item);
                continue;
            }
            if item.url.starts_with("mock://") || item.url.starts_with("staged://") {
                item.phase = MutationPhase::Committed;
                item.upstream_status = Some(200);
                item.note = "Committed locally (deterministic staged target)".into();
                updated.push(item);
                continue;
            }
            match dispatch_upstream(&agent, &item) {
                Ok(code) => {
                    item.phase = MutationPhase::Committed;
                    item.upstream_status = Some(code);
                    item.note = format!("Flushed upstream HTTP {code}");
                }
                Err(err) => {
                    item.phase = MutationPhase::CommitFailed;
                    item.note = format!("2PC flush failed: {err}");
                }
            }
            updated.push(item);
        }
        self.buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(world_id.to_owned(), updated.clone());
        updated
    }

    /// Rolls back and drops pending mutations for a discarded/losing speculative clone.
    pub fn rollback_world(&self, world_id: &str) -> usize {
        let mut guard = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
        let Some(list) = guard.get_mut(world_id) else {
            return 0;
        };
        let mut rolled = 0usize;
        for m in list.iter_mut() {
            if m.phase == MutationPhase::Staged {
                m.phase = MutationPhase::RolledBack;
                m.note = "Vaporized with losing/discarded world".into();
                rolled += 1;
            }
        }
        rolled
    }

    pub fn recent_reads(&self) -> Vec<String> {
        self.read_log.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
    }
}

fn dispatch_upstream(agent: &ureq::Agent, item: &StagedMutation) -> Result<u16, String> {
    let body = item.body_utf8.as_bytes();
    let mut req = match item.method.to_ascii_uppercase().as_str() {
        "POST" => agent.post(&item.url).send(body),
        "PUT" => agent.put(&item.url).send(body),
        "PATCH" => agent.patch(&item.url).send(body),
        "DELETE" => agent.delete(&item.url).call(),
        other => return Err(format!("unsupported staged method {other}")),
    }
    .map_err(|e| e.to_string())?;
    let status = req.status().as_u16();
    let _ = req.body_mut().read_to_string();
    Ok(status)
}

fn handle_client(
    mut stream: TcpStream,
    default_world: String,
    next_id: &AtomicU64,
    buffers: &Mutex<BTreeMap<String, Vec<StagedMutation>>>,
    read_log: &Mutex<VecDeque<String>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut first_line = String::new();
    if reader.read_line(&mut first_line).is_err() || first_line.is_empty() {
        return;
    }
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/").to_owned();

    let mut headers = Vec::new();
    let mut content_len = 0usize;
    let mut world_override = None;
    let mut host_hdr = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_owned();
            let val = v.trim().to_owned();
            if key.eq_ignore_ascii_case("content-length") {
                content_len = val.parse().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("x-opencode-world") {
                world_override = Some(val.clone());
            } else if key.eq_ignore_ascii_case("host") {
                host_hdr = Some(val.clone());
            }
            headers.push((key, val));
        }
    }

    let mut body = vec![0u8; content_len.min(2 * 1024 * 1024)];
    if !body.is_empty() {
        let _ = reader.read_exact(&mut body);
    }
    let url = if raw_target.starts_with("http://") || raw_target.starts_with("https://") {
        raw_target
    } else if let Some(rest) = raw_target.strip_prefix("/stage/") {
        rest.to_owned()
    } else if let Some(host) = host_hdr {
        format!("http://{host}{raw_target}")
    } else {
        raw_target
    };
    let world_id = world_override.unwrap_or(default_world);

    let is_mutation = matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
    if is_mutation {
        let id = next_id.fetch_add(1, Ordering::Relaxed);
        let mut item = StagedMutation {
            id,
            world_id: world_id.clone(),
            method: method.clone(),
            url: url.clone(),
            headers,
            body_utf8: String::from_utf8_lossy(&body).into_owned(),
            phase: MutationPhase::Staged,
            upstream_status: None,
            note: "Intercepted outbound mutation in 2PC staging proxy".into(),
        };
        if let Ok(mut guard) = buffers.lock() {
            guard.entry(world_id.clone()).or_default().push(item.clone());
        } else {
            item.note = "lock failed".into();
        }
        let payload = json!({
            "staged": true,
            "world_id": world_id,
            "mutation_id": id,
            "method": method,
            "url": url,
        })
        .to_string();
        let resp = format!(
            "HTTP/1.1 202 Accepted\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        let _ = stream.write_all(resp.as_bytes());
        return;
    }

    // Safe read-only passthrough with audit logging.
    if let Ok(mut logs) = read_log.lock() {
        if logs.len() >= 64 {
            logs.pop_front();
        }
        logs.push_back(format!("{method} {url}"));
    }
    let agent = ureq::Agent::new_with_defaults();
    let resp = match agent.get(&url).call() {
        Ok(mut r) => {
            let status = r.status().as_u16();
            let text = r.body_mut().read_to_string().unwrap_or_default();
            format!(
                "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
        }
        Err(e) => {
            let body = format!("proxy read error: {e}");
            format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        }
    };
    let _ = stream.write_all(resp.as_bytes());
}
