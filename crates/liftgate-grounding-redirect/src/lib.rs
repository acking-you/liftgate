//! Allowlisted non-following `HEAD` resolver for Google Search grounding redirect URLs.
//!
//! Grounded Google Search turns on `agy acp` and Gemini emit opaque redirect URLs under
//! [`VERTEX_GROUNDING_REDIRECT_PREFIX`] (`302 Found` with a `Location` header). Downstream
//! harnesses such as Claude Code's `WebFetch` reject cross-host redirects, breaking
//! `WebSearch` -> `WebFetch` workflows.
//!
//! This crate resolves **only** allowlisted grounding redirect tokens via a bounded `HEAD`
//! request (`redirect: manual`), reading only the `Location` response header and never
//! connecting to or fetching the destination site.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use liftgate_http_transport::transport::{DefaultHttpTransport, HttpRequestSpec, HttpSseTransport};
use liftgate_types::config::ProxyUrl;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Exact allowlisted prefix for Google Search grounding redirect URLs.
pub const VERTEX_GROUNDING_REDIRECT_PREFIX: &str =
    "https://vertexaisearch.cloud.google.com/grounding-api-redirect/";

const MAX_REDIRECT_TOKEN_BYTES: usize = 2048;
const MAX_RESOLVED_URL_BYTES: usize = 4096;
const MAX_CACHE_ENTRIES: usize = 1024;
const MAX_RESOLVES_PER_TURN: usize = 16;
const MAX_CONCURRENT_PROBES: usize = 6;
const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const PROBE_TOTAL_TIMEOUT: Duration = Duration::from_secs(4);

const _: () = assert!(
    PROBE_TOTAL_TIMEOUT.as_millis() >= PROBE_CONNECT_TIMEOUT.as_millis(),
    "total probe timeout must cover connect timeout"
);
const _: () = assert!(
    MAX_RESOLVED_URL_BYTES > MAX_REDIRECT_TOKEN_BYTES,
    "resolved URL limit must exceed redirect token limit"
);

#[derive(Default)]
struct BoundedRedirectCache {
    entries: HashMap<Arc<str>, Arc<str>>,
    order: VecDeque<Arc<str>>,
}

impl BoundedRedirectCache {
    fn get(&self, redirect_url: &str) -> Option<Arc<str>> {
        self.entries.get(redirect_url).cloned()
    }

    fn insert(&mut self, redirect_url: Arc<str>, resolved_url: Arc<str>) {
        if let Some(existing) = self.entries.get_mut(&redirect_url) {
            *existing = resolved_url;
            return;
        }
        while self.entries.len() >= MAX_CACHE_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(oldest.as_ref());
        }
        self.order.push_back(Arc::clone(&redirect_url));
        self.entries.insert(redirect_url, resolved_url);
    }
}

/// Shared, bounded `Location`-only resolver for Google Search grounding redirect URLs.
pub struct GroundingRedirectResolver<T: HttpSseTransport = DefaultHttpTransport> {
    transport: T,
    #[cfg(any(test, feature = "test-support"))]
    allowed_prefix: Arc<str>,
    cache: Mutex<BoundedRedirectCache>,
}

impl Default for GroundingRedirectResolver<DefaultHttpTransport> {
    fn default() -> Self {
        Self::new()
    }
}

impl GroundingRedirectResolver<DefaultHttpTransport> {
    /// Creates a production resolver restricted strictly to [`VERTEX_GROUNDING_REDIRECT_PREFIX`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_transport(DefaultHttpTransport)
    }

    /// Creates a resolver bound to a loopback test prefix (`http://127.0.0.1:<port>/grounding-api-redirect/`).
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    #[must_use]
    pub fn with_loopback_prefix_for_testing(allowed_prefix: impl Into<Arc<str>>) -> Self {
        Self::with_allowed_prefix_for_testing(DefaultHttpTransport, allowed_prefix)
    }
}

impl<T: HttpSseTransport + Clone> GroundingRedirectResolver<T> {
    /// Creates a resolver restricted strictly to [`VERTEX_GROUNDING_REDIRECT_PREFIX`] over `transport`.
    #[must_use]
    pub fn with_transport(transport: T) -> Self {
        Self {
            transport,
            #[cfg(any(test, feature = "test-support"))]
            allowed_prefix: Arc::from(VERTEX_GROUNDING_REDIRECT_PREFIX),
            cache: Mutex::new(BoundedRedirectCache::default()),
        }
    }

    /// Creates a resolver bound to a loopback test prefix (`http://127.0.0.1:<port>/grounding-api-redirect/`).
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    #[must_use]
    pub fn with_allowed_prefix_for_testing(
        transport: T,
        allowed_prefix: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            transport,
            allowed_prefix: allowed_prefix.into(),
            cache: Mutex::new(BoundedRedirectCache::default()),
        }
    }

    fn allowed_prefix(&self) -> &str {
        #[cfg(any(test, feature = "test-support"))]
        {
            &self.allowed_prefix
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            VERTEX_GROUNDING_REDIRECT_PREFIX
        }
    }

    /// Starts a per-turn streaming rewriter bounded by `deadline`.
    #[must_use]
    pub fn rewriter(
        self: &Arc<Self>,
        proxy: Option<ProxyUrl>,
        force_direct_proxy: bool,
        deadline: Instant,
    ) -> StreamingGroundingRewriter<T> {
        StreamingGroundingRewriter {
            resolver: Arc::clone(self),
            proxy,
            force_direct_proxy,
            deadline,
            tail_buf: String::new(),
            prev_byte: None,
            turn_outcomes: HashMap::new(),
            probes_used: 0,
        }
    }

    fn lookup_cached(&self, redirect_url: &str) -> Option<Arc<str>> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(redirect_url)
    }

    fn store_cached(&self, redirect_url: Arc<str>, resolved_url: Arc<str>) {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(redirect_url, resolved_url);
    }
}

/// Incremental per-turn stream rewriter that holds only incomplete trailing redirect tokens
/// while passing ordinary prose through with zero latency.
pub struct StreamingGroundingRewriter<T: HttpSseTransport = DefaultHttpTransport> {
    resolver: Arc<GroundingRedirectResolver<T>>,
    proxy: Option<ProxyUrl>,
    force_direct_proxy: bool,
    deadline: Instant,
    tail_buf: String,
    prev_byte: Option<u8>,
    turn_outcomes: HashMap<Arc<str>, Option<Arc<str>>>,
    probes_used: usize,
}

impl<T: HttpSseTransport + Clone> StreamingGroundingRewriter<T> {
    /// Returns `true` when an incomplete candidate URL suffix is buffered awaiting more tokens.
    #[must_use]
    pub fn has_pending_tail(&self) -> bool {
        !self.tail_buf.is_empty()
    }

    /// Processes a streamed text delta, resolving any completed grounding redirect URLs inside it
    /// and holding back only an unfinished trailing candidate URL.
    pub async fn push_chunk<'a>(
        &mut self,
        chunk: &'a str,
        cancel: &CancellationToken,
    ) -> Cow<'a, str> {
        if chunk.is_empty() {
            return Cow::Borrowed("");
        }
        let prefix = self.resolver.allowed_prefix();
        if self.tail_buf.is_empty() {
            let (ready, tail) = split_ready_and_tail(chunk, prefix, self.prev_byte);
            if tail.is_empty() && !ready.contains(prefix) {
                self.prev_byte = ready.as_bytes().last().copied();
                return Cow::Borrowed(chunk);
            }
            self.tail_buf.push_str(tail);
            debug_assert!(self.tail_buf.len() <= prefix.len() + MAX_REDIRECT_TOKEN_BYTES);
            if ready.is_empty() {
                return Cow::Borrowed("");
            }
            let next_prev = ready.as_bytes().last().copied();
            let out = self
                .rewrite_ready_segment(ready, self.prev_byte, cancel)
                .await;
            self.prev_byte = next_prev;
            return out;
        }

        let mut combined = std::mem::take(&mut self.tail_buf);
        combined.push_str(chunk);
        let (ready, tail) = split_ready_and_tail(&combined, prefix, self.prev_byte);
        self.tail_buf.push_str(tail);
        debug_assert!(self.tail_buf.len() <= prefix.len() + MAX_REDIRECT_TOKEN_BYTES);
        if ready.is_empty() {
            return Cow::Borrowed("");
        }
        let next_prev = ready.as_bytes().last().copied();
        let rewritten = self
            .rewrite_ready_segment(ready, self.prev_byte, cancel)
            .await
            .into_owned();
        self.prev_byte = next_prev;
        Cow::Owned(rewritten)
    }

    /// Processes an owned delta, reusing its allocation when the visible output is a prefix.
    pub async fn push_owned_chunk(
        &mut self,
        mut chunk: String,
        cancel: &CancellationToken,
    ) -> String {
        match self.push_chunk(&chunk, cancel).await {
            Cow::Owned(rewritten) => rewritten,
            Cow::Borrowed(prefix) => {
                let len = prefix.len();
                chunk.truncate(len);
                chunk
            }
        }
    }

    /// Ends one text block. Later blocks share its probe budget and cache but start with a fresh URL boundary.
    pub async fn finish(&mut self, cancel: &CancellationToken) -> String {
        let prev_byte = self.prev_byte.take();
        let remaining = std::mem::take(&mut self.tail_buf);
        if remaining.is_empty() {
            return remaining;
        }
        match self
            .rewrite_ready_segment(&remaining, prev_byte, cancel)
            .await
        {
            Cow::Borrowed(_) => remaining,
            Cow::Owned(rewritten) => rewritten,
        }
    }

    async fn rewrite_ready_segment<'a>(
        &mut self,
        ready: &'a str,
        prev_byte: Option<u8>,
        cancel: &CancellationToken,
    ) -> Cow<'a, str> {
        let prefix = self.resolver.allowed_prefix();
        let spans = collect_redirect_spans(ready, prefix, prev_byte);
        if spans.is_empty() {
            return Cow::Borrowed(ready);
        }

        let mut to_probe: Vec<Arc<str>> = Vec::new();
        for &(start, end) in &spans {
            let Some(url) = ready.get(start..end) else {
                continue;
            };
            if self.probes_used.saturating_add(to_probe.len()) < MAX_RESOLVES_PER_TURN
                && !self.turn_outcomes.contains_key(url)
                && self.resolver.lookup_cached(url).is_none()
                && !to_probe.iter().any(|queued| queued.as_ref() == url)
            {
                to_probe.push(Arc::from(url));
            }
        }

        if !to_probe.is_empty() {
            self.probes_used = self.probes_used.saturating_add(to_probe.len());
            let resolved_batch = self.probe_batch(to_probe, cancel).await;
            for (redirect_url, maybe_target) in resolved_batch {
                if let Some(ref target) = maybe_target {
                    self.resolver
                        .store_cached(Arc::clone(&redirect_url), Arc::clone(target));
                }
                self.turn_outcomes.insert(redirect_url, maybe_target);
            }
        }

        // Only this turn's probes enter turn_outcomes. Shared-cache hits need no new per-turn entry.
        let mut rewritten = None;
        let mut cursor = 0;
        for (start, end) in spans {
            let Some(url) = ready.get(start..end) else {
                continue;
            };
            let target = match self.turn_outcomes.get(url) {
                Some(outcome) => outcome.clone(),
                None => self.resolver.lookup_cached(url),
            };
            if let Some(target) = target
                && let Some(before) = ready.get(cursor..start)
            {
                let out = rewritten.get_or_insert_with(|| String::with_capacity(ready.len()));
                out.push_str(before);
                out.push_str(&target);
                cursor = end;
            }
        }
        if let Some(mut out) = rewritten {
            out.push_str(ready.get(cursor..).unwrap_or_default());
            Cow::Owned(out)
        } else {
            Cow::Borrowed(ready)
        }
    }

    async fn probe_batch(
        &self,
        urls: Vec<Arc<str>>,
        parent_cancel: &CancellationToken,
    ) -> Vec<(Arc<str>, Option<Arc<str>>)> {
        let batch_cancel = parent_cancel.child_token();
        let _batch_guard = batch_cancel.clone().drop_guard();
        let mut join_set = JoinSet::new();
        let mut iter = urls.into_iter();
        let mut results = Vec::new();
        let deadline = self.deadline;

        let mut spawn_next = |set: &mut JoinSet<(Arc<str>, Option<Arc<str>>)>| -> bool {
            let Some(url) = iter.next() else {
                return false;
            };
            let resolver = Arc::clone(&self.resolver);
            let proxy = self.proxy.clone();
            let force_direct_proxy = self.force_direct_proxy;
            let child_cancel = batch_cancel.clone();
            set.spawn(async move {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return (url, None);
                }
                let req = HttpRequestSpec {
                    method: "HEAD",
                    url: url.to_string(),
                    headers: Vec::new(),
                    body: None,
                    proxy,
                    force_direct_proxy,
                    connect_timeout: PROBE_CONNECT_TIMEOUT.min(remaining),
                    total_timeout: PROBE_TOTAL_TIMEOUT.min(remaining),
                };
                let head_res = tokio::select! {
                    biased;
                    () = child_cancel.cancelled() => return (url, None),
                    res = resolver.transport.send_head(req) => res,
                };
                match head_res {
                    Ok(resp) if matches!(resp.status, 301 | 302 | 303 | 307 | 308) => {
                        let resolved = resp
                            .location
                            .as_deref()
                            .and_then(|loc| {
                                sanitize_resolved_location(loc, resolver.allowed_prefix())
                            })
                            .map(Arc::from);
                        (url, resolved)
                    }
                    Ok(_) => (url, None),
                    Err(err) => {
                        tracing::debug!(
                            redirect_url = %url,
                            ?err,
                            "grounding redirect HEAD probe failed; retaining original redirect URL"
                        );
                        (url, None)
                    }
                }
            });
            true
        };

        while join_set.len() < MAX_CONCURRENT_PROBES && spawn_next(&mut join_set) {}

        while !join_set.is_empty() {
            let next_done = tokio::select! {
                biased;
                () = batch_cancel.cancelled() => return results,
                joined = join_set.join_next() => joined,
            };
            let Some(joined) = next_done else {
                break;
            };
            if let Ok(pair) = joined {
                results.push(pair);
            }
            spawn_next(&mut join_set);
        }
        results
    }
}

fn is_redirect_token_byte(b: u8) -> bool {
    matches!(
        b,
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'=' | b'%'
    )
}

fn is_valid_predecessor_byte(b: u8) -> bool {
    matches!(
        b,
        b'(' | b'[' | b'<' | b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\''
    ) || !b.is_ascii()
}

fn has_valid_predecessor(text: &str, idx: usize, prev_byte: Option<u8>) -> bool {
    let pred = if idx == 0 {
        prev_byte
    } else {
        text.as_bytes().get(idx.saturating_sub(1)).copied()
    };
    pred.is_none_or(is_valid_predecessor_byte)
}

fn split_ready_and_tail<'a>(
    input: &'a str,
    prefix: &str,
    prev_byte: Option<u8>,
) -> (&'a str, &'a str) {
    if prefix.is_empty() || input.is_empty() {
        return (input, "");
    }

    // 1. Check whether the last occurrence of `prefix` reaches the end of `input` with only
    //    valid token bytes (still potentially streaming more Base64 token characters).
    if let Some(last_start) = input.rfind(prefix) {
        let after_idx = last_start.saturating_add(prefix.len());
        if has_valid_predecessor(input, last_start, prev_byte)
            && let Some(after_prefix) = input.get(after_idx..)
            && after_prefix.len() <= MAX_REDIRECT_TOKEN_BYTES
            && after_prefix.bytes().all(is_redirect_token_byte)
            && let Some(pair) = input.split_at_checked(last_start)
        {
            return pair;
        }
    }

    // 2. Otherwise check whether `input` ends with a partial prefix of `prefix` (1..prefix.len()).
    let max_partial = prefix.len().saturating_sub(1).min(input.len());
    let scan_start = input.len().saturating_sub(max_partial);
    for cand in scan_start..input.len() {
        if has_valid_predecessor(input, cand, prev_byte)
            && let Some(tail) = input.get(cand..)
            && prefix.starts_with(tail)
            && let Some(pair) = input.split_at_checked(cand)
        {
            return pair;
        }
    }

    (input, "")
}

fn collect_redirect_spans(text: &str, prefix: &str, prev_byte: Option<u8>) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    if prefix.is_empty() {
        return spans;
    }
    let mut offset = 0usize;
    while let Some(rem) = text.get(offset..) {
        let Some(rel) = rem.find(prefix) else {
            break;
        };
        let start = offset.saturating_add(rel);
        let after_prefix_idx = start.saturating_add(prefix.len());
        let pre_ok = has_valid_predecessor(text, start, prev_byte);
        let Some(after_prefix) = text.get(after_prefix_idx..) else {
            break;
        };
        let token_len = after_prefix
            .bytes()
            .take_while(|&b| is_redirect_token_byte(b))
            .count();
        let followed_by_path = matches!(after_prefix.as_bytes().get(token_len), Some(b'/' | b'?'));
        if pre_ok && (1..=MAX_REDIRECT_TOKEN_BYTES).contains(&token_len) && !followed_by_path {
            let end = after_prefix_idx.saturating_add(token_len);
            spans.push((start, end));
            offset = end;
        } else {
            offset = after_prefix_idx;
        }
    }
    spans
}

fn sanitize_resolved_location(raw: &str, disallowed_prefix: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_RESOLVED_URL_BYTES {
        return None;
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    // Parse with the same URL semantics used by downstream web clients.
    let (scheme, _) = trimmed.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let target = url::Url::parse(trimmed).ok()?;
    if !target.username().is_empty() || target.password().is_some() {
        return None;
    }
    let public = match target.host()? {
        url::Host::Ipv4(ip) => is_public_ipv4(ip),
        url::Host::Ipv6(ip) => is_public_ipv6(ip),
        url::Host::Domain(host) => {
            let name = host.trim_end_matches('.');
            name.contains('.')
                && ![".localhost", ".local", ".internal"]
                    .iter()
                    .any(|suffix| name.ends_with(suffix))
        }
    };
    if !public
        || target
            .as_str()
            .starts_with(VERTEX_GROUNDING_REDIRECT_PREFIX)
        || (!disallowed_prefix.is_empty() && target.as_str().starts_with(disallowed_prefix))
    {
        return None;
    }
    let markdown_url = target.as_str().replace('(', "%28").replace(')', "%29");
    (markdown_url.len() <= MAX_RESOLVED_URL_BYTES).then_some(markdown_url)
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] != 0
        && octets[0] < 240
        && !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_broadcast()
        && !ip.is_documentation()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        // Carrier-grade NAT 100.64.0.0/10
        && !(octets[0] == 100 && (octets[1] & 0xc0) == 64)
        // Benchmarking 198.18.0.0/15
        && !(octets[0] == 198 && (octets[1] & 0xfe) == 18)
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let segs = ip.segments();
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        // Unique-local fc00::/7
        && (segs[0] & 0xfe00) != 0xfc00
        // Link-local fe80::/10
        && (segs[0] & 0xffc0) != 0xfe80
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use liftgate_http_transport::{
        error::PlatformApiError,
        transport::{HttpHeadResponse, HttpJsonResponse, HttpSseStream},
    };

    use super::*;

    #[derive(Clone)]
    struct MockRedirectTransport {
        calls: Arc<AtomicUsize>,
        table: Arc<HashMap<String, HttpHeadResponse>>,
    }

    impl HttpSseTransport for MockRedirectTransport {
        async fn open_sse(&self, _req: HttpRequestSpec) -> Result<HttpSseStream, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unexpected SSE call".to_owned(),
            })
        }

        async fn send_buffered(
            &self,
            _req: HttpRequestSpec,
        ) -> Result<HttpJsonResponse, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unexpected buffered call".to_owned(),
            })
        }

        async fn send_head(
            &self,
            req: HttpRequestSpec,
        ) -> Result<HttpHeadResponse, PlatformApiError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(req.method, "HEAD");
            assert!(
                req.url.starts_with(VERTEX_GROUNDING_REDIRECT_PREFIX),
                "resolver must never probe non-allowlisted URL: {}",
                req.url
            );
            self.table
                .get(&req.url)
                .cloned()
                .ok_or_else(|| PlatformApiError::NotFound {
                    status: 404,
                    message: "not found".to_owned(),
                })
        }
    }

    #[tokio::test]
    async fn unwraps_split_stream_redirects_caches_duplicates_and_encodes_parens() {
        let calls = Arc::new(AtomicUsize::new(0));
        let u1 = format!("{VERTEX_GROUNDING_REDIRECT_PREFIX}AUZIYQ_tok1==");
        let u2 = format!("{VERTEX_GROUNDING_REDIRECT_PREFIX}AUZIYQ_tok2=");
        let mut table = HashMap::new();
        table.insert(
            u1.clone(),
            HttpHeadResponse {
                status: 302,
                location: Some("https://doc.rust-lang.org/edition-guide/rust-2024/".to_owned()),
                retry_after_ms: None,
            },
        );
        table.insert(
            u2.clone(),
            HttpHeadResponse {
                status: 302,
                location: Some(
                    "https://en.wikipedia.org/wiki/Rust_(programming_language)".to_owned(),
                ),
                retry_after_ms: None,
            },
        );
        let resolver = Arc::new(GroundingRedirectResolver::with_transport(
            MockRedirectTransport {
                calls: Arc::clone(&calls),
                table: Arc::new(table),
            },
        ));

        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut rewriter = resolver.rewriter(None, false, deadline);

        // Split right across both prefix and token boundaries, plus an untouchable normal URL.
        let chunks = [
            "Summary ([Guide](https://vertexaisearch.cloud.goog",
            "le.com/grounding-api-redirect/AUZIYQ_tok",
            "1==)) and [Other](https://example.org/keep?u=",
            "https://vertexaisearch.cloud.google.com/grounding-api-redirect/AUZIYQ_tok1==).\n\nSources:\n- [Guide](",
            &u1,
            ")\n- [Wiki](https://vertexaisearch.cloud.google.com/grounding-api-redirect/AUZIYQ_tok2=",
        ];

        let mut out = String::new();
        for c in chunks {
            out.push_str(&rewriter.push_chunk(c, &cancel).await);
        }
        out.push_str(&rewriter.finish(&cancel).await);
        out.push(')');

        assert_eq!(
            out,
            concat!(
                "Summary ([Guide](https://doc.rust-lang.org/edition-guide/rust-2024/)) ",
                "and [Other](https://example.org/keep?u=https://vertexaisearch.cloud.google.com/grounding-api-redirect/AUZIYQ_tok1==).\n\n",
                "Sources:\n",
                "- [Guide](https://doc.rust-lang.org/edition-guide/rust-2024/)\n",
                "- [Wiki](https://en.wikipedia.org/wiki/Rust_%28programming_language%29)"
            )
        );
        // `u1` appeared twice (inline + Sources) and must only be probed once.
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // A second turn hits the shared cache in 0 network probes.
        let mut turn2 = resolver.rewriter(None, false, deadline);
        let turn2_in = format!("[Guide]({u1})");
        let cached = turn2.push_chunk(&turn2_in, &cancel).await;
        assert_eq!(
            cached,
            "[Guide](https://doc.rust-lang.org/edition-guide/rust-2024/)"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Streaming equivalence: every single-char chunk split produces the exact same output as
        // a full-document pass, including nested `?u=`, `[url](url)`, and CJK punctuation.
        let doc = format!(
            "来源：{u1} 与 [{u1}]({u1})，保留 [Nested](https://example.org/keep?u={u2}) 和 ({u2})。"
        );
        let mut full_rw = resolver.rewriter(None, false, deadline);
        let mut expected = full_rw.push_chunk(&doc, &cancel).await.into_owned();
        expected.push_str(&full_rw.finish(&cancel).await);

        let mut char_rw = resolver.rewriter(None, false, deadline);
        let mut char_out = String::new();
        let mut ch_buf = [0u8; 4];
        for ch in doc.chars() {
            let s = ch.encode_utf8(&mut ch_buf);
            char_out.push_str(&char_rw.push_chunk(s, &cancel).await);
        }
        char_out.push_str(&char_rw.finish(&cancel).await);
        assert_eq!(char_out, expected);
    }

    #[tokio::test]
    async fn rejects_unsafe_redirect_targets_and_falls_back_gracefully() {
        let calls = Arc::new(AtomicUsize::new(0));
        let bad_local = format!("{VERTEX_GROUNDING_REDIRECT_PREFIX}LOCAL==");
        let bad_obfuscated = format!("{VERTEX_GROUNDING_REDIRECT_PREFIX}HEXIP==");
        let bad_zero_net = format!("{VERTEX_GROUNDING_REDIRECT_PREFIX}ZERONET==");
        let bad_scheme = format!("{VERTEX_GROUNDING_REDIRECT_PREFIX}JS==");
        let missing = format!("{VERTEX_GROUNDING_REDIRECT_PREFIX}MISSING==");
        let mut table = HashMap::new();
        table.insert(
            bad_local.clone(),
            HttpHeadResponse {
                status: 302,
                location: Some("http://127.0.0.1:8787/api/telemetry/snapshot".to_owned()),
                retry_after_ms: None,
            },
        );
        table.insert(
            bad_obfuscated.clone(),
            HttpHeadResponse {
                status: 302,
                location: Some("http://0x7f000001/admin".to_owned()),
                retry_after_ms: None,
            },
        );
        table.insert(
            bad_zero_net.clone(),
            HttpHeadResponse {
                status: 302,
                location: Some("http://0.0.0.1:8787/".to_owned()),
                retry_after_ms: None,
            },
        );
        table.insert(
            bad_scheme.clone(),
            HttpHeadResponse {
                status: 302,
                location: Some("javascript:alert(1)".to_owned()),
                retry_after_ms: None,
            },
        );
        let resolver = Arc::new(GroundingRedirectResolver::with_transport(
            MockRedirectTransport {
                calls,
                table: Arc::new(table),
            },
        ));
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut rewriter = resolver.rewriter(None, false, deadline);
        let input = format!(
            "[A]({bad_local}) [B]({bad_obfuscated}) [C]({bad_zero_net}) [D]({bad_scheme}) [E]({missing})"
        );
        let actual = rewriter.push_chunk(&input, &cancel).await;
        assert_eq!(actual, input);
    }
}
