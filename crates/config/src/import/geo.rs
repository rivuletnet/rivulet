//! GeoIP and Geosite rules name a category of a database that comes with the
//! source's client. MetaCubeX/meta-rules-dat, whose database mihomo loads by
//! default, also publishes each category as a rule set of its own. The device
//! downloads those the source names; nothing is added for any other.
use super::*;

const DATA: &str = "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo";

/// The databases with a rule set for each category.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Geo {
    Ip,
    Site,
}

impl Geo {
    /// What a CSV rule or a sing-box field of this name looks up.
    pub(super) fn of(kind: &str) -> Option<Self> {
        match kind {
            "GEOIP" | "geoip" => Some(Self::Ip),
            "GEOSITE" | "geosite" => Some(Self::Site),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Ip => "geoip",
            Self::Site => "geosite",
        }
    }
}

impl Builder<'_> {
    /// Whether the destination is in a category, `cn`, `google@cn` or, for
    /// everything else, `!cn`. One rule set serves every rule that names it.
    pub(super) fn geo_condition(&mut self, geo: Geo, category: &str) -> Mapped<Value> {
        let category = category.trim().to_ascii_lowercase();
        let (name, inverse) = match category.strip_prefix('!') {
            Some(name) => (name, true),
            None => (category.as_str(), false),
        };
        let condition = if geo == Geo::Ip && matches!(name, "lan" | "private") {
            json!({"ip_is_private": true})
        } else {
            let valid = |c: char| c.is_ascii_alphanumeric() || "-_.!".contains(c);
            let (base, attribute) = name.split_once('@').unwrap_or((name, "-"));
            if base.is_empty()
                || attribute.is_empty()
                || !base.chars().chain(attribute.chars()).all(valid)
                || name.len() > 64
            {
                return Err(SkipCause::invalid_item("invalid GeoIP or Geosite category"));
            }
            json!({"rule_set": self.geo_set(geo, name)})
        };
        Ok(match (inverse, geo) {
            (false, _) => condition,
            (true, Geo::Site) => json!({"not": condition}),
            // Only an address can be outside a range of addresses.
            (true, Geo::Ip) => json!({"all": [
                {"ip_cidr": ["0.0.0.0/0", "::/0"]},
                {"not": condition},
            ]}),
        })
    }

    fn geo_set(&mut self, geo: Geo, category: &str) -> String {
        let key = format!("{}:{category}", geo.name());
        if let Some(tag) = self.geo_sets.get(&key) {
            return tag.clone();
        }
        let tag = self.set_tags.allocate(&key, None).to_string();
        self.preview.fragment.rule_sets.push(json!({
            "type": "remote",
            "name": tag,
            "format": "binary",
            "url": format!("{DATA}/{}/{category}.srs", geo.name()),
        }));
        self.geo_sets.insert(key, tag.clone());
        tag
    }

    /// The source's own copy of a database. It comes as one file, which only
    /// its client reads.
    pub(super) fn geo_source(&mut self, parent: &Value, key: &str, at: &str) {
        if parent.get(key).is_none() {
            return;
        }
        self.item(
            "setting",
            at,
            Status::Rewritten,
            "the database is replaced by a rule set for each category in use",
        );
    }

    /// Takes back the rule sets of rules that could not be converted.
    pub(super) fn geo_finish(&mut self) {
        let mut used = BTreeSet::new();
        for rule in &self.preview.fragment.rules {
            rule_sets(rule, &mut used);
        }
        rule_sets(&self.preview.fragment.dns["rules"], &mut used);
        let unused = self.geo_sets.values().filter(|tag| !used.contains(*tag));
        let unused: BTreeSet<_> = unused.map(String::as_str).collect();
        let sets = &mut self.preview.fragment.rule_sets;
        sets.retain(|set| {
            !set["name"]
                .as_str()
                .is_some_and(|name| unused.contains(name))
        });
    }
}

fn rule_sets(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                if key == "rule_set" {
                    let names = value.as_array().map_or(std::slice::from_ref(value), |v| v);
                    found.extend(names.iter().filter_map(Value::as_str).map(str::to_owned));
                } else {
                    rule_sets(value, found);
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|value| rule_sets(value, found)),
        _ => {}
    }
}
