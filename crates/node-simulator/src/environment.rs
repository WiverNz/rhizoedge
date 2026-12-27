//! The pot, the reservoir, and the generator that perturbs their readings.
//!
//! Holds the four physical models together and routes a delivery through them
//! in the order the physics requires: the tank supplies what it can, the soil
//! keeps what fits and drains the rest, and the scale gains exactly what the
//! soil kept.

use crate::cli::Cli;
use crate::model::{
    EcModel, EcParams, SoilModel, SoilParams, TankModel, TankParams, WeightModel, WeightParams,
};
use crate::rng::SplitMix64;

/// Water mass held by a pot at a given moisture, used to seed the scale so the
/// two models start out consistent with each other.
fn initial_water_g(soil: &SoilParams, vwc: f64) -> f64 {
    soil.pot_volume_ml * soil.soil_factor * vwc / 100.0
}

/// What a delivery actually did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Delivered {
    /// Volume the pump moved out of the reservoir. This is what the command
    /// result reports and what counts against the daily budget.
    pub delivered_ml: f64,
    /// Volume the soil kept.
    pub retained_ml: f64,
    /// Volume that ran straight through and will never be measured.
    pub drained_ml: f64,
}

/// The simulated world around one plant.
#[derive(Clone, Debug)]
pub struct Environment {
    /// Soil moisture and temperature.
    pub soil: SoilModel,
    /// The pot on its scale.
    pub weight: WeightModel,
    /// The reservoir and its leak sensor.
    pub tank: TankModel,
    /// The conductivity probe.
    pub ec: EcModel,
    /// The pack, where the Node has one. Telemetry only (ADR-018 section 7).
    pub battery: crate::model::battery::BatteryModel,
    /// Grow-light channels and the light on the canopy.
    pub lights: crate::model::light::LightModel,
    /// The rain gauge and the rain on it.
    pub rain: crate::model::rain::RainModel,
    /// A load-cell scale on a NAU7802 channel A, `scale-0` (reservoir by
    /// default).
    pub scale: crate::model::scale::ScaleModel,
    /// Every other scale component (`scale-1`, `scale-64`..), generic until
    /// a test gives it a role.
    pub scales: std::collections::BTreeMap<String, crate::model::scale::ScaleModel>,
    /// A virtual USB power bank, where the Node runs from one (PRD 210).
    /// Kept here because the bank, like the plant, outlives a reboot.
    pub power_bank: Option<crate::model::power_bank::PowerBank>,
    /// A battery behind a fuel gauge (ADR-036), outliving a reboot too.
    pub gauge: Option<crate::model::gauge::GaugeModel>,
    /// The deterministic generator every reading draws its noise from.
    pub rng: SplitMix64,
    /// Whether readings carry Gaussian noise.
    pub noise: bool,
}

impl Environment {
    /// Builds the world from validated command-line settings.
    #[must_use]
    pub fn from_cli(cli: &Cli) -> Self {
        let soil_params = SoilParams {
            drying_rate_per_hour: cli.drying_rate,
            pot_volume_ml: cli.pot_volume_ml,
            ..SoilParams::default()
        };
        let tank_params = TankParams {
            capacity_ml: cli.tank_capacity_ml,
            ..TankParams::default()
        };
        Self {
            weight: WeightModel::new(
                WeightParams::default(),
                initial_water_g(&soil_params, cli.initial_moisture),
            ),
            soil: SoilModel::new(soil_params, cli.initial_moisture),
            tank: TankModel::new(tank_params, 100.0),
            ec: EcModel::new(EcParams::default()),
            battery: crate::model::battery::BatteryModel::new(
                crate::model::battery::BatteryParams::default(),
                100.0,
            ),
            lights: crate::model::light::LightModel::with_daylight(cli.daylight_ppfd),
            rain: crate::model::rain::RainModel::new(
                cli.rain_mm_per_hour,
                cli.rain_catch_ml_per_mm,
            ),
            scale: crate::model::scale::ScaleModel::new(crate::model::scale::ScaleParams::default()),
            scales: std::collections::BTreeMap::new(),
            power_bank: cli.power_bank_wh.map(|rated_wh| {
                crate::model::power_bank::PowerBank::new(
                    crate::model::power_bank::PowerBankParams {
                        rated_wh,
                        efficiency: cli.power_bank_efficiency,
                        output_volts: 5.0,
                        awake_ma: cli.awake_ma,
                        asleep_ma: cli.asleep_ma,
                        auto_off_below_ma: cli.power_bank_auto_off_ma,
                        auto_off_after_ms: cli.power_bank_auto_off_seconds.saturating_mul(1000),
                    },
                )
            }),
            gauge: cli.battery_gauge.as_deref().and_then(|key| {
                let mut g = crate::model::gauge::GaugeModel::new(
                    key,
                    cli.gauge_capacity_mah,
                    cli.gauge_percent,
                    cli.awake_ma,
                    cli.asleep_ma,
                )?;
                if g.version.is_some() {
                    g.version = Some(cli.gauge_version);
                }
                Some(g)
            }),
            rng: SplitMix64::new(cli.seed),
            noise: !cli.no_noise,
        }
    }

    /// The scale model behind a component id, created on first use.
    pub fn scale_mut(&mut self, id: &str) -> &mut crate::model::scale::ScaleModel {
        if id == "scale-0" {
            return &mut self.scale;
        }
        self.scales.entry(id.to_owned()).or_insert_with(|| {
            let mut s = crate::model::scale::ScaleModel::new(
                crate::model::scale::ScaleParams::for_component(id),
            );
            s.role = crate::model::scale::ScaleRole::Generic;
            s
        })
    }

    /// Every scale model, by component id.
    pub fn scales_mut(&mut self) -> impl Iterator<Item = &mut crate::model::scale::ScaleModel> {
        core::iter::once(&mut self.scale).chain(self.scales.values_mut())
    }

    /// Mass of the pot as the plant scale carries it.
    #[must_use]
    pub fn pot_g(&self) -> f64 {
        self.weight.params().dry_weight_g + self.weight.water_g()
    }

    /// Advances every model by elapsed virtual time.
    pub fn step(&mut self, dt_ms: u64) {
        self.soil.step(dt_ms);
        self.weight.step(dt_ms);
        self.ec.step(dt_ms);
        self.lights.step(dt_ms);
        self.rain.step(dt_ms);
        self.scale.step(dt_ms);
        for s in self.scales.values_mut() {
            s.step(dt_ms);
        }
        // Rain that reaches the pot wets it like water, never the reservoir.
        let ml = self.rain.take_pot_ml();
        if ml > 0.0 {
            let split = self.soil.deliver(ml);
            self.weight.deliver(split.retained_ml);
        }
    }

    /// Air temperature: a room at 22 °C, warmed slightly by lit lamps.
    #[must_use]
    pub fn air_temperature_c(&self) -> f64 {
        22.0 + 0.8 * self.lights.load()
    }

    /// Relative humidity of the room air.
    #[must_use]
    pub fn air_humidity_rh(&self) -> f64 {
        (55.0 - 2.0 * self.lights.load()).clamp(0.0, 100.0)
    }

    /// Runs water from the reservoir into the pot.
    ///
    /// `deliver_water` is the *physical* path and knows nothing about
    /// permission: whether a dose may happen at all is decided by
    /// `rhizo_mqtt_contract::validate_water_command` before this is reached
    /// (M2-008). Keeping the two apart is what makes the single-call-site
    /// property checkable - this function is not a second gate, and must never
    /// become one.
    pub fn deliver_water(&mut self, requested_ml: f64) -> Delivered {
        let delivered_ml = self.tank.draw(requested_ml);
        let split = self.soil.deliver(delivered_ml);
        self.weight.deliver(split.retained_ml);
        self.scale.deliver(delivered_ml);
        for s in self.scales.values_mut() {
            s.deliver(delivered_ml);
        }
        Delivered {
            delivered_ml,
            retained_ml: split.retained_ml,
            drained_ml: split.drained_ml,
        }
    }

    /// Runs the pump without moving water, for the `pump-no-delivery` fault.
    ///
    /// The reservoir does not fall, the soil does not wet, and the scale does
    /// not move - which is exactly the signature the weight-based no-delivery
    /// detection of M6-017 has to find.
    pub const fn deliver_nothing(&self) -> Delivered {
        Delivered {
            delivered_ml: 0.0,
            retained_ml: 0.0,
            drained_ml: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::cli;

    #[test]
    fn the_scale_and_the_soil_start_out_consistent() {
        let environment = Environment::from_cli(&cli(&[
            "--initial-moisture",
            "40",
            "--pot-volume-ml",
            "2500",
        ]));
        assert_eq!(environment.soil.true_vwc(), 40.0);
        assert_eq!(
            environment.weight.water_g(),
            1_000.0,
            "40 % of 2500 ml is 1000 g of water"
        );
    }

    #[test]
    fn a_delivery_moves_water_from_the_tank_to_the_pot() {
        let mut environment = Environment::from_cli(&cli(&["--initial-moisture", "20"]));
        let tank_before = environment.tank.remaining_ml();
        let weight_before = environment.weight.water_g();

        let delivered = environment.deliver_water(50.0);

        assert_eq!(delivered.delivered_ml, 50.0);
        assert_eq!(delivered.drained_ml, 0.0);
        assert_eq!(environment.tank.remaining_ml(), tank_before - 50.0);
        assert_eq!(environment.weight.water_g(), weight_before + 50.0);
        assert_eq!(
            environment.soil.true_vwc(),
            20.0,
            "and the moisture reading still lags"
        );
    }

    #[test]
    fn an_empty_tank_delivers_only_what_it_has() {
        let mut environment = Environment::from_cli(&cli(&["--initial-moisture", "20"]));
        environment.tank.set_percent(0.5); // 10 ml at the default capacity
        let delivered = environment.deliver_water(80.0);
        assert_eq!(delivered.delivered_ml, 10.0);
        assert_eq!(environment.tank.remaining_ml(), 0.0);
    }

    #[test]
    fn water_beyond_field_capacity_leaves_the_pot_entirely() {
        let mut environment = Environment::from_cli(&cli(&["--initial-moisture", "44"]));
        let weight_before = environment.weight.water_g();
        let delivered = environment.deliver_water(80.0);
        assert!(delivered.drained_ml > 0.0);
        assert!(
            (environment.weight.water_g() - weight_before - delivered.retained_ml).abs() < 1e-9,
            "the scale gains only what the soil kept; drained water is gone"
        );
    }

    #[test]
    fn a_pump_that_delivers_nothing_leaves_every_model_untouched() {
        let environment = Environment::from_cli(&cli(&[]));
        let before = (
            environment.tank.remaining_ml(),
            environment.weight.water_g(),
            environment.soil.true_vwc(),
        );
        let delivered = environment.deliver_nothing();
        assert_eq!(delivered.delivered_ml, 0.0);
        assert_eq!(
            (
                environment.tank.remaining_ml(),
                environment.weight.water_g(),
                environment.soil.true_vwc()
            ),
            before
        );
    }

    #[test]
    fn the_whole_environment_is_deterministic_for_a_seed() {
        let run = || {
            let mut environment = Environment::from_cli(&cli(&["--seed", "99"]));
            let mut readings = Vec::new();
            for i in 0..100 {
                if i == 20 {
                    environment.deliver_water(60.0);
                }
                environment.step(60_000);
                let noise = environment.noise;
                readings.push(
                    environment
                        .soil
                        .sample_vwc(&mut environment.rng, noise)
                        .to_bits(),
                );
                readings.push(
                    environment
                        .weight
                        .sample_g(&mut environment.rng, noise)
                        .to_bits(),
                );
            }
            readings
        };
        assert_eq!(run(), run());
    }
}
