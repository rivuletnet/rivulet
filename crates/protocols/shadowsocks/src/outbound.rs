//! The `shadowsocks` outbound and its factory.
use crate::{
    key::Keys,
    settings::{Plugin, Settings},
    stream,
    udp::{self, Opener, Sealer, UdpRecv, UdpSend},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, FileRef,
        OutboundFactory, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    stream::Duplex,
    tag::Tag,
};
use rivulet_transport::{
    carrier::{self, Assembly, CarrierConnector, Host, Layered},
    mux::{self, MuxClient},
    muxcool::stream::MuxCoolLayer,
    pool::UdpAddressing,
    settings::{UdpOverTcp, tls::valid_pem},
};
use std::{
    fmt,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};

tokio::task_local! {
    static LATENCY_PROBE: bool;
}

const CAPABILITIES: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::Native,
    multiplexed: false,
    requires_privilege: false,
};

/// With `multiplex`, UDP goes in streams of the sessions, as sing-box does.
const MULTIPLEXED: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::OverStream,
    multiplexed: true,
    requires_privilege: false,
};

/// With `udp_over_tcp`, UDP goes in a tunnel of its own.
const UDP_OVER_TCP: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::OverStream,
    multiplexed: false,
    requires_privilege: false,
};

fn capabilities(settings: &Settings) -> Capabilities {
    if settings.multiplex.is_some() {
        MULTIPLEXED
    } else if settings.udp_over_tcp.is_some() {
        UDP_OVER_TCP
    } else {
        CAPABILITIES
    }
}

/// Registers the `shadowsocks` outbound type.
#[derive(Debug, Default)]
pub struct ShadowsocksFactory;

impl SettingsFactory for ShadowsocksFactory {
    fn type_name(&self) -> &'static str {
        "shadowsocks"
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::from_json(settings)?))
    }
    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        settings
            .downcast_ref::<Settings>()
            .map_or(CAPABILITIES, capabilities)
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
    /// v2ray-plugin's options without effect here, and the transport's
    /// remarks, reported at `plugin_opts`.
    fn notes(&self, settings: &ValidatedSettings) -> Vec<SettingsError> {
        let Some(Plugin::V2ray(v2ray)) = settings
            .downcast_ref::<Settings>()
            .and_then(|s| s.plugin.as_ref())
        else {
            return Vec::new();
        };
        v2ray
            .ignored
            .iter()
            .map(|option| format!("`{option}` has no effect: no plugin process runs"))
            .chain(v2ray.transport.notes().into_iter().map(|n| n.message))
            .map(|message| SettingsError {
                path: "/plugin_opts".into(),
                message,
            })
            .collect()
    }
    /// v2ray-plugin's `cert`, as configured.
    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        let Some(Plugin::V2ray(v2ray)) = settings
            .downcast_ref::<Settings>()
            .and_then(|s| s.plugin.as_ref())
        else {
            return Vec::new();
        };
        v2ray
            .tls
            .as_ref()
            .and_then(|tls| tls.certificate_path.clone())
            .map(|file| FileRef {
                file,
                path: "/plugin_opts".into(),
            })
            .into_iter()
            .collect()
    }
    fn check_file(&self, _: &ValidatedSettings, _: &FileRef, content: &[u8]) -> Result<(), String> {
        if valid_pem(content) {
            Ok(())
        } else {
            Err("invalid PEM certificate".into())
        }
    }
    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<Settings>()?.server.host {
            Host::Domain(name) => Some(name.clone()),
            Host::Ip(_) => None,
        }
    }
}

impl OutboundFactory for ShadowsocksFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the shadowsocks factory")?
            .clone();
        Ok(Arc::new(ShadowsocksOutbound::new(settings, ctx)?))
    }
}

/// The `shadowsocks` outbound dialer.
pub struct ShadowsocksOutbound {
    server: Target,
    tunnels: Arc<Tunnels>,
    /// UDP to the server.
    dialer: Arc<dyn Dialer>,
    /// Multiplexed sessions, when `multiplex` is enabled.
    mux: Option<MuxClient>,
    /// UDP over TCP, when enabled.
    udp_over_tcp: Option<UdpOverTcp>,
    capabilities: Capabilities,
}

/// Opens tunnels on new server connections.
struct Tunnels {
    keys: Arc<Keys>,
    /// TCP connections to the server: a dial through the outbound's dialer
    /// from the shared transport layer, with the plugin's layer on it.
    connector: Arc<dyn CarrierConnector>,
    pool: BufPool,
    cancel: CancellationToken,
    /// The flow that multiplexed sessions are dialed for.
    tag: Tag,
    server: Target,
}

impl fmt::Debug for ShadowsocksOutbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShadowsocksOutbound")
            .field("server", &self.server)
            .field("method", &self.tunnels.keys.method())
            .field("mux", &self.mux)
            .finish_non_exhaustive()
    }
}

impl ShadowsocksOutbound {
    /// Builds an outbound from validated settings, connecting through
    /// [`BuildContext::dialer`].
    pub fn new(settings: Settings, ctx: BuildContext) -> Result<Self, BuildError> {
        let server = settings.server.target();
        let port = settings.server.port;
        let capabilities = capabilities(&settings);
        // v2ray-plugin is the shared transport's WebSocket (and TLS);
        // simple-obfs a layer on the plain carrier.
        let (tls, transport) = match &settings.plugin {
            Some(Plugin::V2ray(v2ray)) => (v2ray.tls.as_ref(), Some(&v2ray.transport)),
            _ => (None, None),
        };
        let extra_ca = match tls {
            Some(tls) => tls.certificates(ctx.base_dir.as_deref(), "plugin_opts cert")?,
            None => None,
        };
        let connector = carrier::assemble(
            Assembly {
                server: settings.server,
                tls,
                extra_ca: extra_ca.as_deref(),
                alpn: &[],
                transport,
            },
            &ctx,
        )?;
        let connector: Arc<dyn CarrierConnector> = match &settings.plugin {
            Some(Plugin::Obfs(obfs)) => Arc::new(Layered::new(
                connector,
                Arc::new(obfs.layer(port, ctx.pool.clone())),
            )),
            // v2ray-plugin's server forwards the session to its
            // Shadowsocks server whatever it names; its own client names
            // its local relay.
            Some(Plugin::V2ray(v2ray)) if v2ray.mux => Arc::new(Layered::new(
                connector,
                Arc::new(MuxCoolLayer::new(
                    Target::Socket(SocketAddr::from((Ipv4Addr::LOCALHOST, port))),
                    ctx.pool.clone(),
                )),
            )),
            _ => connector,
        };
        let tunnels = Arc::new(Tunnels {
            keys: settings.keys,
            connector,
            pool: ctx.pool.clone(),
            cancel: ctx.cancel.clone(),
            tag: ctx
                .tag
                .clone()
                .unwrap_or_else(|| Tag::new("shadowsocks").expect("valid tag")),
            server: server.clone(),
        });
        let mux = settings.multiplex.map(|multiplex| {
            MuxClient::new(
                &multiplex,
                Arc::new(MuxConnect(tunnels.clone())),
                ctx.pool.clone(),
                ctx.direct_udp.clone(),
                &ctx.cancel,
            )
        });
        Ok(Self {
            server,
            tunnels,
            dialer: ctx.dialer.clone(),
            mux,
            udp_over_tcp: settings.udp_over_tcp,
            capabilities,
        })
    }

    async fn open_udp(&self, ctx: &FlowContext) -> Result<DatagramSession, FlowError> {
        if let Some(mux) = &self.mux {
            // Every packet carries its peer; the stream names the flow's
            // destination, as sing-box's client does.
            return mux
                .open_datagrams(ctx, ctx.original_target(), UdpAddressing::PerPacket)
                .await;
        }
        let tunnels = &self.tunnels;
        if let Some(uot) = self.udp_over_tcp {
            let tunnel = tunnels.open_tunnel(ctx, &uot.target()).await?;
            return Ok(uot.session(tunnel, tunnels.pool.clone()));
        }
        let lower = tokio::select! {
            biased;
            _ = tunnels.cancel.cancelled() => return Err(Tunnels::cancelled()),
            session = self.dialer.open_datagrams(ctx) => session?,
        };
        let id = udp::session_id();
        Ok(DatagramSession {
            recv: Box::pin(UdpRecv {
                lower: lower.recv,
                opener: Opener::new(tunnels.keys.clone(), id),
            }),
            send: Box::pin(UdpSend {
                lower: lower.send,
                sealer: Sealer::new(tunnels.keys.clone(), id),
                server: self.server.clone(),
                pool: tunnels.pool.clone(),
            }),
        })
    }

    async fn open(&self, ctx: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        match &self.mux {
            // The engine's retry after a failed connect goes on a new session.
            Some(mux) if ctx.retry => mux.connect_on_new_session(ctx, target).await,
            Some(mux) => {
                LATENCY_PROBE
                    .scope(ctx.latency_probe, mux.connect(ctx, target))
                    .await
            }
            None => self.tunnels.open_tunnel(ctx, target).await,
        }
    }
}

impl Tunnels {
    fn cancelled() -> FlowError {
        FlowError::new(FlowErrorKind::Cancelled, "component closed")
    }

    /// A byte stream to the server, a carrier of the shared transport layer:
    /// the place a plugin or ShadowTLS will put its own layers.
    async fn dial_server(&self, ctx: &FlowContext) -> Result<Duplex, FlowError> {
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(Self::cancelled()),
            carrier = self.connector.connect(ctx) => carrier.map(|c| c.stream),
        }
    }

    /// A tunnel to `target` on a new server connection. Multiplexed
    /// sessions are tunnels to [`mux::destination`] and UDP over TCP
    /// sessions tunnels to its special destination, as sing-box opens them.
    async fn open_tunnel(&self, ctx: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        let lower = self.dial_server(ctx).await?;
        Ok(stream::open(
            lower,
            self.keys.clone(),
            target,
            self.pool.clone(),
        ))
    }
}

/// Opens multiplexed sessions as tunnels to [`mux::destination`].
struct MuxConnect(Arc<Tunnels>);

impl mux::Connect for MuxConnect {
    fn connect(&self) -> BoxFuture<'_, Result<mux::Connected, FlowError>> {
        Box::pin(async move {
            // A session serves many flows, so it is dialed for none of them.
            let mut ctx = FlowContext::new(
                Network::Tcp,
                self.0.tag.clone(),
                SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
                self.0.server.clone(),
                Generation::default(),
            );
            ctx.latency_probe = LATENCY_PROBE.try_with(|probe| *probe).unwrap_or(false);
            let (ctx, dial) = ctx.capturing_path();
            let stream = self.0.open_tunnel(&ctx, &mux::destination()).await?;
            Ok(mux::Connected {
                stream,
                path: dial.path.get(),
            })
        })
    }
}

impl Dialer for ShadowsocksOutbound {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(self.open(ctx, target))
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(self.open_udp(ctx))
    }
    fn network_changed(&self) {
        if let Some(mux) = &self.mux {
            mux.network_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_transport::settings::Transport;
    use serde_json::json;

    #[test]
    fn transport_notes_are_forwarded_at_plugin_opts() {
        let factory = ShadowsocksFactory;
        let mut settings = Settings::from_json(&json!({
            "server": "a", "server_port": 1, "method": "aes-128-gcm", "password": "p",
            "plugin": "v2ray-plugin", "plugin_opts": "host=cdn.example.com"
        }))
        .unwrap();
        let validated: ValidatedSettings = Box::new(settings.clone());
        assert!(factory.notes(&validated).is_empty());
        // Options cannot set the headers WebSocket writes; as if they did.
        let Some(Plugin::V2ray(v2ray)) = &mut settings.plugin else {
            panic!("v2ray-plugin expected");
        };
        let Transport::WebSocket(ws) = &mut v2ray.transport else {
            panic!("WebSocket expected");
        };
        ws.ignored_headers.push("/transport/headers/Upgrade".into());
        let validated: ValidatedSettings = Box::new(settings);
        let notes = factory.notes(&validated);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].path, "/plugin_opts");
        assert!(notes[0].message.contains("ignored"), "{}", notes[0].message);
    }
}
