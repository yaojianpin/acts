use crate::{MessageInfo, Principal, Result, query::Query, scheduler::Runtime, store::PageData};
use std::sync::Arc;
use tracing::{debug, instrument};

/// `msg:ls` — list delivery rows.
pub(crate) const LS: &str = "msg:ls";
/// `msg:get` — read one delivery row joined with its message.
pub(crate) const GET: &str = "msg:get";
/// `msg:ack` — acknowledge a delivery.
pub(crate) const ACK: &str = "msg:ack";
/// `msg:rm` — delete a delivery row.
pub(crate) const RM: &str = "msg:rm";
/// `msg:clear` — clear error deliveries, of one process or of all.
pub(crate) const CLEAR: &str = "msg:clear";
/// `msg:redo` — re-send one error delivery to its channel.
pub(crate) const REDO: &str = "msg:redo";
/// `msg:redo_all` — re-send every error delivery.
pub(crate) const REDO_ALL: &str = "msg:redo_all";
/// `msg:unsub` — unsubscribe a channel.
pub(crate) const UNSUB: &str = "msg:unsub";
/// `msg:channels` — list the persisted subscription channels.
pub(crate) const CHANNELS: &str = "msg:channels";
/// `msg:channel` — read one persisted subscription's configuration.
pub(crate) const CHANNEL: &str = "msg:channel";

#[derive(Clone)]
pub struct MessageExecutor {
    runtime: Arc<Runtime>,
    principal: Arc<Principal>,
}

impl MessageExecutor {
    pub(crate) fn new(rt: &Arc<Runtime>, principal: &Arc<Principal>) -> Self {
        Self {
            runtime: rt.clone(),
            principal: principal.clone(),
        }
    }

    /// List delivery rows. Every row is one delivery of a canonical message
    /// to one channel, identified by its delivery id (`id`); the shared
    /// message id is `msg_id` and the message payload is joined from the
    /// `messages` collection.
    #[instrument(skip(self))]
    pub async fn list(&self, q: &Query) -> Result<PageData<MessageInfo>> {
        self.principal.check(LS)?;
        let deliveries = self.runtime.store().deliveries().query(q).await?;
        // A delivery whose message row is gone is dropped from the page (its
        // metadata still counts it), so the rows are built before paging is
        // reattached.
        let mut rows = Vec::with_capacity(deliveries.rows.len());
        for delivery in deliveries.rows.iter() {
            if let Some(info) = self.delivery_info(delivery).await? {
                rows.push(info);
            }
        }
        Ok(deliveries.with_rows(rows))
    }

    /// Get one delivery row (joined with its message) by its delivery id.
    #[instrument(skip(self))]
    pub async fn get(&self, id: &str) -> Result<MessageInfo> {
        self.principal.check(GET)?;
        let delivery = &self
            .runtime
            .store()
            .deliveries()
            .find(id)
            .await?
            .ok_or_else(|| {
                crate::ActError::NotFound(format!("cannot find deliveries by '{id}'"))
            })?;
        match self.delivery_info(delivery).await? {
            Some(info) => Ok(info),
            None => Err(crate::ActError::NotFound(format!(
                "cannot find message for delivery '{}'",
                id
            ))),
        }
    }

    /// Join a delivery row with its canonical message.
    async fn delivery_info(&self, delivery: &crate::data::Delivery) -> Result<Option<MessageInfo>> {
        match self
            .runtime
            .store()
            .messages()
            .find(&delivery.msg_id)
            .await?
        {
            Some(message) => Ok(Some(MessageInfo::from_delivery(delivery, &message))),
            None => {
                debug!(delivery_id = %delivery.id, msg_id = %delivery.msg_id, "orphan delivery row");
                Ok(None)
            }
        }
    }

    /// Ack one delivery row by its delivery id.
    ///
    /// Possession of the delivery id is not the whole authorization when the
    /// channel id carries a subject (`{subject}/{client_id}`, the shape the
    /// SSE and gRPC plugins register): a limited caller may only settle a
    /// delivery addressed to that caller. Ids without that shape (a broker
    /// channel, an embedder's own channel) keep the existing ACL-only check,
    /// because the engine cannot interpret their naming.
    pub async fn ack(&self, id: &str) -> Result<()> {
        self.principal.check(ACK)?;
        if !self.principal.is_unrestricted()
            && let Ok(Some(delivery)) = self.runtime.store().deliveries().find(id).await
            && let Some((subject, _)) = delivery.chan_id.split_once('/')
            && subject != self.principal.subject()
        {
            return Err(crate::ActError::Denied(format!(
                "delivery '{}' belongs to another subject",
                id
            )));
        }
        self.runtime.ack(id).await
    }

    /// Delete one delivery row by its delivery id.
    #[instrument(skip(self))]
    pub async fn rm(&self, id: &str) -> Result<bool> {
        self.principal.check(RM)?;
        self.runtime
            .store()
            .deliveries()
            .delete(id)
            .await
            .map_err(Into::into)
    }

    /// Clear error delivery rows: all of them (`None`) or only those of one
    /// process (`Some(pid)`).
    #[instrument(skip(self))]
    pub async fn clear(&self, pid: Option<String>) -> Result<()> {
        self.principal.check(CLEAR)?;
        self.runtime.store().clear_error_deliveries(pid).await?;
        Ok(())
    }

    /// Re-send every error delivery row (reset to `Created`; the retry timer
    /// sends them to their own channels).
    pub async fn redo_all(&self) -> Result<()> {
        self.principal.check(REDO_ALL)?;
        self.runtime.store().resend_error_deliveries().await?;
        Ok(())
    }

    /// Delete one error delivery row by its delivery id.
    pub async fn clear_delivery(&self, delivery_id: &str) -> Result<()> {
        self.principal.check(CLEAR)?;
        self.runtime
            .store()
            .clear_error_delivery(delivery_id)
            .await?;
        Ok(())
    }

    /// Reset one error delivery row and immediately re-send it to the channel
    /// it belongs to.
    pub async fn redo(&self, delivery_id: &str) -> Result<()> {
        self.principal.check(REDO)?;
        if let Some(delivery) = self
            .runtime
            .store()
            .resend_error_delivery(delivery_id)
            .await?
        {
            match self
                .runtime
                .store()
                .messages()
                .find(&delivery.msg_id)
                .await?
            {
                Some(message) => {
                    let mut msg: crate::Message = message.into();
                    msg.delivery_id = Some(delivery.id.clone());
                    self.runtime
                        .emitter()
                        .emit_delivery(&delivery.chan_id, &msg);
                }
                None => {
                    debug!(
                        delivery_id = %delivery.id,
                        msg_id = %delivery.msg_id,
                        "cannot re-send delivery: canonical message missing"
                    );
                }
            }
        }
        Ok(())
    }

    /// The persisted subscription channels, paged: the channel key
    /// (`{subject}/{client_id}`), the subject, the declared filters, the ack
    /// contract and the registration times — what a caller (or an operator
    /// over the CLI) reads to see which subscriptions exist and how they are
    /// scoped.
    #[instrument(skip(self))]
    pub async fn channels(&self, q: &Query) -> Result<PageData<crate::store::data::Channel>> {
        self.principal.check(CHANNELS)?;
        self.runtime
            .store()
            .collection::<crate::store::data::Channel>()
            .query(q)
            .await
            .map_err(Into::into)
    }

    /// One persisted subscription by its channel key.
    #[instrument(skip(self))]
    pub async fn channel(&self, id: &str) -> Result<crate::store::data::Channel> {
        self.principal.check(CHANNEL)?;
        self.runtime
            .store()
            .collection::<crate::store::data::Channel>()
            .find(id)
            .await?
            .ok_or_else(|| crate::ActError::NotFound(format!("cannot find channel by '{id}'")))
    }

    /// Unsubscribe a channel: no message is delivered to it any more — the
    /// live handler goes now, and the persisted subscription (an absent
    /// subscriber's delivery coverage) goes with it. Unlike a dropped
    /// stream, this is the caller giving the subscription up for good.
    pub async fn unsub(&self, chan_id: &str) -> Result<()> {
        self.principal.check(UNSUB)?;
        self.runtime.emitter().remove(chan_id);
        self.runtime.delivery_targets().unregister(chan_id);
        let deleted = self
            .runtime
            .store()
            .collection::<crate::store::data::Channel>()
            .delete(chan_id)
            .await
            .unwrap_or(false);
        if !deleted {
            tracing::debug!(chan = %chan_id, "unsub removed no persisted subscription");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Engine, Principal,
        data::{Delivery, DeliveryStatus, Message},
    };

    fn delivery(id: &str, msg_id: &str, status: DeliveryStatus) -> Delivery {
        Delivery {
            id: id.to_string(),
            msg_id: msg_id.to_string(),
            chan_id: "chan".to_string(),
            status,
            ..Default::default()
        }
    }

    fn message(id: &str) -> Message {
        Message {
            id: id.to_string(),
            r#type: "step".to_string(),
            ..Default::default()
        }
    }

    async fn executor(engine: &Engine) -> MessageExecutor {
        MessageExecutor::new(&engine.runtime(), &Arc::new(Principal::unrestricted()))
    }

    /// A delivery whose canonical message row is gone is dropped from the
    /// list (its metadata still counts it) and reported as an error by `get`.
    #[tokio::test]
    async fn an_orphan_delivery_is_dropped_from_the_list() {
        let engine = Engine::builder().start().await.unwrap();
        let store = engine.runtime().store();
        store
            .deliveries()
            .create(&delivery("d1", "missing", DeliveryStatus::Created))
            .await
            .unwrap();

        let executor = executor(&engine).await;
        let page = executor.list(&Query::new()).await.unwrap();
        assert!(page.rows.is_empty());
        assert_eq!(page.count, 1);

        let err = executor.get("d1").await.unwrap_err();
        assert!(
            err.to_string()
                .contains("cannot find message for delivery 'd1'"),
            "got: {err}"
        );
    }

    /// Possession of a delivery id does not let one subject settle another
    /// subject's delivery when the channel id carries a subject prefix (the
    /// SSE/gRPC shape). An unrestricted principal keeps the operator path.
    #[tokio::test]
    async fn ack_cannot_cross_a_channel_subject_boundary() {
        let engine = Engine::builder().start().await.unwrap();
        let store = engine.runtime().store();
        store.messages().create(&message("m1")).await.unwrap();
        for (id, chan) in [("alice-d", "alice/client"), ("bob-d", "bob/client")] {
            store
                .deliveries()
                .create(&Delivery {
                    id: id.into(),
                    msg_id: "m1".into(),
                    chan_id: chan.into(),
                    status: DeliveryStatus::Created,
                    ..Default::default()
                })
                .await
                .unwrap();
        }
        let alice = crate::Principal::from_policy(&crate::UserPolicy {
            name: "alice".into(),
            enabled: true,
            allow: vec!["msg:ack".into()],
            ..Default::default()
        })
        .unwrap();
        let executor = MessageExecutor::new(&engine.runtime(), &Arc::new(alice));
        executor.ack("alice-d").await.unwrap();
        let error = executor.ack("bob-d").await.unwrap_err();
        assert!(matches!(error, crate::ActError::Denied(_)), "{error}");
        assert_eq!(
            store
                .deliveries()
                .find("bob-d")
                .await
                .unwrap()
                .unwrap()
                .status,
            DeliveryStatus::Created,
            "the refused ack must not move the row"
        );
    }

    /// A joined delivery answers the message it carries.
    #[tokio::test]
    async fn a_delivery_joins_its_message() {
        let engine = Engine::builder().start().await.unwrap();
        let store = engine.runtime().store();
        store.messages().create(&message("m1")).await.unwrap();
        store
            .deliveries()
            .create(&delivery("d1", "m1", DeliveryStatus::Delivered))
            .await
            .unwrap();

        let executor = executor(&engine).await;
        let info = executor.get("d1").await.unwrap();
        assert_eq!(info.id, "d1");
        assert_eq!(executor.list(&Query::new()).await.unwrap().rows.len(), 1);
    }

    /// `redo` re-sends an error delivery, and silently does nothing when
    /// the canonical message is gone (the row is still reset for a later
    /// retry).
    #[tokio::test]
    async fn redo_resets_and_re_sends_an_error_delivery() {
        let engine = Engine::builder().start().await.unwrap();
        let store = engine.runtime().store();
        store.messages().create(&message("m1")).await.unwrap();
        store
            .deliveries()
            .create(&delivery("d1", "m1", DeliveryStatus::Error))
            .await
            .unwrap();
        // a second row whose message is missing exercises the drop path
        store
            .deliveries()
            .create(&delivery("d2", "gone", DeliveryStatus::Error))
            .await
            .unwrap();

        let executor = executor(&engine).await;
        executor.redo("d1").await.unwrap();
        executor.redo("d2").await.unwrap();
        // neither row exists at all: nothing to reset, nothing to send
        executor.redo("absent").await.unwrap();

        for id in ["d1", "d2"] {
            assert_eq!(
                store.deliveries().find(id).await.unwrap().unwrap().status,
                DeliveryStatus::Created
            );
        }
    }

    /// Clearing one error delivery deletes exactly that row.
    #[tokio::test]
    async fn clearing_one_error_delivery_deletes_it() {
        let engine = Engine::builder().start().await.unwrap();
        let store = engine.runtime().store();
        store
            .deliveries()
            .create(&delivery("d1", "m1", DeliveryStatus::Error))
            .await
            .unwrap();

        let executor = executor(&engine).await;
        executor.clear_delivery("d1").await.unwrap();
        assert!(store.deliveries().find("d1").await.unwrap().is_none());
        // an absent row is a no-op
        executor.clear_delivery("d1").await.unwrap();
    }
}
