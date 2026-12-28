use crate::{
    settings::{Mode, Settings},
    udp, wire,
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, DirectUdp,
        FileRef, OutboundFactory, ResolveStrategy, Resolver, SettingsError, SettingsFactory,
        ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    path::PathSource,
    stream::Duplex,
};
use rivulet_tls::ServerName;
use rivulet_transport::{
    carrier::Host,
    pool::{
        PEER_LIMIT, PoolOptions, Session, SessionConnector, SessionPool, SessionState, Strategy,
        UdpAddressing,
    },
    quic::{Client, Connection, TransportConfig},
    settings::tls::valid_pem,
};
use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time};
use zeroize::Zeroizing;

/// Registers the TUIC v5 client.
#[derive(Debug, Clone, Copy, Default)]
pub struct TuicFactory;

impl SettingsFactory for TuicFactory {
    fn type_name(&self) -> &'static str {
        "tuic"
    }

    fn validate(&self, value: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Arc::new(Settings::from_json(value)?)))
    }

    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        settings
            .downcast_ref::<Arc<Settings>>()
            .expect("validated TUIC settings")
            .mode
            .capabilities()
    }

    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }

    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<Arc<Settings>>()?.server.host {
            Host::Domain(name) => Some(name.clone()),
            Host::Ip(_) => None,
        }
    }

    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        settings
            .downcast_ref::<Arc<Settings>>()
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
}

impl OutboundFactory for TuicFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Arc<Settings>>()
            .ok_or("settings were not validated by the TUIC factory")?;
        if ctx.detoured {
            return Err("TUIC does not support detour".into());
        }
        let egress = ctx.direct_udp.ok_or("TUIC needs direct UDP sockets")?;
        let tls = settings.tls.quic_config(ctx.base_dir.as_deref())?;
        let mut transport = TransportConfig::default();
        // Only stream-based UDP needs peer-initiated streams. A mobile
        // extension also shares its memory budget with the rest of the engine.
        let unidirectional = match settings.mode {
            Mode::Native => 0,
            Mode::Quic if ctx.compact => 8,
            Mode::Quic => udp::MAX_READERS,
        };
        if ctx.compact {
            transport
                .receive_window((4u32 << 20).into())
                .send_window(2 << 20)
                .datagram_send_buffer_size(256 << 10)
                .datagram_receive_buffer_size(Some(256 << 10));
        }
        transport
            .max_concurrent_bidi_streams(0u32.into())
            .max_concurrent_uni_streams(unidirectional.into())
            .congestion_controller_factory(settings.controller())
            .smooth_datagrams(true);
        let connector = Connector {
            client: Client::new(egress.clone(), tls.build()?, transport).with_combined_driver(),
            resolver: ctx.node_resolver,
            strategy: ctx.strategy,
            name: settings.tls.server_name(&settings.server.host_text()),
            settings: settings.clone(),
            buffers: ctx.pool,
        };
        let sessions = SessionPool::new(
            Arc::new(connector),
            PoolOptions {
                max_sessions: NonZeroUsize::new(2).unwrap(),
                max_streams: PEER_LIMIT,
                idle_timeout: Duration::from_secs(25),
                strategy: Strategy::Fill,
            },
            &ctx.cancel,
        );
        Ok(Arc::new(Outbound {
            capabilities: settings.mode.capabilities(),
            generation: Mutex::new(egress.generation()),
            egress,
            sessions,
        }))
    }
}

struct Outbound {
    capabilities: Capabilities,
    generation: Mutex<u64>,
    egress: Arc<dyn DirectUdp>,
    sessions: SessionPool,
}

impl Outbound {
    fn refresh(&self, force: bool) {
        let mut generation = self.generation.lock().unwrap();
        let current = self.egress.generation();
        if *generation != current {
            self.sessions.network_changed();
            *generation = current;
        } else if force {
            self.sessions.invalidate();
        }
    }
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
            self.refresh(flow.retry);
            // TUIC has no positive acknowledgment of the remote dial.
            self.sessions.open_stream(Some(flow), target).await
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        flow: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            self.refresh(false);
            self.sessions
                .open_datagrams(Some(flow), flow.original_target(), UdpAddressing::PerPacket)
                .await
        })
    }

    fn network_changed(&self) {
        self.refresh(true);
    }
}

struct Connector {
    client: Client,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    name: ServerName,
    settings: Arc<Settings>,
    buffers: BufPool,
}

impl Connector {
    async fn authenticate(&self, connection: &Connection) -> Result<(), FlowError> {
        let mut request = Zeroizing::new([0; 50]);
        request[..2].copy_from_slice(&wire::AUTHENTICATE);
        request[2..18].copy_from_slice(&self.settings.uuid);
        connection
            .quinn()
            .export_keying_material(
                &mut request[18..],
                &self.settings.uuid,
                self.settings.password.as_bytes(),
            )
            .map_err(|_| FlowError::new(FlowErrorKind::Auth, "TUIC key export failed"))?;
        udp::send_uni(connection.quinn(), &request[..])
            .await
            .map_err(|error| FlowError::new(FlowErrorKind::Protocol, error))?;
        Ok(())
    }
}

impl SessionConnector for Connector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let settings = &self.settings;
            let connection = self
                .client
                .connect_server(
                    &settings.server,
                    &self.name,
                    self.resolver.as_ref(),
                    self.strategy,
                )
                .await?;
            time::timeout(Duration::from_secs(10), self.authenticate(&connection))
                .await
                .map_err(|_| {
                    FlowError::new(
                        FlowErrorKind::Timeout,
                        "TUIC authentication stream timed out",
                    )
                })??;
            let datagrams =
                udp::Dispatch::start(connection.clone(), settings.mode, settings.heartbeat);
            Ok(Arc::new(Tunnel {
                path: connection.path(),
                connection,
                datagrams,
                buffers: self.buffers.clone(),
            }) as Arc<dyn Session>)
        })
    }
}

struct Tunnel {
    connection: Connection,
    datagrams: udp::Dispatch,
    buffers: BufPool,
    path: Arc<dyn PathSource>,
}

impl Session for Tunnel {
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let (mut send, recv) = self
                .connection
                .quinn()
                .open_bi()
                .await
                .map_err(|e| FlowError::new(FlowErrorKind::Protocol, e))?;
            send.write_all(&wire::connect(target))
                .await
                .map_err(|e| FlowError::new(FlowErrorKind::Protocol, e))?;
            Ok(self
                .connection
                .adapt_stream(send, recv, self.buffers.clone()))
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        _: &'a Target,
        _: UdpAddressing,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            self.datagrams
                .open(self.connection.clone(), self.buffers.clone())
        })
    }

    fn rtt(&self) -> Option<Duration> {
        Some(self.connection.quinn().rtt())
    }
    fn path(&self) -> Option<Arc<dyn PathSource>> {
        Some(self.path.clone())
    }
    fn state(&self) -> watch::Receiver<SessionState> {
        self.datagrams.state()
    }
}
