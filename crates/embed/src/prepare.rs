//! Work only the containing iOS app can afford before starting its tunnel.

/// Prepare keys for the selected profile. Best effort: an unavailable key
/// affects only that node. No credentials cross the language boundary.
#[uniffi::export]
pub fn prepare_vpn_keys(config_path: String, state_dir: String, cache_dir: String) {
    // Swift bindings are generated from the host dylib, even for a build
    // without Tsubasa. Keep the same entry point for every feature set.
    #[cfg(all(feature = "tsubasa", target_vendor = "apple"))]
    super::on_own_stack(|| prepare(&config_path, &state_dir, &cache_dir));
    #[cfg(not(all(feature = "tsubasa", target_vendor = "apple")))]
    let _ = (config_path, state_dir, cache_dir);
}

#[cfg(all(feature = "tsubasa", target_vendor = "apple"))]
fn prepare(config_path: &str, state_dir: &str, cache_dir: &str) {
    use std::path::Path;

    let anchor = Path::new(config_path);
    let Some(base) = anchor.parent() else { return };
    // Serialize with profile changes and other starts. At most one 64 MiB
    // derivation runs at a time, including during a restart.
    let running = super::RUNNING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if running.is_some() {
        return;
    }
    let registry = super::registry();
    let config = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
        .and_then(|runtime| {
            runtime
                .block_on(rivulet_engine::offline_config(
                    anchor,
                    Path::new(state_dir),
                    Path::new(cache_dir),
                    &registry,
                ))
                .ok()
        })
        .or_else(|| {
            // Before the first start after an upgrade, the profile on disk
            // may still need the same conversion as tun_plan.
            let path = super::selected(config_path).ok()?;
            let (text, device) = super::interface_documents(&path, state_dir).ok()?;
            rivulet_config::parse_config_with_device(&text, &device, &registry)
                .ok()
                .map(std::sync::Arc::new)
        });
    let passwords = config
        .iter()
        .flat_map(|config| config.components().values())
        .filter(|node| node.protocol == "tsubasa")
        .flat_map(|node| {
            ["password", "relay_password"]
                .into_iter()
                .filter_map(move |field| node.raw()[field].as_str())
        });
    let _ = rivulet_proto_tsubasa::prepare(base, passwords);
}

#[cfg(all(test, feature = "tsubasa", target_vendor = "apple"))]
#[test]
fn prepares_the_selected_profiles_local_subscription_and_prunes_it_on_switch() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("config");
    let cache = dir.path().join("Library/Caches/rivulet");
    let keys = cache.join("tsubasa/keys");
    fs::create_dir_all(keys.parent().unwrap()).unwrap();
    fs::create_dir_all(&base).unwrap();
    let anchor = base.join("config.jsonc").display().to_string();
    fs::write(&anchor, r#"{"final":"direct"}"#).unwrap();
    fs::write(
        base.join("feed"),
        "tsubasa://test-only@host.example:15300#test",
    )
    .unwrap();
    let profile =
        r#"{"subscriptions":[{"type":"local","name":"feed","path":"feed"}],"final":"feed"}"#;
    super::create_selected_profile(anchor.clone(), "selected".into(), profile.into()).unwrap();
    let prepare = || {
        prepare_vpn_keys(
            anchor.clone(),
            dir.path().join("state").display().to_string(),
            cache.display().to_string(),
        )
    };
    prepare();
    assert!(keys.exists());
    super::select_profile(anchor.clone(), "默认".into()).unwrap();
    prepare();
    assert!(!keys.exists());
}
