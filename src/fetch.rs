//! Network lookups: doi.org content negotiation, Open Library, Google Books.

use crate::entry::Entry;
use crate::metadata;
use anyhow::{Context, Result, anyhow, bail};
use reqwest::blocking::Client;
use reqwest::header::ACCEPT;
use serde_json::Value;
use std::time::Duration;

#[derive(Clone)]
pub struct Fetcher {
    client: Client,
}

impl Fetcher {
    pub fn new() -> Result<Self> {
        // Crossref asks API clients to identify themselves; an optional contact
        // address (POLYREF_MAILTO) puts requests in their "polite" pool.
        let ua = match std::env::var("POLYREF_MAILTO") {
            Ok(m) if !m.is_empty() => format!("polyref/{} (mailto:{m})", env!("CARGO_PKG_VERSION")),
            _ => format!("polyref/{}", env!("CARGO_PKG_VERSION")),
        };
        let client = Client::builder()
            .user_agent(ua)
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { client })
    }

    /// Send, retrying on 429/503 (rate limiting) with Retry-After or exponential backoff.
    fn send_with_retry(
        &self,
        build: impl Fn() -> reqwest::blocking::RequestBuilder,
    ) -> Result<reqwest::blocking::Response> {
        const ATTEMPTS: u32 = 4;
        for attempt in 0.. {
            let resp = build().send()?;
            let status = resp.status();
            let limited = status == reqwest::StatusCode::TOO_MANY_REQUESTS
                || status == reqwest::StatusCode::SERVICE_UNAVAILABLE;
            if !limited || attempt + 1 >= ATTEMPTS {
                return Ok(resp);
            }
            let wait = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                .unwrap_or(2u64.pow(attempt + 1))
                .min(60);
            eprintln!("  rate limited by {}; retrying in {wait} s", resp.url().host_str().unwrap_or("server"));
            std::thread::sleep(Duration::from_secs(wait));
        }
        unreachable!()
    }

    /// GET a JSON document (retrying on rate limits). `Ok(None)` for 404.
    pub(crate) fn get_json(&self, url: &str, query: &[(&str, &str)]) -> Result<Option<Value>> {
        let resp = self.send_with_retry(|| self.client.get(url).query(query))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(resp.error_for_status()?.json()?))
    }

    /// Single-attempt JSON GET for services that rate-limit hard without an API
    /// key: a 429 is reported as an error instead of waiting.
    pub(crate) fn get_json_once(&self, url: &str, query: &[(&str, &str)]) -> Result<Option<Value>> {
        let resp = self.client.get(url).query(query).send()?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            bail!("rate limited");
        }
        Ok(Some(resp.error_for_status()?.json()?))
    }

    /// GET a text document (retrying on rate limits).
    pub(crate) fn get_text(&self, url: &str, query: &[(&str, &str)]) -> Result<String> {
        Ok(self.send_with_retry(|| self.client.get(url).query(query))?.error_for_status()?.text()?)
    }

    /// Resolve any registered DOI (Crossref, DataCite, mEDRA...) to CSL-JSON.
    pub fn doi(&self, doi: &str) -> Result<Entry> {
        let resp = self
            .send_with_retry(|| {
                self.client
                    .get(format!("https://doi.org/{doi}"))
                    .header(ACCEPT, "application/vnd.citationstyles.csl+json")
            })
            .with_context(|| format!("contacting doi.org for {doi}"))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            bail!("DOI {doi} is not registered");
        }
        let resp = resp.error_for_status()?;
        let csl: Value = resp
            .json()
            .with_context(|| format!("doi.org returned no CSL-JSON for {doi}"))?;
        Ok(metadata::from_csl(&csl))
    }

    /// Crossref bibliographic search; returns the DOI of the first hit that
    /// passes `metadata::search_hit_matches` for this query.
    pub fn search(&self, query: &str) -> Result<Option<String>> {
        let v: Value = self
            .send_with_retry(|| {
                self.client
                    .get("https://api.crossref.org/works")
                    .query(&[("query.bibliographic", query), ("rows", "5")])
            })?
            .error_for_status()?
            .json()?;
        let items = v.pointer("/message/items").and_then(Value::as_array);
        Ok(items.into_iter().flatten().find_map(|item| {
            metadata::search_hit_matches(query, item)
                .then(|| item.get("DOI").and_then(Value::as_str).map(str::to_string))
                .flatten()
        }))
    }

    /// arXiv preprints have DataCite DOIs of the form 10.48550/arXiv.<id>.
    pub fn arxiv(&self, id: &str) -> Result<Entry> {
        self.doi(&format!("10.48550/arXiv.{id}"))
    }

    /// Open Library first, Google Books as fallback.
    pub fn isbn(&self, isbn: &str) -> Result<Entry> {
        match self.openlibrary(isbn) {
            Ok(Some(e)) => return Ok(e),
            Ok(None) => {}
            Err(e) => eprintln!("  Open Library failed ({e:#}); trying Google Books"),
        }
        self.google_books(isbn)?
            .ok_or_else(|| anyhow!("no record found for ISBN {isbn}"))
    }

    fn openlibrary(&self, isbn: &str) -> Result<Option<Entry>> {
        let key = format!("ISBN:{isbn}");
        let v: Value = self
            .client
            .get("https://openlibrary.org/api/books")
            .query(&[("bibkeys", key.as_str()), ("format", "json"), ("jscmd", "data")])
            .send()?
            .error_for_status()?
            .json()?;
        Ok(v.get(&key).map(|rec| metadata::from_openlibrary(rec, isbn)))
    }

    fn google_books(&self, isbn: &str) -> Result<Option<Entry>> {
        let v: Value = self
            .client
            .get("https://www.googleapis.com/books/v1/volumes")
            .query(&[("q", format!("isbn:{isbn}"))])
            .send()?
            .error_for_status()?
            .json()?;
        Ok(v
            .pointer("/items/0/volumeInfo")
            .map(|info| metadata::from_google_books(info, isbn)))
    }
}
