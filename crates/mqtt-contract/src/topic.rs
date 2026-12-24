//! Central MQTT v1 topic grammar and delivery metadata.
use crate::NodeId;
use alloc::{string::String, vec::Vec};
use core::{fmt, str::FromStr};

/// MQTT QoS supported by the v1 contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Qos {
    /// At-least-once delivery.
    One,
}
/// Required publication flags for a topic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TopicMetadata {
    /** Required QoS. */
    pub qos: Qos,
    /** Required retain flag. */
    pub retained: bool,
}
/// Every MQTT v1 topic (twenty concrete topic forms).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Topic {
    Telemetry(NodeId),
    Actuator(NodeId),
    Events(NodeId),
    Status(NodeId),
    Config(NodeId),
    Policy(NodeId),
    Time(NodeId),
    CommandWater(NodeId),
    CommandTare(NodeId),
    CommandCalibrate(NodeId),
    /** Light channel level with a lease (§5.15). */
    CommandLight(NodeId),
    CommandResult(NodeId),
    CommandResultAck(NodeId),
    EventsAck(NodeId),
    /** Take or check a picture (PRD 200). */
    CommandCamera(NodeId),
    /** A Node announces a picture. */
    CameraCaptured(NodeId),
    /** The Hub's upload grant. */
    CameraGrant(NodeId),
    /** Camera settings, retained, with their own version. */
    CameraConfig(NodeId),
    /** Firmware update, rollback and diagnostics (§5.17). */
    CommandManage(NodeId),
    /** A Node's answer to a `diagnostics` command. */
    Diagnostics(NodeId),
}
/// Topic parse failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TopicError {
    Malformed,
    UnsupportedVersion,
    InvalidNodeId,
    UnknownSuffix,
}
impl Topic {
    /// Hub wildcard subscription.
    pub const HUB_SUBSCRIPTION: &'static str = "rhizo/v1/nodes/+/#";
    /// Narrow Node-to-Hub wildcard filters.
    ///
    /// These are equivalent to the normative subtree subscription for all v1
    /// Node-originated forms, while excluding every Hub-to-Node topic.
    pub const HUB_SUBSCRIPTIONS: [&'static str; 7] = [
        "rhizo/v1/nodes/+/diagnostics",
        "rhizo/v1/nodes/+/camera/captured",
        "rhizo/v1/nodes/+/telemetry",
        "rhizo/v1/nodes/+/actuator",
        "rhizo/v1/nodes/+/events",
        "rhizo/v1/nodes/+/status",
        "rhizo/v1/nodes/+/commands/result",
    ];
    /// The thirteen subscriptions a Node MUST establish, in protocol §3 order.
    ///
    /// **Exact topics, never a wildcard.** `commands/+` would also match
    /// `commands/result`, which the Node itself publishes, and MQTT 3.1.1 has
    /// no subscription-level "no local" option to suppress that. A Node would
    /// then be delivered every result it had just sent, and the rule "MUST NOT
    /// subscribe to `commands/result`" would be unenforceable rather than merely
    /// unenforced. Naming the three command topics costs two extra SUBSCRIBE
    /// entries and removes the seam entirely.
    ///
    /// `commands/result/ack` is a Hub-to-Node topic and is subscribed to;
    /// `commands/result` is not, and the two are distinct exact topics, so the
    /// Node never receives its own output. `telemetry`, `actuator`, `events`,
    /// `status`, and `commands/result` are absent deliberately: a Node
    /// publishes those. Returning the complete set
    /// as one value is what lets a reconnect restore *exactly* these, rather
    /// than whichever subset a call site remembered.
    ///
    /// The cost of the exact form is that a command kind added in a later v1
    /// revision is not received until the Node names it. That is the safer
    /// failure: an unreceived command is a command not executed, whereas a
    /// wildcard that silently delivered the Node its own output is a live
    /// seam in the one topic tree that carries actuation.
    pub fn node_subscriptions(node_id: &NodeId) -> [String; 13] {
        [
            Self::Config(node_id.clone()).as_string(),
            Self::Policy(node_id.clone()).as_string(),
            Self::Time(node_id.clone()).as_string(),
            Self::CommandWater(node_id.clone()).as_string(),
            Self::CommandTare(node_id.clone()).as_string(),
            Self::CommandCalibrate(node_id.clone()).as_string(),
            Self::CommandLight(node_id.clone()).as_string(),
            Self::CommandResultAck(node_id.clone()).as_string(),
            Self::EventsAck(node_id.clone()).as_string(),
            Self::CommandCamera(node_id.clone()).as_string(),
            Self::CameraGrant(node_id.clone()).as_string(),
            Self::CameraConfig(node_id.clone()).as_string(),
            Self::CommandManage(node_id.clone()).as_string(),
        ]
    }
    /// Builds the exact wire topic.
    pub fn as_string(&self) -> String {
        let (id, suffix) = match self {
            Self::Telemetry(i) => (i, "telemetry"),
            Self::Actuator(i) => (i, "actuator"),
            Self::Events(i) => (i, "events"),
            Self::Status(i) => (i, "status"),
            Self::Config(i) => (i, "config"),
            Self::Policy(i) => (i, "policy"),
            Self::Time(i) => (i, "time"),
            Self::CommandWater(i) => (i, "commands/water"),
            Self::CommandTare(i) => (i, "commands/tare"),
            Self::CommandCalibrate(i) => (i, "commands/calibrate"),
            Self::CommandLight(i) => (i, "commands/light"),
            Self::CommandResult(i) => (i, "commands/result"),
            Self::CommandResultAck(i) => (i, "commands/result/ack"),
            Self::EventsAck(i) => (i, "events/ack"),
            Self::CommandCamera(i) => (i, "commands/camera"),
            Self::CameraCaptured(i) => (i, "camera/captured"),
            Self::CameraGrant(i) => (i, "camera/grant"),
            Self::CameraConfig(i) => (i, "camera/config"),
            Self::CommandManage(i) => (i, "commands/manage"),
            Self::Diagnostics(i) => (i, "diagnostics"),
        };
        alloc::format!("rhizo/v1/nodes/{id}/{suffix}")
    }
    /// Parses and validates a topic.
    pub fn parse(value: &str) -> Result<Self, TopicError> {
        let parts: Vec<_> = value.split('/').collect();
        if parts.len() < 5 || parts[0] != "rhizo" || parts[2] != "nodes" {
            return Err(TopicError::Malformed);
        }
        if parts[1] != "v1" {
            return Err(TopicError::UnsupportedVersion);
        }
        let id = NodeId::parse(parts[3]).map_err(|_| TopicError::InvalidNodeId)?;
        match parts[4..] {
            ["telemetry"] => Ok(Self::Telemetry(id)),
            ["actuator"] => Ok(Self::Actuator(id)),
            ["events"] => Ok(Self::Events(id)),
            ["status"] => Ok(Self::Status(id)),
            ["config"] => Ok(Self::Config(id)),
            ["policy"] => Ok(Self::Policy(id)),
            ["time"] => Ok(Self::Time(id)),
            ["commands", "water"] => Ok(Self::CommandWater(id)),
            ["commands", "tare"] => Ok(Self::CommandTare(id)),
            ["commands", "calibrate"] => Ok(Self::CommandCalibrate(id)),
            ["commands", "light"] => Ok(Self::CommandLight(id)),
            ["commands", "result"] => Ok(Self::CommandResult(id)),
            ["commands", "result", "ack"] => Ok(Self::CommandResultAck(id)),
            ["events", "ack"] => Ok(Self::EventsAck(id)),
            ["commands", "camera"] => Ok(Self::CommandCamera(id)),
            ["camera", "captured"] => Ok(Self::CameraCaptured(id)),
            ["camera", "grant"] => Ok(Self::CameraGrant(id)),
            ["camera", "config"] => Ok(Self::CameraConfig(id)),
            ["commands", "manage"] => Ok(Self::CommandManage(id)),
            ["diagnostics"] => Ok(Self::Diagnostics(id)),
            _ => Err(TopicError::UnknownSuffix),
        }
    }
    /// Returns the Node scoped by this topic.
    pub fn node_id(&self) -> &NodeId {
        match self {
            Self::Telemetry(i)
            | Self::Actuator(i)
            | Self::Events(i)
            | Self::Status(i)
            | Self::Config(i)
            | Self::Policy(i)
            | Self::Time(i)
            | Self::CommandWater(i)
            | Self::CommandTare(i)
            | Self::CommandCalibrate(i)
            | Self::CommandLight(i)
            | Self::CommandResult(i)
            | Self::CommandResultAck(i)
            | Self::EventsAck(i)
            | Self::CommandCamera(i)
            | Self::CameraCaptured(i)
            | Self::CameraGrant(i)
            | Self::CameraConfig(i)
            | Self::CommandManage(i)
            | Self::Diagnostics(i) => i,
        }
    }
    /// Returns required QoS and retention.
    pub const fn metadata(&self) -> TopicMetadata {
        TopicMetadata {
            qos: Qos::One,
            retained: matches!(
                self,
                Self::Status(_) | Self::Config(_) | Self::Policy(_) | Self::CameraConfig(_)
            ),
        }
    }
}
impl fmt::Display for Topic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_string())
    }
}
impl FromStr for Topic {
    type Err = TopicError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}
impl fmt::Display for TopicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid MQTT topic: {self:?}")
    }
}
#[cfg(feature = "std")]
impl std::error::Error for TopicError {}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    #[test]
    fn exact_round_trips_and_flags() {
        let id = NodeId::parse("node-01").unwrap();
        let cases = [
            (Topic::Telemetry(id.clone()), "telemetry", false),
            (Topic::Actuator(id.clone()), "actuator", false),
            (Topic::Events(id.clone()), "events", false),
            (Topic::Status(id.clone()), "status", true),
            (Topic::Config(id.clone()), "config", true),
            (Topic::Policy(id.clone()), "policy", true),
            (Topic::Time(id.clone()), "time", false),
            (Topic::CommandWater(id.clone()), "commands/water", false),
            (Topic::CommandTare(id.clone()), "commands/tare", false),
            (
                Topic::CommandCalibrate(id.clone()),
                "commands/calibrate",
                false,
            ),
            (Topic::CommandResult(id.clone()), "commands/result", false),
            (
                Topic::CommandResultAck(id.clone()),
                "commands/result/ack",
                false,
            ),
            (Topic::EventsAck(id.clone()), "events/ack", false),
            (Topic::CommandManage(id.clone()), "commands/manage", false),
            (Topic::Diagnostics(id), "diagnostics", false),
        ];
        for (topic, suffix, retained) in cases {
            assert_eq!(
                topic.as_string(),
                format!("rhizo/v1/nodes/node-01/{suffix}")
            );
            assert_eq!(Topic::parse(&topic.as_string()).unwrap(), topic);
            assert_eq!(
                topic.metadata(),
                TopicMetadata {
                    qos: Qos::One,
                    retained
                }
            );
        }
    }
    /// An acknowledgement is a statement about one moment, and retaining it
    /// would make the broker repeat that statement to a Node that reconnects
    /// much later - after which the Node would delete history the Hub may
    /// since have lost. Protocol §5.13: `event.ack` is never retained.
    #[test]
    fn an_acknowledgement_is_never_retained() {
        let id = NodeId::parse("node-01").unwrap();
        for ack in [Topic::EventsAck(id.clone()), Topic::CommandResultAck(id)] {
            assert!(
                !ack.metadata().retained,
                "a retained {ack} would be replayed at every reconnect"
            );
        }
    }

    /// `commands/result/ack` is subscribed to and `commands/result` is not, and
    /// the two must stay distinct exact topics.
    ///
    /// This is the one place the new topic could go wrong: a Node that ended
    /// up subscribed to its own results would be back in the seam the exact
    /// subscriptions were introduced to close.
    #[test]
    fn the_result_acknowledgement_is_not_the_result_topic() {
        let id = NodeId::parse("node-01").unwrap();
        let result = Topic::CommandResult(id.clone()).as_string();
        let ack = Topic::CommandResultAck(id.clone()).as_string();
        assert_ne!(result, ack);
        assert_eq!(Topic::parse(&ack).unwrap(), Topic::CommandResultAck(id));
        let subs = Topic::node_subscriptions(&NodeId::parse("node-01").unwrap());
        assert!(subs.contains(&ack));
        assert!(!subs.contains(&result));
    }

    /// Protocol §3 "Subscriptions": exactly thirteen **exact** topics, and no
    /// wildcard that could reach the Node's own output.
    #[test]
    fn node_subscribes_to_exactly_the_normative_topics() {
        let id = NodeId::parse("node-01").unwrap();
        let subs = Topic::node_subscriptions(&id);
        assert_eq!(
            subs,
            [
                "rhizo/v1/nodes/node-01/config",
                "rhizo/v1/nodes/node-01/policy",
                "rhizo/v1/nodes/node-01/time",
                "rhizo/v1/nodes/node-01/commands/water",
                "rhizo/v1/nodes/node-01/commands/tare",
                "rhizo/v1/nodes/node-01/commands/calibrate",
                "rhizo/v1/nodes/node-01/commands/light",
                "rhizo/v1/nodes/node-01/commands/result/ack",
                "rhizo/v1/nodes/node-01/events/ack",
                "rhizo/v1/nodes/node-01/commands/camera",
                "rhizo/v1/nodes/node-01/camera/grant",
                "rhizo/v1/nodes/node-01/camera/config",
                "rhizo/v1/nodes/node-01/commands/manage",
            ]
            .map(String::from)
        );
        for published_by_the_node in [
            Topic::CommandResult(id.clone()),
            Topic::Telemetry(id.clone()),
            Topic::Actuator(id.clone()),
            Topic::Events(id.clone()),
            Topic::CameraCaptured(id.clone()),
            Topic::Status(id),
        ] {
            assert!(
                !subs.contains(&published_by_the_node.as_string()),
                "a Node must not subscribe to {published_by_the_node}"
            );
        }
    }

    /// The property the exact form exists to guarantee: no subscription can
    /// match anything the Node publishes.
    ///
    /// Checked as "contains no wildcard" rather than only as string inequality,
    /// because the failure being removed was a *wildcard that matched* - which
    /// an equality check would not have caught.
    #[test]
    fn no_node_subscription_can_match_a_topic_the_node_publishes() {
        let id = NodeId::parse("node-01").unwrap();
        let published = [
            Topic::Telemetry(id.clone()),
            Topic::Actuator(id.clone()),
            Topic::Events(id.clone()),
            Topic::Status(id.clone()),
            Topic::CommandResult(id.clone()),
            Topic::CameraCaptured(id.clone()),
        ];
        for filter in Topic::node_subscriptions(&id) {
            assert!(
                !filter.contains('+') && !filter.contains('#'),
                "{filter} is a wildcard; only an exact topic cannot over-match"
            );
            for topic in &published {
                assert_ne!(
                    filter,
                    topic.as_string(),
                    "a Node subscription reaches its own {topic}"
                );
            }
        }
    }

    #[test]
    fn malformed_rejected() {
        for s in [
            "",
            "rhizo/v2/nodes/abc/status",
            "rhizo/v1/nodes/x%23/status",
            "rhizo/v1/nodes/abc/nope",
            "rhizo/v1/nodes",
        ] {
            assert!(Topic::parse(s).is_err(), "{s}");
        }
    }
}
