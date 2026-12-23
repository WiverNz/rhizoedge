//! What the owner adds by hand (PRD 132), through the API as a page uses it.
#![allow(clippy::unwrap_used)]
use super::testsupport::TestApi;
use axum::{body::Body, http::Request, http::StatusCode};
use serde_json::json;

fn jpeg_with_gps() -> Vec<u8> {
    let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        800,
        600,
        image::Rgb([30, 140, 50]),
    ));
    let mut plain = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut plain),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    let payload = b"Exif\0\0MM\0*\0\0\0\x08GPSLatitude 52.52 N";
    let mut out = plain[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&plain[2..]);
    out
}

async fn upload(api: &TestApi, query: &str, bytes: Vec<u8>) -> (StatusCode, serde_json::Value) {
    api.send(
        Request::post(format!("/api/v1/photos?{query}"))
            .header("content-type", "image/jpeg")
            .body(Body::from(bytes))
            .unwrap(),
    )
    .await
}

async fn bytes(api: &TestApi, uri: &str) -> Vec<u8> {
    let response = api
        .raw(Request::get(uri).body(Body::empty()).unwrap())
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

#[tokio::test]
async fn an_own_plant_with_photos_survives_a_restart() {
    let api = TestApi::start().await;
    let (status, species) = api
        .json(
            "POST",
            "/api/v1/species",
            json!({"name": "Grandma's cactus", "scientific_name": "Echinopsis sp.", "description": "From a cutting"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{species}");
    let species_id = species["species_id"].as_str().unwrap().to_owned();
    // The built-in catalog does not change.
    let (_, presets) = api.get("/api/v1/presets").await;
    assert!(!presets.to_string().contains("Grandma"));

    api.plant("cactus-01").await;
    let (status, photo) = upload(
        &api,
        "subject_kind=plant&subject_id=cactus-01&taken_at=2026-08-01T10:00:00Z",
        jpeg_with_gps(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{photo}");
    let first = photo["photo_id"].as_str().unwrap().to_owned();
    let (status, second) = upload(
        &api,
        "subject_kind=plant&subject_id=cactus-01",
        jpeg_with_gps(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let full = bytes(&api, &format!("/api/v1/photos/{first}/full")).await;
    assert!(!full.windows(3).any(|w| w == b"GPS"));
    assert!(
        bytes(&api, &format!("/api/v1/photos/{first}/thumb"))
            .await
            .len()
            < full.len()
    );

    let (status, details) = api
        .json(
            "PATCH",
            "/api/v1/plants/cactus-01/details",
            json!({"description": "On the sill", "user_species_id": species_id, "cover_photo_id": first}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{details}");
    // A picture of another plant cannot be its cover.
    api.plant("other-01").await;
    let (status, _) = api
        .json(
            "PATCH",
            "/api/v1/plants/other-01/details",
            json!({"cover_photo_id": first}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    // Not a picture at all.
    let (status, _) = upload(
        &api,
        "subject_kind=plant&subject_id=cactus-01",
        b"<svg/>".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let restarted = TestApi::start_on(api.db.clone()).await;
    let (_, plant) = restarted.get("/api/v1/plants/cactus-01").await;
    assert_eq!(plant["description"], "On the sill");
    assert_eq!(plant["user_species_name"], "Grandma's cactus");
    assert_eq!(plant["cover_photo_id"], first.as_str());
    assert_eq!(plant["photo_count"], 2);
    let (_, list) = restarted
        .get("/api/v1/photos?subject_kind=plant&subject_id=cactus-01")
        .await;
    // Newest first: the one taken now, then the one from August.
    assert_eq!(list["photos"][0]["photo_id"], second["photo_id"]);
    assert_eq!(list["photos"][1]["taken_at"], "2026-08-01T10:00:00.000Z");

    // Deleting the cover clears it.
    let (status, _) = restarted.delete(&format!("/api/v1/photos/{first}")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, plant) = restarted.get("/api/v1/plants/cactus-01").await;
    assert!(plant["cover_photo_id"].is_null());
}

#[tokio::test]
async fn one_model_many_pieces_and_no_wire_unless_said() {
    let api = TestApi::start().await;
    api.with_node().await;
    api.plant("basil-01").await;
    let (status, model) = api
        .json(
            "POST",
            "/api/v1/hardware/models",
            json!({"name": "Shelf LED bar", "category": "grow_light", "manufacturer": "Noname",
                   "specs": {"power_w": 18, "lamp_count": 1}, "interfaces": ["dc"],
                   "doc_url": "https://example.org/led.pdf"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{model}");
    assert!(model["driver_model"].is_null());
    let model_id = model["model_id"].as_str().unwrap().to_owned();
    // A model never brings a driver it does not have.
    let (status, _) = api
        .json(
            "POST",
            "/api/v1/hardware/models",
            json!({"name": "Fake", "category": "sensor", "driver_model": "dho814"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    for (name, connection) in [
        ("Lamp left", None),
        (
            "Lamp right",
            Some(json!({"method": "power", "detail": "DFR0457 channel 1"})),
        ),
    ] {
        let mut body = json!({"name": name, "category": "grow_light", "model_id": model_id,
            "node_id": "node-01", "plant_ids": ["basil-01"],
            "specs": {"power_w": 18, "distance_cm": 25, "schedule_on": "07:00", "schedule_off": "21:00"}});
        if let Some(c) = connection {
            body["connection"] = c;
        }
        let (status, piece) = api.json("POST", "/api/v1/equipment", body).await;
        assert_eq!(status, StatusCode::CREATED, "{piece}");
    }
    let (_, list) = api.get("/api/v1/equipment?node_id=node-01").await;
    let items = list["equipment"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["electrically_connected"], false);
    assert_eq!(items[1]["electrically_connected"], true);
    assert_eq!(items[0]["model_name"], "Shelf LED bar");
    let (_, model) = api
        .get(&format!("/api/v1/hardware/models/{model_id}"))
        .await;
    assert_eq!(model["instances"], 2);
    let (status, _) = api
        .delete(&format!("/api/v1/hardware/models/{model_id}"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    // Characteristics of another category are refused.
    let (status, _) = api
        .json(
            "POST",
            "/api/v1/equipment",
            json!({"name": "Pot", "category": "pot", "specs": {"power_w": 3}}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // The owner's layout is kept apart from Bench Wiring drawings.
    let (status, _) = api
        .json(
            "PUT",
            "/api/v1/hardware/nodes/node-01/layout",
            json!({"positions": {"eq:lamp": {"x": 120, "y": 40}}, "hidden": ["pot"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, layout) = api.get("/api/v1/hardware/nodes/node-01/layout").await;
    assert_eq!(layout["layout"]["positions"]["eq:lamp"]["x"], 120.0);
    let (_, catalog) = api.get("/api/v1/hardware/catalog").await;
    assert!(!catalog.to_string().contains("Shelf LED bar"));
}

async fn gathered(api: &TestApi) -> crate::control::inputs::Gathered {
    let loaded = crate::plant::load(&api.db, "monstera-01")
        .await
        .unwrap()
        .unwrap();
    crate::control::inputs::gather(&api.db, &loaded, chrono::Duration::zero(), api.clock.now())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_control_sensor_out_of_service_blocks_watering_and_comes_back() {
    let api = TestApi::start().await;
    api.waterable("monstera-01").await;
    api.node_connected().await;
    sqlx::query("UPDATE plants SET auto_watering_enabled=1 WHERE plant_id='monstera-01'")
        .execute(api.db.pool())
        .await
        .unwrap();
    let (status, _) = api
        .json(
            "PUT",
            "/api/v1/nodes/node-01/components/soil-0/service",
            json!({"note": "cleaning"}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, node) = api.get("/api/v1/hardware/nodes/node-01").await;
    let soil = node["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "soil-0")
        .unwrap()
        .clone();
    assert_eq!(soil["in_service"], false);
    // The control reading counts as missing for every decision.
    assert!(gathered(&api).await.soil.is_none());

    // A required sensor out of service refuses a manual dose too.
    let (status, _) = api
        .json(
            "PUT",
            "/api/v1/nodes/node-01/components/leak-0/service",
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = api
        .json(
            "POST",
            "/api/v1/plants/monstera-01/water",
            json!({"ml": 30.0, "mode": "manual"}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(api.transport.commands().is_empty());
    // A pump cannot be put out of service: it would need its own stop rules.
    let (status, _) = api
        .json(
            "PUT",
            "/api/v1/nodes/node-01/components/pump-0/service",
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Back in service: the roles are as before and watering works again.
    for id in ["soil-0", "leak-0"] {
        let (status, _) = api
            .delete(&format!("/api/v1/nodes/node-01/components/{id}/service"))
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert!(gathered(&api).await.soil.is_some());
    let (_, plant) = api.get("/api/v1/plants/monstera-01").await;
    assert!(
        plant["bindings"]
            .to_string()
            .contains("\"role\":\"control\"")
    );
    let (status, body) = api
        .json(
            "POST",
            "/api/v1/plants/monstera-01/water",
            json!({"ml": 30.0, "mode": "manual"}),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
}

#[tokio::test]
async fn a_plan_is_checked_and_only_peripherals_go_over_mqtt() {
    let api = TestApi::start().await;
    api.with_node().await;
    let (_, plan) = api.get("/api/v1/nodes/node-01/components/plan").await;
    assert_eq!(plan["remote_peripherals"], false);
    assert!(plan["changes"].as_array().unwrap().is_empty());
    let mut components = plan["desired"]["components"].as_array().unwrap().clone();

    // Two power monitors on one address: refused, and nothing is sent.
    let mut wrong = components.clone();
    wrong.push(json!({"id": "pwr-a", "model": "ina260", "address": 64}));
    wrong.push(json!({"id": "pwr-b", "model": "ina260", "address": 64}));
    let (status, plan) = api
        .json(
            "PUT",
            "/api/v1/nodes/node-01/components/plan",
            json!({"components": wrong}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(plan["issues"].to_string().contains("i2c_conflict"));
    let (status, _) = api
        .json(
            "POST",
            "/api/v1/nodes/node-01/components/plan/apply",
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(api.transport.published().is_empty());

    // An air sensor on a Node that cannot take it remotely: USB, with the lines.
    components.push(json!({"id": "air-0", "model": "sht45"}));
    let (_, plan) = api
        .json(
            "PUT",
            "/api/v1/nodes/node-01/components/plan",
            json!({"components": components}),
        )
        .await;
    let change = &plan["changes"][0];
    assert_eq!(change["how"], "usb");
    assert_eq!(change["provision"][0], "provision sht45 on");

    // The same Node once it lists config.peripherals: sent, then confirmed.
    sqlx::query("UPDATE nodes SET status_json=json_set(status_json,'$.commands',json('[\"config.peripherals\"]')) WHERE node_id='node-01'")
        .execute(api.db.pool())
        .await
        .unwrap();
    let (status, plan) = api
        .json(
            "POST",
            "/api/v1/nodes/node-01/components/plan/apply",
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let sent = api.transport.published();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].retain && sent[0].topic.ends_with("/config"));
    let config: serde_json::Value = serde_json::from_slice(&sent[0].payload).unwrap();
    assert_eq!(config["data"]["peripherals"]["sht45"], true);
    assert_eq!(config["data"]["pump"]["enabled"], false);
    let version = plan["sent"]["config_version"].as_i64().unwrap();
    assert!(
        plan["applied"].is_null(),
        "nothing is applied before the Node says so"
    );

    sqlx::query("UPDATE nodes SET applied_config_version=? WHERE node_id='node-01'")
        .bind(version)
        .execute(api.db.pool())
        .await
        .unwrap();
    let (_, plan) = api.get("/api/v1/nodes/node-01/components/plan").await;
    assert!(plan["sent"].is_null());
    assert!(plan["applied"]["components"].to_string().contains("sht45"));
    assert!(plan["previous"].is_object());
}
