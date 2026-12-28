//! Persistent per-service proxy preferences and effective settings from configd.
use super::dynamic_store::{Dict, primary_services, sc_error, string, typed_dictionary};
use crate::{
    Error, Journal,
    journal::Change,
    system_proxy::{ProxyBackup, ProxyEndpoint, ProxyService, ProxyStatus, ProxyTarget},
};
use core_foundation::{
    base::{CFType, TCFType},
    data::CFData,
    dictionary::{CFDictionary, CFDictionaryRef, CFMutableDictionary},
    number::CFNumber,
    propertylist::{create_data, create_with_data, kCFPropertyListBinaryFormat_v1_0},
    string::{CFString, CFStringRef},
};
use std::{collections::BTreeMap, io, ptr, time::Duration};
use system_configuration_sys::{
    dynamic_store_copy_specific::SCDynamicStoreCopyProxies,
    preferences::{
        SCPreferencesApplyChanges, SCPreferencesCommitChanges, SCPreferencesCreate,
        SCPreferencesLock, SCPreferencesRef,
    },
};

#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCPreferencesPathGetValue(prefs: SCPreferencesRef, path: CFStringRef) -> CFDictionaryRef;
    fn SCPreferencesPathSetValue(
        prefs: SCPreferencesRef,
        path: CFStringRef,
        value: CFDictionaryRef,
    ) -> u8;
    fn SCPreferencesPathRemoveValue(prefs: SCPreferencesRef, path: CFStringRef) -> u8;
}

type MutableDict = CFMutableDictionary<CFString, CFType>;

const HTTP: &[&str] = &["HTTPEnable", "HTTPProxy", "HTTPPort"];
const HTTPS: &[&str] = &["HTTPSEnable", "HTTPSProxy", "HTTPSPort"];
const SOCKS: &[&str] = &["SOCKSEnable", "SOCKSProxy", "SOCKSPort"];
const PAC: &str = "ProxyAutoConfigEnable";
const DISCOVERY: &str = "ProxyAutoDiscoveryEnable";
const MANAGED: &[&[&str]] = &[HTTP, HTTPS, SOCKS, &[PAC], &[DISCOVERY]];

fn active_services() -> Result<Vec<String>, Error> {
    Ok(primary_services("read active network services")?
        .into_iter()
        .map(|(id, _)| id)
        .collect())
}

fn effective() -> Result<Dict, Error> {
    // SAFETY: null selects the default dynamic store session.
    let value = unsafe { SCDynamicStoreCopyProxies(ptr::null()) };
    if value.is_null() {
        return Err(sc_error("read effective system proxy settings"));
    }
    // SAFETY: CopyProxies returned an owned CFDictionary.
    Ok(unsafe { Dict::wrap_under_create_rule(value) })
}

fn number(dict: &Dict, key: &str) -> Option<i32> {
    dict.find(CFString::new(key))?
        .downcast::<CFNumber>()?
        .to_i32()
}

fn enabled(dict: &Dict, key: &str) -> bool {
    number(dict, key).unwrap_or_default() != 0
}

fn endpoint(dict: &Dict, keys: &[&str]) -> ProxyEndpoint {
    ProxyEndpoint {
        enabled: enabled(dict, keys[0]),
        host: string(dict, keys[1]),
        port: number(dict, keys[2]).and_then(|p| p.try_into().ok()),
    }
}

fn effective_matches(actual: &Dict, installed: &Dict) -> bool {
    [HTTP, HTTPS, SOCKS].into_iter().all(|keys| {
        let expected = endpoint(installed, keys);
        let observed = endpoint(actual, keys);
        observed.enabled == expected.enabled
            && (!expected.enabled
                || (observed.host == expected.host && observed.port == expected.port))
    }) && [PAC, DISCOVERY]
        .into_iter()
        .all(|key| enabled(actual, key) == enabled(installed, key))
}

/// A preferences session holding its system-wide write lock during edits.
/// Releasing the session also releases the lock and discards uncommitted edits.
struct Preferences(CFType);

impl Preferences {
    fn open(write: bool) -> Result<Self, Error> {
        let name = CFString::new("rivulet");
        // SAFETY: name is a valid string, null uses the system preferences.
        let prefs =
            unsafe { SCPreferencesCreate(ptr::null(), name.as_concrete_TypeRef(), ptr::null()) };
        if prefs.is_null() {
            return Err(sc_error("open system network preferences"));
        }
        // SAFETY: Create returned one owned CF reference.
        let prefs = Self(unsafe { CFType::wrap_under_create_rule(prefs) });
        // SAFETY: prefs holds a valid SCPreferences session.
        if write && unsafe { SCPreferencesLock(prefs.raw(), 0) } == 0 {
            return Err(sc_error("lock system network preferences"));
        }
        Ok(prefs)
    }

    fn raw(&self) -> SCPreferencesRef {
        self.0.as_CFTypeRef()
    }

    fn get(&self, path: &CFString) -> Option<Dict> {
        // SAFETY: both objects are valid. Retain a non-null borrowed dictionary.
        let value = unsafe { SCPreferencesPathGetValue(self.raw(), path.as_concrete_TypeRef()) };
        (!value.is_null()).then(|| unsafe {
            // SAFETY: value is the non-null CFDictionary borrowed from this session.
            Dict::wrap_under_get_rule(value)
        })
    }

    fn proxy(&self, service: &str) -> Option<Dict> {
        self.get(&proxy_path(service))
    }

    fn set(&self, service: &str, value: Option<&Dict>) -> Result<(), Error> {
        let path = proxy_path(service);
        // SAFETY: the session, string and optional dictionary are valid CF objects.
        let ok = unsafe {
            match value {
                Some(value) => SCPreferencesPathSetValue(
                    self.raw(),
                    path.as_concrete_TypeRef(),
                    value.as_concrete_TypeRef(),
                ),
                None => SCPreferencesPathRemoveValue(self.raw(), path.as_concrete_TypeRef()),
            }
        };
        if ok == 0 {
            return Err(sc_error("edit system proxy preferences"));
        }
        Ok(())
    }

    fn commit(&self) -> Result<(), Error> {
        // SAFETY: this method uses a valid locked preferences session.
        if unsafe { SCPreferencesCommitChanges(self.raw()) } == 0 {
            return Err(sc_error("commit system proxy preferences"));
        }
        Ok(())
    }

    fn apply(&self) -> Result<(), Error> {
        // SAFETY: this method uses a valid locked preferences session.
        if unsafe { SCPreferencesApplyChanges(self.raw()) } == 0 {
            return Err(sc_error("apply system proxy preferences"));
        }
        Ok(())
    }
}

fn service_path(id: &str) -> CFString {
    CFString::new(&format!("/NetworkServices/{id}"))
}

fn proxy_path(id: &str) -> CFString {
    CFString::new(&format!("/NetworkServices/{id}/Proxies"))
}

/// The settings are the computer's, whoever uses it.
pub(crate) fn follow_user(
    _: Option<String>,
    _: impl Fn(bool) -> Option<bool> + Send + 'static,
) -> bool {
    false
}
pub(crate) fn user() -> Option<String> {
    None
}

pub(crate) const SUPPORTED: bool = true;

pub(crate) fn status(journal: Option<&Journal>) -> Result<Option<ProxyStatus>, Error> {
    let active = active_services()?;
    let prefs = Preferences::open(false)?;
    let actual = effective()?;
    let changes = journal.map(Journal::proxy_changes).unwrap_or_default();
    let owned = owns_settings(&prefs, &actual, &active, &changes);
    Ok(Some(ProxyStatus {
        services: active
            .into_iter()
            .map(|id| ProxyService {
                name: prefs
                    .get(&service_path(&id))
                    .and_then(|s| string(&s, "UserDefinedName")),
                id,
            })
            .collect(),
        http: endpoint(&actual, HTTP),
        https: endpoint(&actual, HTTPS),
        socks: endpoint(&actual, SOCKS),
        pac_enabled: enabled(&actual, PAC),
        auto_discovery: enabled(&actual, DISCOVERY),
        owned,
    }))
}

fn owns_settings(
    prefs: &Preferences,
    actual: &Dict,
    active: &[String],
    changes: &[(crate::journal::EntryId, Vec<ProxyBackup>)],
) -> bool {
    !active.is_empty()
        && active.iter().all(|id| {
            let Some(backup) = changes
                .iter()
                .rev()
                .flat_map(|(_, services)| services)
                .find(|backup| backup.service == *id)
            else {
                return false;
            };
            decode(&backup.installed).ok().is_some_and(|installed| {
                prefs.proxy(id).is_some_and(|current| current == installed)
                    && effective_matches(actual, &installed)
            })
        })
}

fn encode(value: &Dict) -> Result<Vec<u8>, Error> {
    create_data(value.as_CFTypeRef(), kCFPropertyListBinaryFormat_v1_0)
        .map(|data| data.bytes().to_vec())
        .map_err(|e| {
            Error::sys(
                "encode system proxy backup",
                io::Error::other(e.to_string()),
            )
        })
}

fn decode(bytes: &[u8]) -> Result<Dict, Error> {
    let step = "decode system proxy backup";
    let (value, _) = create_with_data(CFData::from_buffer(bytes), 0)
        .map_err(|e| Error::sys(step, io::Error::other(e.to_string())))?;
    // SAFETY: create_with_data returned an owned CF object.
    let value = unsafe { CFType::wrap_under_create_rule(value) };
    value
        .downcast_into::<CFDictionary>()
        .map(typed_dictionary)
        .ok_or_else(|| Error::sys(step, io::Error::other("expected a dictionary")))
}

fn copy(value: Option<&Dict>) -> MutableDict {
    let mut out = MutableDict::new();
    if let Some(value) = value {
        let (keys, values) = value.get_keys_and_values();
        for (key, val) in keys.into_iter().zip(values) {
            // SAFETY: a CF property list dictionary has string keys and CF object values.
            let key = unsafe { CFString::wrap_under_get_rule(key.cast()) };
            // SAFETY: val is borrowed from the live property list.
            let val = unsafe { CFType::wrap_under_get_rule(val) };
            out.set(key, val);
        }
    }
    out
}

fn install(original: Option<&Dict>, target: ProxyTarget) -> Dict {
    let mut result = copy(original);
    let host = CFString::new(&target.address.ip().to_string()).into_CFType();
    let port = CFNumber::from(i32::from(target.address.port())).into_CFType();
    for (keys, on) in [(HTTP, true), (HTTPS, true), (SOCKS, target.socks)] {
        result.set(
            CFString::new(keys[0]),
            CFNumber::from(i32::from(on)).into_CFType(),
        );
        if on {
            result.set(CFString::new(keys[1]), host.clone());
            result.set(CFString::new(keys[2]), port.clone());
        }
    }
    for key in [PAC, DISCOVERY] {
        result.set(CFString::new(key), CFNumber::from(0).into_CFType());
    }
    result.to_immutable()
}

fn restore(current: Option<&Dict>, backup: &ProxyBackup) -> Result<Option<Dict>, Error> {
    let Some(current) = current else {
        // Removing the whole setting is an external edit.
        return Ok(None);
    };
    let installed = decode(&backup.installed)?;
    let original = backup.original.as_deref().map(decode).transpose()?;
    if *current == installed {
        return Ok(original);
    }
    // Preserve externally edited settings. Restore a protocol's enabled
    // flag, host and port together so they cannot be mixed with old values.
    let mut result = copy(Some(current));
    for keys in MANAGED {
        if keys.iter().all(|key| {
            current.find(CFString::new(key)).as_deref()
                == installed.find(CFString::new(key)).as_deref()
        }) {
            for key in *keys {
                let key = CFString::new(key);
                if let Some(value) = original.as_ref().and_then(|dict| dict.find(key.clone())) {
                    result.set(key, (*value).clone());
                } else {
                    result.remove(key);
                }
            }
        }
    }
    Ok((!result.is_empty() || original.is_some()).then(|| result.to_immutable()))
}

struct Edit {
    before: Option<Dict>,
    after: Option<Dict>,
}

fn edits(
    prefs: &Preferences,
    backups: impl Iterator<Item = ProxyBackup>,
) -> Result<BTreeMap<String, Edit>, Error> {
    let mut edits = BTreeMap::new();
    for backup in backups {
        let edit = edit_for(prefs, &mut edits, &backup.service);
        edit.after = restore(edit.after.as_ref(), &backup)?;
    }
    Ok(edits)
}

fn edit_for<'a>(
    prefs: &Preferences,
    edits: &'a mut BTreeMap<String, Edit>,
    service: &str,
) -> &'a mut Edit {
    edits.entry(service.to_owned()).or_insert_with(|| {
        let before = prefs.proxy(service);
        Edit {
            after: before.clone(),
            before,
        }
    })
}

fn stage(prefs: &Preferences, edits: &BTreeMap<String, Edit>, undo: bool) -> Result<(), Error> {
    for (service, edit) in edits {
        if edit.before != edit.after {
            let value = if undo { &edit.before } else { &edit.after };
            prefs.set(service, value.as_ref())?;
        }
    }
    Ok(())
}

fn transact(
    prefs: &Preferences,
    edits: &BTreeMap<String, Edit>,
    finish: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
    if edits.values().all(|edit| edit.before == edit.after) {
        return finish();
    }
    stage(prefs, edits, false)?;
    prefs.commit()?;
    let result = prefs.apply().and_then(|()| finish());
    if let Err(error) = result {
        if let Err(rollback) = stage(prefs, edits, true)
            .and_then(|()| prefs.commit())
            .and_then(|()| prefs.apply())
        {
            return Err(Error::sys(
                "roll back system proxy preferences",
                io::Error::other(format!("{error}; rollback failed: {rollback}")),
            ));
        }
        return Err(error);
    }
    Ok(())
}

pub(super) fn revert(backups: &[ProxyBackup]) -> Result<(), Error> {
    let prefs = Preferences::open(true)?;
    let edits = edits(&prefs, backups.iter().cloned())?;
    // If the process died between committing and applying the restored
    // preferences, publish them even when no persisted edits remain.
    if edits.values().all(|edit| edit.before == edit.after) {
        prefs.apply()
    } else {
        transact(&prefs, &edits, || Ok(()))
    }
}

/// Whether the proxy has to move: another service is `active` than those it
/// was set for, and each of those is still as it was `set` (or gone).
fn moved(active: &[String], set: &[(String, bool)]) -> bool {
    !set.is_empty()
        && set.iter().all(|(_, intact)| *intact)
        && active.iter().any(|id| set.iter().all(|(of, _)| of != id))
}

pub(crate) fn follow_service(journal: &Journal, target: ProxyTarget) -> Result<bool, Error> {
    let active = active_services()?;
    let prefs = Preferences::open(false)?;
    // A VPN app's service has no settings to change.
    if active
        .iter()
        .any(|id| prefs.get(&service_path(id)).is_none())
    {
        return Ok(false);
    }
    let mut set = BTreeMap::new();
    for (_, backups) in journal.proxy_changes() {
        for backup in backups {
            let intact = match prefs.proxy(&backup.service) {
                Some(current) => current == decode(&backup.installed)?,
                None => prefs.get(&service_path(&backup.service)).is_none(),
            };
            set.insert(backup.service, intact);
        }
    }
    let set: Vec<_> = set.into_iter().collect();
    if !moved(&active, &set) {
        return Ok(false);
    }
    drop(prefs);
    switch(journal, Some(target), false, || Ok(()))?;
    Ok(true)
}

pub(crate) fn switch(
    journal: &Journal,
    target: Option<ProxyTarget>,
    only_if_owned: bool,
    save: impl FnOnce() -> io::Result<()>,
) -> Result<(), Error> {
    let step = if only_if_owned {
        "save the configuration"
    } else {
        "save capture state"
    };
    let save = || save().map_err(Error::at(step));
    let old = journal.proxy_changes();
    if old.is_empty() && (target.is_none() || only_if_owned) {
        return save();
    }
    let prefs = Preferences::open(true)?;
    let active = if target.is_some() || only_if_owned {
        active_services()?
    } else {
        Vec::new()
    };
    if only_if_owned && !owns_settings(&prefs, &effective()?, &active, &old) {
        return save();
    }
    let mut edits = edits(
        &prefs,
        old.iter()
            .rev()
            .flat_map(|(_, backups)| backups.iter().cloned()),
    )?;
    let mut backups = Vec::new();
    if let Some(target) = target {
        if active.is_empty() {
            return Err(Error::sys(
                "find the primary network service",
                io::Error::other("no network service is active"),
            ));
        }
        for service in active {
            if prefs.get(&service_path(&service)).is_none() {
                return Err(Error::sys(
                    "find system proxy preferences",
                    io::Error::other(format!("network service {service} is not configurable")),
                ));
            }
            let edit = edit_for(&prefs, &mut edits, &service);
            let installed = install(edit.after.as_ref(), target);
            backups.push(ProxyBackup {
                service,
                original: edit.after.as_ref().map(encode).transpose()?,
                installed: encode(&installed)?,
            });
            edit.after = Some(installed);
        }
    }
    let recorded = (!backups.is_empty())
        .then(|| journal.record(Change::SystemProxy { services: backups }))
        .transpose()?;
    let result = transact(&prefs, &edits, || {
        if let Some(target) = target {
            let installed = install(None, target);
            // configd publishes effective settings asynchronously after ApplyChanges.
            let mut confirmed = false;
            for _ in 0..40 {
                if effective().is_ok_and(|actual| effective_matches(&actual, &installed)) {
                    confirmed = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !confirmed {
                return Err(Error::sys(
                    "verify effective system proxy settings",
                    io::Error::other("macOS did not activate the requested proxy"),
                ));
            }
        }
        save()
    });
    if result.is_ok() {
        for (id, _) in old {
            // A leftover entry is safe to retry: restoration checks ownership.
            let _ = journal.forget(id);
        }
    } else if let Some(id) = recorded {
        // Keep the record if the OS still has any of the edits after a failed rollback.
        if result.as_ref().is_err_and(|e| {
            !matches!(
                e,
                Error::Io {
                    operation: "roll back system proxy preferences",
                    ..
                }
            )
        }) {
            let _ = journal.forget(id);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_service_that_leads_out() {
        let active = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
        let set = |ids: &[(&str, bool)]| -> Vec<_> {
            ids.iter().map(|(id, on)| ((*id).to_owned(), *on)).collect()
        };
        let wifi = set(&[("wifi", true)]);
        assert!(moved(&active(&["ethernet"]), &wifi));
        assert!(moved(&active(&["wifi", "ethernet"]), &wifi));
        assert!(!moved(&active(&["wifi"]), &wifi));
        assert!(!moved(&active(&[]), &wifi), "offline");
        assert!(!moved(&active(&["ethernet"]), &set(&[("wifi", false)])));
        assert!(!moved(&active(&["ethernet"]), &[]), "never set");
        let both = set(&[("wifi", true), ("ethernet", true)]);
        assert!(!moved(&active(&["ethernet"]), &both));
    }

    #[test]
    fn restores_original_properties_and_preserves_an_external_edit() {
        let original = Dict::from_CFType_pairs(&[
            (
                CFString::new("HTTPProxy"),
                CFString::new("before.example").into_CFType(),
            ),
            (CFString::new(PAC), CFNumber::from(1).into_CFType()),
            (
                CFString::new("TestData"),
                CFData::from_buffer(&[0, 255]).into_CFType(),
            ),
        ]);
        let installed = install(
            Some(&original),
            ProxyTarget {
                address: "127.0.0.1:8080".parse().unwrap(),
                socks: true,
            },
        );
        let backup = ProxyBackup {
            service: "test".into(),
            original: Some(encode(&original).unwrap()),
            installed: encode(&installed).unwrap(),
        };
        assert_eq!(
            restore(Some(&installed), &backup).unwrap(),
            Some(original.clone())
        );
        let mut edited = copy(Some(&installed));
        edited.set(
            CFString::new("HTTPProxy"),
            CFString::new("user.example").into_CFType(),
        );
        let edited = edited.to_immutable();
        assert!(!effective_matches(&edited, &installed));
        let restored = restore(Some(&edited), &backup).unwrap().unwrap();
        assert_eq!(
            string(&restored, "HTTPProxy").as_deref(),
            Some("user.example")
        );
        assert!(enabled(&restored, "HTTPEnable"));
        assert!(enabled(&restored, PAC));
        assert!(!enabled(&restored, "HTTPSEnable"));
        assert!(!enabled(&restored, "SOCKSEnable"));
        assert_eq!(
            restored.find(CFString::new("TestData")).as_deref(),
            original.find(CFString::new("TestData")).as_deref(),
        );
    }
}
