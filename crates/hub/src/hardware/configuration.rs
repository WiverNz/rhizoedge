//! A plan as the `peripherals` block of a retained `node.config`.
#![allow(missing_docs)]
use crate::hardware::models::{battery_profile, key, module_facts};
use crate::hardware::observed::{kit_address, soil_address};
use crate::hardware::plan::{Plan, Wanted};
use rhizo_mqtt_contract::payload::PeripheralConfig;
use serde_json::Value;

/// The `battery_gauge` block for a gauge Component, from its module and its
/// battery. `None` when the model is no gauge.
pub(crate) fn gauge_block(
    w: &Wanted,
    key: &str,
) -> Option<rhizo_mqtt_contract::payload::GaugeConfig> {
    let mut facts = module_facts(&w.model).or_else(|| module_facts(key))?;
    facts.gauge = key.to_owned();
    let g = w.gauge.clone().unwrap_or_default();
    let battery = g.battery.as_deref().and_then(battery_profile);
    let mut block = rhizo_domain::battery::gauge_parameters(
        &facts,
        battery.as_ref(),
        g.capacity_mah,
        g.charge_ma,
        g.low_power.unwrap_or(false),
    )?;
    if let Some(a) = w.address.and_then(|a| u8::try_from(a).ok()) {
        block.address = a;
    }
    Some(block)
}

/// The peripherals block of a plan. The fields of 2026-12-23 always go; the
/// rest only for a Node with `config.hardware`, and each only when a pending
/// change concerns it, so a part the Hub knows less about than the Node keeps
/// what the Node has. `Err` names a soil probe without a known address.
pub(crate) fn peripherals(
    plan: &Plan,
    keys: &[(String, String)],
    pending: &[Value],
    hardware: bool,
) -> Result<PeripheralConfig, String> {
    let key = |w: &Wanted| key(keys, w).to_owned();
    let on: Vec<&Wanted> = plan.components.iter().filter(|w| w.enabled).collect();
    let find = |m: &str| on.iter().copied().find(|w| key(w) == m);
    let addr = |m: &str, none: u8| {
        find(m).map_or(0, |w| {
            w.address.map_or(none, |a| u8::try_from(a).unwrap_or(0))
        })
    };
    let mut out = PeripheralConfig {
        sht45: Some(find("sht45").is_some()),
        veml7700: Some(find("veml7700").is_some()),
        par: Some(addr("sen0641", 0)),
        oled: Some(addr("sh1106", 0x3C)),
        ..PeripheralConfig::default()
    };
    if !hardware {
        return Ok(out);
    }
    let touched = |models: &[&str]| {
        pending.iter().any(|c| {
            c["how"] == "node_config"
                && plan
                    .components
                    .iter()
                    .find(|w| c["component_id"] == w.id.as_str())
                    .map_or_else(
                        || models.iter().any(|m| c["model"] == *m),
                        |w| models.contains(&key(w).as_str()),
                    )
        })
    };
    let all = |m: &'static str| on.iter().copied().filter(move |w| key(w) == m);
    if touched(&["sen0601"]) {
        let mut addresses: Vec<u8> = Vec::new();
        for w in all("sen0601").filter(|w| !w.id.starts_with("ec-")) {
            let a = w
                .address
                .and_then(|a| u8::try_from(a).ok())
                .or_else(|| soil_address("sen0601", &w.id))
                .ok_or_else(|| w.id.clone())?;
            if !addresses.contains(&a) {
                addresses.push(a);
            }
        }
        let mut soil = [0u8; 3];
        for (i, a) in addresses.iter().take(3).enumerate() {
            soil[i] = *a;
        }
        out.soil = Some(soil);
    }
    if touched(&["sen0454", "ls03", "sen0368"]) {
        let high = |w: &&Wanted| w.role.as_deref() == Some("tank_high");
        out.leak = Some(all("sen0454").next().is_some());
        out.tank = Some(all("ls03").next().is_some() || all("sen0368").any(|w| !high(&w)));
        out.tank_high = Some(all("sen0368").any(|w| high(&w)));
    }
    if touched(&["dfr0457"]) {
        let mut mask = 0u8;
        let mut switch = false;
        for w in all("dfr0457") {
            if w.role.as_deref() == Some("pump_switch") {
                switch = true;
            } else if let Some(ch) = w
                .channel
                .or_else(|| w.id.strip_prefix("light-").and_then(|n| n.parse().ok()))
                .filter(|c| (1..=4).contains(c))
            {
                mask |= 1 << (ch - 1);
            }
        }
        out.lights = Some(mask);
        out.pump_switch = Some(switch);
    }
    if touched(&["ina260"]) {
        let mut list = [rhizo_mqtt_contract::payload::PowerMonitorConfig::default(); 4];
        for (i, w) in all("ina260").take(4).enumerate() {
            list[i] = rhizo_mqtt_contract::payload::PowerMonitorConfig {
                address: w
                    .address
                    .and_then(|a| u8::try_from(a).ok())
                    .unwrap_or(0x40 + u8::try_from(i).unwrap_or(0)),
                point: w
                    .point
                    .as_deref()
                    .and_then(rhizo_mqtt_contract::payload::PowerPoint::parse)
                    .unwrap_or_default(),
            };
        }
        out.ina260 = Some(list);
    }
    if touched(&["husb238"]) {
        out.husb238 = Some(find("husb238").is_some());
    }
    if touched(&["sen0575"]) {
        out.rain = Some(find("sen0575").is_some());
    }
    if touched(&["nau7802", "kit0176"]) {
        // Presence, the channel and the converter settings. The scale's role,
        // load cell and calibration stay in the Hub.
        let a = all("nau7802").find(|w| w.channel != Some(2));
        let b = all("nau7802").find(|w| w.channel == Some(2));
        out.scale = Some(a.is_some() || b.is_some());
        out.scale_channel_b = Some(b.is_some());
        if let Some(p) = a.or(b).and_then(|w| w.scale.as_ref()) {
            out.scale_low_power = p.low_power;
            out.scale_gain = p.gain;
            out.scale_rate = p.rate;
            out.scale_ldo_mv = p.ldo_mv;
        }
        let mut kits = [0u8; 4];
        for (i, w) in all("kit0176").take(4).enumerate() {
            kits[i] = w
                .address
                .and_then(|a| u8::try_from(a).ok())
                .or_else(|| kit_address("kit0176", &w.id))
                .ok_or_else(|| w.id.clone())?;
        }
        out.kit0176 = Some(kits);
    }
    if pending
        .iter()
        .any(|c| c["how"] == "node_config" && c["kind"] == "remove" && c["model"] == "dfr0523")
    {
        out.pump_rate = Some([0, 0]);
    }
    // A gauge only when one is concerned: `none` removes it.
    let gauges: Vec<&str> = rhizo_board_resources::gauges::GAUGES
        .iter()
        .map(|g| g.key)
        .collect();
    if touched(&gauges) {
        out.battery_gauge = Some(
            on.iter()
                .copied()
                .find_map(|w| gauge_block(w, &key(w)))
                .unwrap_or_default(),
        );
    }
    Ok(out)
}
