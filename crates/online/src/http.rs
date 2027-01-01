//! One HTTP client for every service, with polite rate limits.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde_json::Value;

pub const USER_AGENT: &str = concat!("Vinile/", env!("CARGO_PKG_VERSION"), " ( https://github.com/ahmuro/vinile )");

/// Largest image we download (artist photos are well under this).
const MAX_IMAGE: u64 = 15 * 1024 * 1024;

/// Set by [`go_offline`]: every request fails before it starts.
static OFFLINE: AtomicBool = AtomicBool::new(false);

/// Refuse every request from now on, in this whole program. For check runs: a test profile
/// shares the keyring with yours, so anything it sent would go out with your accounts and keys.
pub fn go_offline() {
    OFFLINE.store(true, Ordering::SeqCst);
}

fn refuse_if_offline(url: &str) -> anyhow::Result<()> {
    if OFFLINE.load(Ordering::SeqCst) {
        bail!("{url}: no network in check runs");
    }
    Ok(())
}

pub struct Http {
    agent: ureq::Agent,
    /// MusicBrainz allows one request per second per client.
    musicbrainz: Mutex<Option<Instant>>,
}

impl Default for Http {
    fn default() -> Self {
        Self::new()
    }
}

/// A JSON reply and its HTTP status (Last.fm reports errors in the body).
pub struct Reply {
    pub status: u16,
    pub json: Value,
}

impl Http {
    pub fn new() -> Http {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .into();
        Http { agent, musicbrainz: Mutex::new(None) }
    }

    /// GET returning JSON; `None` for 404.
    pub fn get_json(&self, url: &str, query: &[(&str, &str)]) -> anyhow::Result<Option<Value>> {
        let r = self.get_reply(url, query)?;
        match r.status {
            200..=299 => Ok(Some(r.json)),
            404 => Ok(None),
            s => bail!("{url}: HTTP {s}"),
        }
    }

    pub fn get_reply(&self, url: &str, query: &[(&str, &str)]) -> anyhow::Result<Reply> {
        self.get_reply_with(url, query, &[])
    }

    /// GET with extra headers (e.g. `Authorization`).
    pub fn get_reply_with(&self, url: &str, query: &[(&str, &str)], headers: &[(&str, &str)]) -> anyhow::Result<Reply> {
        refuse_if_offline(url)?;
        if url.starts_with("https://musicbrainz.org/") {
            self.wait_musicbrainz();
        }
        let mut req = self.agent.get(url).header("Accept", "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        let mut resp = req.call().with_context(|| format!("GET {url}"))?;
        let status = resp.status().as_u16();
        let json = resp.body_mut().read_json::<Value>().unwrap_or(Value::Null);
        Ok(Reply { status, json })
    }

    pub fn post_form(&self, url: &str, form: &[(String, String)]) -> anyhow::Result<Reply> {
        refuse_if_offline(url)?;
        let mut resp = self
            .agent
            .post(url)
            .send_form(form.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .with_context(|| format!("POST {url}"))?;
        let status = resp.status().as_u16();
        let json = resp.body_mut().read_json::<Value>().unwrap_or(Value::Null);
        Ok(Reply { status, json })
    }

    /// POST a JSON body, with extra headers.
    pub fn post_json(&self, url: &str, body: &Value, headers: &[(&str, &str)]) -> anyhow::Result<Reply> {
        refuse_if_offline(url)?;
        let mut req = self.agent.post(url).header("Accept", "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut resp = req.send_json(body).with_context(|| format!("POST {url}"))?;
        let status = resp.status().as_u16();
        let json = resp.body_mut().read_json::<Value>().unwrap_or(Value::Null);
        Ok(Reply { status, json })
    }

    /// Download an image (follows redirects).
    pub fn get_bytes(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        refuse_if_offline(url)?;
        let mut resp = self.agent.get(url).call().with_context(|| format!("GET {url}"))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            bail!("{url}: HTTP {status}");
        }
        Ok(resp.body_mut().with_config().limit(MAX_IMAGE).read_to_vec()?)
    }

    /// Save `url` to the file `to` (at most `max` bytes), reporting the bytes received so far to
    /// `progress`, which answers whether to go on. A larger file than `max`, an HTTP error or a
    /// download told to stop fails.
    pub fn download(&self, url: &str, to: &std::path::Path, max: u64, progress: &mut dyn FnMut(u64) -> bool) -> anyhow::Result<()> {
        use std::io::{Read, Write};
        refuse_if_offline(url)?;
        let mut resp = self
            .agent
            .get(url)
            .config()
            .timeout_global(Some(Duration::from_secs(900)))
            .timeout_recv_body(Some(Duration::from_secs(600)))
            .build()
            .call()
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            bail!("{url}: HTTP {status}");
        }
        let mut reader = resp.body_mut().with_config().limit(max).reader();
        let mut out = std::fs::File::create(to)?;
        let mut buf = vec![0u8; 1 << 16];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            total += n as u64;
            if !progress(total) {
                bail!("stopped");
            }
        }
        out.sync_all()?;
        Ok(())
    }

    fn wait_musicbrainz(&self) {
        let mut last = self.musicbrainz.lock().unwrap();
        if let Some(t) = *last {
            let gap = Duration::from_millis(1100);
            let since = t.elapsed();
            if since < gap {
                std::thread::sleep(gap - since);
            }
        }
        *last = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Once offline, every kind of request fails before it starts. The address is this
    /// machine's discard port, so a request that did start would fail differently.
    #[test]
    fn offline_refuses_every_request() {
        go_offline();
        let http = Http::new();
        let url = "http://127.0.0.1:9/x";
        let errors = [
            http.get_reply(url, &[]).err(),
            http.post_form(url, &[]).err(),
            http.post_json(url, &Value::Null, &[]).err(),
            http.get_bytes(url).err(),
            http.download(url, std::path::Path::new("/nonexistent/x"), 1, &mut |_| true).err(),
        ];
        for e in errors {
            assert_eq!(e.map(|e| e.to_string()).as_deref(), Some("http://127.0.0.1:9/x: no network in check runs"));
        }
    }
}
