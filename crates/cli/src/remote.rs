//! The `control` section in effect: local socket users, accounts and the
//! HTTP port, kept in step with every applied configuration.
use crate::panel;
use rivulet_config::control::{ControlSettings, HttpSettings, TlsFiles, UnixUser};
use rivulet_control::{
    Auth, ControlProblem, EventKind, EventSource, EventSubscription, LocalUsers, current_user,
    http::{HttpOptions, HttpServer},
    resolve_user, user_by_id,
};
use rivulet_engine::Engine;
use rivulet_tls::ServerConfig;
use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tracing::info;

/// TLS files as resolved and loaded for the running port.
#[derive(Clone, PartialEq, Eq)]
struct LoadedTls {
    certificate: Vec<u8>,
    key: Vec<u8>,
}

struct Running {
    listen: SocketAddr,
    tls: Option<LoadedTls>,
    server: HttpServer,
}

/// The running HTTP port's configured address and a handle that can
/// duplicate its socket while it runs.
pub(crate) type HttpHandle = (SocketAddr, std::sync::Weak<rivulet_transport::Listener>);

/// Owns the HTTP port and the shared access state.
pub(crate) struct Remote {
    engine: Engine,
    local_users: LocalUsers,
    auth: Arc<Auth>,
    http: Option<Running>,
    /// Applied configurations since creation, so none is missed between
    /// the first [`Remote::apply`] and [`Remote::follow`].
    applied: EventSubscription,
    /// How often the TLS files are reread where their changes are not
    /// reported, like the files components use.
    poll: Option<Duration>,
    /// The last problem polling found with the TLS files, warned about once.
    tls_problem: Option<String>,
    /// The running port's address and a handle on its socket, for an
    /// upgrade to hand over.
    shared: Arc<std::sync::Mutex<Option<HttpHandle>>>,
    /// A port another process handed over, used when the configuration
    /// listens on its address.
    inherited: Option<(SocketAddr, std::net::TcpListener)>,
}

fn resolve(base: Option<&Path>, path: &Path) -> PathBuf {
    match base {
        Some(base) if path.is_relative() => base.join(path),
        _ => path.to_path_buf(),
    }
}

fn load_tls(files: &TlsFiles, base: Option<&Path>) -> Result<(LoadedTls, ServerConfig), String> {
    let read = |path: &Path| {
        let path = resolve(base, path);
        std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    let loaded = LoadedTls {
        certificate: read(&files.certificate_path)?,
        key: read(&files.key_path)?,
    };
    let config = ServerConfig::builder(&loaded.certificate, &loaded.key)
        .alpn(&[b"http/1.1"])
        .build()
        .map_err(|e| format!("invalid certificate or key: {e}"))?;
    Ok((loaded, config))
}

impl Remote {
    /// Shared state for a daemon whose local socket uses `local_users`.
    /// The TLS files are reread every `poll`.
    pub(crate) fn new(
        engine: Engine,
        local_users: LocalUsers,
        poll: Option<Duration>,
        shared: Arc<std::sync::Mutex<Option<HttpHandle>>>,
    ) -> Self {
        let applied = engine.events().subscribe(&[EventKind::ConfigApplied]);
        Self {
            engine,
            local_users,
            auth: Arc::new(Auth::default()),
            http: None,
            applied,
            poll,
            tls_problem: None,
            shared,
            inherited: None,
        }
    }

    /// Takes over the HTTP port another process handed over, if any.
    pub(crate) fn inherit(&mut self, port: Option<(SocketAddr, std::net::TcpListener)>) {
        self.inherited = port;
    }

    /// Records the running port for an upgrade to hand over.
    fn share(&self) {
        let port = self
            .http
            .as_ref()
            .map(|running| (running.listen, running.server.handover()));
        *self.shared.lock().unwrap() = port;
    }

    fn report(&self, problem: ControlProblem) {
        self.engine.control_problem(problem);
    }

    /// Applies the section of the configuration in effect. At startup an
    /// HTTP port that cannot be opened is an error; on reload it is a
    /// warning and the previous port stays.
    pub(crate) async fn apply(&mut self, startup: bool) -> Result<(), String> {
        let snapshot = self.engine.snapshot();
        let settings: &ControlSettings = snapshot.config().control();
        let mut uids = vec![current_user()];
        for user in &settings.unix_users {
            let found = match user {
                UnixUser::Id(uid) => user_by_id(*uid),
                UnixUser::Name(name) => resolve_user(name),
            };
            match found {
                Ok(uid) => uids.push(uid),
                Err(e) => self.report(ControlProblem::UnixUserUnknown {
                    user: match user {
                        UnixUser::Id(uid) => uid.to_string(),
                        UnixUser::Name(name) => name.clone(),
                    },
                    error: e.to_string(),
                }),
            }
        }
        self.local_users.set(uids);
        let ttl = settings
            .http
            .as_ref()
            .map_or(rivulet_config::control::DEFAULT_SESSION_TTL, |h| {
                h.session_ttl
            });
        self.auth.configure(&settings.accounts, ttl);
        let result = match settings.http.clone() {
            None => {
                if let Some(old) = self.http.take() {
                    old.server.stop().await;
                    info!(address = %old.listen, "control HTTP port closed");
                }
                Ok(())
            }
            Some(http) => self.http(&http, snapshot.base_dir()).await,
        };
        // A port handed over that the configuration does not use closes.
        self.inherited = None;
        self.share();
        match result {
            Err(message) if !startup => {
                self.report(ControlProblem::HttpFailed {
                    error: message,
                    kept: true,
                });
                Ok(())
            }
            other => other,
        }
    }

    /// The certificate and key files of the running TLS port.
    fn tls_paths(&self) -> Option<Vec<PathBuf>> {
        if !self.serves_tls() {
            return None;
        }
        let snapshot = self.engine.snapshot();
        let files = snapshot.config().control().http.as_ref()?.tls.as_ref()?;
        let base = snapshot.base_dir();
        Some(vec![
            resolve(base, &files.certificate_path),
            resolve(base, &files.key_path),
        ])
    }

    /// Whether the HTTP port runs with certificate files.
    fn serves_tls(&self) -> bool {
        self.http
            .as_ref()
            .is_some_and(|running| running.tls.is_some())
    }

    /// Rereads the TLS files of the running port: changed content takes
    /// effect for new connections without applying the configuration. A
    /// file that cannot be used is warned about once per distinct problem,
    /// and the port keeps its certificate.
    fn poll_tls(&mut self) {
        let snapshot = self.engine.snapshot();
        let Some(http) = &snapshot.config().control().http else {
            return;
        };
        let Some(files) = &http.tls else {
            return;
        };
        let Some(running) = self.http.as_mut().filter(|r| r.listen == http.listen) else {
            return;
        };
        match load_tls(files, snapshot.base_dir()) {
            Ok((loaded, config)) => {
                self.tls_problem = None;
                if running.tls.as_ref() != Some(&loaded) {
                    running.server.set_tls(Some(config));
                    running.tls = Some(loaded);
                    info!(address = %running.server.local_addr(), "control HTTP port certificate reloaded");
                }
            }
            Err(problem) => {
                if self.tls_problem.as_ref() != Some(&problem) {
                    self.report(ControlProblem::CertificateKept {
                        listen: http.listen.to_string(),
                        error: problem.to_string(),
                    });
                    self.tls_problem = Some(problem);
                }
            }
        }
    }

    async fn http(&mut self, http: &HttpSettings, base: Option<&Path>) -> Result<(), String> {
        let tls = match &http.tls {
            None => None,
            Some(files) => Some(load_tls(files, base).map_err(|e| {
                format!("HTTP port {}: {e}; keeping the previous state", http.listen)
            })?),
        };
        if let Some(running) = &mut self.http
            && running.listen == http.listen
        {
            let loaded = tls.as_ref().map(|(l, _)| l.clone());
            if running.tls != loaded {
                running.server.set_tls(tls.map(|(_, config)| config));
                running.tls = loaded;
                info!(address = %running.server.local_addr(), tls = running.tls.is_some(), "control HTTP port reconfigured");
            }
            return Ok(());
        }
        let (loaded, config) = tls.map_or((None, None), |(l, c)| (Some(l), Some(c)));
        let server = match self.bind(http.listen, config.clone()).await {
            Ok(server) => server,
            // The old port may hold the address (same port, overlapping
            // address): close it first, and reopen it if that fails too.
            Err(e)
                if e.kind() == io::ErrorKind::AddrInUse
                    && self.http.as_ref().is_some_and(|old| {
                        old.server.local_addr().port() == http.listen.port()
                    }) =>
            {
                let old = self.http.take().unwrap();
                let old_addr = old.server.local_addr();
                old.server.stop().await;
                match self.bind(http.listen, config).await {
                    Ok(server) => server,
                    Err(e) => {
                        let old_tls = old.tls.as_ref().and_then(|t| {
                            ServerConfig::builder(&t.certificate, &t.key)
                                .alpn(&[b"http/1.1"])
                                .build()
                                .ok()
                        });
                        if let Ok(server) = self.bind(old_addr, old_tls).await {
                            self.http = Some(Running { server, ..old });
                        }
                        return Err(format!("cannot listen on {}: {e}", http.listen));
                    }
                }
            }
            Err(e) => return Err(format!("cannot listen on {}: {e}", http.listen)),
        };
        if let Some(old) = self.http.take() {
            old.server.stop().await;
            info!(address = %old.listen, "control HTTP port closed");
        }
        if loaded.is_none() && !http.listen.ip().is_loopback() {
            self.report(ControlProblem::Plaintext {
                listen: http.listen.to_string(),
            });
        }
        info!(
            address = %server.local_addr(),
            tls = loaded.is_some(),
            panel = panel::assets().is_some(),
            "control HTTP port listening"
        );
        self.http = Some(Running {
            listen: http.listen,
            tls: loaded,
            server,
        });
        Ok(())
    }

    async fn bind(
        &mut self,
        addr: SocketAddr,
        tls: Option<ServerConfig>,
    ) -> io::Result<HttpServer> {
        if let Some((listen, socket)) = self.inherited.take()
            && listen == addr
        {
            return HttpServer::serve_listener(
                socket,
                tls,
                Arc::new(self.engine.clone()),
                self.engine.events(),
                self.auth.clone(),
                panel::assets(),
                HttpOptions::default(),
            );
        }
        HttpServer::bind(
            addr,
            tls,
            Arc::new(self.engine.clone()),
            self.engine.events(),
            self.auth.clone(),
            panel::assets(),
            HttpOptions::default(),
        )
        .await
    }

    /// Follows applied configurations until `stop` resolves, then closes
    /// the HTTP port.
    pub(crate) async fn follow(mut self, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        // The system reports changes to the certificate files; where it
        // cannot they are polled. Only while a TLS port runs (no wakeups
        // otherwise).
        let mut watch = rivulet_engine::FileWatch::new()
            .map_err(|e| info!("control: the certificate files are polled: {e}"))
            .ok();
        loop {
            let files = self.tls_paths();
            let watching = match (&mut watch, &files) {
                (Some(w), Some(files)) => match w.watch(files) {
                    Ok(()) => true,
                    Err(e) => {
                        info!("control: the certificate files are polled: {e}");
                        watch = None;
                        false
                    }
                },
                _ => false,
            };
            let poll = self.poll.filter(|_| files.is_some() && !watching);
            let changed = async {
                match &mut watch {
                    Some(w) if watching => w.changed().await.is_ok(),
                    _ => std::future::pending().await,
                }
            };
            tokio::select! {
                () = &mut stop => break,
                // A lost notification is treated like one: re-read either way.
                _ = self.applied.recv() => {
                    let _ = self.apply(false).await;
                }
                seen = changed => {
                    if !seen {
                        watch = None;
                    }
                    // A save is often several writes.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    self.poll_tls();
                }
                () = tokio::time::sleep(poll.unwrap_or_default()), if poll.is_some() => {
                    self.poll_tls();
                }
            }
        }
        if let Some(old) = self.http.take() {
            old.server.stop().await;
        }
        *self.shared.lock().unwrap() = None;
    }
}
