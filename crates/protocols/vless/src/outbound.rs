use crate::{
    encryption::Client,
    settings::{Flow, PacketEncoding, Settings},
    udp, vision,
    wire::{self, Command},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, FileRef,
        OutboundFactory, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::{Datagram, DatagramSession, SendDatagrams},
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use rivulet_transport::{
    carrier::{self, Assembly, Base, CarrierConnector, Host, Server, TlsLayer},
    mux::{self, MuxClient},
    muxcool::xudp,
    pool::UdpAddressing,
    settings::{Transport, tls::valid_pem},
};
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

const ALPN: &[&[u8]] = &[b"h2", b"http/1.1"];

/// Registers the VLESS outbound.
#[derive(Debug, Clone, Copy, Default)]
pub struct VlessFactory;

fn capabilities(settings: &Settings) -> Capabilities {
    Capabilities {
        tcp: true,
        udp: UdpSupport::OverStream,
        multiplexed: settings.multiplex.is_some()
            || settings
                .transport
                .as_ref()
                .is_some_and(Transport::multiplexed),
        requires_privilege: false,
    }
}

impl SettingsFactory for VlessFactory {
    fn type_name(&self) -> &'static str {
        "vless"
    }

    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::from_json(settings)?))
    }

    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        capabilities(
            settings
                .downcast_ref::<Settings>()
                .expect("validated VLESS settings"),
        )
    }

    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }

    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<Settings>()?.server.host {
            Host::Domain(name) => Some(name.clone()),
            Host::Ip(_) => None,
        }
    }

    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        settings
            .downcast_ref::<Settings>()
            .and_then(|s| s.tls.as_ref()?.file("/tls"))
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

    fn notes(&self, settings: &ValidatedSettings) -> Vec<SettingsError> {
        settings
            .downcast_ref::<Settings>()
            .and_then(|s| s.transport.as_ref())
            .map_or_else(Vec::new, Transport::notes)
    }
}

impl OutboundFactory for VlessFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the VLESS factory")?;
        let extra_ca = match &settings.tls {
            Some(tls) => tls.certificates(ctx.base_dir.as_deref(), "tls.certificate_path")?,
            None => None,
        };
        let connector = if settings.flow.is_some() {
            let tls = settings.tls.as_ref().expect("validated Vision TLS");
            let layer = TlsLayer {
                config: tls.client_config(extra_ca.as_deref(), ALPN)?,
                name: tls.server_name(&settings.server.host_text()),
            };
            Connector::Vision(Box::new(Base::new(
                settings.server.clone(),
                Some(layer),
                &ctx,
            )))
        } else {
            let below = carrier::assemble(
                Assembly {
                    server: settings.server.clone(),
                    tls: settings.tls.as_ref(),
                    extra_ca: extra_ca.as_deref(),
                    alpn: ALPN,
                    transport: settings.transport.as_ref(),
                },
                &ctx,
            )?;
            Connector::Ordinary(match &settings.encryption {
                Some(config) => {
                    let layer = Client::new(config.clone(), ctx.pool.clone(), ctx.cancel.clone());
                    Arc::new(carrier::Layered::new(below, Arc::new(layer)))
                }
                None => below,
            })
        };
        let tunnels = Arc::new(Tunnels {
            connector,
            uuid: settings.uuid,
            pool: ctx.pool.clone(),
        });
        let mux = settings.multiplex.as_ref().map(|settings_mux| {
            MuxClient::new(
                settings_mux,
                Arc::new(MuxConnect {
                    tunnels: tunnels.clone(),
                    server: settings.server.clone(),
                    tag: ctx
                        .tag
                        .clone()
                        .unwrap_or_else(|| Tag::new("vless").expect("valid tag")),
                }),
                ctx.pool,
                ctx.direct_udp,
                &ctx.cancel,
            )
        });
        Ok(Arc::new(Outbound {
            capabilities: capabilities(settings),
            tunnels,
            mux,
            encoding: settings.packet_encoding,
            flow: settings.flow,
        }))
    }
}

struct Tunnels {
    connector: Connector,
    uuid: [u8; 16],
    pool: BufPool,
}

enum Connector {
    Ordinary(Arc<dyn CarrierConnector>),
    Vision(Box<Base>),
}

impl Tunnels {
    async fn open(&self, flow: &FlowContext, command: Command<'_>) -> Result<Duplex, FlowError> {
        match &self.connector {
            Connector::Ordinary(connector) => {
                let stream = connector.connect(flow).await?.stream;
                Ok(wire::connect(
                    stream,
                    &self.uuid,
                    command,
                    self.pool.clone(),
                ))
            }
            Connector::Vision(connector) => {
                let (stream, local) = connector.connect_with_handoff(flow).await?;
                Ok(vision::duplex(
                    vision::Stream::new(stream, self.uuid, command),
                    self.pool.clone(),
                    local,
                ))
            }
        }
    }
}

struct MuxConnect {
    tunnels: Arc<Tunnels>,
    server: Server,
    tag: Tag,
}

impl mux::Connect for MuxConnect {
    fn connect(&self) -> BoxFuture<'_, Result<mux::Connected, FlowError>> {
        Box::pin(async {
            let (flow, dial) = self.server.flow(self.tag.clone()).capturing_path();
            let stream = self
                .tunnels
                .open(&flow, Command::Tcp(&mux::destination()))
                .await?;
            Ok(mux::Connected {
                stream,
                path: dial.path.get(),
            })
        })
    }
}

struct Outbound {
    capabilities: Capabilities,
    tunnels: Arc<Tunnels>,
    mux: Option<MuxClient>,
    encoding: PacketEncoding,
    flow: Option<Flow>,
}

impl Dialer for Outbound {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn connect<'a>(
        &'a self,
        flow: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            match &self.mux {
                Some(mux) if flow.retry => mux.connect_on_new_session(flow, target).await,
                Some(mux) => mux.connect(flow, target).await,
                None => self.tunnels.open(flow, Command::Tcp(target)).await,
            }
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        flow: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            if let Some(mux) = &self.mux {
                return mux
                    .open_datagrams(flow, flow.original_target(), UdpAddressing::PerPacket)
                    .await;
            }
            let tunnels = &self.tunnels;
            if self
                .flow
                .is_some_and(|vision| !vision.allows_udp(port(flow.original_target())))
            {
                return Err(FlowError::new(
                    FlowErrorKind::Rejected,
                    "VLESS Vision blocks UDP port 443",
                ));
            }
            match self.encoding {
                PacketEncoding::Xudp => {
                    let stream = tunnels.open(flow, Command::Mux).await?;
                    let mut session =
                        xudp::session_for_source(stream, flow.source, tunnels.pool.clone());
                    if let Some(flow) = self.flow {
                        session.send = Box::pin(VisionDatagrams {
                            send: session.send,
                            flow,
                        });
                    }
                    Ok(session)
                }
                PacketEncoding::LengthPrefixed => {
                    let Connector::Ordinary(connector) = &tunnels.connector else {
                        unreachable!("validated Vision requires XUDP");
                    };
                    let stream = connector.connect(flow).await?.stream;
                    Ok(udp::session(stream, tunnels.uuid, tunnels.pool.clone()))
                }
            }
        })
    }

    fn network_changed(&self) {
        if let Connector::Ordinary(carrier) = &self.tunnels.connector {
            carrier.network_changed();
        }
        if let Some(mux) = &self.mux {
            mux.network_changed();
        }
    }
}

fn port(target: &Target) -> u16 {
    match target {
        Target::Socket(addr) => addr.port(),
        Target::Domain(_, port) => *port,
    }
}

struct VisionDatagrams {
    send: Pin<Box<dyn SendDatagrams>>,
    flow: Flow,
}

impl SendDatagrams for VisionDatagrams {
    fn headroom(&self) -> usize {
        self.send.headroom()
    }
    fn tailroom(&self) -> usize {
        self.send.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        if !self.flow.allows_udp(port(&packet.peer)) || packet.payload.as_slice().len() > 7526 {
            return Ok(());
        }
        self.send.as_mut().start_send(packet)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_close(cx)
    }
}
