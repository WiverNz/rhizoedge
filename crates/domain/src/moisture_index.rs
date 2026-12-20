//! A relative moisture index for one plant (M10-006).
//!
//! Two raw sensor readings taken in the plant's own pot, "needs water" and
//! "watered and drained", become 0 and 100. The index says where the soil is
//! between them. **It is not a volumetric water content** and says nothing about
//! another pot, soil or probe position. The raw reading is never changed.

/// The index below which the plant wants water: the "needs water" point plus a
/// margin for sensor noise.
pub const WATER_BELOW: f64 = 10.0;

/// The two points must be at least this many raw units apart, or noise would
/// cover most of the range.
pub const MIN_SPAN_RAW: f64 = 3.0;

/// A "needs water" reading at or below this cannot be told from a probe that is
/// not in soil, which reads zero.
pub const MIN_DRY_RAW: f64 = 2.0;

/// Why two readings cannot serve as references.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MoistureReferenceError {
    /// The dry reading looks like a probe out of the soil.
    DryTooLow,
    /// The wet reading is not clearly above the dry one.
    SpanTooSmall,
}

/// Two usable reference readings for one probe in one pot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoistureReference {
    dry_raw: f64,
    wet_raw: f64,
}

impl MoistureReference {
    /// Checks both readings.
    ///
    /// # Errors
    ///
    /// If either reading cannot serve as a reference. Not-a-number is refused.
    pub fn new(dry_raw: f64, wet_raw: f64) -> Result<Self, MoistureReferenceError> {
        if !dry_raw.is_finite() || dry_raw <= MIN_DRY_RAW {
            return Err(MoistureReferenceError::DryTooLow);
        }
        if !wet_raw.is_finite() || wet_raw - dry_raw < MIN_SPAN_RAW {
            return Err(MoistureReferenceError::SpanTooSmall);
        }
        Ok(Self { dry_raw, wet_raw })
    }

    /// The index for a raw reading, held to 0..=100.
    ///
    /// `None` when the reading is less than half the dry reference. Soil does not
    /// get there by drying a little more; a probe pulled out of the pot does, and
    /// it must not be taken for a thirsty plant.
    #[must_use]
    pub fn index(self, raw: f64) -> Option<f64> {
        if !raw.is_finite() || raw < self.dry_raw / 2.0 {
            return None;
        }
        Some(((raw - self.dry_raw) / (self.wet_raw - self.dry_raw) * 100.0).clamp(0.0, 100.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_runs_between_the_two_readings_and_is_held_there() {
        let reference = MoistureReference::new(12.0, 32.0).unwrap();
        for (raw, index) in [
            (12.0, 0.0),
            (22.0, 50.0),
            (32.0, 100.0),
            (10.0, 0.0),
            (40.0, 100.0),
        ] {
            assert_eq!(reference.index(raw), Some(index), "raw {raw}");
        }
    }

    #[test]
    fn a_probe_out_of_the_soil_is_not_a_dry_plant() {
        let reference = MoistureReference::new(12.0, 32.0).unwrap();
        for raw in [0.0, 5.9, f64::NAN] {
            assert_eq!(reference.index(raw), None, "raw {raw}");
        }
    }

    #[test]
    fn unusable_references_are_refused() {
        use MoistureReferenceError::{DryTooLow, SpanTooSmall};
        for (dry, wet, error) in [
            (0.0, 30.0, DryTooLow),
            (f64::NAN, 30.0, DryTooLow),
            (12.0, 14.0, SpanTooSmall),
            (30.0, 12.0, SpanTooSmall),
            (12.0, f64::NAN, SpanTooSmall),
        ] {
            assert_eq!(MoistureReference::new(dry, wet), Err(error));
        }
    }
}
