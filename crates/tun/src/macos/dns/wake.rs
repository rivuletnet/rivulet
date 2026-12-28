//! Check the live resolver scopes before restoring a lost temporary key.
use super::super::dynamic_store::Dict;
use super::*;
use core_foundation::number::CFNumber;
use rivulet_core::reason::Reason;
use std::collections::BTreeMap;
use system_configuration_sys::dynamic_store::SCDynamicStoreCopyKeyList;

#[derive(Default)]
struct Resolver {
    domain: String,
    servers: Vec<String>,
    port: Option<u16>,
    supplemental: bool,
    mdns: bool,
}

// scutil exposes the effective unscoped resolver list, including /etc/resolver.
// Scoped and service-specific queries are not default application queries.
fn resolvers(report: &str) -> Result<Vec<Resolver>, Error> {
    let mut result = Vec::new();
    for line in report.lines().map(str::trim) {
        if line.starts_with("DNS configuration (") {
            break;
        }
        if line.starts_with("resolver #") {
            result.push(Resolver::default());
            continue;
        }
        let Some(r) = result.last_mut() else { continue };
        let Some((field, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match field.trim() {
            "domain" => r.domain = value.to_owned(),
            "port" => {
                r.port = Some(
                    value
                        .parse()
                        .map_err(|_| Error::InvalidConfig("invalid resolver port".into()))?,
                )
            }
            "flags" => r.supplemental = value.split(',').any(|f| f.trim() == "Supplemental"),
            "options" => r.mdns = value.split_whitespace().any(|o| o == "mdns"),
            f if f.starts_with("nameserver[") => r.servers.push(value.to_owned()),
            _ => {}
        }
    }
    if !result
        .iter()
        .any(|r| r.domain.is_empty() && !r.servers.is_empty())
    {
        return Err(Error::InvalidConfig(
            "no effective default DNS resolver".into(),
        ));
    }
    Ok(result)
}

type Scopes = BTreeMap<String, Vec<String>>;

fn strings(config: &Dict, key: &str) -> Vec<String> {
    let Some(values) = config
        .find(CFString::new(key))
        .and_then(|v| v.downcast::<CFArray>())
    else {
        return Vec::new();
    };
    values
        .iter()
        .filter_map(|item| {
            // SAFETY: each item is retained by the live array.
            unsafe { CFType::wrap_under_get_rule(*item) }
                .downcast_into::<CFString>()
                .map(|s| s.to_string())
        })
        .collect()
}

fn add_claim(scopes: &mut Scopes, config: &Dict, mut domains: Vec<String>) {
    let port = config
        .find(CFString::new("ServerPort"))
        .and_then(|v| v.downcast::<CFNumber>())
        .and_then(|n| n.to_i32());
    let mut servers = strings(config, "ServerAddresses");
    if let Some(p) = port.filter(|p| *p != 53) {
        for addr in &mut servers {
            *addr = format!("{addr}#{p}");
        }
    }
    if domains.is_empty() {
        domains.push(String::new());
    }
    for domain in domains {
        let list = scopes
            .entry(if domain.is_empty() {
                ".".into()
            } else {
                domain
            })
            .or_default();
        for addr in &servers {
            if !list.contains(addr) {
                list.push(addr.clone());
            }
        }
    }
}

// A competing publisher's claim can appear in the store before configd has
// reflected it in scutil --dns. In particular it may specify the same address.
fn published_scopes(slot: u8) -> Result<Scopes, Error> {
    let pattern = CFString::new("State:/Network/Service/[^/]+/DNS");
    // SAFETY: null selects the default session; the pattern is a live CFString.
    let keys = unsafe { SCDynamicStoreCopyKeyList(ptr::null(), pattern.as_concrete_TypeRef()) };
    if keys.is_null() {
        return Err(super::super::dynamic_store::sc_error(
            "list DNS service claims",
        ));
    }
    // SAFETY: CopyKeyList returns an owned array of CFString key names.
    let keys = unsafe { CFArray::<CFString>::wrap_under_create_rule(keys) };
    let own = key_name(slot);
    let mut scopes = Scopes::new();
    for key in keys.iter() {
        let path = key.to_string();
        if path != own
            && let Some(config) = dictionary(&path, "read DNS service claim")?
        {
            let domains = strings(&config, "SupplementalMatchDomains");
            if !domains.is_empty() {
                add_claim(&mut scopes, &config, domains);
            }
        }
    }
    Ok(scopes)
}

fn effective_scopes(own: &[IpAddr], slot: u8) -> Result<(Scopes, bool), Error> {
    const STEP: &str = "read effective DNS scopes after wake";
    let report = Command::new("/usr/sbin/scutil")
        .arg("--dns")
        .output()
        .map_err(|e| Error::sys(STEP, e))?;
    if !report.status.success() {
        return Err(Error::sys(STEP, io::Error::other("scutil failed")));
    }
    let services = primary_services(STEP)?;
    let mut physical = Vec::new();
    for (id, interface) in services {
        // A normal underlying Ethernet/Wi-Fi service is allowed to resume its
        // ordinary DNS when our key disappears. An unknown primary is ambiguous.
        if !interface
            .as_ref()
            .is_some_and(|i| i.starts_with("en") && i[2..].parse::<u32>().is_ok())
        {
            continue;
        }
        for domain in ["Setup", "State"] {
            let servers = read_servers(
                &format!("{domain}:/Network/Service/{id}/DNS"),
                &[],
                interface.as_deref(),
            )?;
            physical.extend(servers.into_iter().map(|s| s.ip()));
        }
    }
    let mut scopes = published_scopes(slot)?;
    for r in resolvers(&String::from_utf8_lossy(&report.stdout))? {
        if r.mdns {
            continue;
        }
        let ordinary = r.domain.is_empty() && !r.supplemental && r.port.unwrap_or(53) == 53;
        let ours = r.domain.is_empty() && r.port.unwrap_or(53) == 53;
        let external: Vec<_> = r
            .servers
            .into_iter()
            .filter(|server| {
                let addr = server
                    .split('%')
                    .next()
                    .and_then(|ip| ip.parse::<IpAddr>().ok());
                !addr.is_some_and(|ip| {
                    (ours && own.contains(&ip)) || (ordinary && physical.contains(&ip))
                })
            })
            .map(|s| match r.port {
                Some(p) if p != 53 => format!("{s}#{p}"),
                _ => s,
            })
            .collect();
        if !external.is_empty() {
            let list = scopes
                .entry(if r.domain.is_empty() {
                    ".".into()
                } else {
                    r.domain
                })
                .or_default();
            for addr in external {
                if !list.contains(&addr) {
                    list.push(addr);
                }
            }
        }
    }
    Ok((scopes, !physical.is_empty()))
}

impl Dns {
    pub(crate) fn after_wake(&mut self, servers: &[IpAddr]) -> Result<Reason, Error> {
        let (mut scopes, physical_known) = effective_scopes(servers, self.session.slot)?;
        let own = self.session.owns_value()?;
        if own == Some(false) {
            // A different publisher may even use the same IP as us.
            let config = dictionary(&key_name(self.session.slot), "read changed DNS service")?
                .ok_or_else(|| Error::Conflict("DNS service changed during verification".into()))?;
            add_claim(
                &mut scopes,
                &config,
                strings(&config, "SupplementalMatchDomains"),
            );
        }
        if !scopes.is_empty() {
            return Ok(Reason::capture_dns_wake_external(scopes));
        }
        if own.is_some() {
            return Ok(Reason::capture_dns_wake_intact());
        }
        if !physical_known {
            return Err(Error::Conflict(
                "underlying network DNS could not be verified".into(),
            ));
        }
        // Never overwrite a concurrent publisher. The replacement belongs to
        // a fresh session, so dropping it only releases this temporary value.
        let replacement = Session::open(servers, self.session.slot)?;
        let (scopes, physical_known) = effective_scopes(servers, self.session.slot)?;
        if !scopes.is_empty() {
            return Ok(Reason::capture_dns_wake_external(scopes));
        }
        if !physical_known || replacement.owns_value()? != Some(true) {
            return Err(Error::Conflict(
                "DNS service changed while restoring".into(),
            ));
        }
        self.session = replacement; // dropping the old lease flushes the cache
        Ok(Reason::capture_dns_wake_restored())
    }
}
