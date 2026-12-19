//! K4: federated search over configured sources. Hits are metadata from source responses;
//! opening a hit is another `request` (served from the session scope cache when present).
//! Sources are explicit owner configuration, never a default third-party scraper.
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::fetch::{Item, parse_html, wrap_untrusted};
use crate::request::{
    self, Extract, Kernel, Mode, Request, RequestError, RequestLimits, RequestScope, Resource,
};
use crate::safety::redact_url;
use crate::util;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Json,
    Searxng,
    Opensearch,
    Feed,
}

impl std::str::FromStr for SourceKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "json" | "json_api" | "api" | "jsonapi" => Ok(SourceKind::Json),
            "searxng" | "searx" | "searxng_json" => Ok(SourceKind::Searxng),
            "opensearch" | "open_search" => Ok(SourceKind::Opensearch),
            "feed" | "rss" | "atom" | "jsonfeed" => Ok(SourceKind::Feed),
            other => Err(format!("unknown search source kind {other:?}")),
        }
    }
}

/// One configured source. `url` is a template with `{query}` (and optional `{limit}`) for
/// JSON/SearXNG, a page or description URL for OpenSearch, or a feed URL for Feed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchSource {
    pub id: String,
    pub kind: SourceKind,
    #[serde(alias = "base", alias = "template")]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
}

impl SearchSource {
    pub fn new(id: impl Into<String>, kind: SourceKind, url: impl Into<String>) -> Self {
        SearchSource {
            id: id.into(),
            kind,
            url: url.into(),
            auth: None,
        }
    }

    pub fn with_auth(mut self, reference: impl Into<String>) -> Self {
        self.auth = Some(reference.into());
        self
    }

    pub fn validate(&self) -> Result<(), String> {
        let id = self.id.trim();
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err("search source id must be 1-64 letters, digits, '-', '_' or '.'".into());
        }
        let url = self.url.trim();
        if url.is_empty() || url.len() > 2048 || url.bytes().any(|b| b.is_ascii_control()) {
            return Err("search source url is empty or invalid".into());
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("search source url must be http or https".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SearchSourceConfig {
    #[serde(default)]
    pub person: Option<String>,
    #[serde(flatten)]
    pub source: SearchSource,
}

/// Validate one source's id and URL syntax.
pub fn validate_source(source: &SearchSource) -> Result<(), String> {
    source.validate()
}

/// Parse `PERISCOPE_SEARCH_SOURCES` (a JSON list of sources with optional `person`, default
/// `owner`). Validation failures name no URL values.
pub fn parse_configured_sources(raw: &str) -> Result<Vec<(String, SearchSource)>, String> {
    let list: Vec<SearchSourceConfig> =
        serde_json::from_str(raw).map_err(|_| "invalid search source configuration".to_string())?;
    let mut out = Vec::new();
    for item in list {
        item.source.validate()?;
        let person = item.person.unwrap_or_else(|| "owner".to_string());
        if person.trim().is_empty() {
            return Err("search source person must not be empty".into());
        }
        out.push((person, item.source));
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub source: String,
    pub fetched_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourceStatus {
    pub source: String,
    /// `ok`, `blocked`, `timeout` or `failed`: fixed words, never an address or error text.
    pub status: String,
    pub hits: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub query: String,
    pub hits: Vec<Hit>,
    pub sources: Vec<SourceStatus>,
}

impl SearchResult {
    /// JSON for an agent: hit titles/snippets are page-supplied and wrapped as untrusted; URLs
    /// are already redacted and source ids are configured labels.
    pub fn agent_value(&self) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(hits) = v.get_mut("hits").and_then(|x| x.as_array_mut()) {
            for h in hits {
                let Some(o) = h.as_object_mut() else { continue };
                for k in ["title", "snippet"] {
                    if let Some(Value::String(s)) = o.get_mut(k) {
                        if !s.is_empty() {
                            *s = wrap_untrusted(s);
                        }
                    }
                }
            }
        }
        v
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Fill `{query}`, `{searchTerms}`, `{limit}`/`{count}` and start placeholders; unknown
/// placeholders are dropped. Query text is always percent-encoded, never treated as URL syntax.
fn apply_template(template: &str, query: &str, limit: usize, json_query_name: bool) -> String {
    let enc = percent_encode(query);
    let mut out = String::with_capacity(template.len() + enc.len());
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let name = after[..j]
            .trim()
            .trim_start_matches('?')
            .trim_end_matches('?');
        match name {
            "query" | "q" if json_query_name => out.push_str(&enc),
            "searchTerms" => out.push_str(&enc),
            "limit" | "count" => out.push_str(&limit.to_string()),
            "startPage" | "startIndex" => out.push('1'),
            _ => {}
        }
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    out
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn resolve_url(raw: &str, base: &Url) -> Option<Url> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let mut u = match Url::parse(raw) {
        Ok(u) => u,
        Err(url::ParseError::RelativeUrlWithoutBase) => base.join(raw).ok()?,
        Err(_) => return None,
    };
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return None;
    }
    u.set_fragment(None);
    Some(u)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn clean_inline(s: &str) -> String {
    request::clean_text(s)
}

async fn fetch_with(
    kernel: &Kernel,
    source: &SearchSource,
    scope: &RequestScope,
    url: String,
    extract: Extract,
) -> Result<Resource, RequestError> {
    let mut limits = RequestLimits::from_env();
    limits.timeout = limits.timeout.min(Duration::from_secs(10));
    let mut req = Request::get(url)
        .mode(Mode::Http)
        .extract(extract)
        .limits(limits);
    if let Some(auth) = &source.auth {
        req = req.auth(auth.clone());
    }
    let res = kernel.execute(req, scope).await?;
    if res.status >= 400 {
        // Status only: never echo the response body or source address in a skip status.
        return Err(RequestError::Http(format!(
            "source returned HTTP {}",
            res.status
        )));
    }
    Ok(res)
}

fn str_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = obj.get(*k).and_then(|v| v.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn results_array(v: &Value) -> &[Value] {
    if let Some(a) = v.as_array() {
        return a;
    }
    if let Some(o) = v.as_object() {
        for k in ["results", "items", "hits", "data", "entries", "pages"] {
            if let Some(a) = o.get(k).and_then(|x| x.as_array()) {
                return a;
            }
        }
        for k in ["web", "response", "result", "payload"] {
            if let Some(inner) = o.get(k).and_then(|x| x.as_object()) {
                for k2 in ["results", "items", "hits", "data"] {
                    if let Some(a) = inner.get(k2).and_then(|x| x.as_array()) {
                        return a;
                    }
                }
            }
        }
    }
    &[]
}

fn json_hits(
    resource: &Resource,
    source: &SearchSource,
    base: &Url,
    query: &str,
    limit: usize,
    fetched_at: &str,
) -> Vec<Hit> {
    let Some(v) = resource.data.as_ref() else {
        return Vec::new();
    };
    let terms: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
    let mut hits = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in results_array(v) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let title = str_field(obj, &["title", "name", "headline", "full_name"]).unwrap_or_default();
        let raw_url =
            str_field(obj, &["url", "href", "link", "html_url", "permalink"]).unwrap_or_default();
        let Some(url) = resolve_url(&raw_url, base) else {
            continue;
        };
        let snippet = str_field(
            obj,
            &[
                "snippet",
                "content",
                "description",
                "summary",
                "body",
                "text",
                "excerpt",
            ],
        )
        .unwrap_or_default();
        let hay = format!(
            "{} {} {}",
            title.to_lowercase(),
            snippet.to_lowercase(),
            url.as_str().to_lowercase()
        );
        // Keep source-provided hits; when the source returns a broad list, prefer query matches.
        if !terms.is_empty()
            && !terms.iter().any(|t| hay.contains(t))
            && results_array(v).len() > limit
        {
            continue;
        }
        let title = clean_inline(&title);
        if title.is_empty() {
            continue;
        }
        let href = redact_url(url.as_str());
        if !seen.insert(href.clone()) {
            continue;
        }
        hits.push(Hit {
            title,
            url: href,
            snippet: truncate_chars(&clean_inline(&snippet), 240),
            source: source.id.clone(),
            fetched_at: fetched_at.to_string(),
        });
        if hits.len() >= limit {
            break;
        }
    }
    hits
}

fn html_hits(
    html: &str,
    base: &Url,
    source: &SearchSource,
    limit: usize,
    fetched_at: &str,
) -> Vec<Hit> {
    let (_title, items) = parse_html(html, base);
    let mut hits = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut i = 0usize;
    while i < items.len() && hits.len() < limit {
        if let Item::Link { text, href, .. } = &items[i] {
            let Some(url) = resolve_url(href, base) else {
                i += 1;
                continue;
            };
            if Some(&url) == Some(base) {
                i += 1;
                continue;
            }
            let title = clean_inline(text);
            if title.is_empty() {
                i += 1;
                continue;
            }
            let mut snippet = String::new();
            for it in items.iter().skip(i + 1).take(4) {
                match it {
                    Item::Text(t) => {
                        if !snippet.is_empty() {
                            snippet.push(' ');
                        }
                        snippet.push_str(t);
                    }
                    Item::Link { .. } | Item::Heading { .. } => break,
                    _ => {}
                }
            }
            let href = redact_url(url.as_str());
            if seen.insert(href.clone()) {
                hits.push(Hit {
                    title,
                    url: href,
                    snippet: truncate_chars(&clean_inline(&snippet), 240),
                    source: source.id.clone(),
                    fetched_at: fetched_at.to_string(),
                });
            }
        }
        i += 1;
    }
    hits
}

fn html_hits_dedup(hits: Vec<Hit>) -> Vec<Hit> {
    hits
}

async fn open_search_info(
    kernel: &Kernel,
    source: &SearchSource,
    scope: &RequestScope,
) -> Result<(String, String), RequestError> {
    let source_url = Url::parse(&source.url)
        .map_err(|_| RequestError::BadUrl("invalid search source url".into()))?;
    let lower_path = source_url.path().to_ascii_lowercase();
    let (xml, base) = if lower_path.ends_with(".xml") || lower_path.contains("opensearch") {
        let r = fetch_with(kernel, source, scope, source.url.clone(), Extract::Raw).await?;
        let base = Url::parse(&r.final_url)
            .or_else(|_| Ok::<Url, ()>(source_url.clone()))
            .map_err(|_| RequestError::BadUrl("invalid opensearch base".into()))?;
        (r.text, base)
    } else {
        // Fetch the configured page raw to find its declared OpenSearch description link.
        let page = fetch_with(kernel, source, scope, source.url.clone(), Extract::Raw).await?;
        let mut desc_href: Option<String> = None;
        for attrs in request::html_link_attrs(&page.text) {
            let rel = request::attr_value(&attrs, "rel").to_ascii_lowercase();
            let ty = request::attr_value(&attrs, "type").to_ascii_lowercase();
            let href = request::attr_value(&attrs, "href");
            if rel.split_whitespace().any(|r| r == "search")
                && ty.contains("opensearchdescription")
                && !href.is_empty()
            {
                desc_href = Some(href.to_string());
                break;
            }
        }
        let href = desc_href.ok_or_else(|| {
            RequestError::Extract("no OpenSearch description link on the source page".into())
        })?;
        let desc_url = resolve_url(&href, &source_url)
            .ok_or_else(|| RequestError::BadUrl("invalid OpenSearch description url".into()))?;
        let r = fetch_with(kernel, source, scope, desc_url.to_string(), Extract::Raw).await?;
        let base = Url::parse(&r.final_url)
            .or_else(|_| Ok::<Url, ()>(desc_url.clone()))
            .map_err(|_| RequestError::BadUrl("invalid opensearch base".into()))?;
        (r.text, base)
    };
    // OpenSearch description XML: pick the first declared Url template, preferring text/html.
    let mut chosen: Option<(String, String)> = None;
    for attrs in request::html_tag_attrs(&xml, "url") {
        let template = request::attr_value(&attrs, "template");
        if template.is_empty() {
            continue;
        }
        let ty = request::attr_value(&attrs, "type").to_ascii_lowercase();
        let template = xml_unescape(template);
        if ty.contains("html") {
            chosen = Some((template, ty));
            break;
        }
        if chosen.is_none() {
            chosen = Some((template, ty));
        }
    }
    let (template, ty) = chosen.ok_or_else(|| {
        RequestError::Extract("OpenSearch description has no Url template".into())
    })?;
    // Resolve relative templates after placeholder substitution using the description base.
    Ok((template, format!("{}|{}", base.as_str(), ty)))
}

async fn run_source(
    kernel: &Kernel,
    source: &SearchSource,
    query: &str,
    limit: usize,
    scope: &RequestScope,
) -> Result<Vec<Hit>, RequestError> {
    let fetched_at = util::iso_now();
    match source.kind {
        SourceKind::Json | SourceKind::Searxng => {
            let template = if source.kind == SourceKind::Searxng {
                let base = source.url.trim().trim_end_matches('/');
                if source.url.contains('{') {
                    source.url.clone()
                } else if base.ends_with("/search") {
                    format!("{base}?q={{query}}&format=json")
                } else {
                    format!("{base}/search?q={{query}}&format=json")
                }
            } else {
                if !source.url.contains('{') {
                    return Err(RequestError::BadUrl(
                        "json search source url needs a {query} template".into(),
                    ));
                }
                source.url.clone()
            };
            if !template.contains("{query}")
                && !template.contains("{q}")
                && !template.contains("{searchTerms}")
            {
                return Err(RequestError::BadUrl(
                    "search source template has no query placeholder".into(),
                ));
            }
            let url = apply_template(&template, query, limit, true);
            let res = fetch_with(kernel, source, scope, url, Extract::Auto).await?;
            let base = Url::parse(&res.final_url).unwrap_or_else(|_| {
                Url::parse(&source.url)
                    .unwrap_or_else(|_| Url::parse("https://search.invalid/").unwrap())
            });
            Ok(json_hits(&res, source, &base, query, limit, &fetched_at))
        }
        SourceKind::Feed => {
            let res = fetch_with(kernel, source, scope, source.url.clone(), Extract::Auto).await?;
            if res.kind != crate::request::Kind::Feed {
                return Err(RequestError::Extract(
                    "feed source did not return a feed".into(),
                ));
            }
            let base =
                Url::parse(&res.final_url).unwrap_or_else(|_| Url::parse(&source.url).unwrap());
            let terms: Vec<String> = query
                .split_whitespace()
                .map(|t| t.to_lowercase())
                .filter(|t| !t.is_empty())
                .collect();
            let mut hits = Vec::new();
            if let Some(items) = res
                .data
                .as_ref()
                .and_then(|d| d.get("items"))
                .and_then(|x| x.as_array())
            {
                for item in items {
                    let Some(obj) = item.as_object() else {
                        continue;
                    };
                    let title = obj
                        .get("title")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    let raw_url = obj.get("url").and_then(|x| x.as_str()).unwrap_or("");
                    let Some(url) = resolve_url(raw_url, &base) else {
                        continue;
                    };
                    let summary = obj
                        .get("summary")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    let hay = format!(
                        "{} {} {}",
                        title.to_lowercase(),
                        summary.to_lowercase(),
                        url.as_str().to_lowercase()
                    );
                    if !terms.is_empty() && !terms.iter().any(|t| hay.contains(t)) {
                        continue;
                    }
                    if title.trim().is_empty() {
                        continue;
                    }
                    hits.push(Hit {
                        title: truncate_chars(&clean_inline(&title), 200),
                        url: redact_url(url.as_str()),
                        snippet: truncate_chars(&clean_inline(&summary), 240),
                        source: source.id.clone(),
                        fetched_at: fetched_at.clone(),
                    });
                    if hits.len() >= limit {
                        break;
                    }
                }
            }
            Ok(hits)
        }
        SourceKind::Opensearch => {
            let (template, encoded) = open_search_info(kernel, source, scope).await?;
            let (base_str, ty) = encoded
                .split_once('|')
                .unwrap_or((&source.url, "text/html"));
            let base = Url::parse(base_str).unwrap_or_else(|_| Url::parse(&source.url).unwrap());
            let rendered = apply_template(&template, query, limit, false);
            let search_url = resolve_url(&rendered, &base)
                .ok_or_else(|| RequestError::BadUrl("invalid OpenSearch search url".into()))?;
            let res =
                fetch_with(kernel, source, scope, search_url.to_string(), Extract::Raw).await?;
            if res.kind == crate::request::Kind::Json || res.data.is_some() {
                Ok(json_hits(
                    &res,
                    source,
                    &search_url,
                    query,
                    limit,
                    &fetched_at,
                ))
            } else if ty.contains("json") {
                let v: Value = serde_json::from_str(&res.text).map_err(|_| {
                    RequestError::Extract("OpenSearch JSON could not be parsed".into())
                })?;
                let mut r = res;
                r.data = Some(v);
                Ok(json_hits(
                    &r,
                    source,
                    &search_url,
                    query,
                    limit,
                    &fetched_at,
                ))
            } else {
                let hits = html_hits(&res.text, &search_url, source, limit, &fetched_at);
                Ok(html_hits_dedup(hits))
            }
        }
    }
}

fn rank_score(hit: &Hit, query: &str) -> i32 {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return 0;
    }
    let title = hit.title.to_lowercase();
    let url = hit.url.to_lowercase();
    let snippet = hit.snippet.to_lowercase();
    if title == q {
        100
    } else if title.contains(&q) {
        80
    } else if url.contains(&q) {
        60
    } else if snippet.contains(&q) {
        40
    } else if q.split_whitespace().any(|t| title.contains(t)) {
        30
    } else if q.split_whitespace().any(|t| snippet.contains(t)) {
        10
    } else {
        0
    }
}

/// Query every chosen source in parallel with per-source failure isolation. Each source that
/// errors is reported as blocked/failed/timeout; it never fails the whole search or leaks its URL.
pub async fn federated(
    kernel: &Kernel,
    scope: &RequestScope,
    sources: &[SearchSource],
    query: &str,
    limit: usize,
) -> SearchResult {
    let limit = limit.clamp(1, 50);
    let mut futures = Vec::new();
    for (idx, source) in sources.iter().enumerate() {
        let source = source.clone();
        let kernel = kernel.clone();
        let scope = scope.clone();
        let query = query.to_string();
        futures.push(async move {
            let outcome = tokio::time::timeout(
                Duration::from_secs(12),
                run_source(&kernel, &source, &query, limit, &scope),
            )
            .await;
            match outcome {
                Ok(Ok(hits)) => (idx, source, Ok(hits)),
                Ok(Err(e)) => {
                    let status = if e.is_blocked() { "blocked" } else { "failed" };
                    (idx, source, Err(status))
                }
                Err(_) => (idx, source, Err("timeout")),
            }
        });
    }
    let outcomes = futures_util::future::join_all(futures).await;
    let mut ranked: Vec<(i32, usize, Hit)> = Vec::new();
    let mut statuses = Vec::with_capacity(outcomes.len());
    for (idx, source, outcome) in outcomes {
        match outcome {
            Ok(hits) => {
                statuses.push(SourceStatus {
                    source: source.id.clone(),
                    status: "ok".into(),
                    hits: hits.len(),
                });
                for hit in hits {
                    let score = rank_score(&hit, query);
                    ranked.push((score, idx, hit));
                }
            }
            Err(status) => statuses.push(SourceStatus {
                source: source.id.clone(),
                status: status.into(),
                hits: 0,
            }),
        }
    }
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.title.to_lowercase().cmp(&b.2.title.to_lowercase()))
            .then(a.2.url.cmp(&b.2.url))
    });
    let hits = ranked.into_iter().take(limit).map(|(_, _, h)| h).collect();
    SearchResult {
        query: query.to_string(),
        hits,
        sources: statuses,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_encode_query_and_fill_placeholders() {
        let t = "http://x.test/search?q={query}&limit={limit}";
        assert_eq!(
            apply_template(t, "a b&c/d", 5, true),
            "http://x.test/search?q=a%20b%26c%2Fd&limit=5"
        );
        let ot = "/search?q={searchTerms}&count={count}&startPage={startPage}&opt={?ignored}";
        assert_eq!(
            apply_template(ot, "rust", 3, false),
            "/search?q=rust&count=3&startPage=1&opt="
        );
    }

    #[test]
    fn json_results_parse_common_shapes_and_rank() {
        let v = serde_json::json!({"results": [{"title": "Rust Book", "url": "https://doc.rust-lang.org/book", "content": "The Rust book"}, {"title": "Other", "url": "https://example.com/x", "content": "unrelated"}]});
        let res = Resource {
            id: "x".into(),
            url: "http://search.test/".into(),
            final_url: "http://search.test/".into(),
            status: 200,
            content_type: Some("application/json".into()),
            fetched_at: "t".into(),
            from_cache: false,
            etag: None,
            title: None,
            kind: crate::request::Kind::Json,
            data: Some(v),
            links: vec![],
            text: String::new(),
            bytes: 0,
            truncated: false,
            needs_render: None,
            needs_person: false,
            last_modified: None,
            cache_control: None,
            vary: None,
        };
        let src = SearchSource::new("s", SourceKind::Json, "http://search.test/?q={query}");
        let base = Url::parse("http://search.test/").unwrap();
        let hits = json_hits(&res, &src, &base, "rust", 10, "t");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Rust Book");
        assert_eq!(hits[0].source, "s");
        assert!(rank_score(&hits[0], "rust") > rank_score(&hits[1], "rust"));
    }

    #[test]
    fn search_sources_parse_and_validate_config() {
        let raw = r#"[{"id":"searx","kind":"searxng","url":"http://searx.test"},{"person":"alice","id":"api","kind":"json","url":"http://api.test/search?q={query}"}]"#;
        let parsed = parse_configured_sources(raw).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "owner");
        assert_eq!(parsed[1].0, "alice");
        assert_eq!(parsed[0].1.kind, SourceKind::Searxng);
        assert!(
            parse_configured_sources(r#"[{"id":"bad id","kind":"json","url":"http://x.test"}]"#)
                .is_err()
        );
        assert!(
            parse_configured_sources(r#"[{"id":"x","kind":"json","url":"file:///etc/passwd"}]"#)
                .is_err()
        );
    }
}
