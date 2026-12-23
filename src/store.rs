use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;

use url::Url;

use crate::net::{data_dir, now, site_name, write_private};
use crate::page::url_key;

const KEPT_VISITS: usize = 3000;

#[derive(Clone)]
pub struct Visit {
    pub url: Url,
    pub title: String,
    pub when: u64,
    pub count: u32,
}

pub struct Store {
    visits: Vec<Visit>,
    known: HashMap<String, usize>,
    opened: HashMap<String, HashSet<u64>>,
    path: PathBuf,
}

fn parse_line(line: &str) -> Option<(u64, Url, String, Option<String>)> {
    let mut parts = line.split('\t');
    let when = parts.next()?.parse().ok()?;
    let url = Url::parse(parts.next()?).ok()?;

    let title = parts.next().unwrap_or("").to_string();

    Some((when, url, title, parts.next().map(str::to_string)))
}

fn line_for(when: u64, url: &Url, title: &str) -> String {
    format!("{when}\t{url}\t{}\n", title.replace(['\t', '\n', '\r'], " "))
}

impl Store {
    pub fn open() -> Store {
        let path = data_dir().join("history.tsv");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut store = Store { visits: Vec::new(), known: HashMap::new(), opened: HashMap::new(), path };
        let total = text.lines().count();
        for (when, mut url, title, from) in text.lines().skip(total.saturating_sub(KEPT_VISITS)).filter_map(parse_line) {
            url.set_fragment(None);
            store.record(when, &url, &title);
            store.remember_link(&url, from);
        }

        if total > KEPT_VISITS * 2 {
            let kept: String = store.visits.iter().map(|visit| line_for(visit.when, &visit.url, &visit.title)).collect();
            let _ = write_private(&store.path, kept.as_bytes());
        }

        store
    }

    fn record(&mut self, when: u64, url: &Url, title: &str) {
        let index = self.known.get(url.as_str()).copied();
        if let Some(visit) = index.and_then(|index| self.visits.get_mut(index)) {
            visit.when = when;
            visit.count += 1;
            visit.title = title.to_string();
            return;
        }

        self.known.insert(url.to_string(), self.visits.len());
        self.visits.push(Visit { url: url.clone(), title: title.to_string(), when, count: 1 });
    }

    fn remember_link(&mut self, url: &Url, from: Option<String>) {
        for site in from.into_iter().chain(site_name(url)) {
            self.opened.entry(site).or_default().insert(url_key(url));
        }
    }

    pub fn visited_from(&self, url: &Url) -> Vec<u64> {
        let known = site_name(url).and_then(|site| self.opened.get(&site));

        known.map_or(Vec::new(), |links| links.iter().copied().collect())
    }

    pub fn add(&mut self, url: &Url, title: &str, from: Option<String>) {
        if !matches!(url.scheme(), "http" | "https" | "file") {
            return;
        }

        let when = now();
        let mut url = url.clone();
        url.set_fragment(None);
        self.record(when, &url, title);
        if !self.path.exists() {
            let _ = write_private(&self.path, b"");
        }

        let file = std::fs::OpenOptions::new().append(true).open(&self.path);
        if let Ok(mut file) = file {
            let line = line_for(when, &url, title);
            let source = from.as_ref().map(|site| format!("\t{site}")).unwrap_or_default();
            let _ = file.write_all(format!("{}{source}\n", line.trim_end_matches('\n')).as_bytes());
        }

        self.remember_link(&url, from);
    }

    pub fn clear(&mut self) {
        self.visits.clear();
        self.known.clear();
        self.opened.clear();
        let _ = std::fs::remove_file(&self.path);
    }

    pub fn recent(&self, count: usize) -> Vec<Visit> {
        self.sorted(count, |visit| visit.when)
    }

    pub fn frequent(&self, count: usize) -> Vec<Visit> {
        let mut found = self.sorted(self.visits.len(), |visit| visit.count as u64);
        found.retain(|visit| visit.count > 1);
        found.truncate(count);
        if found.len() < 3 {
            found.clear();
        }

        found
    }

    fn sorted(&self, count: usize, rank: impl Fn(&Visit) -> u64) -> Vec<Visit> {
        let mut found: Vec<&Visit> = self.visits.iter().collect();
        found.sort_by_key(|visit| std::cmp::Reverse((rank(visit), visit.when)));

        found.into_iter().take(count).cloned().collect()
    }

    pub fn suggest(&self, typed: &str, count: usize) -> Vec<Visit> {
        let typed = typed.trim().to_lowercase();
        if typed.is_empty() {
            return Vec::new();
        }

        let score = |visit: &Visit| {
            let address = visit.url.as_str().to_lowercase();
            let short = address.split_once("://").map_or("", |(_, rest)| rest).trim_start_matches("www.");
            let title = visit.title.to_lowercase();
            let fits = match (short.starts_with(&typed), title.starts_with(&typed), typed.len() > 1) {
                (true, _, _) => 1000,
                (_, true, _) => 600,
                (_, _, true) if title.contains(&typed) || short.contains(&typed) => 200,
                _ => return None,
            };

            Some(fits + visit.count.min(100) as u64 * 4)
        };
        let mut found: Vec<(u64, &Visit)> = self.visits.iter().filter_map(|visit| Some((score(visit)?, visit))).collect();
        found.sort_by_key(|(points, visit)| std::cmp::Reverse((*points, visit.when)));

        found.into_iter().take(count).map(|(_, visit)| visit.clone()).collect()
    }
}
