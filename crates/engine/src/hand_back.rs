//! Following a provider whole again, after its routing became this device's
//! own and only its nodes still came from it.
use crate::{
    EngineError, Registry,
    layers::{Accepted, FileLayer},
    managed, subscriptions,
    versions::{Content, Versions},
};
use rivulet_config::{
    Config, PatchOp,
    import::same_routing,
    subscriptions::{Source, Subscription},
};
use rivulet_core::tag::Tag;
use serde_json::Value;
use std::{path::Path, sync::Arc};

/// The subscription to `url` a configuration without a source for its
/// routing has.
fn subscription<'a>(config: &'a Config, url: &str) -> Option<(&'a Tag, &'a Subscription)> {
    if config.managed().is_some() || config.follow().is_some() {
        return None;
    }
    config.subscriptions().iter().find(|(_, settings)| {
        matches!(&settings.source, Source::Remote { download, .. } if download.url == url)
    })
}

/// The address of the provider a configuration followed whole and has its
/// nodes from still.
pub(crate) fn provider(versions: &Versions<'_>, profile: &str, config: &Config) -> Option<String> {
    if config.subscriptions().is_empty() {
        return None;
    }
    let url = versions.followed(profile).ok().flatten()?;
    subscription(config, &url).is_some().then_some(url)
}

/// A configuration that can follow its provider again.
pub(crate) struct Back {
    /// Its file then.
    pub text: String,
    /// What it follows, with what is known to come from there: the newest,
    /// and what it was when the routing was made this device's own.
    entries: Vec<managed::Entry>,
    subscription: Tag,
    config: Arc<Config>,
}

impl Back {
    /// For the configuration `profile` with this file; `None` when it did
    /// not follow one, or has its nodes from elsewhere.
    pub async fn find(
        profile: Option<&str>,
        file: &FileLayer,
        registry: &Registry,
        (state_dir, cache_dir): (&Path, &Path),
    ) -> Result<Option<Self>, EngineError> {
        let (Some(profile), Some(text)) = (profile, &file.text) else {
            return Ok(None);
        };
        let config = &file.config;
        // The limit is for keeping more of them.
        let versions = Versions::new(state_dir, registry, 1);
        if provider(&versions, profile, config).is_none() {
            return Ok(None);
        }
        let Some(Content {
            config: before,
            managed: Some(revision),
            provider: sent,
            ..
        }) = versions.following(profile)?
        else {
            return Ok(None);
        };
        let Some((tag, settings)) = revision.source["url"]
            .as_str()
            .and_then(|url| subscription(config, url))
        else {
            return Ok(None);
        };
        let source = source(&revision.source, config, tag);
        let ops = [PatchOp::SetManaged {
            value: source,
            replace_sections: true,
        }];
        let text = rivulet_config::edit_source_ordered(text, &ops, &Default::default(), registry)
            .map_err(EngineError::Invalid)?;
        let config = Arc::new(
            rivulet_config::parse_config_with_device(&text, &config.device().to_string(), registry)
                .map_err(EngineError::Invalid)?,
        );
        let entry = managed::Entry::load(config.clone(), None, cache_dir).await;
        let newest = subscriptions::Entry::saved(tag, settings, cache_dir)
            .await
            .and_then(|cache| entry.with_nodes_of(&cache, registry));
        let mut entries: Vec<_> = newest.into_iter().collect();
        let mut then = entries.first().unwrap_or(&entry).clone();
        then.restore(Accepted {
            config: (*before).clone(),
            revision,
            text: sent,
        })?;
        if then.preview().is_some() {
            entries.push(then);
        }
        Ok((!entries.is_empty()).then(|| Self {
            text,
            entries,
            subscription: tag.clone(),
            config,
        }))
    }

    /// Whether `after` has nothing of the user's own in its routing, while
    /// `before` had.
    pub fn undoes(&self, before: &str, after: &str, registry: &Registry) -> bool {
        let taken: Vec<_> = self
            .entries
            .iter()
            .filter_map(|entry| {
                entry
                    .provided(self.subscription.as_str())?
                    .own_source(&self.text, &[], &Default::default(), registry)
                    .ok()
            })
            .collect();
        let theirs = |text: &str| taken.iter().any(|own| same_routing(&own.source, text));
        theirs(after) && !theirs(before)
    }

    /// The file that follows again, with the newest that fits this device.
    pub fn layer(self, registry: &Registry) -> Result<(String, FileLayer), EngineError> {
        let mut refused = None;
        for entry in self.entries {
            match FileLayer::from_text(self.config.clone(), &self.text)
                .with_managed(entry, registry)
            {
                Ok(file) => return Ok((self.text, file)),
                Err(e) => {
                    refused.get_or_insert(e);
                }
            }
        }
        Err(refused.unwrap_or_else(managed::no_source))
    }
}

/// The settings of the source it followed, with what was changed in those of
/// the subscription since.
fn source(followed: &Value, config: &Config, tag: &Tag) -> Value {
    let mut source = followed.clone();
    let subscription = config.value()["subscriptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["name"].as_str() == Some(tag.as_str()));
    let Some((fields, subscription)) = source.as_object_mut().zip(subscription) else {
        return source;
    };
    for key in ["user_agent", "update_interval", "download_detour"] {
        match subscription.get(key) {
            Some(value) => {
                fields.insert(key.into(), value.clone());
            }
            None => {
                fields.remove(key);
            }
        }
    }
    source
}
