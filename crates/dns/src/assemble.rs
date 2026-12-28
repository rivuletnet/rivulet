//! Building every configured server in dependency order.
use crate::upstream::{ServerContext, ServerFactory, Upstream};
use rivulet_core::{
    component::{BuildError, ValidatedSettings},
    tag::Tag,
};
use std::{collections::BTreeMap, sync::Arc};

/// One configured server, as validated by its factory.
#[derive(Debug)]
pub struct ServerEntry<'a> {
    /// Server tag.
    pub tag: &'a Tag,
    /// Type name.
    pub protocol: &'a str,
    /// Configured detour.
    pub detour: Option<&'a Tag>,
    /// Factory-validated settings.
    pub settings: &'a ValidatedSettings,
}

/// Builds all servers, each after the servers it references (bootstraps,
/// group members and fallbacks).
///
/// `factory` finds the factory for a type name; `context` supplies the
/// dialer and other dependencies of an entry, and receives the servers built
/// so far through [`ServerContext::with_servers`] afterwards. Fails on the
/// first build error, on an unknown type, and on reference cycles.
pub fn build_servers(
    entries: &[ServerEntry<'_>],
    factory: &dyn Fn(&str) -> Option<Arc<dyn ServerFactory>>,
    context: &dyn Fn(&ServerEntry<'_>) -> ServerContext,
) -> Result<BTreeMap<Tag, Arc<dyn Upstream>>, BuildError> {
    let mut built: BTreeMap<Tag, Arc<dyn Upstream>> = BTreeMap::new();
    let mut remaining: Vec<(&ServerEntry<'_>, Arc<dyn ServerFactory>)> = entries
        .iter()
        .map(|e| {
            factory(e.protocol)
                .map(|f| (e, f))
                .ok_or_else(|| format!("unknown DNS server type '{}'", e.protocol).into())
        })
        .collect::<Result<_, BuildError>>()?;
    while !remaining.is_empty() {
        let before = remaining.len();
        let mut next = Vec::new();
        for (entry, factory) in remaining {
            let ready = factory
                .references(entry.settings)
                .iter()
                .all(|r| built.contains_key(&r.tag));
            if !ready {
                next.push((entry, factory));
                continue;
            }
            let ctx = context(entry).with_servers(built.clone());
            let server = factory
                .build(entry.settings, ctx)
                .map_err(|e| format!("DNS server '{}': {e}", entry.tag))?;
            built.insert(entry.tag.clone(), server);
        }
        if next.len() == before {
            let tags: Vec<_> = next.iter().map(|(e, _)| e.tag.as_str()).collect();
            return Err(format!(
                "DNS servers reference each other or unknown servers: {}",
                tags.join(", ")
            )
            .into());
        }
        remaining = next;
    }
    Ok(built)
}
