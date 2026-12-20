use std::collections::{HashMap, HashSet};

use crate::groups::Groups;
use crate::ids::TabId;
use crate::omnibox::url::host_of;

#[derive(Clone, Debug, PartialEq)]
pub struct PanelTab {
    pub id: TabId,
    pub title: String,
    pub url: String,
    pub used_at: i64,
}

pub fn group_tab_ids(groups: &Groups, group: &str) -> Vec<TabId> {
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for g in groups.values() {
        if let Some(parent) = &g.parent_id {
            children
                .entry(parent.as_str())
                .or_default()
                .push(g.id.as_str());
        }
    }
    let mut seen_groups: HashSet<&str> = HashSet::new();
    let mut seen_tabs: HashSet<&TabId> = HashSet::new();
    let mut out = Vec::new();
    let mut stack = vec![group];
    while let Some(id) = stack.pop() {
        let Some(g) = groups.get(id) else {
            continue;
        };
        if !seen_groups.insert(id) {
            continue;
        }
        for tab in &g.tab_ids {
            if seen_tabs.insert(tab) {
                out.push(tab.clone());
            }
        }
        if let Some(kids) = children.get(id) {
            stack.extend(kids.iter().rev());
        }
    }
    out
}

pub fn by_recent_use(mut rows: Vec<PanelTab>) -> Vec<PanelTab> {
    rows.sort_by_key(|row| std::cmp::Reverse(row.used_at));
    rows
}

fn words(lowered: &str) -> Vec<&str> {
    lowered
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|w| !w.is_empty())
        .collect()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut wanted = needle.chars().peekable();
    for c in haystack
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        if wanted.peek() == Some(&c) {
            wanted.next();
        }
    }
    wanted.peek().is_none()
}

fn score_lowered<'a>(q: &str, q_words: impl Iterator<Item = &'a str>, t: &str) -> f64 {
    if q.is_empty() {
        return 0.0;
    }
    if t == q {
        return 1000.0;
    }
    let tw = words(t);
    let mut score: f64 = if t.starts_with(q) { 200.0 } else { 0.0 };
    for token in q_words {
        let len = token.chars().count() as f64;
        if let Some(i) = tw.iter().position(|w| w.starts_with(token)) {
            score += 60.0 + len * 4.0 - i as f64 * 2.0;
        } else if len >= 3.0 && t.contains(token) {
            score += 25.0 + len;
        } else if len >= 2.0 && is_subsequence(token, t) {
            score += 8.0;
        } else {
            return 0.0;
        }
    }
    score - tw.len() as f64
}

fn ascii_contains(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.len() > haystack.len() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(needle_lower.len())
        .any(|window| window.eq_ignore_ascii_case(needle_lower.as_bytes()))
}

fn ascii_subsequence(haystack: &str, needle_lower: &str) -> bool {
    let needle = needle_lower.as_bytes();
    let mut at = 0;
    for byte in haystack.bytes() {
        if at < needle.len() && byte.to_ascii_lowercase() == needle[at] {
            at += 1;
        }
    }
    at == needle.len()
}

fn score_ascii<'a>(q: &str, q_words: impl Iterator<Item = &'a str>, t: &str) -> f64 {
    if q.is_empty() {
        return 0.0;
    }
    if t.eq_ignore_ascii_case(q) {
        return 1000.0;
    }
    let tw: Vec<&str> = t
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut score: f64 = if t.len() >= q.len() && t[..q.len()].eq_ignore_ascii_case(q) {
        200.0
    } else {
        0.0
    };
    for token in q_words {
        let len = token.len() as f64;
        if let Some(i) = tw
            .iter()
            .position(|w| w.len() >= token.len() && w[..token.len()].eq_ignore_ascii_case(token))
        {
            score += 60.0 + len * 4.0 - i as f64 * 2.0;
        } else if len >= 3.0 && ascii_contains(t, token) {
            score += 25.0 + len;
        } else if len >= 2.0 && ascii_subsequence(t, token) {
            score += 8.0;
        } else {
            return 0.0;
        }
    }
    score - tw.len() as f64
}

pub fn fuzzy_score(query: &str, text: &str) -> f64 {
    FuzzyQuery::new(query).score_text(text)
}

pub struct FuzzyQuery {
    lowered: String,
    words: Vec<String>,
}

impl FuzzyQuery {
    pub fn new(query: &str) -> Self {
        let lowered = query.trim().to_lowercase();
        let words = words(&lowered).into_iter().map(str::to_owned).collect();
        Self { lowered, words }
    }

    pub fn score(&self, lowered_text: &str) -> f64 {
        score_lowered(
            &self.lowered,
            self.words.iter().map(String::as_str),
            lowered_text,
        )
    }

    pub fn score_text(&self, text: &str) -> f64 {
        if self.lowered.is_ascii() && text.is_ascii() {
            score_ascii(&self.lowered, self.words.iter().map(String::as_str), text)
        } else {
            self.score(&text.to_lowercase())
        }
    }
}

fn contains_lowered(q_lowered: &str, text: &str) -> bool {
    if q_lowered.is_ascii() && text.is_ascii() {
        ascii_contains(text, q_lowered)
    } else {
        text.to_lowercase().contains(q_lowered)
    }
}

pub fn matching_rows(query: &str, rows: &[PanelTab]) -> Vec<PanelTab> {
    let prepared = FuzzyQuery::new(query);
    if prepared.lowered.is_empty() {
        return rows.to_vec();
    }
    let q = &prepared.lowered;
    let mut scored: Vec<(f64, usize, &PanelTab)> = rows
        .iter()
        .enumerate()
        .filter_map(|(order, row)| {
            let host = host_of(&row.url);
            let score = prepared
                .score_text(&row.title)
                .max(prepared.score(&host) * 0.9)
                .max(prepared.score_text(&row.url) * 0.6);
            let contains = contains_lowered(q, &row.title) || contains_lowered(q, &row.url);
            let score = if score > 0.0 {
                score
            } else if contains {
                1.0
            } else {
                0.0
            };
            (score > 0.0).then_some((score, order, row))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, row)| row.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, title: &str, url: &str, used_at: i64) -> PanelTab {
        PanelTab {
            id: TabId::new(id),
            title: title.into(),
            url: url.into(),
            used_at,
        }
    }

    #[test]
    fn rows_sort_by_recent_use_and_match_titles_before_urls() {
        let rows = by_recent_use(vec![
            row("a", "Pull requests", "https://github.com/pulls", 1),
            row("b", "Inbox", "https://mail.google.com/", 3),
            row("c", "Docs", "https://docs.example/pull", 2),
        ]);
        assert_eq!(rows[0].id.as_str(), "b");
        let found = matching_rows("pull", &rows);
        assert_eq!(found[0].id.as_str(), "a");
        assert_eq!(found.len(), 2);
        assert!(matching_rows("zzz", &rows).is_empty());
        assert_eq!(matching_rows("  ", &rows).len(), 3);
    }

    #[test]
    fn fuzzy_scores_follow_the_core_rules() {
        assert_eq!(fuzzy_score("inbox", "Inbox"), 1000.0);
        assert!(fuzzy_score("gh", "GitHub") > 0.0);
        assert_eq!(fuzzy_score("xq", "GitHub"), 0.0);
    }
}
