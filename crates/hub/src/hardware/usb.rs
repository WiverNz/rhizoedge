//! The `provision` console lines that make a change over USB.
use crate::hardware::configuration::gauge_block;
use crate::hardware::models::is_gauge;
use crate::hardware::plan::Wanted;

/// The `provision` lines that make a change over USB.
pub(crate) fn provision(model: &str, w: Option<&Wanted>, add: bool) -> Vec<String> {
    let addr = |d: &str| {
        w.and_then(|w| w.address)
            .map_or_else(|| d.to_owned(), |a| format!("0x{a:02x}"))
    };
    let modbus = |d: &str| {
        w.and_then(|w| w.address)
            .map_or_else(|| d.to_owned(), |a| a.to_string())
    };
    let point = w
        .and_then(|w| w.point.clone())
        .unwrap_or_else(|| "<point>".into());
    let on = if add { "on" } else { "off" };
    match model {
        "sht45" => vec![format!("provision sht45 {on}")],
        "veml7700" => vec![format!("provision veml7700 {on}")],
        "sen0641" if add => vec![format!("provision par {}", modbus("<address>"))],
        "sen0641" => vec!["provision par off".into()],
        "sh1106" if add => vec![format!("provision oled {}", addr("0x3c"))],
        "sh1106" => vec!["provision oled off".into()],
        "ina260" if add => vec![format!("provision ina260 {} {point}", addr("0x40"))],
        "ina260" => vec![format!("provision ina260 {} clear", addr("<address>"))],
        "sen0601" => vec![format!(
            "provision soil sen0601 {}",
            w.and_then(|w| w.address).map_or_else(
                || "<every soil address, for example 1 2>".to_owned(),
                |a| format!("<all addresses, with {a}>")
            )
        )],
        "dfr0457" if w.and_then(|w| w.role.as_deref()) == Some("pump_switch") => {
            vec![format!(
                "provision pump-switch {}",
                if add { "dfr0457" } else { "none" }
            )]
        }
        "dfr0457" => vec![format!(
            "provision light {} {on}",
            w.and_then(|w| w.channel)
                .map_or_else(|| "<1|2>".to_owned(), |c| c.to_string())
        )],
        "dfr0523" if add => vec!["provision pump-rate <min ml/min> <max ml/min>".into()],
        "dfr0523" => vec!["provision pump-rate none".into()],
        "sen0368" if w.and_then(|w| w.role.as_deref()) == Some("tank_high") => vec![format!(
            "provision tank-high {}",
            if add { "fitted" } else { "none" }
        )],
        "sen0368" | "ls03" => vec![format!(
            "provision tank {}",
            if add { "fitted" } else { "none" }
        )],
        "sen0454" => vec![format!(
            "provision leak {}",
            if add { "fitted" } else { "none" }
        )],
        "husb238" => vec![format!("provision husb238 {on}")],
        "nau7802" if w.and_then(|w| w.channel) == Some(2) => vec![if add {
            "provision scale on channel-b".into()
        } else {
            "provision scale on".into()
        }],
        "nau7802" => vec![format!(
            "provision scale {on}{}",
            if add && w.and_then(|w| w.scale.as_ref()).and_then(|s| s.low_power) == Some(true) {
                " low-power"
            } else {
                ""
            }
        )],
        "kit0176" if add => vec![format!(
            "provision kit0176 <every kit address, with {}>",
            addr("0x64")
        )],
        "kit0176" => vec!["provision kit0176 <the kit addresses that stay>|off".into()],
        "sen0575" => vec![if add {
            "provision rain on".into()
        } else {
            "provision rain off".into()
        }],
        k if is_gauge(k) && !add => vec!["provision gauge off".into()],
        k if is_gauge(k) => {
            let g = w.and_then(|w| gauge_block(w, k)).unwrap_or_default();
            let mut line = format!("provision gauge {}", g.driver.as_str());
            for (word, v) in [
                ("chem", g.chem_id),
                ("capacity", g.design_capacity_mah),
                ("energy", g.design_energy_mwh),
                ("terminate", g.terminate_mv),
                ("taper", g.taper_rate),
            ] {
                if v != 0 {
                    line.push_str(&if word == "chem" {
                        format!(" chem {v:#06x}")
                    } else {
                        format!(" {word} {v}")
                    });
                }
            }
            if g.low_power {
                line.push_str(" low-power");
            }
            vec![line]
        }
        _ => Vec::new(),
    }
}
