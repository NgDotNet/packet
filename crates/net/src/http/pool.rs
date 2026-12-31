//! Keep-alive pool. HTTP/1.1 connections are lent out one at a time; an HTTP/2 connection
//! stays in the pool and hands out handles.
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use packet_core::*;
use parking_lot::Mutex;
use super::{proxy::Proxy, tls, transport::Link};

const MAX_IDLE_PER_KEY: usize = 256;
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Contains proxy credentials and certificate passphrases: never log it.
pub(crate) fn key(settings: &AppSettings, rs: &RequestSettings, url: &url::Url, proxy: Option<&Proxy>) -> String {
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let port = url.port_or_known_default().unwrap_or_default();
    format!(
        "{:?}",
        (
            // A socket only works on the runtime that registered it.
            tokio::runtime::Handle::current().id(),
            url.origin().ascii_serialization(),
            proxy,
            rs.version.unwrap_or_default(),
            rs.max_header_bytes,
            tls::fingerprint(settings, rs, host, port),
            proxy.filter(|p| p.scheme == "https").map(|p| tls::fingerprint(settings, rs, &p.host, p.port)),
        )
    )
}

#[derive(Default)]
struct State { idle: HashMap<String, Vec<(Link, Instant)>>, reaping: bool }

#[derive(Default)]
pub(crate) struct Pool(Arc<Mutex<State>>);

impl Pool {
    pub fn take(&self, key: &str) -> Option<Link> {
        let mut state = self.0.lock();
        let list = state.idle.get_mut(key)?;
        // Newest first, so that surplus connections age out.
        while let Some((mut link, since)) = list.pop() {
            if since.elapsed() >= IDLE_TIMEOUT || !link.alive() { continue; }
            if let Some(shared) = link.share() { list.push((link, Instant::now())); return Some(shared); }
            return Some(link);
        }
        None
    }

    pub fn put(&self, link: Link) {
        let mut state = self.0.lock();
        let list = state.idle.entry(link.key.clone()).or_default();
        // One multiplexed connection per key is enough.
        if link.share().is_some() && list.iter_mut().any(|(l, _)| l.share().is_some() && l.alive()) { return; }
        if list.len() >= MAX_IDLE_PER_KEY { list.remove(0); }
        list.push((link, Instant::now()));
        if !state.reaping {
            state.reaping = true;
            tokio::spawn(reap(Arc::downgrade(&self.0)));
        }
    }

    pub fn evict(&self, key: &str) { self.0.lock().idle.remove(key); }
}

/// Closes expired connections; ends when the pool is empty or gone.
async fn reap(pool: Weak<Mutex<State>>) {
    // Clears the flag even if the runtime drops the task.
    struct Done(Weak<Mutex<State>>);
    impl Drop for Done {
        fn drop(&mut self) {
            if let Some(p) = self.0.upgrade() { p.lock().reaping = false; }
        }
    }
    let _done = Done(pool.clone());
    loop {
        tokio::time::sleep(IDLE_TIMEOUT / 3).await;
        let Some(p) = pool.upgrade() else { return };
        let mut state = p.lock();
        state.idle.retain(|_, list| {
            list.retain(|(_, since)| since.elapsed() < IDLE_TIMEOUT);
            !list.is_empty()
        });
        if state.idle.is_empty() { return; }
    }
}
