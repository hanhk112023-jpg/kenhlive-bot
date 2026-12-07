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
                    family_of
                        .entry(platform.clone())
                        .or_insert_with(|| family.clone());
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
    let host = if let Some(rest) = authority.strip_prefix('[') {
        // Bracketed IPv6 literal: the colons are part of the host.
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    }
    .trim();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_adds_scheme_only_when_missing() {
        assert_eq!(normalize(" link4m.org/go/x "), "https://link4m.org/go/x");
        assert_eq!(normalize("https://a.b/c"), "https://a.b/c");
        assert_eq!(normalize(""), "");
    }

    #[test]
    fn host_of_strips_userinfo_port_and_www() {
        assert_eq!(host_of("https://www.Link4m.org:8080/a?b=1"), "link4m.org");
        assert_eq!(host_of("https://user:pass@a.b.com/x"), "a.b.com");
        assert_eq!(host_of("link4m.org/go/x"), "link4m.org");
        assert_eq!(host_of("[2606:4700::1]:443/x"), "2606:4700::1");
    }

    #[test]
    fn valid_url_needs_scheme_and_host() {
        assert!(valid_url("https://a.b/x"));
        assert!(!valid_url("a.b/x"));
        assert!(!valid_url("https://"));
    }

    #[test]
    fn short_host_falls_back_to_the_url() {
        assert_eq!(short_host("https://www.a.b/x"), "a.b");
        assert_eq!(short_host("not a url"), "not a url");
    }

    #[test]
    fn lookup_matches_exact_and_subdomain() {
        let support = Support::load();
        assert!(support.domain_count() > 0);
        let host = support.domains.keys().next().unwrap().clone();
        assert!(support.lookup(&format!("https://{host}/x")).known);
        assert!(support.lookup(&format!("https://sub.{host}/x")).known);
        assert!(
            !support
                .lookup("https://definitely-not-listed.invalid/x")
                .known
        );
    }

    #[test]
    fn search_filters_by_platform_or_domain() {
        let support = Support::load();
        let all = support.search("", 10);
        assert_eq!(all.len(), 10.min(support.platform_count()));
        let first = &all[0].0;
        let hit = support.search(first, 200);
        assert!(hit.iter().any(|(p, _, _)| p == first));
        assert!(support.search("no-such-platform-xyz", 10).is_empty());
    }
}
