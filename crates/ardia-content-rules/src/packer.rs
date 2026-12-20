pub const RULE_BUDGET: usize = 140_000;
pub const IGNORE_TOP_DOCUMENTS: &str = r#"{"action":{"type":"ignore-previous-rules"},"trigger":{"load-context":["top-frame"],"resource-type":["document"],"url-filter":".*"}}"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkRule {
    pub priority: i64,
    pub exception: bool,
    pub json: String,
}

#[derive(Clone)]
struct Rule<'a> {
    priority: i64,
    exception: bool,
    json: &'a str,
    order: i64,
    weight: usize,
}

fn rule_count_in_group(json: &str) -> usize {
    json.matches(r#"{"action":"#).count().max(1)
}

fn ordered(a: &Rule, b: &Rule) -> std::cmp::Ordering {
    a.priority
        .cmp(&b.priority)
        .then(a.exception.cmp(&b.exception))
        .then(a.order.cmp(&b.order))
}

fn header_fields(text: &str) -> (Option<i64>, Option<i64>, Option<i64>, usize) {
    let mut fields = [None, None, None];
    let mut count = 0usize;
    for part in text.split('.').filter(|part| !part.is_empty()) {
        if count < 3 {
            fields[count] = part.parse::<i64>().ok();
        }
        count += 1;
    }
    (fields[0], fields[1], fields[2], count)
}

pub fn lists(texts: &[String], user: &[NetworkRule]) -> Vec<String> {
    let mut groups: std::collections::BTreeMap<i64, Vec<Rule>> = Default::default();
    let mut blocks: Vec<Rule> = Vec::new();
    let mut allows: Vec<Rule> = Vec::new();
    let mut cosmetic: Vec<&str> = Vec::new();
    let mut order = 0i64;
    for text in texts {
        for line in text.split('\n').filter(|line| !line.is_empty()) {
            let Some(tag) = line.chars().next() else {
                continue;
            };
            let Some(tab) = line.find('\t') else {
                continue;
            };
            let start = tag.len_utf8();
            if tab < start {
                continue;
            }
            let (first, second, third, count) = header_fields(&line[start..tab]);
            let priority = first.unwrap_or(1);
            let json = &line[tab + 1..];
            order += 1;
            match tag {
                'p' => {
                    let (Some(set), Some(rank), 3) = (second, third, count) else {
                        continue;
                    };
                    groups.entry(set).or_default().push(Rule {
                        priority,
                        exception: false,
                        json,
                        order: rank,
                        weight: rule_count_in_group(json),
                    });
                }
                'b' => blocks.push(Rule {
                    priority,
                    exception: false,
                    json,
                    order,
                    weight: 1,
                }),
                'a' => allows.push(Rule {
                    priority,
                    exception: true,
                    json,
                    order,
                    weight: 1,
                }),
                'c' => cosmetic.push(json),
                _ => {}
            }
        }
    }
    for rule in user {
        order += 1;
        let made = Rule {
            priority: rule.priority,
            exception: rule.exception,
            json: &rule.json,
            order,
            weight: 1,
        };
        if rule.exception {
            allows.push(made);
        } else {
            blocks.push(made);
        }
    }
    allows.sort_by(ordered);
    let allowed_weight: usize = allows.iter().map(|rule| rule.weight).sum();
    let budget = RULE_BUDGET
        .saturating_sub(allowed_weight)
        .saturating_sub(1)
        .max(1000);
    let mut out = Vec::new();
    let mut pack = |mut rules: Vec<Rule>| {
        rules.sort_by(ordered);
        let mut chunk: Vec<Rule> = Vec::new();
        let mut weight = 0usize;
        let flush = |chunk: &mut Vec<Rule>, out: &mut Vec<String>| {
            let chunk = std::mem::take(chunk);
            let mut capacity = IGNORE_TOP_DOCUMENTS.len() + 2;
            for rule in chunk.iter().chain(allows.iter()) {
                capacity += rule.json.len() + 1;
            }
            let mut text = String::with_capacity(capacity);
            text.push('[');
            let (mut i, mut j, mut first) = (0usize, 0usize, true);
            while i < chunk.len() || j < allows.len() {
                let take_chunk = j >= allows.len()
                    || (i < chunk.len()
                        && ordered(&chunk[i], &allows[j]) != std::cmp::Ordering::Greater);
                let rule = if take_chunk {
                    let rule = &chunk[i];
                    i += 1;
                    rule
                } else {
                    let rule = &allows[j];
                    j += 1;
                    rule
                };
                if !first {
                    text.push(',');
                }
                first = false;
                text.push_str(rule.json);
            }
            if !first {
                text.push(',');
            }
            text.push_str(IGNORE_TOP_DOCUMENTS);
            text.push(']');
            out.push(text);
        };
        for rule in rules {
            if !chunk.is_empty() && weight + rule.weight > budget {
                flush(&mut chunk, &mut out);
                weight = 0;
            }
            weight += rule.weight;
            chunk.push(rule);
        }
        if !chunk.is_empty() {
            flush(&mut chunk, &mut out);
        }
    };
    for (_, rules) in std::mem::take(&mut groups) {
        pack(rules);
    }
    pack(std::mem::take(&mut blocks));
    for slice in cosmetic.chunks(RULE_BUDGET) {
        let mut capacity = 2usize;
        for part in slice {
            capacity += part.len() + 1;
        }
        let mut text = String::with_capacity(capacity);
        text.push('[');
        for (index, part) in slice.iter().enumerate() {
            if index > 0 {
                text.push(',');
            }
            text.push_str(part);
        }
        text.push(']');
        out.push(text);
    }
    out
}

pub fn list_of(rules: &[NetworkRule]) -> String {
    let mut capacity = 2usize;
    for rule in rules {
        capacity += rule.json.len() + 1;
    }
    let mut text = String::with_capacity(capacity);
    text.push('[');
    for (index, rule) in rules.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push_str(&rule.json);
    }
    text.push(']');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(kind: &str) -> String {
        format!(r#"{{"action":{{"type":"{kind}"}}}}"#)
    }

    #[test]
    fn allows_join_every_chunk_and_priorities_order_rules() {
        let text = format!(
            "b2\t{}\nb1\t{}\na1\t{}\nc\t{}\nxjunk\nb1-no-tab\n",
            rule("block2"),
            rule("block1"),
            rule("allow"),
            rule("css")
        );
        let out = lists(&[text], &[]);
        assert_eq!(out.len(), 2);
        let block1 = out[0].find("block1").unwrap();
        let allow = out[0].find("allow").unwrap();
        let block2 = out[0].find("block2").unwrap();
        assert!(block1 < allow && allow < block2);
        assert!(out[0].ends_with(&format!("{IGNORE_TOP_DOCUMENTS}]")));
        assert_eq!(out[1], format!("[{}]", rule("css")));
    }

    #[test]
    fn grouped_rules_pack_by_set_then_rank_and_split_on_budget() {
        let group = format!(
            "p1.2.5\t{}\np1.2.1\t{}\np1.1.9\t{}\n",
            rule("x"),
            rule("y"),
            rule("z")
        );
        let out = lists(&[group], &[]);
        assert_eq!(out.len(), 2);
        assert!(out[0].contains("\"z\"") && !out[0].contains("\"x\""));
        assert!(out[1].find("\"y\"").unwrap() < out[1].find("\"x\"").unwrap());
        let many: String = (0..(RULE_BUDGET + 10))
            .map(|_| format!("b1\t{}\n", rule("b")))
            .collect();
        let out = lists(&[many], &[]);
        assert_eq!(out.len(), 2);
        let user = vec![NetworkRule {
            priority: 1,
            exception: true,
            json: rule("mine"),
        }];
        let out = lists(&[format!("b1\t{}\n", rule("b"))], &user);
        assert!(out[0].contains("mine"));
        assert_eq!(list_of(&user), format!("[{}]", rule("mine")));
    }
}
