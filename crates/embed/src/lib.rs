//! The engine as a library, for an app that runs it inside the platform's VPN
//! service: Android's `VpnService` and iOS's packet tunnel provider. The app
//! calls a handful of entry points, exported with UniFFI as Kotlin and Swift
//! bindings; everything else goes through the control socket, as for any
//! other client.
//!
//! - [`tun_plan`] reads the configuration and says what to declare to the
//!   system for its `tun` inbound: addresses, MTU, routes, DNS servers,
//!   apps. The app builds the interface from it (`VpnService.Builder`).
//! - [`start`] starts the engine with the interface and the app's
//!   [`Platform`], and returns once the control socket accepts clients. The
//!   interface is a descriptor (Android TUN or Apple utun) or a
//!   [`PacketWriter`] for the packets the engine sends plus
//!   [`feed_packets`] for the ones the app reads (iOS's `NEPacketTunnelFlow`).
//!   Every socket the engine opens to
//!   reach the network is passed to [`Platform::protect`] before it
//!   connects.
//! - [`network_changed`], [`will_sleep`] and [`did_wake`] tell the engine
//!   what the platform sees; the engine never reads the system's network.
//! - [`stop`] stops it. Nothing in the system was changed, so nothing is
//!   undone.
//!
//! One engine runs per process. The calls block, each on a thread of its own
//! with room for the kernel's code; an app calls them off its main thread
//! ([`start`] can wait up to 30 seconds for remote rule sets without a cached
//! copy).
// UniFFI's scaffolding is FFI code; our own unsafe is the one block that
// takes ownership of the TUN descriptor, with its SAFETY comment.
#![allow(unsafe_code)]
#![deny(missing_docs)]

mod announce;
mod convert;
mod dns;
mod prepare;
mod share;
pub use announce::{
    Announcer, AttentionChange, AttentionChangeKind, LogLine, ReceivedFile, SubscriptionExpiry,
    network_name, subscription_expiries,
};
pub use dns::{DnsCompletion, DnsRecord, DnsResult, NetworkDns};
pub use prepare::prepare_vpn_keys;
pub use share::{
    Nearby, NearbyFinder, NearbyListener, OpenedShare, SealedShare, ShareError, share_open,
    share_seal,
};

/// The system allocator on iOS, as on macOS, keeps freed blocks instead of
/// giving them back, which a network extension's memory limit cannot afford:
/// from 16 KiB on, where the data in flight is, blocks get pages of their
/// own.
#[cfg(target_os = "ios")]
#[global_allocator]
static ALLOCATOR: rivulet_engine::CompactAllocator = rivulet_engine::CompactAllocator;

use rivulet_control::{LocalUsers, Server, ServerOptions};
use rivulet_core::cancel::CancellationToken;
use rivulet_engine::{Engine, EngineOptions, Registry};
use rivulet_tun::PacketFeeder;
use std::{
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::sync::oneshot;

pub use convert::{NetworkKind, NetworkSnapshot, TunPlan, occupied_network_prefixes};

uniffi::setup_scaffolding!();

/// Name of the control socket inside [`StartOptions::runtime_dir`], as for
/// `rivulet run`.
pub const CONTROL_SOCKET: &str = "control.sock";

/// What the app does for the engine.
#[uniffi::export(with_foreign)]
pub trait Platform: Send + Sync {
    /// Keeps the socket `fd` out of the VPN (Android:
    /// `VpnService.protect`). Called for every socket the engine opens to
    /// reach the network, before it connects, on any thread. Returns
    /// whether it worked; when it did not, that connection fails.
    fn protect(&self, fd: i32) -> bool;
    /// Optional record lookup for networks without a name server address list.
    fn network_dns(&self) -> Option<Arc<dyn NetworkDns>>;
    /// Finds the owning Android package of a local connection. The addresses
    /// are numeric IP literals and the protocol is the IP number (6 or 17).
    /// Called off the runtime workers with a bounded wait for the result.
    fn find_package(
        &self,
        protocol: u8,
        source_ip: String,
        source_port: u16,
        destination_ip: String,
        destination_port: u16,
    ) -> Option<String>;
}

/// Learns which addresses of the local network the engine reaches with its
/// own sockets (Android: other apps' connections leave from them, so from
/// Android 17 this app needs the local network permission).
#[uniffi::export(with_foreign)]
pub trait LocalNetwork: Send + Sync {
    /// A connection to `address`, in a subnet of the reported network, is
    /// about to be made, or the system refused a datagram to it. Not called
    /// for the network's name servers. On any thread; it must not block.
    fn reached(&self, address: String);
}

/// Where the engine's packets for the TUN interface go when the platform
/// moves them with calls instead of a descriptor (iOS:
/// `NEPacketTunnelFlow.writePackets`); the app hands in the packets it
/// reads with [`feed_packets`].
#[uniffi::export(with_foreign)]
pub trait PacketWriter: Send + Sync {
    /// Writes `packets`, whole IP packets, into the interface. Called on
    /// the network stack's thread; it must not wait for long.
    fn write_packets(&self, packets: Vec<Vec<u8>>);
}

/// [`PacketWriter`] as the TUN interface's writer.
struct Writer(Arc<dyn PacketWriter>);

impl rivulet_tun::PacketWriter for Writer {
    fn write_packets(&self, packets: &[rivulet_core::packet::Packet]) {
        let packets = packets
            .iter()
            .map(|packet| {
                let mut bytes = Vec::with_capacity(packet.len());
                bytes.extend_from_slice(packet.buf.as_slice());
                for part in &packet.tail {
                    bytes.extend_from_slice(part.as_slice());
                }
                bytes
            })
            .collect::<Vec<_>>();
        self.0.write_packets(packets);
    }
}

/// How to start the engine.
#[derive(Clone, uniffi::Record)]
pub struct StartOptions {
    /// The configuration file. Its directory is the base of relative paths,
    /// and changes through the control interface are written back to it.
    pub config_path: String,
    /// Runtime state and configuration history; created if missing.
    pub state_dir: String,
    /// Re-downloadable data such as remote rule sets.
    pub cache_dir: String,
    /// Holds the control socket ([`CONTROL_SOCKET`]); created if missing.
    /// The whole path of the socket must fit in about 100 bytes.
    pub runtime_dir: String,
    /// The TUN interface the app established from [`tun_plan`]. The engine
    /// takes ownership, including when starting fails. Transfer a detached
    /// descriptor on Android and a duplicate of the platform's descriptor on
    /// iOS. A `tun` inbound needs this descriptor or a packet writer.
    pub tun_fd: Option<i32>,
    /// The descriptor carries Apple's four-byte utun family header.
    #[uniffi(default = false)]
    pub tun_fd_has_utun_header: bool,
    /// The network at the start; offline when absent.
    pub network: Option<NetworkSnapshot>,
    /// Instead of [`StartOptions::tun_fd`], the TUN interface as calls
    /// (iOS): the engine's packets go to this writer, and the app hands in
    /// the packets it reads with [`feed_packets`].
    #[uniffi(default = None)]
    pub packet_writer: Option<Arc<dyn PacketWriter>>,
    /// Told of the local network's addresses the engine reaches.
    #[uniffi(default = None)]
    pub local_network: Option<Arc<dyn LocalNetwork>>,
    /// Told what happens as it happens, for an app that is not connected to
    /// the control socket then (iOS).
    #[uniffi(default = None)]
    pub announcer: Option<Arc<dyn Announcer>>,
    /// Binds the engine's sockets to the network's interface (iOS, when the
    /// tunnel has routes more specific than the default one).
    #[uniffi(default = false)]
    pub bind_sockets: bool,
    /// What the device is called in a tailnet unless the settings say: a
    /// phone's host name is `localhost`.
    #[uniffi(default = None)]
    pub device_name: Option<String>,
}

impl std::fmt::Debug for StartOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartOptions")
            .field("config_path", &self.config_path)
            .field("state_dir", &self.state_dir)
            .field("cache_dir", &self.cache_dir)
            .field("runtime_dir", &self.runtime_dir)
            .field("tun_fd", &self.tun_fd)
            .field("tun_fd_has_utun_header", &self.tun_fd_has_utun_header)
            .field("network", &self.network)
            .field("packet_writer", &self.packet_writer.is_some())
            .field("local_network", &self.local_network.is_some())
            .field("announcer", &self.announcer.is_some())
            .field("bind_sockets", &self.bind_sockets)
            .field("device_name", &self.device_name)
            .finish()
    }
}

/// What [`start`] reports.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Started {
    /// The control socket, accepting clients.
    pub control_socket: String,
    /// The configuration generation in effect.
    pub generation: u64,
}

/// Why a call failed. Exported flat: Kotlin sees one exception class per
/// variant whose message is the text below, since a field named `message`
/// would clash with `Throwable.message`.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum EmbedError {
    /// The engine is already running in this process.
    #[error("the engine is already running")]
    AlreadyRunning,
    /// The configuration is invalid or cannot be read; the message says
    /// where.
    #[error("{message}")]
    Config {
        /// What is wrong.
        message: String,
    },
    /// A configuration is wrong, or what was given is none or could not be
    /// had. The text is the control API's error object as JSON: its reason
    /// has the words to show, its message says what is wrong and where.
    #[error("{rpc_json}")]
    Refused {
        /// The error object.
        rpc_json: String,
    },
    /// Starting failed for another reason.
    #[error("{message}")]
    Start {
        /// What failed.
        message: String,
    },
}

/// The stack a call into the kernel runs on: what a program's main thread has,
/// which is where the same code runs in the `rivulet` command.
const CALL_STACK: usize = 8 << 20;

/// Runs `f` on a thread with [`CALL_STACK`] and waits for it. An app calls
/// from whatever thread it has, and Swift's concurrency gives its own 512 KiB,
/// which reading a large configuration goes through. Only the pages used take
/// memory, and only until the call returns.
fn on_own_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    let mut f = Some(f);
    let mut out = None;
    std::thread::scope(|scope| {
        let call = std::thread::Builder::new()
            .name("rivulet-call".into())
            .stack_size(CALL_STACK)
            .spawn_scoped(scope, || out = f.take().map(|f| f()));
        if let Ok(call) = call
            && let Err(panic) = call.join()
        {
            std::panic::resume_unwind(panic);
        }
    });
    // Without a thread to be had, the caller's is what there is.
    out.unwrap_or_else(|| f.take().expect("the call did not run")())
}

/// Read the running kernel's local settings and generation as device.get JSON.
#[uniffi::export]
pub fn device_get() -> Result<String, EmbedError> {
    let guard = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    let engine = &guard
        .as_ref()
        .ok_or_else(|| start_error("engine is stopped".into()))?
        .engine;
    Ok(serde_json::to_string(&engine.device_settings()).expect("device settings JSON"))
}

/// Apply device.set parameters to the running kernel. Call off the UI thread.
#[uniffi::export]
pub fn device_set(request: String) -> Result<u64, EmbedError> {
    on_own_stack(|| {
        let update = serde_json::from_str(&request).map_err(|_| EmbedError::Config {
            message: "invalid device.set parameters".into(),
        })?;
        let (engine, runtime) = {
            let guard = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
            let running = guard
                .as_ref()
                .ok_or_else(|| start_error("engine is stopped".into()))?;
            (running.engine.clone(), running.runtime.handle().clone())
        };
        runtime
            .block_on(engine.set_device(update))
            .map_err(|e| EmbedError::Config {
                message: e.to_string(),
            })
    })
}

/// Split legacy JSONC into a portable profile, device settings and a conversion report.
#[uniffi::export]
pub fn config_convert(config: String) -> Result<String, EmbedError> {
    on_own_stack(|| {
        let converted =
            rivulet_config::structure::convert(&config, &registry()).map_err(|errors| {
                EmbedError::Config {
                    message: rivulet_engine::EngineError::Invalid(errors).to_string(),
                }
            })?;
        Ok(serde_json::to_string(&converted).expect("conversion JSON"))
    })
}

/// Converts a foreign configuration without starting the engine. Accepts the
/// JSON params of `config.import` and returns its result JSON. URL sources
/// use the system network. Call off the main thread.
#[uniffi::export]
pub fn config_import(input_json: String) -> Result<String, EmbedError> {
    on_own_stack(|| {
        let config_error = |message: &str| EmbedError::Config {
            message: message.into(),
        };
        let input: rivulet_config::import::Input = serde_json::from_str(&input_json)
            .map_err(|_| config_error("expected config.import text or URL params"))?;
        let preview = match input {
            rivulet_config::import::Input::Text { text } => {
                rivulet_config::import::parse(&text, &registry()).map_err(import_error)?
            }
            input => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| config_error("cannot start configuration download runtime"))?
                .block_on(rivulet_engine::import_config(input, registry()))
                .map_err(import_error)?,
        };
        Ok(serde_json::to_string(&preview).expect("serializable import preview"))
    })
}

/// Previews a complete first profile from text or a URL without starting a
/// tunnel. Call off the UI thread. The result contains private configuration.
#[uniffi::export]
pub fn first_profile(input_json: String) -> Result<String, EmbedError> {
    on_own_stack(|| {
        let config_error = |message: &str| EmbedError::Config {
            message: message.into(),
        };
        let input = serde_json::from_str(&input_json)
            .map_err(|_| config_error("expected config.import text or URL params"))?;
        let (result, _) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| config_error("cannot start configuration import runtime"))?
            .block_on(rivulet_engine::first_profile(input, registry()))
            .map_err(import_error)?;
        Ok(serde_json::to_string(&result).expect("serializable first profile"))
    })
}

/// Answers a control request while the engine is not running, so that an
/// app can pair and get, read and change its configurations before its VPN
/// is on. `params_json` is the method's parameters; the answer is the
/// JSON-RPC response, with `result` or `error`, as the control socket gives
/// it. While the engine runs, use the control socket: this fails then. It
/// cannot tell when the engine runs in another process, as an iOS network
/// extension does: the app has to look at the tunnel first.
///
/// Paired devices: `link.status`, `link.join`, `link.rename`,
/// `link.remove`, `link.profiles` and `follow.start`. Configurations:
/// `profile.list`, `profile.create`, `profile.rename`, `profile.delete`,
/// `profile.switch`, `config.schema`, `config.get`, `config.plan` with the
/// target `write` or `takeover`, `config.write`, `config.takeover`,
/// `config.history`, `config.rollback`, `managed.status`, `managed.update`,
/// `follow.status`, `subscription.list` and `subscription.update`. Without
/// `profile` they are about the one [`start`] reads, and `config.history`
/// lists its versions. `profile.switch`, and `follow.start` and
/// `profile.create` with `select` or without any other configuration, make
/// theirs the one [`start`] reads. The device's settings go with that one:
/// `device.get`, `device.set`. `logs.read` gives the log of the engine's
/// last run, when [`stop`] ended it.
///
/// Uses the system network, can take up to 30 seconds, and keeps the
/// device's key in `state_dir`.
#[uniffi::export]
pub fn offline_request(
    config_path: String,
    state_dir: String,
    cache_dir: String,
    method: String,
    params_json: String,
) -> String {
    on_own_stack(|| {
        use rivulet_control::{ErrorCode, RpcError};
        let failed = |code, message: String| Err(RpcError::new(code, message));
        let answer = || {
            if matches!(method.as_str(), "update.status" | "update.cancel")
                && serde_json::from_str::<rivulet_control::types::Empty>(&params_json).is_ok()
                && let Some(status) = rivulet_engine::active_offline_update(
                    std::path::Path::new(&state_dir),
                    method == "update.cancel",
                )
            {
                return Ok(serde_json::to_value(status).unwrap());
            }
            // Held meanwhile: the engine must not start on what changes here.
            let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
            if running.is_some() {
                return failed(
                    ErrorCode::Unsupported,
                    "the engine is running; use its control socket".into(),
                );
            }
            let params = match serde_json::from_str(&params_json) {
                Ok(params) => params,
                Err(_) => {
                    return failed(ErrorCode::InvalidParams, "expected JSON parameters".into());
                }
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| RpcError::new(ErrorCode::Internal, format!("cannot start: {e}")))?;
            runtime.block_on(rivulet_engine::offline_request(
                std::path::Path::new(&config_path),
                std::path::Path::new(&state_dir),
                std::path::Path::new(&cache_dir),
                &registry(),
                &method,
                params,
            ))
        };
        match answer() {
            Ok(result) => serde_json::json!({ "result": result }),
            Err(error) => serde_json::json!({ "error": error }),
        }
        .to_string()
    })
}

/// The registry of the protocols compiled in (Cargo features; all of them
/// by default, as in the `rivulet` command).
pub fn registry() -> Registry {
    registry_on(None)
}

/// [`registry`] on a device called `name`.
#[cfg_attr(not(feature = "tailscale"), allow(unused_variables))]
fn registry_on(name: Option<&str>) -> Registry {
    let mut registry = Registry::new();
    #[cfg(feature = "socks")]
    registry
        .register_inbound(rivulet_proto_socks::SocksFactory)
        .and_then(|r| r.register_outbound(rivulet_proto_socks::SocksOutboundFactory))
        .expect("protocol type names are distinct");
    #[cfg(feature = "http")]
    registry
        .register_inbound(rivulet_proto_http::HttpFactory)
        .and_then(|r| r.register_outbound(rivulet_proto_http::HttpOutboundFactory))
        .expect("protocol type names are distinct");
    #[cfg(feature = "mixed")]
    registry
        .register_inbound(rivulet_proto_mixed::MixedFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "naive")]
    registry
        .register_outbound(rivulet_proto_naive::NaiveFactory::new())
        .expect("protocol type names are distinct");
    #[cfg(feature = "trojan")]
    registry
        .register_outbound(rivulet_proto_trojan::TrojanFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "vmess")]
    registry
        .register_outbound(rivulet_proto_vmess::VmessFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "tuic")]
    registry
        .register_outbound(rivulet_proto_tuic::TuicFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "masque")]
    registry
        .register_outbound(rivulet_proto_masque::MasqueFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "trusttunnel")]
    registry
        .register_outbound(rivulet_proto_trusttunnel::TrustTunnelFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "vless")]
    registry
        .register_outbound(rivulet_proto_vless::VlessFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "hysteria2")]
    registry
        .register_outbound(rivulet_proto_hysteria2::Hysteria2Factory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "tsubasa")]
    registry
        .register_outbound(rivulet_proto_tsubasa::TsubasaFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "snell")]
    registry
        .register_outbound(rivulet_proto_snell::SnellFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "shadowsocks")]
    registry
        .register_outbound(rivulet_proto_shadowsocks::ShadowsocksFactory)
        .expect("protocol type names are distinct");
    #[cfg(feature = "anytls")]
    registry
        .register_outbound(rivulet_proto_anytls::AnyTlsFactory::new())
        .expect("protocol type names are distinct");
    #[cfg(feature = "tailscale")]
    registry
        .register_endpoint(
            rivulet_proto_tailscale::TailscaleFactory::new(BUILD)
                .with_device_name(name.unwrap_or_default()),
        )
        .expect("protocol type names are distinct");
    #[cfg(feature = "wireguard")]
    registry
        .register_endpoint(rivulet_proto_wireguard::WireGuardFactory)
        .expect("protocol type names are distinct");
    registry
}

/// What `daemon.info` reports as the build.
const BUILD: &str = concat!(env!("RIVULET_BUILD"), " (embedded)");

/// The library's version and build, as `daemon.info` reports it.
#[uniffi::export]
pub fn version() -> String {
    BUILD.into()
}

/// The file [`start`] reads for the configuration at `config_path`: the
/// profile switched to last (`profile.switch`), or `config_path` itself
/// when none was or it is gone. The app shows and replaces this file while
/// the engine is not running.
#[uniffi::export]
pub fn selected_config(config_path: String) -> Result<String, EmbedError> {
    on_own_stack(|| selected(&config_path))
}

fn selected(config_path: &str) -> Result<String, EmbedError> {
    rivulet_engine::selected_config_file(std::path::Path::new(config_path))
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|e| EmbedError::Config {
            message: e.to_string(),
        })
}

/// The profiles beside the configuration at `config_path`, that one first, as
/// `profile.list` names them; for when the engine is not running.
#[uniffi::export]
pub fn profile_names(config_path: String) -> Result<Vec<String>, EmbedError> {
    on_own_stack(|| {
        rivulet_engine::profile_names(std::path::Path::new(&config_path)).map_err(|e| {
            EmbedError::Config {
                message: e.to_string(),
            }
        })
    })
}

/// Makes the profile `name` beside the configuration at `config_path` the one
/// [`start`] reads, as `profile.switch` does while the engine runs; for when
/// it is not running.
#[uniffi::export]
pub fn select_profile(config_path: String, name: String) -> Result<(), EmbedError> {
    on_own_stack(|| {
        rivulet_engine::select_profile(std::path::Path::new(&config_path), &name).map_err(|e| {
            EmbedError::Config {
                message: e.to_string(),
            }
        })
    })
}

/// Adds `config` as the new profile `name` beside the configuration at
/// `config_path` and makes it the one [`start`] reads, as `profile.create`
/// and `profile.switch` do while the engine runs; for when it is not
/// running. Fails when the name is taken or the text is not a configuration.
#[uniffi::export]
pub fn create_selected_profile(
    config_path: String,
    name: String,
    config: String,
) -> Result<(), EmbedError> {
    on_own_stack(|| {
        rivulet_engine::create_selected_profile(
            std::path::Path::new(&config_path),
            &name,
            &config,
            &registry(),
        )
        .map_err(|e| match e {
            rivulet_engine::EngineError::Invalid(_) => config_error(&name, e),
            other => EmbedError::Config {
                message: other.to_string(),
            },
        })
    })
}

// The platform needs its interface before startup can migrate old files.
fn interface_documents(path: &str, state_dir: &str) -> Result<(String, String), EmbedError> {
    let text = read_config(path)?;
    let raw = rivulet_config::structure::document(&text)
        .map_err(|e| config_error(path, rivulet_engine::EngineError::Invalid(vec![e])))?;
    if rivulet_config::structure::legacy(&raw) {
        let converted = rivulet_config::structure::convert(&text, &registry())
            .map_err(|e| config_error(path, rivulet_engine::EngineError::Invalid(e)))?;
        Ok((converted.config_text, converted.device.to_string()))
    } else {
        let device = rivulet_engine::read_device_settings(std::path::Path::new(state_dir))
            .map_err(|e| EmbedError::Config {
                message: format!("cannot read device settings: {e}"),
            })?;
        use rivulet_config::structure::prerelease;
        let text = prerelease::upgrade(&text, prerelease::profile)
            .map_err(|e| config_error(path, rivulet_engine::EngineError::Invalid(e)))?
            .unwrap_or(text);
        let text = rivulet_engine::effective_text(
            text,
            &device,
            std::path::Path::new(state_dir),
            &registry(),
        );
        Ok((text, device))
    }
}

/// What to declare to the system for the `tun` inbound of the
/// configuration at `config_path`, inferring the inbound when omitted. The
/// configuration is checked as [`start`] checks it.
#[uniffi::export]
pub fn tun_plan(config_path: String, state_dir: String) -> Result<Option<TunPlan>, EmbedError> {
    on_own_stack(|| {
        let path = selected(&config_path)?;
        let (text, device) = interface_documents(&path, &state_dir)?;
        rivulet_engine::tun_plan(&registry(), &text, &device)
            .map(|plan| plan.map(TunPlan::from))
            .map_err(|e| config_error(&path, e))
    })
}

/// A device-specific advisory about settings that depend on current-network DNS.
#[derive(Debug, uniffi::Record)]
pub struct SystemDnsNotice {
    /// Stable control reason code.
    pub code: String,
    /// Unavailability cause.
    pub cause: String,
    /// Affected configuration fact keys.
    pub facts: Vec<String>,
}

/// Checks DNS dependencies before the VPN is running; the app supplies the
/// resolver capabilities and the current underlying path.
#[uniffi::export]
pub fn check_network_dns(
    config_path: String,
    state_dir: String,
    has_server_addresses: bool,
    supports_query: bool,
    has_physical_path: bool,
) -> Result<Option<SystemDnsNotice>, EmbedError> {
    on_own_stack(|| {
        if has_server_addresses || (supports_query && has_physical_path) {
            return Ok(None);
        }
        let path = selected(&config_path)?;
        let (text, device) = interface_documents(&path, &state_dir)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| start_error(e.to_string()))?;
        let keys = runtime
            .block_on(rivulet_engine::system_dns_dependencies(
                &registry(),
                &text,
                &device,
                std::path::Path::new(&path).parent(),
            ))
            .map_err(|e| config_error(&path, e))?;
        let cause = if has_physical_path {
            rivulet_dns::ResolverUnavailable::Unsupported
        } else {
            rivulet_dns::ResolverUnavailable::NoPhysicalPath
        };
        let reason = cause.reason();
        Ok((!keys.is_empty()).then(|| SystemDnsNotice {
            code: reason.code.as_str().into(),
            cause: cause.cause().into(),
            facts: keys,
        }))
    })
}

/// Plans the interface against the VPN service's underlying network snapshot.
#[uniffi::export]
pub fn tun_plan_on_network(
    config_path: String,
    state_dir: String,
    network: NetworkSnapshot,
) -> Result<Option<TunPlan>, EmbedError> {
    on_own_stack(|| {
        let path = selected(&config_path)?;
        let (text, device) = interface_documents(&path, &state_dir)?;
        rivulet_engine::tun_plan_on_network(
            &registry(),
            &text,
            &device,
            convert::platform_network(network),
        )
        .map(|plan| plan.map(TunPlan::from))
        .map_err(|e| config_error(&path, e))
    })
}

struct Running {
    runtime: tokio::runtime::Runtime,
    engine: Engine,
    stop_control: oneshot::Sender<()>,
    control: tokio::task::JoinHandle<std::io::Result<()>>,
    state_dir: PathBuf,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// The running engine's feeder, when the app moves the interface's packets
/// ([`StartOptions::packet_writer`]). Apart from [`RUNNING`], since feeding
/// waits while the stack is behind.
static FEEDER: Mutex<Option<Arc<PacketFeeder>>> = Mutex::new(None);

/// A hard memory limit of the process the engine runs in: an iOS network
/// extension is killed above about 50 MB. The engine then runs compact
/// ([`EngineOptions::memory_limit`]) with a smaller buffer pool.
#[cfg(target_os = "ios")]
const MEMORY_LIMIT: Option<u64> = Some(rivulet_core::ios_shape::MEMORY_LIMIT);
#[cfg(not(target_os = "ios"))]
const MEMORY_LIMIT: Option<u64> = None;
/// Starts the engine. Returns once the control socket accepts clients;
/// fails if the engine already runs, or if the configuration does not
/// start (nothing keeps running then).
#[uniffi::export]
pub fn start(options: StartOptions, platform: Arc<dyn Platform>) -> Result<Started, EmbedError> {
    start_inner(options, platform, CancellationToken::new())
}

/// A single attempt to start the VPN. The app can abandon the initial
/// downloads from another thread while its kernel queue is inside start.
#[derive(Debug, Default, uniffi::Object)]
pub struct Startup(CancellationToken);

#[uniffi::export]
impl Startup {
    /// One per attempt, so a late cancellation cannot stop the next one.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// As [`start`], with cancellable initial downloads.
    pub fn start(
        &self,
        options: StartOptions,
        platform: Arc<dyn Platform>,
    ) -> Result<Started, EmbedError> {
        start_inner(options, platform, self.0.clone())
    }

    /// Does not wait for the engine lock. If startup has already finished,
    /// the caller still stops the running engine on its serial queue.
    pub fn cancel(&self) {
        self.0.cancel();
    }
}

fn start_inner(
    options: StartOptions,
    platform: Arc<dyn Platform>,
    cancel: CancellationToken,
) -> Result<Started, EmbedError> {
    on_own_stack(|| {
        if options.tun_fd.is_some_and(|fd| fd < 0) {
            return Err(start_error("invalid TUN descriptor".into()));
        }
        // SAFETY: the caller hands over an open descriptor (documented on
        // `StartOptions::tun_fd`); it is not used or closed elsewhere.
        let tun_fd = options.tun_fd.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
        if cancel.is_cancelled() {
            return Err(start_error("VPN start cancelled".into()));
        }
        // The app's process may start with a low soft limit on open files.
        rivulet_engine::raise_open_file_limit();
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        if running.is_some() {
            return Err(EmbedError::AlreadyRunning);
        }
        if options.tun_fd_has_utun_header && tun_fd.is_none() {
            return Err(start_error("utun framing requires a TUN descriptor".into()));
        }
        let (tun, feeder) = match (tun_fd, options.packet_writer.clone()) {
            (Some(_), Some(_)) => {
                return Err(start_error(
                    "give the TUN interface as a descriptor or as a packet writer, not both".into(),
                ));
            }
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            (Some(fd), None) if options.tun_fd_has_utun_header => {
                (Some(rivulet_engine::TunSource::Utun(fd)), None)
            }
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            (Some(_), None) if options.tun_fd_has_utun_header => {
                return Err(start_error(
                    "utun framing is only supported on Apple platforms".into(),
                ));
            }
            (Some(fd), None) => (Some(rivulet_engine::TunSource::Fd(fd)), None),
            (None, Some(writer)) => {
                let (flow, feeder) = rivulet_tun::packet_flow(Arc::new(Writer(writer)))
                    .map_err(|e| start_error(format!("cannot set up the packet flow: {e}")))?;
                (
                    Some(rivulet_engine::TunSource::Flow(flow)),
                    Some(Arc::new(feeder)),
                )
            }
            (None, None) => (None, None),
        };
        let mut runtime = tokio::runtime::Builder::new_multi_thread();
        runtime.enable_all().thread_name("rivulet");
        if MEMORY_LIMIT.is_some() {
            // Each worker's stack and caches count against the limit; an iOS
            // extension runs on few cores anyway.
            runtime.worker_threads(2);
        }
        let runtime = runtime
            .build()
            .map_err(|e| start_error(format!("cannot start the async runtime: {e}")))?;
        let protector = platform.clone();
        let protect: rivulet_transport::ProtectSocket = Arc::new(move |fd| {
            if protector.protect(fd.as_raw_fd()) {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    "the platform could not keep the socket out of the VPN",
                ))
            }
        });
        let network = options
            .network
            .clone()
            .map(convert::platform_network)
            .unwrap_or_default();
        let config = PathBuf::from(&options.config_path);
        let mut engine_options = EngineOptions::new(&options.state_dir, &options.cache_dir);
        engine_options.config_dir = config.parent().map(std::path::Path::to_path_buf);
        engine_options.config_file = Some(config);
        engine_options.build = BUILD.into();
        let engine_platform = rivulet_engine::Platform::new(protect, tun, network);
        let engine_platform = match platform.network_dns() {
            Some(resolver) => engine_platform.with_dns_resolver(Arc::new(dns::Resolver(resolver))),
            None => engine_platform,
        };
        let engine_platform = match options.local_network.clone() {
            Some(local) => engine_platform
                .with_local_network(Arc::new(move |peer| local.reached(peer.ip().to_string()))),
            None => engine_platform,
        };
        let engine_platform = if options.bind_sockets {
            engine_platform.with_bound_sockets()
        } else {
            engine_platform
        };
        #[cfg(target_os = "android")]
        let engine_platform =
            engine_platform.with_package_lookup(Arc::new(move |protocol, source, destination| {
                platform.find_package(
                    protocol,
                    source.ip().to_string(),
                    source.port(),
                    destination.ip().to_string(),
                    destination.port(),
                )
            }));
        engine_options.platform = Some(engine_platform.with_startup_cancel(cancel));
        // The apps embedding the engine run on phones.
        engine_options.apply_phone_shape();
        if MEMORY_LIMIT.is_some() {
            engine_options.apply_ios_shape();
        }
        let socket = PathBuf::from(&options.runtime_dir).join(CONTROL_SOCKET);
        let started = runtime.block_on(async {
            std::fs::create_dir_all(&options.runtime_dir).map_err(|e| {
                start_error(format!(
                    "cannot create the runtime directory {}: {e}",
                    options.runtime_dir
                ))
            })?;
            let server = Server::bind(
                &socket,
                ServerOptions {
                    local_users: LocalUsers::current(),
                    ..ServerOptions::default()
                },
            )
            .await
            .map_err(|e| {
                start_error(format!(
                    "cannot create the control socket {}: {e}",
                    socket.display()
                ))
            })?;
            let engine = Engine::start_from_file(
                registry_on(options.device_name.as_deref()),
                engine_options,
            )
            .await
            .map_err(|e| config_error(&options.config_path, e))?;
            if let Some(announcer) = options.announcer.clone() {
                announce::announce(announcer, &engine);
            }
            let (stop_control, stopped) = oneshot::channel::<()>();
            let control =
                tokio::spawn(
                    server.serve(Arc::new(engine.clone()), engine.events(), async {
                        let _ = stopped.await;
                    }),
                );
            engine.lifecycle(rivulet_control::Lifecycle::Started {
                build: BUILD.into(),
                generation: engine.generation(),
                config: Some(options.config_path.clone()),
                control_socket: Some(socket.display().to_string()),
            });
            rivulet_engine::forget_log(std::path::Path::new(&options.state_dir));
            Ok::<_, EmbedError>((engine, stop_control, control))
        });
        let (engine, stop_control, control) = match started {
            Ok(started) => started,
            Err(e) => {
                runtime.shutdown_timeout(Duration::from_secs(1));
                return Err(e);
            }
        };
        let generation = engine.generation();
        *FEEDER.lock().unwrap_or_else(PoisonError::into_inner) = feeder;
        *running = Some(Running {
            runtime,
            engine,
            stop_control,
            control,
            state_dir: PathBuf::from(&options.state_dir),
        });
        Ok(Started {
            control_socket: socket.display().to_string(),
            generation,
        })
    })
}

/// Releases Android's VPN before reading the reminders for the time it
/// will be off. Follow this on the same serial queue with [`stop`].
#[uniffi::export]
pub fn prepare_stop() -> Option<Vec<SubscriptionExpiry>> {
    with_engine(Engine::release_network);
    subscription_expiries()
}

/// Stops the engine: the control socket closes, every flow is cut and the
/// state is saved. Does nothing if it does not run.
#[uniffi::export]
pub fn stop() {
    on_own_stack(|| {
        let running = RUNNING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        // A feeder waiting for the stack returns now.
        if let Some(feeder) = FEEDER.lock().unwrap_or_else(PoisonError::into_inner).take() {
            feeder.close();
        }
        let Some(Running {
            runtime,
            engine,
            stop_control,
            control,
            state_dir,
            ..
        }) = running
        else {
            return;
        };
        runtime.block_on(async {
            if engine.is_accepting() {
                engine.release_network();
            }
            let _ = stop_control.send(());
            // Only a live session whose writer is stuck needs this limit.
            let goodbye = tokio::time::timeout(Duration::from_millis(500), engine.leave_links());
            let _ = tokio::join!(control, goodbye);
            engine.stop_accepting();
            engine.lifecycle(rivulet_control::Lifecycle::Stopped);
            let _ = rivulet_engine::keep_log(&state_dir, &engine);
            engine.shutdown();
        });
        runtime.shutdown_timeout(Duration::from_secs(1));
    })
}

/// Hands the engine the packets the app read from the TUN interface (iOS:
/// what `NEPacketTunnelFlow.readPackets` delivered), when it started with a
/// [`StartOptions::packet_writer`]. Waits while the network stack is
/// behind, so the app reads no faster than the engine takes packets, which
/// makes it a call for the app's own reading thread or queue, never its
/// main thread. Returns `false` when the engine does not run or stops
/// meanwhile: the app stops reading then.
#[uniffi::export]
pub fn feed_packets(packets: Vec<Vec<u8>>) -> bool {
    let feeder = FEEDER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    feeder.is_some_and(|feeder| feeder.feed(packets))
}

/// Runs `f` with the running engine, inside its runtime.
fn with_engine(f: impl FnOnce(&Engine) + Send) {
    on_own_stack(|| {
        let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = running.as_ref() {
            let _context = running.runtime.enter();
            f(&running.engine);
        }
    });
}

/// The platform's default network changed (Android: the
/// `ConnectivityManager` callback of the default network). Pooled
/// connections are replaced and the DNS cache is flushed when the
/// interface, gateway or addresses changed; the `system` DNS server uses
/// the new name servers. Does nothing if the engine does not run.
#[uniffi::export]
pub fn network_changed(snapshot: NetworkSnapshot) {
    let network = convert::platform_network(snapshot);
    with_engine(|engine| engine.platform_network_changed(network));
}

/// The app opened the TUN interface anew, with the routes a new
/// [`tun_plan_on_network`] gives and everything else as before (Android:
/// another `VpnService.Builder.establish`). The engine reads and writes
/// `tun_fd` from now on and closes the descriptor it had; connections stay.
/// It owns `tun_fd` whether or not this fails.
#[uniffi::export]
pub fn tun_replaced(tun_fd: i32) -> Result<(), EmbedError> {
    if tun_fd < 0 {
        return Err(start_error("invalid TUN descriptor".into()));
    }
    // SAFETY: the app detached the descriptor and gives it up here, as with
    // `StartOptions::tun_fd`; it is not used or closed elsewhere.
    let fd = unsafe { OwnedFd::from_raw_fd(tun_fd) };
    let mut result = Err("the kernel is not running".to_owned());
    with_engine(|engine| result = engine.platform_tun_replaced(fd));
    result.map_err(start_error)
}

/// Suspend background software updates while the phone saves power.
#[uniffi::export]
pub fn update_power_saving(saving: bool) {
    with_engine(|engine| engine.update_power_saving(saving));
}

/// The device is about to sleep (Android: entering Doze): state that is
/// not saved on every change is saved now.
#[uniffi::export]
pub fn will_sleep() {
    with_engine(|engine| {
        let _ = engine
            .platform_will_sleep()
            .recv_timeout(Duration::from_millis(500));
    });
}

/// The device woke up: connections kept across the sleep are replaced and
/// `system_resumed` is published.
#[uniffi::export]
pub fn did_wake() {
    with_engine(Engine::platform_did_wake);
}

/// The system is short of memory (Android: `onTrimMemory` at
/// `TRIM_MEMORY_RUNNING_LOW` or worse, or `TRIM_MEMORY_BACKGROUND` and
/// above): the kernel gives back every idle buffer, the 1 MiB it keeps
/// otherwise included. Does nothing if the engine does not run.
#[uniffi::export]
pub fn memory_pressure() {
    with_engine(Engine::memory_pressure);
}

fn read_config(path: &str) -> Result<String, EmbedError> {
    std::fs::read_to_string(path).map_err(|e| EmbedError::Config {
        message: format!("cannot read {path}: {e}"),
    })
}

fn start_error(message: String) -> EmbedError {
    EmbedError::Start { message }
}

/// Why nothing could be imported.
fn import_error(error: impl Into<rivulet_engine::EngineError>) -> EmbedError {
    refused(&error.into().to_rpc())
}

fn refused(error: &rivulet_control::RpcError) -> EmbedError {
    EmbedError::Refused {
        rpc_json: serde_json::to_string(error).expect("serializable error"),
    }
}

/// Explains why a configuration did not start, as `rivulet run` does.
fn config_error(path: &str, error: rivulet_engine::EngineError) -> EmbedError {
    match error {
        rivulet_engine::EngineError::Invalid(ref list) => {
            let mut rpc = error.to_rpc();
            rpc.message = list
                .iter()
                .map(|d| {
                    let at = if d.path.is_empty() { "/" } else { &d.path };
                    format!("{path}:{}:{}: {at}: {}", d.line, d.column, d.message)
                })
                .collect::<Vec<_>>()
                .join("\n");
            refused(&rpc)
        }
        rivulet_engine::EngineError::Prepare {
            component, message, ..
        } => EmbedError::Config {
            message: format!("cannot start '{}': {message}", component.tag),
        },
        other => start_error(format!("cannot start: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversion_returns_writable_profile_text() {
        let input = "// retained\n{\"control\":{\"unix_users\":[\"local\"]},\"route\":{\"final\":\"direct\"}}";
        let result: serde_json::Value =
            serde_json::from_str(&config_convert(input.into()).unwrap()).unwrap();
        assert_eq!(result["config_text"], "// retained\n{\"final\":\"direct\"}");
        assert_eq!(result["device"]["control"]["unix_users"][0], "local");
    }

    /// The engine starts from the file itself until a profile is created and
    /// selected, then from that profile.
    #[test]
    fn a_created_profile_is_selected() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.jsonc").display().to_string();
        let text = r#"{ "nodes": [{ "type": "direct", "name": "direct" }], "final": "direct" }"#;
        std::fs::write(&config, text).unwrap();
        assert_eq!(selected_config(config.clone()).unwrap(), config);
        create_selected_profile(config.clone(), "导入".into(), text.into()).unwrap();
        assert!(
            selected_config(config.clone())
                .unwrap()
                .ends_with("profiles/导入.jsonc")
        );
        assert_eq!(profile_names(config.clone()).unwrap(), ["默认", "导入"]);
        let EmbedError::Config { message } =
            create_selected_profile(config.clone(), "导入".into(), text.into()).unwrap_err()
        else {
            panic!("a configuration error");
        };
        assert!(message.contains("exists"), "{message}");
        select_profile(config.clone(), "默认".into()).unwrap();
        assert_eq!(selected_config(config.clone()).unwrap(), config);
        assert!(select_profile(config, "没有".into()).is_err());
    }
}
