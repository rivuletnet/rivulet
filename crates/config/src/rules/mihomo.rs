//! Shared classical rule syntax for mihomo providers and full configurations.
use super::Matcher;
use super::Network;
use rivulet_core::addr::DomainName;
use std::ops::RangeInclusive;

type EntryResult<'a, T> = Result<T, &'a str>;

/// A classical match expression, retaining exact and suffix hosts for indexing.
#[derive(Debug)]
pub enum Classical {
    /// A normalized domain name.
    Host {
        /// Domain without a trailing root dot.
        name: String,
        /// Match subdomains as well as the domain itself.
        suffix: bool,
    },
    /// A typed matcher.
    Field(Matcher),
    /// All children must match.
    All(Vec<Self>),
    /// At least one child must match.
    Any(Vec<Self>),
    /// Invert the child.
    Not(Box<Self>),
}

/// Parses one provider entry, returning the expression and the number of
/// IP predicates annotated with `no-resolve`.
pub fn classical(text: &str) -> Result<(Classical, u64), &str> {
    let mut no_resolve = 0;
    let rule = parse_rule(text, 0, &mut no_resolve)?;
    Ok((rule, no_resolve))
}

fn ports(value: &str) -> EntryResult<'_, Vec<RangeInclusive<u16>>> {
    value
        .split([',', '/'])
        .map(|item| {
            let item = item.trim();
            let (start, end) = item.split_once('-').unwrap_or((item, item));
            let start = start.trim().parse().map_err(|_| "malformed")?;
            let end = end.trim().parse().map_err(|_| "malformed")?;
            (start <= end).then_some(start..=end).ok_or("malformed")
        })
        .collect()
}

fn process(value: &str) -> super::ProcessMatch {
    super::ProcessMatch {
        values: vec![value.to_owned()],
        path: None,
    }
}

/// Whether Android could call a package this: words joined by dots.
fn package(name: &str) -> bool {
    name.contains('.')
        && !name.to_ascii_lowercase().ends_with(".exe")
        && name.split('.').all(|word| {
            word.starts_with(|c: char| c.is_ascii_alphabetic())
                && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn parse_rule<'a>(text: &'a str, depth: u8, no_resolve: &mut u64) -> EntryResult<'a, Classical> {
    if depth >= 32 {
        return Err("nesting_limit");
    }
    let (kind, value) = text.split_once(',').ok_or("malformed")?;
    let kind = kind.trim();
    let value = value.trim();
    if value.is_empty() {
        return Err("malformed");
    }

    let matcher = match kind {
        "AND" | "OR" | "NOT" => return logic(kind, value, depth + 1, no_resolve),
        "IP-CIDR" | "IP-CIDR6" | "SRC-IP-CIDR" => {
            let (net, parameter) = value
                .split_once(',')
                .map_or((value, None), |(net, p)| (net.trim(), Some(p.trim())));
            match parameter {
                Some("no-resolve") => *no_resolve += 1,
                Some(_) => return Err("unsupported_parameter"),
                None => {}
            }
            let net = net.parse().map_err(|_| "malformed")?;
            return Ok(Classical::Field(if kind == "SRC-IP-CIDR" {
                Matcher::SourceIpCidr(vec![net])
            } else {
                Matcher::IpCidr(vec![net])
            }));
        }
        "DST-PORT" => Matcher::PortRange(ports(value)?),
        "SRC-PORT" => Matcher::SourcePortRange(ports(value)?),
        "DOMAIN-REGEX" => {
            let patterns = vec![value.to_owned()];
            super::validate_domain_regex(&patterns).map_err(|_| "unsupported_regex")?;
            regex::bytes::RegexBuilder::new(value)
                .unicode(false)
                .build()
                .map_err(|_| "unsupported_regex")?;
            Matcher::DomainRegex(patterns)
        }
        "DOMAIN" | "DOMAIN-SUFFIX" | "DOMAIN-KEYWORD" | "DOMAIN-WILDCARD" | "NETWORK" => {
            if value.contains(',') {
                return Err("unsupported_parameter");
            }
            match kind {
                "DOMAIN" | "DOMAIN-SUFFIX" => {
                    let name = DomainName::new(value).map_err(|_| "malformed")?;
                    return Ok(Classical::Host {
                        name: name.as_str().to_owned(),
                        suffix: kind == "DOMAIN-SUFFIX",
                    });
                }
                "DOMAIN-KEYWORD" => Matcher::DomainKeyword(vec![value.to_ascii_lowercase()]),
                "DOMAIN-WILDCARD" => Matcher::DomainWildcard(vec![value.to_ascii_lowercase()]),
                _ if value.eq_ignore_ascii_case("tcp") => Matcher::Network(vec![Network::Tcp]),
                _ if value.eq_ignore_ascii_case("udp") => Matcher::Network(vec![Network::Udp]),
                _ => return Err("malformed"),
            }
        }
        "PROCESS-PATH" if value.contains(',') => return Err("unsupported_parameter"),
        "PROCESS-PATH" => Matcher::ProcessPath(process(value)),
        "PROCESS-NAME" if value.contains(',') => return Err("unsupported_parameter"),
        // On Android it names a package, elsewhere an executable.
        "PROCESS-NAME" if package(value) => {
            return Ok(Classical::Any(vec![
                Classical::Field(Matcher::ProcessName(process(value))),
                Classical::Field(Matcher::PackageName(process(value))),
            ]));
        }
        "PROCESS-NAME" => Matcher::ProcessName(process(value)),
        "IN-USER" => Matcher::AuthUser(value.split('/').map(str::to_owned).collect()),
        // Do not expose arbitrary payload strings as diagnostic keys.
        _ if !kind.is_empty()
            && kind.len() <= 64
            && kind.bytes().all(|b| {
                b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
            }) =>
        {
            return Err(kind);
        }
        _ => return Err("malformed"),
    };
    Ok(Classical::Field(matcher))
}

fn logic<'a>(
    kind: &str,
    value: &'a str,
    depth: u8,
    no_resolve: &mut u64,
) -> EntryResult<'a, Classical> {
    let (mut entries, trailing) = parenthesized(value).ok_or("malformed")?;
    if !trailing.trim().is_empty() {
        return Err("unsupported_parameter");
    }
    let mut parts = Vec::new();
    loop {
        let (rule, trailing) = parenthesized(entries.trim()).ok_or("malformed")?;
        // Reject the entire expression if a child cannot be imported, including under NOT.
        parts.push(parse_rule(rule.trim(), depth, no_resolve)?);
        let trailing = trailing.trim();
        if trailing.is_empty() {
            break;
        }
        entries = trailing.strip_prefix(',').ok_or("malformed")?;
    }
    Ok(match kind {
        "AND" => Classical::All(parts),
        "OR" => Classical::Any(parts),
        "NOT" if parts.len() == 1 => Classical::Not(Box::new(parts.pop().unwrap())),
        _ => return Err("malformed"),
    })
}

/// Reads one parenthesized group, respecting escaped characters and regex classes.
pub(crate) fn parenthesized(text: &str) -> Option<(&str, &str)> {
    let mut depth = 1;
    let mut class = false;
    let mut escaped = false;
    for (i, c) in text.strip_prefix('(')?.char_indices() {
        if std::mem::take(&mut escaped) {
            continue;
        }
        match c {
            '\\' => escaped = true,
            '[' => class = true,
            ']' => class = false,
            '(' if !class => depth += 1,
            ')' if !class => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[1..i + 1], &text[i + 2..]));
                }
            }
            _ => {}
        }
    }
    None
}
