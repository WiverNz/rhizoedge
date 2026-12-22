//! Local status display: an SH1106 128x64 OLED on the shared I2C bus.
//!
//! **Monitoring only.** The display shows what the node already knows; nothing
//! it does feeds back into a watering, light or configuration decision, and a
//! failed or missing display is logged and otherwise ignored. It has no input
//! and no menu.
//!
//! The driver speaks only through [`I2cBus`], so every board that has an I2C
//! bus can drive it, and the frame and text layout are host-tested.
//!
//! The SH1106 is not an SSD1306: it has 132 columns of RAM of which the
//! 128 visible ones start at column 2, and it only supports page addressing.
#[allow(unused_imports)]
use crate::prelude::*;

use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::FONT_6X10;
use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::*;
use embedded_graphics::text::{Baseline, Text};
use rhizo_mqtt_contract::payload::{MeasurementKind, MeasurementValue, TelemetryBatch};

use crate::ports::{I2cBus, SensorError};

/// SH1106 commands and geometry.
pub mod sh1106 {
    /// Addresses the module may answer at, depending on its address jumper.
    pub const ADDRESSES: [u8; 2] = [0x3C, 0x3D];
    /// Visible width in pixels.
    pub const WIDTH: usize = 128;
    /// Visible height in pixels.
    pub const HEIGHT: usize = 64;
    /// Pages of eight rows.
    pub const PAGES: usize = HEIGHT / 8;
    /// The first visible RAM column.
    pub const COLUMN_OFFSET: u8 = 2;
    /// Control byte for a command stream.
    pub const COMMANDS: u8 = 0x00;
    /// Control byte for a data stream.
    pub const DATA: u8 = 0x40;
    /// Display off, then the 128x64 configuration, ending with the display on.
    pub const INIT: [u8; 24] = [
        0xAE, // display off
        0xD5, 0x80, // clock divide
        0xA8, 0x3F, // multiplex 64
        0xD3, 0x00, // display offset 0
        0x40, // start line 0
        0xAD, 0x8B, // DC-DC on
        0x32, // charge pump 8.0 V
        0xA1, // segment remap (column 127 is SEG0)
        0xC8, // COM scan from COM[N-1]
        0xDA, 0x12, // COM pins alternative
        0x81, 0x80, // contrast
        0xD9, 0x22, // pre-charge
        0xDB, 0x35, // VCOMH
        0xA4, // follow RAM
        0xA6, // normal, not inverted
        0xAF, // display on
    ];
    /// Display off (sleep).
    pub const OFF: u8 = 0xAE;

    /// The commands that select `page` at the first visible column.
    #[must_use]
    pub fn page_address(page: u8) -> [u8; 3] {
        [
            0xB0 | (page & 0x07),
            COLUMN_OFFSET & 0x0F,
            0x10 | (COLUMN_OFFSET >> 4),
        ]
    }
}

/// A 1-bit frame in SH1106 page layout: byte `page * 128 + x`, bit `y % 8`.
pub struct Frame {
    bytes: [u8; sh1106::WIDTH * sh1106::PAGES],
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            bytes: [0; sh1106::WIDTH * sh1106::PAGES],
        }
    }
}

impl Frame {
    /// Whether the pixel is lit. Out of range reads as unlit.
    #[must_use]
    pub fn pixel(&self, x: usize, y: usize) -> bool {
        x < sh1106::WIDTH
            && y < sh1106::HEIGHT
            && self.bytes[(y / 8) * sh1106::WIDTH + x] & (1 << (y % 8)) != 0
    }

    /// One page's 128 column bytes.
    #[must_use]
    pub fn page(&self, page: usize) -> &[u8] {
        &self.bytes[page * sh1106::WIDTH..(page + 1) * sh1106::WIDTH]
    }

    /// Clears and draws up to [`LINES`] lines of text in the 6x10 font.
    pub fn text(&mut self, lines: &[String]) {
        self.bytes.fill(0);
        let style = MonoTextStyle::new(&FONT_6X10, BinaryColor::On);
        for (row, line) in lines.iter().take(LINES).enumerate() {
            let shown: String = line.chars().take(COLUMNS).collect();
            let y = i32::try_from(row * 10 + 2).unwrap_or(0);
            // Drawing into memory cannot fail.
            let _ = Text::with_baseline(&shown, Point::new(1, y), style, Baseline::Top).draw(self);
        }
    }
}

impl OriginDimensions for Frame {
    fn size(&self) -> Size {
        Size::new(sh1106::WIDTH as u32, sh1106::HEIGHT as u32)
    }
}

impl DrawTarget for Frame {
    type Color = BinaryColor;
    type Error = core::convert::Infallible;

    fn draw_iter<I: IntoIterator<Item = Pixel<Self::Color>>>(
        &mut self,
        pixels: I,
    ) -> Result<(), Self::Error> {
        for Pixel(point, color) in pixels {
            let (Ok(x), Ok(y)) = (usize::try_from(point.x), usize::try_from(point.y)) else {
                continue;
            };
            if x >= sh1106::WIDTH || y >= sh1106::HEIGHT {
                continue;
            }
            let byte = &mut self.bytes[(y / 8) * sh1106::WIDTH + x];
            if color.is_on() {
                *byte |= 1 << (y % 8);
            } else {
                *byte &= !(1 << (y % 8));
            }
        }
        Ok(())
    }
}

/// Text lines on the screen.
pub const LINES: usize = 6;
/// Characters per line in the 6x10 font.
pub const COLUMNS: usize = 21;

/// The pump as the display shows it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PumpGlance {
    /// Not armed since this boot, or not enabled by configuration.
    Disarmed,
    /// Armed and not faulted.
    Ready,
    /// Faulted: refuses to run until restart.
    Faulted,
}

/// What the status screen is drawn from.
pub struct Glance<'a> {
    /// The Node identity.
    pub node_id: &'a str,
    /// An MQTT session is up.
    pub online: bool,
    /// The clock is synchronised from the Hub.
    pub clock_synced: bool,
    /// Pump state.
    pub pump: PumpGlance,
    /// The latest batch, if any.
    pub batch: Option<&'a TelemetryBatch>,
}

fn first(batch: Option<&TelemetryBatch>, kind: &MeasurementKind) -> Option<MeasurementValue> {
    batch?
        .samples
        .iter()
        .find(|s| &s.kind == kind && s.value.is_some())
        .and_then(|s| s.value)
}

fn scalar(batch: Option<&TelemetryBatch>, kind: &MeasurementKind) -> Option<f64> {
    match first(batch, kind)? {
        MeasurementValue::Scalar(v) => Some(v),
        MeasurementValue::Boolean(_) => None,
    }
}

fn shown(value: Option<f64>, decimals: usize, unit: &str) -> String {
    value.map_or_else(|| "--".to_owned(), |v| format!("{v:.decimals$}{unit}"))
}

/// The six status lines. Missing values show `--`, never zero.
#[must_use]
pub fn status_lines(glance: &Glance<'_>) -> Vec<String> {
    use MeasurementKind as K;
    let batch = glance.batch;
    let mut lines = Vec::with_capacity(LINES);
    lines.push(glance.node_id.chars().take(COLUMNS).collect());
    lines.push(format!(
        "MQTT {} clock {}",
        if glance.online { "up" } else { "down" },
        if glance.clock_synced { "ok" } else { "--" }
    ));
    lines.push(format!(
        "Soil {} {}",
        shown(scalar(batch, &K::SoilMoisture), 1, "%"),
        shown(scalar(batch, &K::SoilTemperature), 1, "C")
    ));
    lines.push(format!(
        "Air {} {}",
        shown(scalar(batch, &K::AmbientTemperature), 1, "C"),
        shown(scalar(batch, &K::AmbientHumidity), 0, "%RH")
    ));
    let tank = shown(scalar(batch, &K::TankLevel), 0, "%");
    let leak = match first(batch, &K::LeakState) {
        Some(MeasurementValue::Boolean(true)) => "LEAK",
        Some(MeasurementValue::Boolean(false)) => "dry",
        _ => "--",
    };
    lines.push(format!("Tank {tank} leak {leak}"));
    let light = match (scalar(batch, &K::Ppfd), scalar(batch, &K::Illuminance)) {
        (Some(ppfd), _) => format!(" {ppfd:.0}umol"),
        (None, Some(lux)) => format!(" {lux:.0}lx"),
        (None, None) => String::new(),
    };
    lines.push(format!(
        "Pump {}{light}",
        match glance.pump {
            PumpGlance::Disarmed => "off",
            PumpGlance::Ready => "ready",
            PumpGlance::Faulted => "FAULT",
        }
    ));
    lines
}

/// An initialised SH1106 at one address.
pub struct Sh1106 {
    address: u8,
    frame: Frame,
}

impl Sh1106 {
    /// Sends the initialisation sequence and clears the screen.
    ///
    /// # Errors
    /// `NotPresent` for an address the module cannot have, `ReadFailed` when
    /// the bus does not accept the commands.
    pub fn init(bus: &mut dyn I2cBus, address: u8) -> Result<Self, SensorError> {
        if !sh1106::ADDRESSES.contains(&address) {
            return Err(SensorError::NotPresent);
        }
        let mut stream = Vec::with_capacity(sh1106::INIT.len() + 1);
        stream.push(sh1106::COMMANDS);
        stream.extend_from_slice(&sh1106::INIT);
        bus.write(address, &stream)?;
        let mut display = Self {
            address,
            frame: Frame::default(),
        };
        display.flush(bus)?;
        Ok(display)
    }

    /// Draws the lines and sends the whole frame.
    ///
    /// # Errors
    /// `ReadFailed` when the bus does not accept a page.
    pub fn show(&mut self, bus: &mut dyn I2cBus, lines: &[String]) -> Result<(), SensorError> {
        self.frame.text(lines);
        self.flush(bus)
    }

    /// Turns the panel off. Best effort.
    pub fn off(&mut self, bus: &mut dyn I2cBus) {
        let _ = bus.write(self.address, &[sh1106::COMMANDS, sh1106::OFF]);
    }

    fn flush(&mut self, bus: &mut dyn I2cBus) -> Result<(), SensorError> {
        let mut data = Vec::with_capacity(sh1106::WIDTH + 1);
        for page in 0..sh1106::PAGES {
            let mut select = [sh1106::COMMANDS, 0, 0, 0];
            #[allow(clippy::cast_possible_truncation)]
            select[1..].copy_from_slice(&sh1106::page_address(page as u8));
            bus.write(self.address, &select)?;
            data.clear();
            data.push(sh1106::DATA);
            data.extend_from_slice(self.frame.page(page));
            bus.write(self.address, &data)?;
        }
        Ok(())
    }
}

/// The display as the Node loop drives it: lazily initialised, refreshed at
/// most every [`Self::REFRESH_MS`], and retried after a failure without ever
/// returning an error to the loop.
pub struct StatusDisplay {
    address: Option<u8>,
    display: Option<Sh1106>,
    next_ms: u64,
    failures: u32,
}

impl StatusDisplay {
    /// How often the screen is redrawn.
    pub const REFRESH_MS: u64 = 2_000;
    /// How long to wait after a failed exchange before trying again.
    pub const RETRY_MS: u64 = 30_000;

    /// A display at `address`, or none.
    #[must_use]
    pub fn new(address: Option<u8>) -> Self {
        Self {
            address,
            display: None,
            next_ms: 0,
            failures: 0,
        }
    }

    /// Whether a display is configured.
    #[must_use]
    pub fn configured(&self) -> bool {
        self.address.is_some()
    }

    /// Failed exchanges since boot.
    #[must_use]
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// The status declaration, when a display is configured.
    #[must_use]
    pub fn capabilities(&self) -> Vec<rhizo_mqtt_contract::payload::DisplayCapability> {
        use rhizo_mqtt_contract::payload::{
            ComponentHardware, DisplayCapability, Evidence, SensorId,
        };
        let answers = self.display.is_some();
        self.address
            .and_then(|_| SensorId::parse("display-0").ok())
            .map(|display_id| DisplayCapability {
                display_id,
                present: answers,
                healthy: answers,
                hardware: ComponentHardware::new(
                    "sh1106",
                    "i2c",
                    if answers {
                        Evidence::Responding
                    } else {
                        Evidence::Configured
                    },
                ),
            })
            .into_iter()
            .collect()
    }

    /// Redraws when due. Returns whether a frame was sent.
    pub fn tick(&mut self, bus: Option<&mut dyn I2cBus>, now_ms: u64, glance: &Glance<'_>) -> bool {
        let (Some(address), Some(bus)) = (self.address, bus) else {
            return false;
        };
        if now_ms < self.next_ms {
            return false;
        }
        let result = match self.display.as_mut() {
            Some(display) => display.show(bus, &status_lines(glance)),
            None => Sh1106::init(bus, address).and_then(|mut display| {
                let shown = display.show(bus, &status_lines(glance));
                self.display = Some(display);
                shown
            }),
        };
        match result {
            Ok(()) => {
                self.next_ms = now_ms.saturating_add(Self::REFRESH_MS);
                true
            }
            Err(_) => {
                self.failures = self.failures.saturating_add(1);
                self.display = None;
                self.next_ms = now_ms.saturating_add(Self::RETRY_MS);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhizo_mqtt_contract::payload::{MeasurementPoint, SensorId};
    use rhizo_mqtt_contract::payload::{MeasurementSample, Quality, Unit};

    #[derive(Default)]
    struct Bus {
        writes: Vec<(u8, Vec<u8>)>,
        fail: bool,
    }

    impl I2cBus for Bus {
        fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
            if self.fail {
                return Err(SensorError::ReadFailed);
            }
            self.writes.push((address, bytes.to_vec()));
            Ok(())
        }
        fn write_read(&mut self, _: u8, _: &[u8], _: &mut [u8]) -> Result<(), SensorError> {
            Err(SensorError::ReadFailed)
        }
        fn read(&mut self, _: u8, _: &mut [u8]) -> Result<(), SensorError> {
            Err(SensorError::ReadFailed)
        }
        fn delay_ms(&mut self, _: u32) {}
    }

    fn sample(kind: MeasurementKind, value: MeasurementValue, unit: Unit) -> MeasurementSample {
        MeasurementSample {
            point: MeasurementPoint::parse("p").unwrap(),
            kind,
            value: Some(value),
            unit,
            quality: Quality::Ok,
            sensor_id: Some(SensorId::parse("s").unwrap()),
            calibration_ref: None,
        }
    }

    #[test]
    fn init_selects_pages_at_the_sh1106_column_offset() {
        let mut bus = Bus::default();
        let display = Sh1106::init(&mut bus, 0x3C).unwrap();
        assert_eq!(display.address, 0x3C);
        // Init stream, then 8 x (select, data).
        assert_eq!(bus.writes.len(), 1 + 2 * sh1106::PAGES);
        assert_eq!(bus.writes[0].1[0], sh1106::COMMANDS);
        assert_eq!(bus.writes[0].1[1], 0xAE, "off first");
        assert_eq!(*bus.writes[0].1.last().unwrap(), 0xAF, "on last");
        assert_eq!(bus.writes[1].1, [0x00, 0xB0, 0x02, 0x10]);
        assert_eq!(bus.writes[2].1.len(), 129);
        assert_eq!(bus.writes[2].1[0], sh1106::DATA);
        assert_eq!(bus.writes[15].1, [0x00, 0xB7, 0x02, 0x10]);
        assert!(bus.writes.iter().all(|(a, _)| *a == 0x3C));
    }

    #[test]
    fn an_impossible_address_is_refused_without_touching_the_bus() {
        let mut bus = Bus::default();
        assert!(matches!(
            Sh1106::init(&mut bus, 0x44),
            Err(SensorError::NotPresent)
        ));
        assert!(bus.writes.is_empty());
    }

    #[test]
    fn text_lights_pixels_inside_the_frame_only() {
        let mut frame = Frame::default();
        frame.text(&[]);
        assert!((0..64).all(|y| (0..128).all(|x| !frame.pixel(x, y))));
        frame.text(&["W".repeat(40)]);
        let lit = (0..64)
            .flat_map(|y| (0..128).map(move |x| (x, y)))
            .filter(|&(x, y)| frame.pixel(x, y))
            .count();
        assert!(lit > 0);
        // 21 characters of 6 px from x = 1: nothing beyond column 127, and
        // nothing below the first text row.
        assert!((12..64).all(|y| (0..128).all(|x| !frame.pixel(x, y))));
    }

    #[test]
    fn missing_values_show_dashes_and_present_ones_their_units() {
        let none = status_lines(&Glance {
            node_id: "node-1",
            online: false,
            clock_synced: false,
            pump: PumpGlance::Disarmed,
            batch: None,
        });
        assert_eq!(none.len(), LINES);
        assert_eq!(none[1], "MQTT down clock --");
        assert_eq!(none[2], "Soil -- --");
        assert_eq!(none[4], "Tank -- leak --");
        assert_eq!(none[5], "Pump off");

        let batch = TelemetryBatch {
            batch_id: uuid::Uuid::nil(),
            samples: vec![
                sample(
                    MeasurementKind::SoilMoisture,
                    MeasurementValue::Scalar(0.0),
                    Unit::Percent,
                ),
                sample(
                    MeasurementKind::AmbientTemperature,
                    MeasurementValue::Scalar(21.46),
                    Unit::Celsius,
                ),
                sample(
                    MeasurementKind::AmbientHumidity,
                    MeasurementValue::Scalar(55.4),
                    Unit::Percent,
                ),
                sample(
                    MeasurementKind::LeakState,
                    MeasurementValue::Boolean(true),
                    Unit::Boolean,
                ),
                sample(
                    MeasurementKind::Ppfd,
                    MeasurementValue::Scalar(212.0),
                    Unit::UmolM2S,
                ),
            ],
            age_ms: None,
        };
        let lines = status_lines(&Glance {
            node_id: "a-very-long-node-identifier-here",
            online: true,
            clock_synced: true,
            pump: PumpGlance::Faulted,
            batch: Some(&batch),
        });
        assert_eq!(lines[0].chars().count(), COLUMNS);
        assert_eq!(lines[1], "MQTT up clock ok");
        assert_eq!(lines[2], "Soil 0.0% --", "zero is a value, not missing");
        assert_eq!(lines[3], "Air 21.5C 55%RH");
        assert_eq!(lines[4], "Tank -- leak LEAK");
        assert_eq!(lines[5], "Pump FAULT 212umol");
        assert!(lines.iter().all(|l| l.chars().count() <= COLUMNS));
    }

    #[test]
    fn a_failing_display_is_retried_later_and_never_blocks_the_loop() {
        let glance = Glance {
            node_id: "n",
            online: true,
            clock_synced: true,
            pump: PumpGlance::Ready,
            batch: None,
        };
        let mut unconfigured = StatusDisplay::new(None);
        let mut bus = Bus::default();
        assert!(!unconfigured.tick(Some(&mut bus), 0, &glance));
        assert!(bus.writes.is_empty());

        let mut display = StatusDisplay::new(Some(0x3C));
        bus.fail = true;
        assert!(!display.tick(Some(&mut bus), 0, &glance));
        assert_eq!(display.failures(), 1);
        bus.fail = false;
        assert!(!display.tick(Some(&mut bus), 1_000, &glance), "backs off");
        assert!(display.tick(Some(&mut bus), StatusDisplay::RETRY_MS, &glance));
        let sent = bus.writes.len();
        assert!(!display.tick(Some(&mut bus), StatusDisplay::RETRY_MS + 1, &glance));
        assert_eq!(bus.writes.len(), sent, "refresh is paced");
        assert!(display.tick(
            Some(&mut bus),
            StatusDisplay::RETRY_MS + StatusDisplay::REFRESH_MS,
            &glance
        ));
        assert_eq!(bus.writes.len(), sent + 2 * sh1106::PAGES, "no re-init");
    }
}
