//! Sequential typed calls and a dedicated subscription stream.
use crate::{
    DEFAULT_MESSAGE_LIMIT, DEFAULT_REPLY_LIMIT, RpcError, Update,
    frame::{Frame, FrameError, Reader},
    local::{ReadHalf, WriteHalf, connect},
    methods::{
        ConfigFactsMethod, ConfigGet, DaemonInfoMethod, EventsSubscribe, LinkChangeMethod,
        LinkQueryMethod, Method, OperationLevel, Request, StateGet,
    },
    types::{
        ConfigFacts, ConfigFactsQuery, ConfigPages, ConfigQuery, ConfigView, Empty, Subscribe,
    },
};
use futures_util::{Stream, stream};
use serde_json::{Value, json};
use std::{fs::File, io, path::Path};

/// Transport, protocol or remote method failure.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// Socket I/O failure.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Remote JSON-RPC error.
    #[error(transparent)]
    Remote(#[from] RpcError),
    /// Invalid response or an unusable connection.
    #[error("Invalid control stream: {0}")]
    Protocol(String),
    /// Input or output exceeds the configured frame limit.
    #[error("Message too large")]
    MessageTooLarge,
    /// JSON encoding or decoding failed.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
impl From<FrameError> for ClientError {
    fn from(e: FrameError) -> Self {
        match e {
            FrameError::Limit => Self::MessageTooLarge,
            FrameError::Io(e) => Self::Io(e),
        }
    }
}

struct Connection {
    read: Reader<ReadHalf>,
    write: WriteHalf,
}
/// Sequential control client. Cancelling an outstanding call retires the connection.
pub struct Client {
    conn: Option<Connection>,
    next_id: u64,
    filter: Option<Filter>,
    actor: Option<String>,
    agent: bool,
    device: Option<String>,
    #[cfg(windows)]
    local_pipe: bool,
}
/// Changes a message before the client passes it on; tells whether it did.
type Filter = fn(&mut Value) -> bool;
impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("connected", &self.conn.is_some())
            .finish()
    }
}

impl Client {
    /// Connects with the default bounds.
    pub async fn connect(path: impl AsRef<Path>) -> Result<Self, ClientError> {
        let (read, write) = connect(path.as_ref()).await?;
        Ok(Self {
            conn: Some(Connection {
                read: Reader::new(read, DEFAULT_REPLY_LIMIT),
                write,
            }),
            next_id: 1,
            filter: None,
            actor: None,
            agent: false,
            device: None,
            #[cfg(windows)]
            local_pipe: crate::local::is_local(path.as_ref()),
        })
    }
    /// Passes every reply and notification through `filter` before it is
    /// decoded or returned, such as to hide credentials from what is shown.
    /// `filter` tells whether it changed the message.
    #[must_use]
    pub fn with_filter(mut self, filter: fn(&mut Value) -> bool) -> Self {
        self.filter = Some(filter);
        self
    }
    /// Names the client in every request, for the record of the changes it
    /// makes.
    #[must_use]
    pub fn with_actor(mut self, actor: String) -> Self {
        self.actor = Some(actor);
        self
    }
    /// Says in every request that a coding agent runs the client, so the
    /// changes it makes are listed by `agent.changes`.
    #[must_use]
    pub fn as_agent(mut self) -> Self {
        self.agent = true;
        self
    }
    /// Calls methods on a paired device, by its name or `id`, through the
    /// kernel this client is connected to: `link.query`, and `link.change` on
    /// top of what is there then. What no device can ask of another fails
    /// without being sent.
    #[must_use]
    pub fn on_device(mut self, device: String) -> Self {
        self.device = Some(device);
        self
    }
    /// The paired device it calls methods on, if it does.
    pub fn device(&self) -> Option<&str> {
        self.device.as_deref()
    }
    /// Invokes a method and decodes its associated result or remote error.
    pub async fn call<M: Method>(&mut self, params: &M::Params) -> Result<M::Output, ClientError> {
        self.call_with_file::<M>(params, None).await
    }
    /// Like [`Client::call`], passing `file` (opened by this process) with
    /// the request, as the methods that carry a file expect
    /// (`tailscale.file.send`, `tailscale.file.take`).
    pub async fn call_with_file<M: Method>(
        &mut self,
        params: &M::Params,
        file: Option<&File>,
    ) -> Result<M::Output, ClientError> {
        Ok(serde_json::from_value(
            self.value_with_file::<M>(params, file).await?,
        )?)
    }
    /// Returns the result with all its fields, even those from a newer kernel.
    pub async fn call_value<M: Method>(
        &mut self,
        params: &M::Params,
    ) -> Result<Value, ClientError> {
        self.value_with_file::<M>(params, None).await
    }
    async fn value_with_file<M: Method>(
        &mut self,
        params: &M::Params,
        file: Option<&File>,
    ) -> Result<Value, ClientError> {
        let (_, mut reply) = self.exchange::<M>(params, file).await?;
        if let Some(error) = reply.get_mut("error") {
            return Err(ClientError::Remote(serde_json::from_value(error.take())?));
        }
        Ok(reply["result"].take())
    }
    /// Reads the configuration of a retained generation, or of the one in
    /// effect, from all its pages.
    pub async fn config(&mut self, generation: Option<u64>) -> Result<ConfigView, ClientError> {
        self.config_of(None, generation).await
    }
    /// [`Self::config`] of the configuration `profile`, in use or not.
    pub async fn config_of(
        &mut self,
        profile: Option<&str>,
        generation: Option<u64>,
    ) -> Result<ConfigView, ClientError> {
        // The filter applies to the whole: what it looks for may be cut
        // between two pages.
        let filter = self.filter.take();
        let text = self.config_text(profile, generation).await;
        self.filter = filter;
        let mut view: Value = serde_json::from_str(&text?)?;
        if self.device.is_some() {
            // The pages quote what they say: only now is it what would be shown.
            crate::plain(&mut view);
        }
        if let Some(filter) = filter {
            filter(&mut view);
        }
        Ok(serde_json::from_value(view)?)
    }
    async fn config_text(
        &mut self,
        profile: Option<&str>,
        generation: Option<u64>,
    ) -> Result<String, ClientError> {
        let mut pages = ConfigPages::default();
        let mut offset = 0;
        loop {
            let page = self
                .call::<ConfigGet>(&ConfigQuery {
                    profile: profile.map(str::to_owned),
                    generation,
                    offset,
                })
                .await?;
            match pages.add(offset, &page)? {
                Some(next) => offset = next,
                None => return Ok(pages.into_text()),
            }
        }
    }
    /// Reads every page of the effective settings and their origins.
    pub async fn config_facts(&mut self) -> Result<ConfigFacts, ClientError> {
        let (mut generation, mut facts, mut offset) = (0, Vec::new(), 0);
        loop {
            let page = self
                .call::<ConfigFactsMethod>(&ConfigFactsQuery { offset })
                .await?;
            if offset > 0 && page.generation != generation {
                // The configuration changed in between.
                facts.clear();
                offset = 0;
                continue;
            }
            generation = page.generation;
            facts.extend(page.facts);
            match page.next {
                Some(next) => offset = next,
                None => {
                    return Ok(ConfigFacts {
                        generation,
                        facts,
                        next: None,
                    });
                }
            }
        }
    }
    /// Returns the original JSON-RPC response including its delimiter, even for remote errors.
    pub async fn call_raw<M: Method>(
        &mut self,
        params: &M::Params,
    ) -> Result<Vec<u8>, ClientError> {
        let (mut bytes, _) = self.exchange::<M>(params, None).await?;
        bytes.push(b'\n');
        Ok(bytes)
    }
    /// Adds to a change of a device what it is based on: what is there now.
    async fn base_of(&mut self, change: &Request, inner: &mut Value) -> Result<(), ClientError> {
        let info = Box::pin(self.call::<DaemonInfoMethod>(&Empty {})).await?;
        inner["base_generation"] = info.generation.into();
        if let Request::SelectorSelect(selection) = change {
            let state = Box::pin(self.call::<StateGet>(&Empty {})).await?;
            inner["base_member"] = json!(state.selectors.get(&selection.group));
        }
        Ok(())
    }
    async fn exchange<M: Method>(
        &mut self,
        params: &M::Params,
        file: Option<&File>,
    ) -> Result<(Vec<u8>, Value), ClientError> {
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| ClientError::Protocol("Request IDs exhausted".into()))?;
        let mut frame = Frame::new(DEFAULT_MESSAGE_LIMIT);
        let mut request = json!({"jsonrpc":"2.0", "id":id, "method":M::NAME, "params":params});
        #[cfg(windows)]
        if let Some(file) = file {
            use std::os::windows::io::AsRawHandle;
            if !self.local_pipe
                || self.device.is_some()
                || crate::local::file_access(M::NAME).is_none()
            {
                return Err(io::Error::from(io::ErrorKind::Unsupported).into());
            }
            request["file_handle"] = (file.as_raw_handle() as usize).into();
        }
        if let Some(device) = self.device.clone() {
            let mut inner = json!({"device": device, "method": M::NAME, "params": params});
            request["method"] = if M::NAME == EventsSubscribe::NAME {
                // The kernel here subscribes there.
                inner = serde_json::to_value(params)?;
                inner["device"] = device.into();
                M::NAME.into()
            } else if M::LEVEL == OperationLevel::ReadOnly {
                LinkQueryMethod::NAME.into()
            } else {
                let known = Request::parse(M::NAME, inner["params"].clone())?;
                match crate::manageable(M::NAME, &known)? {
                    crate::Manageable::Reads => LinkQueryMethod::NAME.into(),
                    crate::Manageable::Changes => {
                        self.base_of(&known, &mut inner).await?;
                        LinkChangeMethod::NAME.into()
                    }
                }
            };
            request["params"] = inner;
        }
        if let Some(actor) = &self.actor {
            request["actor"] = actor.as_str().into();
        }
        if self.agent {
            request["agent"] = true.into();
        }
        frame.json(&request)?;
        let mut conn = self
            .conn
            .take()
            .ok_or_else(|| ClientError::Protocol("Connection closed".into()))?;
        #[cfg(windows)]
        frame.send(&mut conn.write).await?;
        #[cfg(unix)]
        match file {
            None => frame.send(&mut conn.write).await?,
            Some(file) => {
                crate::local::send_with_file(&mut conn.write, frame.into_bytes(), file).await?
            }
        }
        loop {
            let mut bytes = conn
                .read
                .next()
                .await?
                .ok_or(io::ErrorKind::UnexpectedEof)
                .map_err(io::Error::from)?;
            let mut reply: Value = serde_json::from_slice(&bytes)?;
            if reply["jsonrpc"] == "2.0"
                && reply["method"] == "events.notification"
                && reply.get("id").is_none()
            {
                continue;
            }
            if reply["jsonrpc"] != "2.0"
                || reply.get("result").is_some() == reply.get("error").is_some()
            {
                return Err(ClientError::Protocol("Malformed response".into()));
            }
            let matching_id = reply["id"].as_u64() == Some(id);
            // Without our ID the server could not read the request and
            // closes the connection; a reply too large fails only this call.
            if reply["error"]["code"].as_i64() == Some(crate::ErrorCode::MessageTooLarge as i64)
                && reply.get("id") == Some(&Value::Null)
            {
                return Ok((bytes, reply));
            }
            if !matching_id {
                return Err(ClientError::Protocol("Unexpected response ID".into()));
            }
            self.conn = Some(conn);
            if self.filter.is_some_and(|filter| filter(&mut reply)) {
                bytes = serde_json::to_vec(&reply)?;
            }
            return Ok((bytes, reply));
        }
    }
    /// Subscribes and transfers the connection to a stream of notifications and loss reports.
    pub async fn subscribe(
        mut self,
        params: Subscribe,
    ) -> Result<impl Stream<Item = Result<Update, ClientError>>, ClientError> {
        self.call::<EventsSubscribe>(&params).await?;
        let filter = self.filter;
        Ok(stream::try_unfold(
            self.conn.take().unwrap(),
            move |mut conn| async move {
                let Some(bytes) = conn.read.next().await? else {
                    return Ok(None);
                };
                let mut msg: Value = serde_json::from_slice(&bytes)?;
                if let Some(filter) = filter {
                    filter(&mut msg);
                }
                if msg["jsonrpc"] == "2.0"
                    && let Some(error) = msg.get_mut("error")
                {
                    return Err(ClientError::Remote(serde_json::from_value(error.take())?));
                }
                if msg["jsonrpc"] != "2.0"
                    || msg["method"] != "events.notification"
                    || msg.get("id").is_some()
                {
                    return Err(ClientError::Protocol("Expected event notification".into()));
                }
                Ok(Some((serde_json::from_value(msg["params"].take())?, conn)))
            },
        ))
    }
}
