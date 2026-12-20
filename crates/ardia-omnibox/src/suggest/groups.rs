use super::{is_subsequence, match_limit};

pub struct GroupMatch<'a, G> {
    pub group: &'a G,
    pub parent: Option<&'a str>,
    pub exact: bool,
}

pub fn matching_groups<'a, G>(
    query: &str,
    groups: impl Iterator<Item = &'a G>,
    describe: impl Fn(&'a G) -> (&'a str, &'a str, Option<&'a str>),
) -> Vec<GroupMatch<'a, G>> {
    let q = query.trim().to_lowercase();
    let len = q.chars().count();
    if len == 0 {
        return Vec::new();
    }
    let ascii_q = q.is_ascii();
    let hits = groups.filter_map(|group| {
        let (id, name, parent) = describe(group);
        let name = name.trim();
        let rank = if ascii_q && name.is_ascii() {
            ascii_group_rank(name, &q, len, parent)?
        } else {
            lowered_group_rank(name, &q, len, parent)?
        };
        let exact = rank <= 1;
        let tie = exact.then_some((parent, id));
        Some((
            (rank, tie),
            GroupMatch {
                group,
                parent,
                exact,
            },
        ))
    });
    let hits = super::best_by_key(hits, super::MAX_ACTION_ROWS, |(key, _)| *key);
    let exact = hits.partition_point(|(_, hit)| hit.exact);
    hits.into_iter()
        .take(match_limit(len, exact, 1))
        .map(|(_, hit)| hit)
        .collect()
}

fn ascii_group_rank(name: &str, q: &str, len: usize, parent: Option<&str>) -> Option<u8> {
    if name.eq_ignore_ascii_case(q) {
        return Some(0);
    }
    if parent_qualifies_ascii(name, q, parent) {
        return Some(1);
    }
    if len >= 2 && name.len() >= q.len() && name[..q.len()].eq_ignore_ascii_case(q) {
        return Some(2);
    }
    if len >= 2 && contains_ascii_case_insensitive(name, q) {
        return Some(3);
    }
    if len >= 3 && subsequence_ascii_case_insensitive(name, q) {
        return Some(4);
    }
    None
}

fn parent_qualifies_ascii(name: &str, q: &str, parent: Option<&str>) -> bool {
    let Some(parent) = parent else {
        return false;
    };
    if name.is_empty() || q.len() < name.len() {
        return false;
    }
    let split = q.len() - name.len();
    if !q[split..].eq_ignore_ascii_case(name) {
        return false;
    }
    let Some(prefix) = q[..split].strip_suffix(char::is_whitespace) else {
        return false;
    };
    let target = prefix.trim_end();
    let parent = parent.trim();
    if parent.is_ascii() {
        parent.eq_ignore_ascii_case(target)
    } else {
        parent.to_lowercase() == target
    }
}

fn contains_ascii_case_insensitive(name: &str, q: &str) -> bool {
    if q.is_empty() || q.len() > name.len() {
        return false;
    }
    name.as_bytes()
        .windows(q.len())
        .any(|window| window.eq_ignore_ascii_case(q.as_bytes()))
}

fn subsequence_ascii_case_insensitive(name: &str, q: &str) -> bool {
    let q_bytes = q.as_bytes();
    let mut at = 0;
    for byte in name.bytes() {
        if at < q_bytes.len() && byte.to_ascii_lowercase() == q_bytes[at] {
            at += 1;
        }
    }
    at == q_bytes.len()
}

fn lowered_group_rank(name: &str, q: &str, len: usize, parent: Option<&str>) -> Option<u8> {
    let name = name.to_lowercase();
    if name == q {
        Some(0)
    } else if q
        .strip_suffix(&name)
        .and_then(|prefix| prefix.strip_suffix(char::is_whitespace))
        .is_some_and(|prefix| parent.is_some_and(|p| p.trim().to_lowercase() == prefix.trim_end()))
    {
        Some(1)
    } else if len >= 2 && name.starts_with(q) {
        Some(2)
    } else if len >= 2 && name.contains(q) {
        Some(3)
    } else if len >= 3 && is_subsequence(q, &name) {
        Some(4)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omnibox_groups_rank_names() {
        let groups = ["First Projects", "Projects archive", "Projects"];
        let names = |query| {
            matching_groups(query, groups.iter(), |name| (name, name, None))
                .into_iter()
                .map(|hit| *hit.group)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(" ProJects "), ["Projects", "Projects archive"]);
        assert_eq!(names("st pr"), ["First Projects"]);
        assert_eq!(names("prj"), ["First Projects"]);
        assert!(names("p").is_empty());
        assert!(names("unrelated").is_empty());
    }

    #[test]
    fn short_exact_names_keep_both_ids_in_either_order() {
        for (name, first, second) in [
            ("API", "Projects", "Reference"),
            ("UX", "Design", "Research"),
        ] {
            let mut groups = [("z", name, first), ("a", name, second)];
            for _ in 0..2 {
                let hits = matching_groups(name, groups.iter(), |&(id, name, parent)| {
                    (id, name, Some(parent))
                });
                assert_eq!(
                    hits.iter().map(|hit| hit.group.0).collect::<Vec<_>>(),
                    ["z", "a"]
                );
                groups.reverse();
            }
        }
    }

    #[test]
    fn parent_qualifies_an_exact_child_without_matching_the_whole_subtree() {
        let groups = [
            ("a", "API", "Projects"),
            ("b", "API", "Reference"),
            ("c", "API docs", "Reference"),
        ];
        let ids = |query| {
            matching_groups(query, groups.iter(), |&(id, name, parent)| {
                (id, name, Some(parent))
            })
            .into_iter()
            .map(|hit| hit.group.0)
            .collect::<Vec<_>>()
        };
        assert_eq!(ids(" reference  Api "), ["b"]);
        assert!(ids("Reference").is_empty());
        assert!(ids("Reference AP").is_empty());
        assert_eq!(ids("ap"), ["a"]);
        assert_eq!(ids("api"), ["a", "b"]);
    }
}
