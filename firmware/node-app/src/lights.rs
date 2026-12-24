//! Grow-light channels driven by `command.light` (DFR0457 by PWM).
//!
//! - Every channel is **off at construction**, and the board's pins have
//!   external pull-downs, so reset, watchdog and boot leave lights off.
//! - A command applies only with a synchronised clock, before its expiry, and
//!   to a provisioned channel. Its level holds for its lease and the channel
//!   turns off when the lease ends unless the Hub renews it.
//! - A channel without dimming treats any level above 0 as fully on: on/off is
//!   what the lamp datasheet supports, PWM dimming must be checked first.
//! - Each channel has the Node's own limits (`rhizo_policy::light`):
//!   continuous and 24-hour on-time, a minimum dark time and a minimum time
//!   between switches. They come from compiled ceilings and USB provisioning,
//!   never from the Hub, so no command can lift them.
//! - A command older than the last one applied to its channel is refused, so
//!   a replayed or reordered command cannot switch a light back.
//! - Nothing here touches the pump, the water gate or a policy.

use crate::env::LightChannel;
use crate::ports::LightOutput;
#[allow(unused_imports)]
use crate::prelude::*;
use rhizo_mqtt_contract::UtcMillis;
use rhizo_mqtt_contract::payload::{
    ActuatorCapability, ActuatorKind, LightCommand, MeasurementKind, MeasurementPoint,
    MeasurementSample, MeasurementValue, Quality, SensorCapability, SensorId, TelemetryBatch, Unit,
};

/// Why a light command was not applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LightRefusal {
    /// Malformed level, lease or expiry.
    Malformed,
    /// The wall clock is not synchronised, so expiry cannot be checked.
    ClockNotSynced,
    /// The command expired before it arrived.
    Expired,
    /// No provisioned channel has this actuator id.
    UnknownLight,
    /// The output could not be driven; the channel was turned off.
    DriveFailed,
    /// Issued no later than the last command applied to this channel.
    Replayed,
    /// A local limit refused it; the channel is off.
    Limit(rhizo_policy::light::GuardRefusal),
}

struct Slot {
    config: LightChannel,
    actuator_id: SensorId,
    output: Box<dyn LightOutput>,
    level: u8,
    lease_until_ms: u64,
    faulted: bool,
    guard: rhizo_policy::light::LightGuard,
    last_issued_ms: i64,
    limited: Option<rhizo_policy::light::GuardRefusal>,
}

/// Every provisioned light channel.
pub struct LightBank {
    slots: Vec<Slot>,
}

fn light_id(channel: u8) -> SensorId {
    SensorId::parse(&format!("light-{channel}")).unwrap_or_else(|_| unreachable!("valid id"))
}

impl LightBank {
    /// Takes ownership of the board's outputs and turns every one off.
    /// `outputs[i]` is board channel `i + 1`; unprovisioned outputs stay off.
    pub fn new(config: &[LightChannel], mut outputs: Vec<Box<dyn LightOutput>>) -> Self {
        for output in &mut outputs {
            output.off();
        }
        let mut slots = Vec::new();
        for (index, output) in outputs.into_iter().enumerate() {
            let channel = u8::try_from(index + 1).unwrap_or(u8::MAX);
            if let Some(c) = config.iter().find(|c| c.channel == channel) {
                slots.push(Slot {
                    config: *c,
                    actuator_id: light_id(channel),
                    output,
                    level: 0,
                    lease_until_ms: 0,
                    faulted: false,
                    // Monotonic time starts at boot, and the boot counts as
                    // the last switch.
                    guard: rhizo_policy::light::LightGuard::new(c.limits(), 0),
                    last_issued_ms: i64::MIN,
                    limited: None,
                });
            }
        }
        Self { slots }
    }

    /// Applies a command at monotonic time `now_ms` and wall time `wall`.
    pub fn handle(
        &mut self,
        command: &LightCommand,
        wall: Option<UtcMillis>,
        now_ms: u64,
    ) -> Result<u8, LightRefusal> {
        command.validate().map_err(|_| LightRefusal::Malformed)?;
        let wall = wall.ok_or(LightRefusal::ClockNotSynced)?;
        if command.expires_at_ms <= wall {
            return Err(LightRefusal::Expired);
        }
        let slot = self
            .slots
            .iter_mut()
            .find(|s| s.actuator_id == command.actuator_id)
            .ok_or(LightRefusal::UnknownLight)?;
        if command.issued_at_ms.0 <= slot.last_issued_ms {
            return Err(LightRefusal::Replayed);
        }
        slot.last_issued_ms = command.issued_at_ms.0;
        let level = match (slot.config.dimming, command.output_percent) {
            (_, 0) => 0,
            (true, level) => level.min(100),
            (false, _) => 100,
        };
        if let Err(limit) = slot.guard.request(level > 0, now_ms) {
            slot.output.off();
            slot.level = 0;
            slot.lease_until_ms = 0;
            slot.limited = Some(limit);
            return Err(LightRefusal::Limit(limit));
        }
        slot.limited = None;
        if slot.output.set_permille(u16::from(level) * 10).is_err() {
            let _ = slot.guard.request(false, now_ms);
            slot.output.off();
            slot.level = 0;
            slot.faulted = true;
            return Err(LightRefusal::DriveFailed);
        }
        slot.faulted = false;
        slot.level = level;
        slot.lease_until_ms = if level == 0 {
            0
        } else {
            now_ms.saturating_add(u64::from(command.lease_seconds) * 1000)
        };
        Ok(level)
    }

    /// Turns off every channel whose lease has ended or whose limit is reached.
    pub fn tick(&mut self, now_ms: u64) {
        for slot in &mut self.slots {
            if let Some(limit) = slot.guard.tick(now_ms) {
                slot.limited = Some(limit);
                slot.output.off();
                slot.level = 0;
            } else if slot.level > 0 && now_ms >= slot.lease_until_ms {
                let _ = slot.guard.request(false, now_ms);
                slot.output.off();
                slot.level = 0;
            }
        }
    }

    /// The local limit that last turned a channel off or refused it, until
    /// the next accepted command.
    #[must_use]
    pub fn limited(&self, channel: u8) -> Option<rhizo_policy::light::GuardRefusal> {
        self.slots
            .iter()
            .find(|s| s.config.channel == channel)
            .and_then(|s| s.limited)
    }

    /// Turns everything off, for a shutdown or a fault.
    pub fn all_off(&mut self) {
        for slot in &mut self.slots {
            // The guard is not told: its clock may be unknown here, and an
            // unrecorded off only makes the next "on" wait longer.
            slot.output.off();
            slot.level = 0;
            slot.lease_until_ms = 0;
        }
    }

    /// The level a channel is driven at.
    #[must_use]
    pub fn level(&self, channel: u8) -> Option<u8> {
        self.slots
            .iter()
            .find(|s| s.config.channel == channel)
            .map(|s| s.level)
    }

    /// Declared actuators.
    #[must_use]
    pub fn actuators(&self) -> Vec<ActuatorCapability> {
        self.slots
            .iter()
            .map(|s| ActuatorCapability {
                actuator_id: s.actuator_id.clone(),
                kind: ActuatorKind::GrowLight,
                present: true,
                healthy: !s.faulted,
                hardware: rhizo_mqtt_contract::payload::ComponentHardware::unverifiable("pwm"),
                supply_switch: None,
            })
            .collect()
    }

    /// The output-level sensors, one per channel.
    #[must_use]
    pub fn sensors(&self) -> Vec<SensorCapability> {
        self.slots
            .iter()
            .map(|s| SensorCapability {
                sensor_id: SensorId::parse(&format!("out-{}", s.actuator_id.as_str()))
                    .unwrap_or_else(|_| unreachable!("valid id")),
                point: MeasurementPoint::parse(s.actuator_id.as_str())
                    .unwrap_or_else(|_| unreachable!("valid point")),
                kinds: vec![MeasurementKind::LightOutput],
                present: true,
                healthy: !s.faulted,
                errors: 0,
                calibrated: None,
                hardware: rhizo_mqtt_contract::payload::ComponentHardware::unverifiable("pwm"),
            })
            .collect()
    }

    /// Appends each channel's applied level.
    pub fn append(&self, batch: &mut TelemetryBatch) {
        for (s, sensor) in self.slots.iter().zip(self.sensors()) {
            batch.samples.push(MeasurementSample {
                point: sensor.point,
                kind: MeasurementKind::LightOutput,
                value: Some(MeasurementValue::Scalar(f64::from(s.level))),
                unit: Unit::Percent,
                quality: if s.faulted {
                    Quality::Suspect
                } else {
                    Quality::Ok
                },
                sensor_id: Some(sensor.sensor_id),
                calibration_ref: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::PumpError;
    use core::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct Recorder(Rc<RefCell<Vec<i32>>>, bool);
    impl LightOutput for Recorder {
        fn set_permille(&mut self, permille: u16) -> Result<(), PumpError> {
            if self.1 {
                return Err(PumpError::DriveFailed);
            }
            self.0.borrow_mut().push(i32::from(permille));
            Ok(())
        }
        fn off(&mut self) {
            self.0.borrow_mut().push(-1);
        }
    }

    /// Monotonic time past the boot's switch interval.
    const T0: u64 = 60_000;

    fn command(actuator: &str, output: u8, lease: u32, issued: i64, expires: i64) -> LightCommand {
        LightCommand {
            command_id: rhizo_mqtt_contract::CommandId::from_uuid(uuid::Uuid::nil()),
            actuator_id: SensorId::parse(actuator).unwrap(),
            output_percent: output,
            lease_seconds: lease,
            issued_at_ms: UtcMillis(issued),
            expires_at_ms: UtcMillis(expires),
        }
    }

    fn channel(channel: u8, dimming: bool) -> LightChannel {
        LightChannel {
            channel,
            dimming,
            ..LightChannel::default()
        }
    }

    #[test]
    fn lights_start_off_follow_leases_and_stay_independent() {
        let (a, b, c) = (
            Recorder::default(),
            Recorder::default(),
            Recorder::default(),
        );
        let config = [channel(1, false), channel(2, true)];
        let mut bank = LightBank::new(
            &config,
            vec![
                Box::new(a.clone()),
                Box::new(b.clone()),
                Box::new(c.clone()),
            ],
        );
        // Every output, provisioned or not, was turned off first.
        for r in [&a, &b, &c] {
            assert_eq!(*r.0.borrow(), [-1]);
        }
        assert_eq!(bank.actuators().len(), 2);
        let now = Some(UtcMillis(1_000));
        assert_eq!(
            bank.handle(&command("light-1", 40, 60, 1, 2_000), now, T0 - 1),
            Err(LightRefusal::Limit(
                rhizo_policy::light::GuardRefusal::TooSoon
            )),
            "the boot counts as a switch"
        );
        assert_eq!(
            bank.handle(&command("light-1", 40, 60, 2, 2_000), now, T0),
            Ok(100),
            "no dimming: on"
        );
        assert_eq!(
            bank.handle(&command("light-2", 40, 120, 2, 2_000), now, T0),
            Ok(40)
        );
        assert_eq!(*b.0.borrow(), [-1, 400]);
        assert_eq!(
            bank.handle(&command("light-1", 0, 60, 2, 2_000), now, T0),
            Err(LightRefusal::Replayed),
            "not newer than the last one applied"
        );
        assert_eq!(
            bank.handle(&command("light-3", 40, 60, 3, 2_000), now, T0),
            Err(LightRefusal::UnknownLight)
        );
        assert_eq!(
            bank.handle(&command("light-1", 40, 60, 3, 2_000), None, T0),
            Err(LightRefusal::ClockNotSynced)
        );
        assert_eq!(
            bank.handle(&command("light-1", 40, 60, 3, 1_000), now, T0),
            Err(LightRefusal::Expired)
        );
        assert_eq!(
            bank.handle(&command("light-1", 101, 60, 3, 2_000), now, T0),
            Err(LightRefusal::Malformed)
        );
        bank.tick(T0 + 59_999);
        assert_eq!((bank.level(1), bank.level(2)), (Some(100), Some(40)));
        bank.tick(T0 + 60_000);
        assert_eq!(
            (bank.level(1), bank.level(2)),
            (Some(0), Some(40)),
            "light-1 lease over"
        );
        bank.tick(T0 + 120_000);
        assert_eq!(bank.level(2), Some(0));
        let mut batch = TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::nil(),
            samples: vec![],
        };
        bank.append(&mut batch);
        assert_eq!(batch.samples.len(), 2);
        assert!(batch.samples.iter().all(|s| s.validate().is_valid()));
    }

    #[test]
    fn local_limits_turn_a_light_off_and_the_hub_cannot_lift_them() {
        let out = Recorder::default();
        let mut bank = LightBank::new(
            &[LightChannel {
                max_on_minutes: Some(60),
                ..channel(1, false)
            }],
            vec![Box::new(out.clone())],
        );
        let wall = Some(UtcMillis(1_000));
        let mut issued = 0;
        let mut renew = |bank: &mut LightBank, at: u64| {
            issued += 1;
            bank.handle(&command("light-1", 100, 180, issued, 1_000_000), wall, at)
        };
        assert_eq!(renew(&mut bank, T0), Ok(100));
        // Renewed every minute, the lease never ends, but the hour does.
        let mut t = T0;
        while t < T0 + 3_600_000 {
            t += 60_000;
            bank.tick(t);
            if t < T0 + 3_600_000 {
                assert_eq!(renew(&mut bank, t), Ok(100), "{t}");
            }
        }
        assert_eq!(bank.level(1), Some(0));
        assert_eq!(
            bank.limited(1),
            Some(rhizo_policy::light::GuardRefusal::ContinuousLimit)
        );
        assert_eq!(out.0.borrow().last(), Some(&-1));
    }

    #[test]
    fn a_failed_output_turns_the_channel_off_and_reports_it() {
        let broken = Recorder(Rc::default(), true);
        let mut bank = LightBank::new(&[channel(1, true)], vec![Box::new(broken.clone())]);
        assert_eq!(
            bank.handle(
                &command("light-1", 50, 60, 1, 2_000),
                Some(UtcMillis(1_000)),
                T0
            ),
            Err(LightRefusal::DriveFailed)
        );
        assert_eq!(bank.level(1), Some(0));
        assert!(!bank.actuators()[0].healthy);
        assert_eq!(broken.0.borrow().last(), Some(&-1));
    }
}
