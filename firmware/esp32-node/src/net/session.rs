//! The MQTT session as a channel of decoded events.
//!
//! `EspMqttClient`'s callback runs on the ESP-IDF MQTT task, so it cannot hold
//! the Node state - everything it touches would need a lock, and a lock held
//! across a publish is a way to stall the broker task. Instead the callback
//! does the least possible work: it copies the event into an owned value and
//! sends it down a channel, and the main loop owns the state.
//!
//! The copy is deliberate. `EventPayload::Received` borrows a buffer the MQTT
//! task reuses as soon as the callback returns, so anything kept must be owned
//! before then.

use std::sync::mpsc::{channel, Receiver, TryRecvError};

use esp_idf_svc::mqtt::client::{EspMqttClient, EventPayload};

use rhizo_mqtt_contract::{NodeId, Topic};

use crate::net::mqtt::{connect_cb, last_will_payload, subscribe, BrokerSettings};

pub use super::inbound::Inbound;

/// A connected session.
pub struct Session {
    client: EspMqttClient<'static>,
    events: Receiver<Inbound>,
    pending: Vec<Inbound>,
    node_id: NodeId,
}

impl Session {
    /// Starts an asynchronous connection. Subscribe only after `Connected`.
    ///
    /// The Last Will is composed here and passed to the constructor, so there
    /// is no window in which a connected client has no will.
    ///
    /// # Errors
    ///
    /// If the client cannot be created or a subscription is refused.
    pub fn open(
        settings: &BrokerSettings<'_>,
        identity: rhizo_node_app::persist::BootIdentity,
    ) -> Result<Self, esp_idf_sys::EspError> {
        super::wifi::trace(0, "mqtt_open_begin", None);
        let will_topic = Topic::Status(settings.node_id.clone()).as_string();
        let will_payload =
            last_will_payload(settings.node_id, identity, &mut crate::hal::rng::EspRng);

        let (tx, events) = channel();
        let own = settings.node_id.clone();
        let client = connect_cb(
            settings,
            &will_topic,
            will_payload.as_bytes(),
            move |event| {
                // The least possible work on the MQTT task: decode, copy, send.
                // `EventPayload::Received` borrows a buffer the task reuses the
                // moment this returns, so anything kept is owned first.
                if matches!(event.payload(), EventPayload::Connected(_)) {
                    super::wifi::trace(0, "mqtt_connected", None);
                }
                if let EventPayload::Subscribed(id) = event.payload() {
                    log::info!(
                        "NET_SUBACK at_ms={} packet_id={id}",
                        crate::hal::clock::monotonic_ms()
                    );
                }
                // A stop must reach a dose that is running on the main task, so
                // a disabling config is acted on here, before it is queued.
                #[cfg(not(feature = "bench-virtual-actuator"))]
                if let EventPayload::Received { topic, data, .. } = event.payload() {
                    if matches!(parse_topic(topic, &own), Some(Topic::Config(_))) {
                        if let Ok(config) = rhizo_mqtt_contract::Envelope::<
                            rhizo_mqtt_contract::payload::NodeConfig,
                        >::from_json(data)
                        {
                            crate::hal::pump::ARMING.received(&config.data);
                        }
                    }
                }
                if let Some(inbound) = to_inbound(&event.payload(), &own) {
                    let _ = tx.send(inbound);
                }
            },
        )?;
        Ok(Self {
            client,
            events,
            pending: Vec::new(),
            node_id: settings.node_id.clone(),
        })
    }

    /// Establishes subscriptions after the broker accepts this connection.
    ///
    /// # Errors
    /// Returns the transport error if any subscription cannot be sent.
    pub fn subscribe(&mut self) -> Result<(), esp_idf_sys::EspError> {
        let result = subscribe(&mut self.client, &self.node_id);
        if result.is_ok() {
            super::wifi::trace(0, "mqtt_subscriptions_queued", None);
        }
        result
    }

    /// The client, for publishing.
    pub fn client(&mut self) -> &mut EspMqttClient<'static> {
        &mut self.client
    }

    /// Return unprocessed input to the next ordinary dispatch, in arrival order.
    pub fn defer(&mut self, events: Vec<Inbound>) {
        self.pending.extend(events);
    }

    /// Everything that has happened since the last call.
    ///
    /// Non-blocking: the wake loop has telemetry to sample and a watchdog to
    /// feed, and must not park on the broker.
    /// Puts events back, ahead of newer ones, for the main loop to handle.
    pub fn requeue(&mut self, mut events: Vec<Inbound>) {
        events.append(&mut self.pending);
        self.pending = events;
    }

    pub fn drain(&mut self) -> Vec<Inbound> {
        let mut out = core::mem::take(&mut self.pending);
        loop {
            match self.events.try_recv() {
                Ok(event) => out.push(event),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return out,
            }
        }
    }
}

/// Parses a received topic, keeping the failure visible.
///
/// A topic the Node cannot parse is logged and ignored rather than guessed
/// at: the eight subscriptions are exact, so anything else arriving is either a
/// broker misconfiguration or a protocol version this build does not speak, and
/// neither is a reason to act.
#[must_use]
pub fn parse_topic(raw: Option<&str>, own: &NodeId) -> Option<Topic> {
    let raw = raw?;
    match Topic::parse(raw) {
        Ok(topic) if topic.node_id() == own => Some(topic),
        Ok(topic) => {
            log::warn!("ignoring {raw}: addressed to {}", topic.node_id());
            None
        }
        Err(error) => {
            log::warn!("ignoring unparseable topic {raw}: {error:?}");
            None
        }
    }
}

/// Turns one callback event into an [`Inbound`], copying anything borrowed.
#[must_use]
pub fn to_inbound(
    payload: &EventPayload<'_, esp_idf_sys::EspError>,
    own: &NodeId,
) -> Option<Inbound> {
    match payload {
        EventPayload::Connected(_) => Some(Inbound::Connected),
        EventPayload::Disconnected => Some(Inbound::Disconnected),
        EventPayload::Received { topic, data, .. } => Some(Inbound::Message {
            topic: parse_topic(*topic, own),
            payload: data.to_vec(),
        }),
        EventPayload::Published(id) => Some(Inbound::PublishAcknowledged(*id)),
        EventPayload::BeforeConnect
        | EventPayload::Subscribed(_)
        | EventPayload::Unsubscribed(_)
        | EventPayload::Deleted(_)
        | EventPayload::Error(_) => None,
    }
}
