//! The board layer - **the only place a GPIO number, a pin polarity, or a
//! board-specific peripheral construction may appear** (ADR-007, F-090-44).
//!
//! # Compile-time, not runtime
//!
//! Exactly one board profile is selected per build, by a Cargo feature. Zero or
//! two is a `compile_error!` naming the available profiles - not a runtime
//! panic and not a silent default. A Node that boots with the wrong pin map
//! drives the pump GPIO as something else, which is the one failure class this
//! project refuses to discover on hardware.
//!
//! A runtime pin table was rejected for the same reason ADR-011 keeps hard
//! limits out of messages: it would make "which pin energises the pump" a
//! configurable value. It also buys nothing, because the board is soldered in
//! place before the firmware is flashed.
//!
//! # What is above this line cannot see below it
//!
//! Everything above receives already-constructed trait objects - `Pump`,
//! `PowerRail`, and the rest of `rhizo_node_app::ports` - and cannot observe
//! which board it is running on. `rhizo-node-app` does not depend on this crate
//! at all, so that is a fact about the dependency graph rather than a
//! convention. `../node-app/tests/board_isolation.rs` additionally checks the
//! source text, because a convention nobody checks is not a boundary.
//!
//! # Adding a board
//!
//! A new file here, a feature entry in `Cargo.toml`, its name in
//! `exactly_one!` and `available!` below, a chip guard, and a matrix line in
//! CI. No change to application, safety, sensor, pump, or networking code, and
//! no change to the MQTT contract, identity semantics, configuration
//! semantics, or the NVS data model (F-090-47).
//!
//! # Chips
//!
//! `build.rs` sets `cfg(rhizo_mcu = "...")` from `MCU` after checking it
//! against the Rust target. Each implemented profile refuses any other chip.

/// Every board profile and what it is, for the selection errors. Only expanded
/// when one of them fires.
#[allow(unused_macros)]
macro_rules! available {
    () => {
        "Available board profiles: \
         `board-devkitm1` (Espressif ESP32-C3-DEVKITM-1-N4X, the reference board), \
         `board-xiao-esp32c3` (Seeed XIAO ESP32-C3, reserved), \
         `board-firebeetle2-esp32c6` (DFRobot FireBeetle 2 ESP32-C6), \
         `board-xiao-esp32c6` (Seeed XIAO ESP32-C6), \
         `board-olimex-esp32c6-devkit-lipo` (Olimex ESP32-C6-DevKit-Lipo), \
         `board-xiao-esp32s3`, `board-xiao-esp32s3-sense`, \
         `board-firebeetle2-esp32s3` (ESP32-S3, prepared, blocked on the Xtensa compiler). \
         The ESP32-C6 pin maps are documentation-derived, not physically verified."
    };
}

/// Zero or two selected profiles fail the build: one error for each selected
/// pair, and one when none is selected.
macro_rules! exactly_one {
    (@pairs) => {};
    (@pairs $first:literal $(, $rest:literal)*) => {
        $(
            #[cfg(all(feature = $first, feature = $rest))]
            compile_error!(concat!(
                "exactly one board profile must be selected, and two are: `",
                $first, "` and `", $rest, "`. ", available!(),
                " Build with `--no-default-features --features <one profile>`."
            ));
        )*
        exactly_one!(@pairs $($rest),*);
    };
    ($($profile:literal),+ $(,)?) => {
        exactly_one!(@pairs $($profile),+);
        #[cfg(not(any($(feature = $profile),+)))]
        compile_error!(concat!(
            "no board profile is selected. ", available!(),
            " Build with `--features <one profile>`; there is deliberately no \
             default at this layer, because a board that boots with the wrong \
             pin map drives the pump GPIO as something else."
        ));
    };
}
exactly_one!(
    "board-devkitm1",
    "board-xiao-esp32c3",
    "board-firebeetle2-esp32c6",
    "board-xiao-esp32c6",
    "board-olimex-esp32c6-devkit-lipo",
    "board-xiao-esp32s3",
    "board-xiao-esp32s3-sense",
    "board-firebeetle2-esp32s3",
);

#[cfg(all(feature = "spi-camera", feature = "bench-virtual-actuator"))]
compile_error!("`spi-camera` needs real pins; the virtual-actuator bench has none.");

#[cfg(all(feature = "board-devkitm1", not(rhizo_mcu = "esp32c3")))]
compile_error!(
    "`board-devkitm1` is an ESP32-C3 board. Build it for the default target, \
     riscv32imc-esp-espidf, with MCU=esp32c3."
);

// The ESP32-C6 boards are equal alternatives. Their pin maps come from the
// vendors' schematics and are not physically verified; each one refuses any
// chip but the ESP32-C6.
#[cfg(all(feature = "board-firebeetle2-esp32c6", not(rhizo_mcu = "esp32c6")))]
compile_error!(
    "`board-firebeetle2-esp32c6` is an ESP32-C6 board. Build it with \
     --target riscv32imac-esp-espidf and MCU=esp32c6."
);
#[cfg(all(feature = "board-xiao-esp32c6", not(rhizo_mcu = "esp32c6")))]
compile_error!(
    "`board-xiao-esp32c6` is an ESP32-C6 board. Build it with \
     --target riscv32imac-esp-espidf and MCU=esp32c6."
);
#[cfg(all(
    feature = "board-olimex-esp32c6-devkit-lipo",
    not(rhizo_mcu = "esp32c6")
))]
compile_error!(
    "`board-olimex-esp32c6-devkit-lipo` is an ESP32-C6 board. Build it with \
     --target riscv32imac-esp-espidf and MCU=esp32c6."
);

#[cfg(feature = "board-xiao-esp32s3")]
compile_error!(
    "`board-xiao-esp32s3` is prepared but cannot be built: the ESP32-S3 needs the Xtensa Rust \
     toolchain, and no Xtensa release meets the project MSRV 1.101.0 \
     (newest esp-rs release v1.100.0.0 on 2026-12-25). The MSRV is not lowered \
     and --ignore-rust-version is not used. The profile source, resource table, \
     partition layouts and sdkconfig are in this tree; see M13-046."
);
#[cfg(feature = "board-xiao-esp32s3-sense")]
compile_error!(
    "`board-xiao-esp32s3-sense` is prepared but cannot be built: the ESP32-S3 needs the Xtensa Rust \
     toolchain, and no Xtensa release meets the project MSRV 1.101.0 \
     (newest esp-rs release v1.100.0.0 on 2026-12-25). The MSRV is not lowered \
     and --ignore-rust-version is not used. The profile source, resource table, \
     partition layouts and sdkconfig are in this tree; see M13-046."
);
#[cfg(feature = "board-firebeetle2-esp32s3")]
compile_error!(
    "`board-firebeetle2-esp32s3` is prepared but cannot be built: the ESP32-S3 needs the Xtensa Rust \
     toolchain, and no Xtensa release meets the project MSRV 1.101.0 \
     (newest esp-rs release v1.100.0.0 on 2026-12-25). The MSRV is not lowered \
     and --ignore-rust-version is not used. The profile source, resource table, \
     partition layouts and sdkconfig are in this tree; see M13-046."
);

#[cfg(feature = "board-xiao-esp32c3")]
compile_error!(
    "`board-xiao-esp32c3` is a reserved profile name and has no pin map yet. \
     ADR-007 names the Seeed XIAO ESP32-C3 as a *candidate* battery-deployment \
     board; it has not been purchased and nothing about it has been measured, \
     so M9 ships the board seam rather than an unverifiable pin map. Writing \
     one is a new file in `src/board/` and a matrix line in CI -- and no change \
     to application, safety, sensor, pump, or networking code."
);

#[cfg(all(feature = "board-devkitm1", not(feature = "bench-virtual-actuator")))]
mod devkitm1;

#[cfg(all(feature = "board-devkitm1", feature = "bench-virtual-actuator"))]
#[path = "virtual_devkitm1.rs"]
mod devkitm1;

#[cfg(feature = "board-devkitm1")]
pub use devkitm1::Devkitm1 as ActiveBoard;

#[cfg(not(feature = "bench-virtual-actuator"))]
// The reference board uses only the light and I2C helpers.
#[cfg_attr(
    not(any(
        feature = "board-firebeetle2-esp32c6",
        feature = "board-xiao-esp32c6",
        feature = "board-olimex-esp32c6-devkit-lipo"
    )),
    allow(dead_code)
)]
pub mod common;
#[cfg(feature = "board-firebeetle2-esp32c6")]
mod firebeetle2_esp32c6;
#[cfg(feature = "board-firebeetle2-esp32c6")]
pub use firebeetle2_esp32c6::Firebeetle2Esp32c6 as ActiveBoard;
#[cfg(feature = "board-xiao-esp32c6")]
mod xiao_esp32c6;
#[cfg(feature = "board-xiao-esp32c6")]
pub use xiao_esp32c6::XiaoEsp32c6 as ActiveBoard;
#[cfg(feature = "board-olimex-esp32c6-devkit-lipo")]
mod olimex_esp32c6_devkit_lipo;
#[cfg(feature = "board-olimex-esp32c6-devkit-lipo")]
pub use olimex_esp32c6_devkit_lipo::OlimexEsp32c6DevkitLipo as ActiveBoard;

use esp_idf_hal::modem::Modem;
use esp_idf_hal::peripherals::Peripherals;
use rhizo_node_app::ports::{PowerRail, Pump};

/// The name of the board profile this image was built for.
///
/// Reported in `node.status` as a diagnostic. It is not configuration and
/// nothing decides anything from it; it exists so that a Node on a bench can
/// be asked which pin map it is running.
pub const PROFILE: &str = ActiveBoard::PROFILE;

// The active board's resource table (ADR-031 §2): pure data, also checked on
// the host by `firmware/node-app/tests/board_resources.rs`.
#[cfg(feature = "board-devkitm1")]
#[path = "resources/devkitm1.rs"]
mod resources;
#[cfg(feature = "board-firebeetle2-esp32c6")]
#[path = "resources/firebeetle2_esp32c6.rs"]
mod resources;
#[cfg(feature = "board-xiao-esp32c6")]
#[path = "resources/xiao_esp32c6.rs"]
mod resources;
#[cfg(feature = "board-olimex-esp32c6-devkit-lipo")]
#[path = "resources/olimex_esp32c6_devkit_lipo.rs"]
mod resources;
#[cfg(feature = "board-xiao-esp32c3")]
#[path = "resources/devkitm1.rs"]
mod resources;
/// What this board offers, for the allocator.
pub use resources::RESOURCES;

/// What every board profile must supply.
///
/// The trait carries no pin, port, or polarity in any signature: a trait that
/// mentioned GPIO 4 would not be a hardware abstraction. Each method returns an
/// already-constructed adapter, so the caller receives a `Pump` rather than the
/// information needed to build one.
pub trait BoardProfile: Sized {
    /// The pump driver, already constructed and already de-energised.
    type Pump: Pump + AttachSupply;
    /// A switched supply.
    type Rail: PowerRail;

    /// The profile's name.
    const PROFILE: &'static str;

    /// Claims the peripherals and constructs every adapter.
    ///
    /// # Errors
    ///
    /// If a peripheral cannot be claimed. There is no recovery: a Node that
    /// cannot construct its pump cannot safely do anything else.
    fn take(peripherals: Peripherals) -> Result<Board<Self>, esp_idf_sys::EspError>;
}

/// Deferred construction keeps UART pins untouched in fake/absent modes.
pub type SoilBusFactory =
    Box<dyn FnOnce() -> Result<Box<rhizo_node_app::sensors::Exchange>, esp_idf_sys::EspError>>;

/// What the light pins become, decided after the stored provisioning is read
/// and the allocator has checked it (ADR-031 §2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputUse {
    /// The grow-light channels, off.
    Lights,
    /// The camera's SPI bus, on a board whose camera group takes them.
    Camera,
    /// Light 1, and on the light 2 pin the enable of the DFR0457 in the pump
    /// driver's supply (M11-019), on a board whose `pump.switch` group is that
    /// pin.
    PumpSwitch,
}

/// The pump driver's supply switch, as the outputs build it.
#[cfg(not(feature = "bench-virtual-actuator"))]
pub type SupplySwitch = crate::hal::pump::SwitchedSupply;
/// No pins on the virtual bench.
#[cfg(feature = "bench-virtual-actuator")]
pub type SupplySwitch = ();

/// A pump that can take the supply switch built after the provisioning is read.
pub trait AttachSupply {
    /// `supply` is what the outputs built; `provisioned` whether the operator
    /// declared a switch. Declared and not built latches a fault: no dose runs.
    fn attach_supply(&mut self, supply: Option<SupplySwitch>, provisioned: bool);
}

/// The light channels or the camera bus.
pub struct Outputs {
    /// Light outputs, off. Index 0 is channel 1. Empty with the camera.
    pub lights: Vec<Box<dyn rhizo_node_app::ports::LightOutput>>,
    /// The camera's SPI bus, when chosen and offered by the board.
    #[cfg(feature = "spi-camera")]
    pub camera: Option<Box<dyn rhizo_node_app::camera::arducam::SpiBus + Send>>,
    /// The pump supply switch, with [`OutputUse::PumpSwitch`] only.
    pub pump_switch: Option<SupplySwitch>,
    /// The board's status LED pin, when it shares a pin with the camera and
    /// the camera does not claim it (`hal::status_led`).
    pub status_led: Option<esp_idf_hal::gpio::AnyIOPin<'static>>,
}

/// Deferred construction of the light pins. Until it runs they are inputs,
/// held off by their required external pull-downs; it runs right after the
/// provisioning is read, before the network starts.
pub type OutputsFactory = Box<dyn FnOnce(OutputUse) -> Result<Outputs, esp_idf_sys::EspError>>;

/// Deferred I2C construction: pins stay untouched unless a sensor needs the bus.
pub type I2cFactory =
    Box<dyn FnOnce() -> Result<Box<dyn rhizo_node_app::ports::I2cBus>, esp_idf_sys::EspError>>;

/// Everything a board hands upward: constructed behavior, not pin assignments.
pub struct Board<P: BoardProfile> {
    /// Debounced tank and leak contact levels. What is actually fitted is
    /// provisioned separately; an unfitted input reads open, which is unsafe.
    pub contacts: std::rc::Rc<dyn Fn() -> rhizo_node_app::inputs::Contacts>,
    /// Board-owned UART construction, invoked only for a configured real sensor.
    pub soil_bus: Option<SoilBusFactory>,
    /// Board-owned I2C construction, invoked only for a provisioned I2C sensor.
    pub i2c: Option<I2cFactory>,
    /// The light pins, built as lights or as the camera bus once the
    /// provisioning is known.
    pub outputs: OutputsFactory,
    /// The pump, de-energised.
    pub pump: P::Pump,
    /// The sensor supply, where this board has one.
    pub sensor_rail: Option<P::Rail>,
    /// The RS485 transceiver supply, where this board has one.
    ///
    /// `None` on a board with no RS485 capability. The sampling code asks the
    /// board rather than assuming, so a Node with an analogue probe never
    /// enables a transceiver it has no use for (M9-020).
    pub rs485_rail: Option<P::Rail>,
    /// The radio.
    ///
    /// Handed up with the rest rather than claimed separately, because
    /// `Peripherals::take()` may only be called once and the board is what
    /// calls it. Every ESP32-C3 and ESP32-C6 has exactly one, so this is not board detail -
    /// no profile can differ about it, and nothing above can name a pin
    /// through it.
    pub modem: Modem<'static>,
}

/// Claims the peripherals and builds the active board profile.
///
/// # Errors
///
/// If a peripheral cannot be claimed.
pub fn take() -> Result<Board<ActiveBoard>, esp_idf_sys::EspError> {
    let peripherals = Peripherals::take()?;
    ActiveBoard::take(peripherals)
}
