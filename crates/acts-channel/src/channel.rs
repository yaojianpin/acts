use crate::{
    ActionResult, Message, MessageOptions, PingRequest, PingResponse, Vars,
    acts_service_client::*,
    model::{self, Package},
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::oneshot;
use tokio_stream::StreamExt;
use tonic::{
    Code, Request, Status,
    transport::{Channel, Endpoint},
};

#[derive(Debug, Clone, Default)]
pub struct ActsOptions {
    pub r#type: Option<String>,
    pub state: Option<String>,
    pub uses: Option<String>,
    /// resource name (`rn`) glob: narrows the subscription within the
    /// subject's resource grants — it can only shrink what the server's
    /// policy admits, never widen it
    pub rn: Option<String>,
    /// custom key-value filtering options (e.g. {"tag": "xxx"})
    pub options: std::collections::HashMap<String, String>,
    /// auto ack message when receiving by client
    pub ack: Option<bool>,
}

/// The authenticated transport the client speaks over: the token interceptor
/// is part of the type, so no request can be built without it.
pub type AuthChannel = tonic::service::interceptor::InterceptedService<Channel, Auth>;

#[derive(Debug, Clone)]
pub struct ActsChannel {
    client: ActsServiceClient<AuthChannel>,
    /// the endpoint this channel was opened against, for a caller that keys
    /// state (a stored session, a log line) by server
    url: String,
    /// the same handle the interceptor reads: swapping the token here applies
    /// to every following request, including the ones opened by clones
    auth: Auth,
    auto_ack: bool,
    /// the refresh half of the session in hand (with `expires_at`), kept so
    /// an expired access token is rotated and retried instead of surfacing
    session: Option<SessionTokens>,
}

/// A logged-in session: the access token to present, the refresh token that
/// rotates it, and both expiries (millis since epoch).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionTokens {
    pub token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    pub refresh_expires_at: i64,
}

/// The payload `acl:login` and `acl:refresh` answer with (declared here so
/// the client crate keeps no dependency on the engine).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct LoginTokens {
    token: String,
    refresh_token: String,
    expires_in: i64,
    refresh_expires_in: i64,
}

impl SessionTokens {
    /// Stamp `acl:login`/`acl:refresh`'s answer with the wall clock, so a
    /// persisted session can tell an expired token from a live one. The
    /// payload it reads is this module's own decoding, not part of the API.
    fn from_login(tokens: &LoginTokens) -> Self {
        let now = crate::utils::time_millis();
        Self {
            token: tokens.token.clone(),
            refresh_token: tokens.refresh_token.clone(),
            expires_at: now + tokens.expires_in * 1000,
            refresh_expires_at: now + tokens.refresh_expires_in * 1000,
        }
    }

    /// Whether the access token is past its expiry (a cheap guard: the server
    /// is authoritative, and a false negative just costs one refused request
    /// that `refresh` then repairs).
    pub fn is_expired(&self) -> bool {
        self.expires_at <= crate::utils::time_millis()
    }

    /// Whether the refresh token is past its expiry: such a session cannot be
    /// revived and needs a fresh login.
    pub fn is_refresh_expired(&self) -> bool {
        self.refresh_expires_at <= crate::utils::time_millis()
    }
}

/// Attaches the caller's ACL token to every request as an
/// `authorization: Bearer …` metadata entry.
///
/// A client interceptor covers the unary actions and the `on_message` stream
/// alike, so no call path can silently omit the credential.
#[derive(Debug, Clone, Default)]
pub struct Auth {
    token: Arc<RwLock<Option<String>>>,
}

impl Auth {
    /// An interceptor that presents `token` (or nothing when it is `None`).
    pub fn new(token: Option<String>) -> Self {
        Self {
            token: Arc::new(RwLock::new(token)),
        }
    }

    /// The token presented on the next request.
    pub fn token(&self) -> Option<String> {
        self.token.read().clone()
    }

    /// Replace the token. A `None` clears it (the caller is anonymous again).
    pub fn set_token(&self, token: Option<String>) {
        *self.token.write() = token;
    }
}

impl tonic::service::Interceptor for Auth {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        if let Some(token) = self.token.read().clone() {
            let value = format!("Bearer {token}")
                .parse()
                .map_err(|_| Status::invalid_argument("invalid acl token"))?;
            request.metadata_mut().insert("authorization", value);
        }
        Ok(request)
    }
}

impl ActsChannel {
    /// Connect without a credential: the anonymous caller, which may run
    /// nothing but the auth actions. Log in ([`ActsChannel::login`]) to do
    /// more.
    pub async fn connect(url: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Self::connect_with_token(url, None).await
    }

    /// Connect and present `token` on every request.
    pub async fn connect_with_token(
        url: &str,
        token: Option<String>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let addr = Endpoint::from_str(url)?;
        let channel = addr.connect().await?;
        let auth = Auth::new(token);
        let client = ActsServiceClient::with_interceptor(channel, auth.clone());
        Ok(Self {
            client,
            url: url.to_string(),
            auth,
            auto_ack: true,
            session: None,
        })
    }

    /// Connect with a session in hand (a token and its refresh token, as
    /// `acl:login` answered and a caller may have persisted): the token rides
    /// every request, and an expired one is refreshed and retried through
    /// `refresh_token`.
    pub async fn connect_with_session(
        url: &str,
        session: SessionTokens,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut chan = Self::connect_with_token(url, Some(session.token.clone())).await?;
        chan.session = Some(session);
        Ok(chan)
    }

    /// Connect and log in as `user`. The credentials never become part of the
    /// transport: only the session `acl:login` answers with does.
    pub async fn connect_with_password(
        url: &str,
        user: &str,
        password: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut chan = Self::connect(url).await?;
        chan.login(user, password).await?;
        Ok(chan)
    }

    /// The endpoint this channel was opened against.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The session in hand, for a caller that persists it.
    pub fn session(&self) -> Option<SessionTokens> {
        self.session.clone()
    }

    /// The access token presented on the next request.
    pub fn token(&self) -> Option<String> {
        self.auth.token()
    }

    /// Log in as `user`/`password` (`acl:login`) and present the session on
    /// every following request.
    pub async fn login(&mut self, user: &str, password: &str) -> Result<SessionTokens, Status> {
        let ret: ActionResult<LoginTokens> = self
            .raw_send(
                "acl:login",
                Vars::new().with("user", user).with("password", password),
                None,
            )
            .await?;
        let tokens = ret
            .data
            .ok_or_else(|| Status::internal("acl:login returned no payload"))?;
        let session = SessionTokens::from_login(&tokens);
        self.auth.set_token(Some(session.token.clone()));
        self.session = Some(session.clone());
        Ok(session)
    }

    /// Rotate the session with its refresh token (`acl:refresh`). Called
    /// automatically when a request is refused as unauthenticated and a
    /// refresh token is in hand.
    pub async fn refresh(&mut self) -> Result<SessionTokens, Status> {
        let refresh_token = self
            .session
            .as_ref()
            .map(|session| session.refresh_token.clone())
            .ok_or_else(|| Status::unauthenticated("no refresh token in hand"))?;
        let ret: ActionResult<LoginTokens> = self
            .raw_send(
                "acl:refresh",
                Vars::new().with("refresh_token", refresh_token),
                None,
            )
            .await?;
        let tokens = ret
            .data
            .ok_or_else(|| Status::internal("acl:refresh returned no payload"))?;
        let session = SessionTokens::from_login(&tokens);
        self.auth.set_token(Some(session.token.clone()));
        self.session = Some(session.clone());
        Ok(session)
    }

    /// Revoke the session in hand (`acl:logout`) and clear it.
    pub async fn logout(&mut self) -> Result<bool, Status> {
        let token = match self.auth.token() {
            Some(token) => token,
            None => return Ok(false),
        };
        let ret: ActionResult<bool> = self
            .raw_send("acl:logout", Vars::new().with("token", token), None)
            .await?;
        self.auth.set_token(None);
        self.session = None;
        Ok(ret.data.unwrap_or(false))
    }

    /// Probe the server (`Ping` RPC): answers pong, the server's engine
    /// version and its clock. The channel reconnects on the next call after
    /// the server restarts, so a reconnect loop polls this until it succeeds
    /// and then re-subscribes with the same client id (the persisted channel
    /// resumes its backlog). An expired access token is refreshed when a
    /// refresh token is in hand.
    pub async fn ping(&mut self) -> Result<PingResponse, Status> {
        match self.client.ping(PingRequest {}).await {
            Ok(response) => Ok(response.into_inner()),
            Err(status) if status.code() == Code::Unauthenticated && self.session.is_some() => {
                self.refresh().await.map_err(|err| {
                    if err.code() == Code::Unauthenticated {
                        err
                    } else {
                        status.clone()
                    }
                })?;
                Ok(self.client.ping(PingRequest {}).await?.into_inner())
            }
            Err(status) => Err(status),
        }
    }

    /// Subscribe to the server messages matching `options`; decoded messages
    /// are handed to `on_message` in arrival order.
    ///
    /// Faults that do not end the subscription — a payload that fails to
    /// decode, a failed auto-ack — are reported to `on_error`. A failure to
    /// establish the subscription RPC is returned here, and the end of the
    /// feed itself is reported by [`Subscription::wait`], so a dropped feed
    /// never passes unnoticed.
    pub async fn subscribe<F, E>(
        &mut self,
        client_id: &str,
        on_message: F,
        on_error: E,
        options: &ActsOptions,
    ) -> Result<Subscription, Status>
    where
        F: FnMut(&model::Message) + Send + Sync + 'static,
        E: Fn(SubscriptionError) + Send + Sync + 'static,
    {
        let mut client = self.client.clone();
        if let Some(auto_ack) = options.ack {
            self.auto_ack = auto_ack;
        }
        self.on_message(&mut client, client_id, on_message, on_error, options)
            .await
    }

    /// One model's declared node graph (`model:graph`): workflow, branch and
    /// step nodes (container inline acts included, flagged virtual) in
    /// declaration order.
    pub async fn model_graph(
        &mut self,
        id: &str,
    ) -> Result<ActionResult<model::ModelGraph>, Status> {
        self.send("model:graph", Vars::new().with("id", id)).await
    }

    pub async fn deploy(
        &mut self,
        model: &str,
        mid: Option<&str>,
    ) -> Result<ActionResult<bool>, Status> {
        let mut options = Vars::new();
        options.set("model", model.to_string());

        if let Some(mid) = mid {
            options.set("mid", mid.to_string());
        }

        self.send("model:deploy", options).await
    }

    pub async fn publish(&mut self, package: &Package) -> Result<ActionResult<bool>, Status> {
        let options = Vars::new()
            .with("id", package.id.clone())
            .with("desc", package.desc.clone())
            .with("icon", package.icon.clone())
            .with("doc", package.doc.clone())
            .with("version", package.version.clone())
            .with("schema", package.schema.clone())
            .with("options", package.options.clone())
            .with("run_as", package.run_as.clone())
            .with("resources", package.resources.clone())
            .with("catalog", package.catalog.clone());

        self.send("pack:publish", options).await
    }
    /// Register or update one secure-variable provider (`snap:add`). The
    /// provider identity is any stable business key (tenant id, unit id, …);
    /// `vars` names the variables it answers, `secret` guards updates and
    /// removal (only its hash is stored). Values are never sent here: a run
    /// fetches them on demand through `type: "req"` messages.
    pub async fn add_snap(
        &mut self,
        provider: &str,
        vars: Vec<String>,
        timeout_ms: Option<u64>,
        on_missing: Option<&str>,
        secret: &str,
    ) -> Result<ActionResult<bool>, Status> {
        let mut options = Vars::new()
            .with("provider", provider)
            .with("vars", vars)
            .with("secret", secret);
        if let Some(timeout_ms) = timeout_ms {
            options = options.with("timeout_ms", timeout_ms);
        }
        if let Some(on_missing) = on_missing {
            options = options.with("on_missing", on_missing);
        }
        self.send("snap:add", options).await
    }

    /// Remove one secure-variable provider (`snap:rm`). The secret
    /// the registration was created with must match; an unknown provider is
    /// an error.
    pub async fn remove_snap(
        &mut self,
        provider: &str,
        secret: &str,
    ) -> Result<ActionResult<bool>, Status> {
        let options = Vars::new()
            .with("provider", provider)
            .with("secret", secret);
        self.send("snap:rm", options).await
    }

    /// Answer one secure-variable fetch (`snap:reply`): `req_id` is the
    /// message id the provider received, `data` is the value to seal. The
    /// answer is `true` while the requesting evaluation still waits.
    pub async fn reply_snap(
        &mut self,
        req_id: &str,
        data: Vars,
    ) -> Result<ActionResult<bool>, Status> {
        let options = Vars::new().with("req_id", req_id).with("data", data);
        self.send("snap:reply", options).await
    }

    pub async fn start(&mut self, id: &str, vars: Vars) -> Result<ActionResult<String>, Status> {
        let options = Vars::new().with("id", id).extend(&vars);
        let mut ret = ActionResult::<String>::begin();
        let resp = self
            .client
            .send(Request::new(crate::Message {
                name: "proc:start".to_string(),
                seq: crate::create_seq(),
                ack: None,
                data: Some(options.to_bytes()),
            }))
            .await?;

        ret.data = resp
            .into_inner()
            .data
            .as_deref()
            .map(|data| decode_payload::<String>("proc:start", data))
            .transpose()?;
        ret.end()
    }

    pub async fn ack(&mut self, ack_id: &str) -> Result<ActionResult<()>, Status> {
        self.send_with_ack(
            "msg:ack",
            Vars::new().with("id", ack_id),
            Some(ack_id.to_string()),
        )
        .await
    }

    pub async fn send<T>(&mut self, name: &str, data: Vars) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send_with_ack(name, data, None).await
    }

    async fn send_with_ack<T>(
        &mut self,
        name: &str,
        data: Vars,
        ack: Option<String>,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        match self.raw_send(name, data.clone(), ack.clone()).await {
            Ok(ret) => Ok(ret),
            // an expired access token is not a failure the caller has to see:
            // rotate the session with the refresh token and try once more
            Err(status) if status.code() == Code::Unauthenticated && self.session.is_some() => {
                self.refresh().await.map_err(|err| {
                    if err.code() == Code::Unauthenticated {
                        err
                    } else {
                        status.clone()
                    }
                })?;
                self.raw_send(name, data, ack).await
            }
            Err(status) => Err(status),
        }
    }

    /// One request with the credentials currently in hand, no refresh.
    async fn raw_send<T>(
        &mut self,
        name: &str,
        data: Vars,
        ack: Option<String>,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        let mut ret = ActionResult::begin();
        let resp = self
            .client
            .send(Request::new(Message {
                name: name.to_string(),
                seq: crate::create_seq(),
                ack,
                data: Some(data.to_bytes()),
            }))
            .await?;
        ret.data = resp
            .into_inner()
            .data
            .as_deref()
            .map(|data| decode_payload::<T>(name, data))
            .transpose()?;
        ret.end()
    }

    async fn on_message<F, E>(
        &self,
        client: &mut ActsServiceClient<AuthChannel>,
        client_id: &str,
        mut handle: F,
        on_error: E,
        options: &ActsOptions,
    ) -> Result<Subscription, Status>
    where
        F: FnMut(&model::Message) + Send + Sync + 'static,
        E: Fn(SubscriptionError) + Send + Sync + 'static,
    {
        let request = tonic::Request::new(MessageOptions {
            client_id: client_id.to_string(),
            r#type: options.r#type.as_deref().unwrap_or("*").to_string(),
            state: options.state.as_deref().unwrap_or("*").to_string(),
            options: options.options.clone(),
            uses: options.uses.as_deref().unwrap_or("*").to_string(),
            rn: options.rn.as_deref().unwrap_or("*").to_string(),
        });
        // a failed handshake is the caller's error; the stream itself is read
        // by a task that reports every fault and its end
        let mut stream = client.on_message(request).await?.into_inner();
        let chan = self.clone();
        let auto_ack = self.auto_ack;
        let (closed_tx, closed) = oneshot::channel();
        tokio::spawn(async move {
            let mut chan = chan;
            let mut end = Ok(());
            while let Some(item) = stream.next().await {
                let raw = match item {
                    Ok(m) => m,
                    // a stream status ends the feed: reported by `wait`
                    Err(status) => {
                        end = Err(status);
                        break;
                    }
                };
                let message = match decode_payload::<model::Message>("on_message", raw.data()) {
                    Ok(message) => message,
                    Err(err) => {
                        // a corrupt payload must not end the feed; the message
                        // stays unacked so the server may redeliver it
                        on_error(SubscriptionError::Decode {
                            seq: raw.seq.clone(),
                            source: err.message().to_string(),
                        });
                        continue;
                    }
                };

                if auto_ack && let Err(err) = chan.ack(&raw.seq).await {
                    on_error(SubscriptionError::Ack {
                        seq: raw.seq.clone(),
                        source: err,
                    });
                    continue;
                }
                handle(&message);
            }
            // the receiver is gone when the caller dropped its handle
            closed_tx.send(end).ok();
        });
        Ok(Subscription { closed })
    }

    pub async fn complete<T>(
        &mut self,
        pid: &str,
        tid: &str,
        data: Vars,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:complete",
            Vars::new().with("pid", pid).with("tid", tid).extend(&data),
        )
        .await
    }

    pub async fn submit<T>(
        &mut self,
        pid: &str,
        tid: &str,
        data: Vars,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:submit",
            Vars::new().with("pid", pid).with("tid", tid).extend(&data),
        )
        .await
    }

    pub async fn fail<T>(
        &mut self,
        pid: &str,
        tid: &str,
        data: Vars,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:fail",
            Vars::new().with("pid", pid).with("tid", tid).extend(&data),
        )
        .await
    }

    pub async fn back<T>(
        &mut self,
        pid: &str,
        tid: &str,
        data: Vars,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:back",
            Vars::new().with("pid", pid).with("tid", tid).extend(&data),
        )
        .await
    }

    pub async fn cancel<T>(
        &mut self,
        pid: &str,
        tid: &str,
        data: Vars,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:cancel",
            Vars::new().with("pid", pid).with("tid", tid).extend(&data),
        )
        .await
    }

    pub async fn skip<T>(
        &mut self,
        pid: &str,
        tid: &str,
        data: Vars,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:skip",
            Vars::new().with("pid", pid).with("tid", tid).extend(&data),
        )
        .await
    }

    pub async fn abort<T>(
        &mut self,
        pid: &str,
        tid: &str,
        data: Vars,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:abort",
            Vars::new().with("pid", pid).with("tid", tid).extend(&data),
        )
        .await
    }

    pub async fn push<T>(
        &mut self,
        pid: &str,
        tid: &str,
        data: Vars,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:push",
            Vars::new().with("pid", pid).with("tid", tid).extend(&data),
        )
        .await
    }

    pub async fn remove<T>(
        &mut self,
        pid: &str,
        tid: &str,
        data: Vars,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:remove",
            Vars::new().with("pid", pid).with("tid", tid).extend(&data),
        )
        .await
    }

    /// Transfer an assigned act to `to` without deciding it.
    ///
    /// `expect_rev` is the assignment revision the caller saw; a stale value
    /// is refused with `EASSIGNMENT_CHANGED`. The target is a business user,
    /// and the caller never sends the act's owner/assignee fields — the
    /// server attributes the caller and the kernel authorizes them.
    pub async fn transfer<T>(
        &mut self,
        pid: &str,
        tid: &str,
        to: &str,
        expect_rev: Option<u64>,
        reason: Option<&str>,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        let mut data = Vars::new().with("pid", pid).with("tid", tid).with("to", to);
        if let Some(expect_rev) = expect_rev {
            data.set("expect_rev", expect_rev);
        }
        if let Some(reason) = reason {
            data.set("reason", reason);
        }
        self.send("act:transfer", data).await
    }

    /// Delegate an assigned act to `delegatee` until `expires_at` (epoch
    /// milliseconds) or until it is revoked. The owner stays the owner and
    /// may still decide; the delegatee may decide while the delegation is
    /// valid.
    pub async fn delegate<T>(
        &mut self,
        pid: &str,
        tid: &str,
        delegatee: &str,
        expires_at: Option<i64>,
        reason: Option<&str>,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        let mut data = Vars::new()
            .with("pid", pid)
            .with("tid", tid)
            .with("delegatee", delegatee);
        if let Some(expires_at) = expires_at {
            data.set("expires_at", expires_at);
        }
        if let Some(reason) = reason {
            data.set("reason", reason);
        }
        self.send("act:delegate", data).await
    }

    /// Revoke an act's delegation. The owner becomes the assignee again and
    /// the delegatee can no longer decide.
    pub async fn undelegate<T>(&mut self, pid: &str, tid: &str) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        self.send(
            "act:undelegate",
            Vars::new().with("pid", pid).with("tid", tid),
        )
        .await
    }

    /// Remind an assigned act as a non-owner: the kernel records the urge to
    /// the act's current owner (a transferred task also announces an
    /// `acts.core.msg` to the transfer target) and leaves the act untouched.
    /// The owner themselves is refused.
    pub async fn remind<T>(
        &mut self,
        pid: &str,
        tid: &str,
        message: Option<&str>,
    ) -> Result<ActionResult<T>, Status>
    where
        T: Serialize + DeserializeOwned,
    {
        let mut data = Vars::new().with("pid", pid).with("tid", tid);
        if let Some(message) = message {
            data.set("message", message);
        }
        self.send("act:remind", data).await
    }
}

/// A fault of a running subscription that does not end its feed.
///
/// Reported to the `on_error` callback of [`ActsChannel::subscribe`]; the end
/// of the feed itself is reported by [`Subscription::wait`].
#[derive(Debug, Clone)]
pub enum SubscriptionError {
    /// A message payload could not be decoded. The message is skipped and left
    /// unacked, so the server may redeliver it.
    Decode { seq: String, source: String },
    /// Acking a message failed. The message was not handed to the message
    /// callback.
    Ack { seq: String, source: Status },
}

impl std::fmt::Display for SubscriptionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decode { seq, source } => {
                write!(f, "message '{seq}' skipped: invalid payload: {source}")
            }
            Self::Ack { seq, source } => write!(f, "message '{seq}' dropped: ack failed: {source}"),
        }
    }
}

impl std::error::Error for SubscriptionError {}

/// Handle of a subscription started by [`ActsChannel::subscribe`].
///
/// The feed runs on its own task; [`wait`](Self::wait) reports its end, so a
/// dead subscription cannot pass unnoticed. Dropping the handle leaves the
/// feed running until the server closes it (or the engine unsubscribes it).
#[derive(Debug)]
pub struct Subscription {
    closed: oneshot::Receiver<Result<(), Status>>,
}

impl Subscription {
    /// Wait until the subscription ends: `Ok(())` when the server closed the
    /// stream, `Err(status)` when the stream or the connection failed.
    pub async fn wait(self) -> Result<(), Status> {
        match self.closed.await {
            Ok(end) => end,
            // the feed task was dropped before it could report its end
            Err(_) => Err(Status::cancelled(
                "subscription task ended without a status",
            )),
        }
    }
}

/// Decode a message payload, mapping a malformed body to a `Status` instead of
/// panicking the client.
fn decode_payload<T: DeserializeOwned>(action: &str, data: &[u8]) -> Result<T, Status> {
    serde_json::from_slice(data)
        .map_err(|err| Status::internal(format!("{action}: invalid response payload: {err}")))
}

#[cfg(test)]
mod tests {
    use super::{Auth, SessionTokens, Subscription, SubscriptionError, decode_payload};
    use crate::model;
    use tonic::{Code, Request, Status};

    #[test]
    fn auth_presents_and_clears_the_bearer_token() {
        let mut auth = Auth::new(Some("tok".to_string()));
        assert_eq!(auth.token().as_deref(), Some("tok"));

        let request =
            <Auth as tonic::service::Interceptor>::call(&mut auth, Request::new(())).unwrap();
        assert_eq!(
            request.metadata().get("authorization").unwrap(),
            "Bearer tok"
        );

        auth.set_token(None);
        assert!(auth.token().is_none());
        let request =
            <Auth as tonic::service::Interceptor>::call(&mut auth, Request::new(())).unwrap();
        assert!(request.metadata().get("authorization").is_none());

        auth.set_token(Some("next".to_string()));
        assert_eq!(auth.token().as_deref(), Some("next"));
        // the default interceptor is anonymous
        assert!(Auth::default().token().is_none());
    }

    #[test]
    fn auth_refuses_a_token_that_is_not_header_metadata() {
        let mut auth = Auth::new(Some("bad token\nvalue".to_string()));
        let err =
            <Auth as tonic::service::Interceptor>::call(&mut auth, Request::new(())).unwrap_err();
        assert_eq!(err.code(), Code::InvalidArgument);
        assert_eq!(err.message(), "invalid acl token");
    }

    #[test]
    fn decode_payload_maps_malformed_bodies_to_internal() {
        let err = decode_payload::<model::Message>("on_message", b"{ not json").unwrap_err();
        assert_eq!(err.code(), Code::Internal);
        assert!(
            err.message().contains("on_message")
                && err.message().contains("invalid response payload"),
            "got: {}",
            err.message()
        );

        let body = serde_json::to_vec(&model::Message {
            id: "m1".to_string(),
            ..Default::default()
        })
        .unwrap();
        let message = decode_payload::<model::Message>("on_message", &body).unwrap();
        assert_eq!(message.id, "m1");
    }

    #[tokio::test]
    async fn a_subscription_whose_task_vanished_is_cancelled() {
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), Status>>();
        drop(tx);
        let err = Subscription { closed: rx }.wait().await.unwrap_err();
        assert_eq!(err.code(), Code::Cancelled);
        assert_eq!(err.message(), "subscription task ended without a status");
    }

    #[test]
    fn subscription_faults_display_their_sequence_and_source() {
        let decode = SubscriptionError::Decode {
            seq: "m1".to_string(),
            source: "bad json".to_string(),
        };
        assert_eq!(
            decode.to_string(),
            "message 'm1' skipped: invalid payload: bad json"
        );
        let ack = SubscriptionError::Ack {
            seq: "m2".to_string(),
            source: Status::unavailable("no ack"),
        };
        let text = ack.to_string();
        assert!(
            text.starts_with("message 'm2' dropped: ack failed: ") && text.contains("no ack"),
            "got: {text}"
        );
        // both are ordinary errors to a `Box<dyn Error>` caller
        let _: &dyn std::error::Error = &decode;
        let _: &dyn std::error::Error = &ack;
    }

    #[test]
    fn session_tokens_serde_and_clock() {
        let now = crate::utils::time_millis();
        let session = SessionTokens {
            token: "at".to_string(),
            refresh_token: "rt".to_string(),
            expires_at: now + 10_000,
            refresh_expires_at: now + 20_000,
        };
        let text = serde_json::to_string(&session).unwrap();
        let back: SessionTokens = serde_json::from_str(&text).unwrap();
        assert_eq!(back.token, "at");
        assert_eq!(back.refresh_token, "rt");
        assert!(!back.is_expired() && !back.is_refresh_expired());

        // the default session is already spent
        let default = SessionTokens::default();
        assert!(default.is_expired() && default.is_refresh_expired());
    }
}
