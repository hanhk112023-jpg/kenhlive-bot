//! Supported-platform lookup, ported from `vnbypass/support.py`.
//!
//! The list itself is generated from https://vnbypass.com/supported by
//! `tools/refresh_supported.py` and shipped as `data/supported.json`; this
//! module only interprets it. The server validates the URL before it
//! validates the Turnstile token, and a solve is the expensive part, so a
//! local "known host" check is worth having - but no link is ever refused for
//! not being listed.
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Match {
    pub host: String,
    pub known: bool,
    pub platforms: Vec<String>,
    pub engine: String,
}

pub struct Support {
    engines: Vec<(String, String, Vec<String>)>,
    domains: HashMap<String, Vec<String>>,
    family_of: HashMap<String, String>,
}

const DATA: &str = include_str!("../data/supported.json");

impl Support {
    pub fn load() -> Self {
        let data: Value = serde_json::from_str(DATA).unwrap_or(Value::Null);
        let mut engines: Vec<(String, String, Vec<String>)> = Vec::new();
        let mut family_of: HashMap<String, String> = HashMap::new();
        if let Some(rows) = data.get("engines").and_then(Value::as_array) {
            for row in rows {
                let Some(row) = row.as_array() else { continue };
                if row.len() != 3 {
                    continue;
                }
                let family = row[0].as_str().unwrap_or("").to_string();
                let platform = row[1].as_str().unwrap_or("").to_string();
                let domains: Vec<String> = row[2]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if !platform.is_empty() && !domains.is_empty() {
                    // A platform can be listed under two families; the first
                    // listing wins, as in the Python version.
                    family_of.entry(platform.clone()).or_insert_with(|| family.clone());
                    engines.push((family, platform, domains));
                }
            }
        }
        let mut domains: HashMap<String, Vec<String>> = HashMap::new();
        if let Some(map) = data.get("domains").and_then(Value::as_object) {
            for (host, names) in map {
                let list: Vec<String> = names
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if !list.is_empty() {
                    domains.insert(host.to_lowercase(), list);
                }
            }
        }
        Self {
            engines,
            domains,
            family_of,
        }
    }

    pub fn platform_count(&self) -> usize {
        self.engines.len()
    }

    pub fn domain_count(&self) -> usize {
        self.domains.len()
    }

    pub fn lookup(&self, url: &str) -> Match {
        let host = host_of(url);
        if host.is_empty() {
            return Match {
                host: String::new(),
                known: false,
                platforms: vec![],
                engine: String::new(),
            };
        }
        if let Some(platforms) = self.domains.get(&host) {
            return self.make_match(host, platforms);
        }
        // auth.platoboost.app is listed; a subdomain of it should match too.
        let parts: Vec<&str> = host.split('.').collect();
        if parts.len() > 2 {
            for i in 1..parts.len() - 1 {
                let candidate = parts[i..].join(".");
                if let Some(platforms) = self.domains.get(&candidate) {
                    return self.make_match(host, platforms);
                }
            }
        }
        Match {
            host,
            known: false,
            platforms: vec![],
            engine: String::new(),
        }
    }

    fn make_match(&self, host: String, platforms: &[String]) -> Match {
        let engine = platforms
            .first()
            .and_then(|p| self.family_of.get(p))
            .cloned()
            .unwrap_or_default();
        Match {
            host,
            known: true,
            platforms: platforms.to_vec(),
            engine,
        }
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<(String, Vec<String>, String)> {
        let q = query.trim().to_lowercase();
        let mut out = Vec::new();
        for (family, platform, domains) in &self.engines {
            let haystack = format!("{platform} {}", domains.join(" ")).to_lowercase();
            if q.is_empty() || haystack.contains(&q) {
                out.push((platform.clone(), domains.clone(), family.clone()));
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }
}

pub fn normalize(raw: &str) -> String {
    let text = raw.trim();
    if text.is_empty() {
        return String::new();
    }
    if !text.contains("://") {
        format!("https://{}", text.trim_start_matches('/'))
    } else {
        text.to_string()
    }
}

pub fn host_of(url: &str) -> String {
    // A deliberately small parse: scheme, then up to the first /, ? or #, then
    // strip userinfo and port. Avoids pulling in a URL crate for one host.
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let mut host = host.to_lowercase();
    host = host.trim_matches('.').to_string();
    if let Some(stripped) = host.strip_prefix("www.") {
        host = stripped.to_string();
    }
    host
}

pub fn valid_url(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://")) && !host_of(url).is_empty()
}

pub fn short_host(url: &str) -> String {
    let host = host_of(url);
    if host.is_empty() {
        url.chars().take(40).collect()
    } else {
        host
    }
}
