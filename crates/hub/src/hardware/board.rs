//! Where a plan goes on a Node's board (MOD-13): the board table, the shared
//! resource check the Node runs at boot, placements and pins.
use crate::hardware::models::{Models, key};
use crate::hardware::plan::Plan;
use rhizo_board_resources::{Unit, boards, models};
use rhizo_storage::HubDb;
use serde_json::{Value, json};

/// The board table a Node runs, by the board it reports.
pub(crate) fn board_table(node: &Value) -> Option<&'static boards::Board> {
    node["board"]["id"].as_str().and_then(boards::by_id)
}

/// The shared check of a plan against a board, as the Node checks it at boot.
pub(crate) fn resource_check(
    board: &boards::Board,
    plan: &Plan,
    keys: &[(String, String)],
    fill: bool,
) -> models::Checked {
    let uses: Vec<models::Use<'_>> = plan
        .components
        .iter()
        .filter(|w| models::spec(key(keys, w)).is_some())
        // A NAU7802's channel B is the same chip at the same address.
        .filter(|w| !(key(keys, w) == "nau7802" && w.channel == Some(2)))
        .map(|w| models::Use {
            id: &w.id,
            model: key(keys, w),
            address: w.address.and_then(|a| u8::try_from(a).ok()),
            channel: w.channel,
            role: w.role.as_deref(),
        })
        .collect();
    models::check(board.resources, &uses, fill)
}

/// Where each wanted Component goes on the board: its group, pins and the
/// address it ends up with. Empty without a board table.
pub(crate) async fn placements(
    db: &HubDb,
    plan: &Plan,
    node: &Value,
) -> Result<Vec<Value>, sqlx::Error> {
    let models = Models::resolve(db, &[plan]).await?;
    Ok(placements_with(&models, plan, node))
}

/// [`placements`] with the models of the operation resolved already.
pub(crate) fn placements_with(resolved: &Models, plan: &Plan, node: &Value) -> Vec<Value> {
    let Some(table) = board_table(node) else {
        return Vec::new();
    };
    let keys = resolved.keys(plan);
    let checked = resource_check(table, plan, &keys, false);
    checked
        .placements
        .iter()
        .map(|p| {
            json!({
                "component_id": p.id, "group": p.group, "address": p.address, "channel": p.channel,
                "pins": p.group.map(|g| group_pins(table, g)).unwrap_or_default(),
            })
        })
        .collect()
}

/// The pins a placed Component gets, with what each does and what to know.
pub(crate) fn group_pins(board: &boards::Board, group: &str) -> Vec<Value> {
    let Some(g) = board
        .resources
        .always
        .iter()
        .chain(board.resources.optional)
        .find(|g| g.name == group)
    else {
        return Vec::new();
    };
    let roles = boards::roles(group);
    g.units
        .iter()
        .filter_map(|u| match u {
            Unit::Pin(p) => Some(*p),
            _ => None,
        })
        .enumerate()
        .map(|(i, pin)| {
            let notes: Vec<&str> = rhizo_board_resources::pins::notes(board.chip, pin)
                .into_iter()
                .map(rhizo_board_resources::pins::PinNote::code)
                .collect();
            json!({"pin": pin, "role": roles.get(i), "notes": notes})
        })
        .collect()
}
