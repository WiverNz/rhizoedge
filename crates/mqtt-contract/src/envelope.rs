//! Generic JSON message envelope.
use crate::{BootId, MessageId, NodeId, PROTOCOL_VERSION, Topic, UtcMillis};
use alloc::string::String;
use core::fmt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Payload discriminator.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum MessageKind {
    #[serde(rename = "telemetry.batch")]
    TelemetryBatch,
    #[serde(rename = "actuator.state")]
    ActuatorState,
    #[serde(rename = "node.events")]
    NodeEvents,
    #[serde(rename = "node.status")]
    NodeStatus,
    #[serde(rename = "node.config")]
    NodeConfig,
    #[serde(rename = "node.policy")]
    NodePolicy,
    #[serde(rename = "hub.time")]
    HubTime,
    #[serde(rename = "command.water")]
    CommandWater,
    #[serde(rename = "command.tare")]
    CommandTare,
    #[serde(rename = "command.calibrate")]
    CommandCalibrate,
    #[serde(rename = "command.light")]
    CommandLight,
    #[serde(rename = "command.result")]
    CommandResult,
    #[serde(rename = "command.result.ack")]
    CommandResultAck,
    #[serde(rename = "event.ack")]
    EventAck,
    #[serde(rename = "command.camera")]
    CommandCamera,
    #[serde(rename = "camera.captured")]
    CameraCaptured,
    #[serde(rename = "camera.grant")]
    CameraGrant,
    #[serde(rename = "camera.config")]
    CameraConfig,
    #[serde(rename = "command.manage")]
    CommandManage,
    #[serde(rename = "node.diagnostics")]
    NodeDiagnostics,
}
impl MessageKind {
    /// Expected discriminator for a topic.
    pub const fn for_topic(topic: &Topic) -> Self {
        match topic {
            Topic::Telemetry(_) => Self::TelemetryBatch,
            Topic::Actuator(_) => Self::ActuatorState,
            Topic::Events(_) => Self::NodeEvents,
            Topic::Status(_) => Self::NodeStatus,
            Topic::Config(_) => Self::NodeConfig,
            Topic::Policy(_) => Self::NodePolicy,
            Topic::Time(_) => Self::HubTime,
            Topic::CommandWater(_) => Self::CommandWater,
            Topic::CommandTare(_) => Self::CommandTare,
            Topic::CommandCalibrate(_) => Self::CommandCalibrate,
            Topic::CommandLight(_) => Self::CommandLight,
            Topic::CommandResult(_) => Self::CommandResult,
            Topic::CommandResultAck(_) => Self::CommandResultAck,
            Topic::EventsAck(_) => Self::EventAck,
            Topic::CommandCamera(_) => Self::CommandCamera,
            Topic::CameraCaptured(_) => Self::CameraCaptured,
            Topic::CameraGrant(_) => Self::CameraGrant,
            Topic::CameraConfig(_) => Self::CameraConfig,
            Topic::CommandManage(_) => Self::CommandManage,
            Topic::Diagnostics(_) => Self::NodeDiagnostics,
        }
    }
}

/// Envelope carried on every MQTT topic.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope<T> {
    /// Protocol version.
    pub v: u16,
    /// Payload discriminator.
    pub kind: MessageKind,
    /// Global deduplication key.
    pub message_id: MessageId,
    /// Node identity duplicated from the topic.
    pub node_id: NodeId,
    /// Node boot identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<BootId>,
    /// Per-boot sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
    /// Advisory Node wall time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_time_ms: Option<UtcMillis>,
    /// Node synchronization state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_synced: Option<bool>,
    /// Kind-specific payload.
    pub data: T,
}

/// Encoding failure.
#[derive(Debug)]
pub struct EncodeError(serde_json::Error);
/// Typed decode or identity failure.
#[derive(Debug)]
pub enum DecodeError {
    /// Invalid JSON or field representation.
    Json(serde_json::Error),
    /// Unsupported protocol version.
    UnsupportedVersion,
    /// Topic and payload identities differ.
    NodeMismatch,
    /// Topic and payload kinds differ.
    KindMismatch,
    /// Required envelope field absent.
    Envelope,
    /// Kind-specific semantic validation failed.
    Payload,
}
impl DecodeError {
    /// Stable metric reason label.
    pub const fn metric_reason(&self) -> &'static str {
        match self {
            Self::Json(_) => "json",
            Self::UnsupportedVersion => "version",
            Self::NodeMismatch => "node_mismatch",
            Self::KindMismatch => "kind_mismatch",
            Self::Envelope => "envelope",
            Self::Payload => "payload",
        }
    }
}
impl<T: Serialize> Envelope<T> {
    /// Serializes as JSON.
    pub fn to_json(&self) -> Result<String, EncodeError> {
        serde_json::to_string(self).map_err(EncodeError)
    }
}
impl<T: DeserializeOwned> Envelope<T> {
    /// Decodes JSON and checks version.
    pub fn from_json(bytes: &[u8]) -> Result<Self, DecodeError> {
        let value: serde_json::Value = serde_json::from_slice(bytes).map_err(DecodeError::Json)?;
        for required in ["v", "kind", "message_id", "node_id", "data"] {
            if value.get(required).is_none() {
                return Err(DecodeError::Envelope);
            }
        }
        let envelope: Self = serde_json::from_value(value).map_err(DecodeError::Json)?;
        if envelope.v != PROTOCOL_VERSION {
            return Err(DecodeError::UnsupportedVersion);
        }
        Ok(envelope)
    }
}
impl<T> Envelope<T> {
    /// Checks identity and kind against a parsed topic.
    pub fn check_topic(&self, topic: &Topic) -> Result<(), DecodeError> {
        if &self.node_id != topic.node_id() {
            return Err(DecodeError::NodeMismatch);
        }
        if self.kind != MessageKind::for_topic(topic) {
            return Err(DecodeError::KindMismatch);
        }
        Ok(())
    }
    /// Checks only the duplicated Node identity.
    pub fn check_identity(&self, id: &NodeId) -> Result<(), DecodeError> {
        if &self.node_id == id {
            Ok(())
        } else {
            Err(DecodeError::NodeMismatch)
        }
    }
}
impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MQTT decode error: {}", self.metric_reason())
    }
}
#[cfg(feature = "std")]
impl std::error::Error for EncodeError {}
#[cfg(feature = "std")]
impl std::error::Error for DecodeError {}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct Data {
        value: u8,
    }
    fn envelope() -> Envelope<Data> {
        Envelope {
            v: 1,
            kind: MessageKind::TelemetryBatch,
            message_id: MessageId::from_uuid(Uuid::nil()),
            node_id: NodeId::parse("node-01").unwrap(),
            boot_id: Some(BootId::from_uuid(Uuid::nil())),
            sequence: Some(1),
            node_time_ms: None,
            clock_synced: Some(false),
            data: Data { value: 2 },
        }
    }
    #[test]
    fn round_trip_unknown_field() {
        let json = envelope()
            .to_json()
            .unwrap()
            .replace("\"data\"", "\"future\":true,\"data\"");
        assert_eq!(
            Envelope::<Data>::from_json(json.as_bytes()).unwrap(),
            envelope()
        );
    }
    #[test]
    fn exact_rejections() {
        let mut e = envelope();
        e.v = 2;
        assert!(matches!(
            Envelope::<Data>::from_json(e.to_json().unwrap().as_bytes()),
            Err(DecodeError::UnsupportedVersion)
        ));
        assert!(matches!(
            envelope().check_topic(&Topic::Telemetry(NodeId::parse("other-01").unwrap())),
            Err(DecodeError::NodeMismatch)
        ));
        assert!(matches!(
            envelope().check_topic(&Topic::Status(NodeId::parse("node-01").unwrap())),
            Err(DecodeError::KindMismatch)
        ));
        assert!(matches!(
            Envelope::<Data>::from_json(br#"{"v":1}"#),
            Err(DecodeError::Envelope)
        ));
    }
}
