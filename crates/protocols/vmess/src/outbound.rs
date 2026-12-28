use crate::{
    handshake::{self, Command},
    settings::{Options, Settings},
    udp,
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, FileRef,
        OutboundFactory, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::FlowError,
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use rivulet_transport::{
    carrier::{self, Assembly, CarrierConnector, Host, Server},
    mux::{self, MuxClient},
    muxcool::xudp,
    pool::UdpAddressing,
    settings::{Transport, tls::valid_pem},
};
use std::sync::Arc;

/// Registers the VMess AEAD outbound.
#[derive(Debug, Clone, Copy, Default)]
pub struct VmessFactory;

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

impl SettingsFactory for VmessFactory {
    fn type_name(&self) -> &'static str {
        "vmess"
    }

    fn validate(&self, value: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::parse(value)?))
    }

    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        capabilities(
            settings
                .downcast_ref::<Settings>()
                .expect("validated VMess settings"),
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

impl OutboundFactory for VmessFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let s = settings
            .downcast_ref::<Settings>()
            .ok_or("expected validated VMess settings")?;
        let extra_ca = s
            .tls
            .as_ref()
            .map(|t| t.certificates(ctx.base_dir.as_deref(), "tls.certificate_path"))
            .transpose()?
            .flatten();
        let connector = carrier::assemble(
            Assembly {
                server: s.server.clone(),
                tls: s.tls.as_ref(),
                extra_ca: extra_ca.as_deref(),
                alpn: &[b"h2", b"http/1.1"],
                transport: s.transport.as_ref(),
            },
            &ctx,
        )?;
        let tunnels = Arc::new(Tunnels {
            connector,
            key: handshake::Key::new(&s.uuid),
            options: s.options,
            pool: ctx.pool.clone(),
            server: s.server.clone(),
            tag: ctx
                .tag
                .unwrap_or_else(|| Tag::new("vmess").expect("valid tag")),
        });
        let mux = s.multiplex.as_ref().map(|options| {
            MuxClient::new(
                options,
                tunnels.clone(),
                ctx.pool,
                ctx.direct_udp,
                &ctx.cancel,
            )
        });
        Ok(Arc::new(Outbound {
            capabilities: capabilities(s),
            tunnels,
            mux,
            xudp: s.xudp,
        }))
    }
}

struct Tunnels {
    connector: Arc<dyn CarrierConnector>,
    key: handshake::Key,
    options: Options,
    pool: BufPool,
    server: Server,
    tag: Tag,
}

impl Tunnels {
    async fn open(&self, flow: &FlowContext, command: Command<'_>) -> Result<Duplex, FlowError> {
        let stream = self.connector.connect(flow).await?.stream;
        Ok(handshake::connect(
            stream,
            &self.key,
            self.options,
            command,
            self.pool.clone(),
        ))
    }
}

impl mux::Connect for Tunnels {
    fn connect(&self) -> BoxFuture<'_, Result<mux::Connected, FlowError>> {
        Box::pin(async {
            let (flow, dial) = self.server.flow(self.tag.clone()).capturing_path();
            let stream = self.open(&flow, Command::Tcp(&mux::destination())).await?;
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
    xudp: bool,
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
            let t = &self.tunnels;
            if self.xudp {
                let stream = t.open(flow, Command::Mux).await?;
                return Ok(xudp::session_for_source(
                    stream,
                    flow.source,
                    t.pool.clone(),
                ));
            }
            let stream = t.connector.connect(flow).await?.stream;
            Ok(udp::session(
                stream,
                t.key.clone(),
                t.options,
                t.pool.clone(),
            ))
        })
    }

    fn network_changed(&self) {
        self.tunnels.connector.network_changed();
        if let Some(mux) = &self.mux {
            mux.network_changed();
        }
    }
}
