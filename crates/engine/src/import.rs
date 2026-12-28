//! Downloads and persists imports using the existing resource and file paths.
use crate::{
    Engine, EngineError, Registry,
    download::{Client, Fetched, Road, Validators},
    remote::DOWNLOAD_TIMEOUT,
};
use rivulet_config::{
    FactoryLookup,
    import::{self, ContentError, Input, MAX_BYTES, Preview},
    rules::HttpUrl,
    subscriptions::{DEFAULT_USER_AGENT, UserInfo},
};
use rivulet_core::reason::{Reason, ReasonCode};
use rivulet_core::{
    addr::DomainName,
    buf::BufPool,
    component::{ResolveStrategy, Resolver},
    error::{FlowError, FlowErrorKind},
    tag::Tag,
};
use rivulet_transport::{DialOptions, SystemDialer};
use std::{
    future::Future,
    net::{IpAddr, SocketAddr},
    path::Path,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

impl Engine {
    pub(crate) async fn import_config(&self, input: Input) -> Result<Preview, EngineError> {
        let address = matches!(input, Input::Url { .. });
        let parse = if address {
            import::parse_download
        } else {
            import::parse
        };
        let downloaded = match input {
            Input::Text { text } => Downloaded::written(text),
            Input::Url { url, user_agent } => {
                let (url, agent) = download_options(&url, user_agent.as_deref())?;
                let dialer = self.snapshot().base_dialer.clone();
                let tag = Tag::new("config-import").expect("static tag");
                let client = Client {
                    dialer: dialer.as_ref(),
                    tls: &self.inner.http_tls,
                    pool: &self.inner.env.pool,
                    tag: &tag,
                    limit: MAX_BYTES,
                    user_agent: agent,
                };
                fetch(&client, &url).await?
            }
        };
        convert(downloaded, self.inner.env.registry.clone(), address, parse).await
    }
}

/// Previews an import without starting an engine. URL inputs use the system
/// dialer and the same bounded Chrome-profile downloader as remote rule sets.
pub async fn import_config(input: Input, registry: Registry) -> Result<Preview, EngineError> {
    let address = matches!(input, Input::Url { .. });
    convert(offline_text(input).await?, registry, address, import::parse).await
}

/// Downloads at most once, then validates a new profile without installing it.
/// Also returns what was downloaded, for [`crate::keep_download`].
pub async fn first_profile(
    input: Input,
    registry: Registry,
) -> Result<(import::FirstProfile, Option<String>), EngineError> {
    let source = match &input {
        Input::Url { url, user_agent } => Some((url.clone(), user_agent.clone())),
        Input::Text { .. } => None,
    };
    let downloaded = offline_text(input).await?;
    let kept = source
        .is_some()
        .then(|| serde_json::to_string(&downloaded).map_err(std::io::Error::other))
        .transpose()?;
    Ok((first(downloaded, source, registry).await?, kept))
}

/// The profile that keeps following `source`, or has the text written in it.
pub(crate) async fn first(
    downloaded: Downloaded,
    source: Option<(String, Option<String>)>,
    registry: Registry,
) -> Result<import::FirstProfile, EngineError> {
    tokio::task::spawn_blocking(move || {
        let remote = source.as_ref().map(|(url, agent)| import::Remote {
            url,
            user_agent: agent.as_deref(),
            name: downloaded.name.as_deref(),
        });
        let mut profile = import::first_profile(downloaded.text, remote, &registry)?;
        profile.preview.userinfo = downloaded.userinfo.as_deref().and_then(UserInfo::parse);
        Ok(profile)
    })
    .await
    .map_err(|_| invalid("configuration conversion failed"))?
}

async fn offline_text(input: Input) -> Result<Downloaded, EngineError> {
    match input {
        Input::Text { text } => Ok(Downloaded::written(text)),
        Input::Url { url, user_agent } => {
            let (url, agent) = download_options(&url, user_agent.as_deref())?;
            let system = System::new()?;
            let tag = Tag::new("config-import").expect("static tag");
            fetch(&system.road().client(&tag, MAX_BYTES, agent), &url).await
        }
    }
}

/// Downloads through this device's own network, without an engine.
pub(crate) struct System {
    dialer: SystemDialer,
    tls: crate::download::HttpTls,
    pool: BufPool,
}

impl System {
    pub fn new() -> Result<Self, EngineError> {
        let pool = BufPool::new(1 << 20);
        Ok(Self {
            dialer: SystemDialer::new(
                Arc::new(OsResolver),
                pool.clone(),
                Default::default(),
                DialOptions::default(),
            ),
            tls: crate::download::HttpTls::new(None)?,
            pool,
        })
    }

    pub fn road(&self) -> Road<'_> {
        Road {
            dialer: &self.dialer,
            tls: &self.tls,
            pool: &self.pool,
        }
    }
}

/// What an address gave.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Downloaded {
    pub text: String,
    /// What the headers call it.
    pub name: Option<String>,
    pub userinfo: Option<String>,
    /// How often they want to be asked again.
    #[serde(default)]
    pub interval: Option<Duration>,
    pub validators: Validators,
}

impl Downloaded {
    /// A text that came from no address.
    fn written(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }
}

pub(crate) fn download_options<'a>(
    url: &str,
    agent: Option<&'a str>,
) -> Result<(HttpUrl, &'a str), EngineError> {
    let url = HttpUrl::parse(url).map_err(|_| {
        request_failure(
            "invalid configuration download URL",
            Reason::import_invalid_url(),
        )
    })?;
    let agent = agent.unwrap_or(DEFAULT_USER_AGENT);
    if !import::valid_user_agent(agent) {
        return Err(request_failure(
            "expected a nonempty ASCII HTTP user agent",
            Reason::import_invalid_user_agent(),
        ));
    }
    Ok((url, agent))
}

pub(crate) async fn fetch(client: &Client<'_>, url: &HttpUrl) -> Result<Downloaded, EngineError> {
    let validators = Validators::default();
    let fetched = tokio::time::timeout(DOWNLOAD_TIMEOUT, client.get(url, &validators, false))
        .await
        .map_err(|_| {
            request_failure(
                "configuration download timed out",
                Reason::import_download(),
            )
        })?
        .map_err(|error| {
            match error.reason.code {
                ReasonCode::DownloadStatus if error.reason.params["status"] == 204 => {
                    ContentError::Empty.into()
                }
                // Whatever stopped it on the way, the next step is the same.
                ReasonCode::DownloadConnect
                | ReasonCode::DownloadTimeout
                | ReasonCode::DownloadTls
                | ReasonCode::DownloadHttp => request_failure(
                    format!("configuration download failed: {error}"),
                    Reason::import_download(),
                ),
                _ => request_failure(
                    format!("configuration download failed ({:?})", error.kind),
                    error.reason,
                ),
            }
        })?;
    match fetched {
        Fetched::Content {
            body,
            validators,
            userinfo,
            name,
            interval,
        } => Ok(Downloaded {
            text: import::utf8(body)?,
            name,
            interval,
            userinfo,
            validators,
        }),
        Fetched::NotModified { .. } => Err(request_failure(
            "configuration download returned 304 without a cached copy",
            Reason::download_no_cached_content(),
        )),
    }
}

async fn convert(
    downloaded: Downloaded,
    registry: Registry,
    address: bool,
    parse: fn(&str, &dyn FactoryLookup) -> Result<Preview, ContentError>,
) -> Result<Preview, EngineError> {
    tokio::task::spawn_blocking(move || {
        let Downloaded {
            text,
            name,
            userinfo,
            ..
        } = downloaded;
        let mut preview = parse(&text, &registry)?;
        if address {
            preview.name = import::given_name(name.as_deref(), &text);
            preview.userinfo = userinfo.as_deref().and_then(UserInfo::parse);
        }
        Ok(preview)
    })
    .await
    .map_err(|_| {
        request_failure(
            "configuration conversion failed",
            Reason::import_invalid_content(),
        )
    })?
}

impl From<ContentError> for EngineError {
    fn from(error: ContentError) -> Self {
        match error {
            ContentError::Invalid(errors) if !errors.is_empty() => Self::Invalid(errors),
            error => request_failure(error.to_string(), error.reason()),
        }
    }
}

fn request_failure(message: impl Into<String>, reason: Reason) -> EngineError {
    EngineError::RequestFailure {
        message: message.into(),
        reason,
    }
}

fn invalid(message: &'static str) -> EngineError {
    EngineError::InvalidRequest(message.into())
}

struct OsResolver;

impl Resolver for OsResolver {
    fn resolve<'a>(
        &'a self,
        name: &'a DomainName,
        _: ResolveStrategy,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, FlowError>> + Send + 'a>> {
        Box::pin(async move {
            let addresses = crate::os::addresses(name.as_str(), 0)
                .await
                .map_err(|e| FlowError::new(FlowErrorKind::Dns, e.to_string()))?;
            Ok(addresses.iter().map(SocketAddr::ip).collect())
        })
    }
}

/// Installs the converted sections into an existing file while the daemon
/// is offline, using the same atomic writer as `config.write`.
pub async fn write_import(
    path: &Path,
    preview: &Preview,
    registry: &Registry,
) -> Result<(), EngineError> {
    let path = std::fs::canonicalize(path)
        .map_err(|_| invalid("cannot locate the destination configuration"))?;
    let original = tokio::fs::read_to_string(&path)
        .await
        .map_err(|_| invalid("cannot read the destination configuration"))?;
    let edited = rivulet_config::edit_import(&original, &preview.fragment)
        .map_err(|_| invalid("cannot edit the destination JSONC configuration"))?;
    crate::check(registry, &edited, path.parent()).await
        .map_err(|_| invalid("the imported sections do not validate with the destination configuration; check retained references and local resources"))?;
    crate::layers::replace_config_file(&path, &edited, Some(&original)).map_err(|e| {
        EngineError::FileChanged(format!("cannot replace the destination configuration: {e}"))
    })
}
