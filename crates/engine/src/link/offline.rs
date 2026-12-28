//! What is answered about paired devices while no kernel runs
//! (`crate::offline`): a phone pairs and gets its first configuration before
//! its VPN is ever on.
use super::{
    Leave, Links, code,
    follow::Entry,
    guest::{self, Road},
};
use crate::{EngineError, Registry, layers::FileLayer};
use rivulet_control::{
    methods::{Reply, Request},
    types::{Empty, LinkJoined},
};
use std::{path::Path, sync::Arc};

/// Answers `link.status`, `link.join`, `link.rename`, `link.remove`, what a
/// device may do, `link.profiles` and `follow.start` with what the state directory and the
/// profiles beside `config_file` hold.
pub(crate) async fn answer(
    config_file: &Path,
    state_dir: &Path,
    registry: &Registry,
    request: Request,
) -> Result<Reply, EngineError> {
    let links = Links::new(state_dir, true);
    let road = Road::System;
    let followed = || crate::profiles::followed(config_file, registry);
    Ok(match request {
        Request::LinkStatusMethod(_) => {
            // Nothing tells of it later, as `link_changed` does; one on this
            // network answers at once, and nobody waits long for the others.
            let survey = guest::survey(&links, &road);
            let _ = tokio::time::timeout(guest::LAN_FIRST, survey).await;
            links.hang_up();
            Reply::LinkStatusMethod(links.status())
        }
        Request::LinkJoinMethod(mut request) => {
            // What follows it already goes on.
            request.follow |= guest::follows_code(&request.code, &followed()?);
            let (device, offers) = guest::join(&links, &road, request).await?;
            Reply::LinkJoinMethod(LinkJoined {
                profiles: guest::list(&device.id, offers, &followed()?),
                device,
            })
        }
        Request::LinkRenameMethod(request) => {
            Reply::LinkRenameMethod(links.rename(&request.device, &request.name)?)
        }
        Request::LinkRemove(target) => {
            for way in links.remove(&target.device)? {
                guest::tell_removed(&links, &road, &way).await;
            }
            Reply::LinkRemove(Empty {})
        }
        Request::LinkAllow(target) => {
            Reply::LinkAllow(links.allowed(&target.device, Leave::Look, true)?)
        }
        Request::LinkAllowManage(target) => {
            Reply::LinkAllowManage(links.allowed(&target.device, Leave::Manage, true)?)
        }
        Request::LinkDisallow(target) => {
            Reply::LinkDisallow(links.allowed(&target.device, Leave::Look, false)?)
        }
        Request::LinkProfiles(target) => {
            let device = links.find_host(&target.device)?;
            let offers = guest::profiles(&links, &road, &device).await?;
            Reply::LinkProfiles(guest::list(&code::id_text(device.id), offers, &followed()?))
        }
        Request::FollowStartMethod(request) => {
            let device = links.find_host(&request.device)?;
            let name = guest::local_name(&request, &device);
            crate::profiles::free_name(config_file, &name)?;
            let started = guest::start(&links, &road, &device, &request.profile).await?;
            let settings = crate::device::read(state_dir)?;
            let local =
                rivulet_config::parse_config_with_device(&started.text, &settings, registry)
                    .map_err(EngineError::Invalid)?;
            started.keep(&links)?;
            let entry = Entry::load(Arc::new(local), None, state_dir);
            let file = FileLayer::from_text(entry.local.clone(), &started.text)
                .with_follow(entry, registry)
                .map_err(guest::unusable)?;
            crate::profiles::add_offline(config_file, &name, &started.text, request.select)?;
            let entry = file.follow.expect("a following profile");
            Reply::FollowStartMethod(entry.status(&name, Some(&device)))
        }
        _ => {
            return Err(EngineError::Unsupported(
                "this needs the running kernel".into(),
            ));
        }
    })
}

/// The configuration a profile's file amounts to: for one that follows
/// another device, the version kept with what is added here, and its own
/// text for the others or before a version came.
pub fn effective_text(text: String, device: &str, state_dir: &Path, registry: &Registry) -> String {
    let merged = rivulet_config::parse_config_with_device(&text, device, registry)
        .ok()
        .filter(|config| config.follow().is_some())
        .and_then(|config| {
            let entry = Entry::load(Arc::new(config), None, state_dir);
            let file = FileLayer::from_text(entry.local.clone(), &text);
            file.with_follow(entry, registry).ok()
        })
        .map(|file| file.config.value().to_string());
    merged.unwrap_or(text)
}
