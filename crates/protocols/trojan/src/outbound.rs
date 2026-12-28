use crate::{
    settings::Settings,
    udp,
    wire::{self, Password},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, FileRef,
        OutboundFactory, SettingsError, SettingsFactory, ValidatedSettings,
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
    pool::UdpAddressing,
    settings::{Transport, tls::valid_pem},
};
use std::sync::Arc;

/// Registers the Trojan client.
#[derive(Debug, Clone, Copy, Default)]
pub struct TrojanFactory;

impl SettingsFactory for TrojanFactory {
    fn type_name(&self) -> &'static str {
        "trojan"
    }

    fn validate(&self, value: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::from_json(value)?))
    }

    fn capabilities(&self, value: &ValidatedSettings) -> Capabilities {
        value
            .downcast_ref::<Settings>()
            .expect("validated Trojan settings")
            .capabilities()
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
            .and_then(|s| s.tls.file("/tls"))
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

impl OutboundFactory for TrojanFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the Trojan factory")?;
        let extra_ca = settings
            .tls
            .certificates(ctx.base_dir.as_deref(), "tls.certificate_path")?;
        let connector = carrier::assemble(
            Assembly {
                server: settings.server.clone(),
                tls: Some(&settings.tls),
                extra_ca: extra_ca.as_deref(),
                alpn: &[b"h2", b"http/1.1"],
                transport: settings.transport.as_ref(),
            },
            &ctx,
        )?;
        let tunnels = Arc::new(Tunnels {
            connector,
            server: settings.server.clone(),
            tag: ctx
                .tag
                .unwrap_or_else(|| Tag::new("trojan").expect("valid tag")),
            password: settings.password.clone(),
            pool: ctx.pool.clone(),
        });
        let mux = settings.multiplex.as_ref().map(|config| {
            MuxClient::new(
                config,
                tunnels.clone(),
                ctx.pool,
                ctx.direct_udp,
                &ctx.cancel,
            )
        });
        Ok(Arc::new(Outbound {
            capabilities: settings.capabilities(),
            tunnels,
            mux,
        }))
    }
}

struct Tunnels {
    connector: Arc<dyn CarrierConnector>,
    server: Server,
    tag: Tag,
    password: Password,
    pool: BufPool,
}

impl Tunnels {
    async fn open(&self, flow: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        let carrier = self.connector.connect(flow).await?;
        Ok(wire::connect(
            carrier.stream,
            self.password.clone(),
            target.clone(),
            self.pool.clone(),
        ))
    }
}

impl mux::Connect for Tunnels {
    fn connect(&self) -> BoxFuture<'_, Result<mux::Connected, FlowError>> {
        Box::pin(async {
            let (flow, dial) = self.server.flow(self.tag.clone()).capturing_path();
            let stream = self.open(&flow, &mux::destination()).await?;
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
                None => self.tunnels.open(flow, target).await,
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
            let carrier = self.tunnels.connector.connect(flow).await?;
            Ok(udp::session(
                carrier.stream,
                self.tunnels.password.clone(),
                self.tunnels.pool.clone(),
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
