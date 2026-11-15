use std::collections::BTreeMap;

use njorun_app_core::{
    ActionAcknowledgement, ActionError, ActionFeedback, ActionKind, AppCore, AreaRegistryEntry,
    ConnectionStatus, DashboardOrder, DetailAction, EntityRegistryEntry, HaEntityState,
    PlaybackTarget, PrimaryTap,
};
use serde_json::{Value, json};

fn query_core() -> AppCore {
    let entity_id = "media_player.living_room";
    let areas = [AreaRegistryEntry {
        area_id: "living_room".to_owned(),
        name: "Living room".to_owned(),
        floor_id: None,
    }];
    let entities = [EntityRegistryEntry {
        entity_id: entity_id.to_owned(),
        area_id: Some("living_room".to_owned()),
        device_id: None,
        disabled_by: None,
        hidden_by: None,
        entity_category: None,
        name: None,
        icon: None,
    }];
    let states = [HaEntityState {
        entity_id: entity_id.to_owned(),
        state: "playing".to_owned(),
        attributes: BTreeMap::from([("supported_features".to_owned(), json!(131_073))]),
        last_updated: None,
        last_changed: None,
    }];
    let mut core = AppCore::default();
    core.set_connection(ConnectionStatus::Ready);
    core.refresh_from_ha(&areas, &[], &entities, &states, &DashboardOrder::default())
        .expect("fixture dashboard is valid");
    core
}

#[test]
fn media_library_queries_do_not_create_or_acknowledge_action_feedback() {
    let entity_id = "media_player.living_room";
    let mut core = query_core();
    let query = core
        .request_action(
            entity_id,
            &DetailAction::Entity {
                key: "media_browse".to_owned(),
                argument: Value::Null,
            },
        )
        .expect("browse is available");
    let (_, call) = query.into_call().expect("browse returns a service call");

    assert!(call.is_media_query());
    assert!(call.response_required());
    assert_eq!(
        core.dashboard().entity(entity_id).unwrap().action_feedback,
        None
    );
    assert_eq!(
        core.acknowledge(entity_id, ActionAcknowledgement::Accepted),
        Err(ActionError::NoPendingAction)
    );

    let playback = core
        .request_action(
            entity_id,
            &DetailAction::Entity {
                key: "media_pause".to_owned(),
                argument: Value::Null,
            },
        )
        .expect("transport remains actionable while browsing");
    assert!(matches!(playback, PrimaryTap::Call { .. }));
    assert_eq!(
        core.dashboard().entity(entity_id).unwrap().action_feedback,
        Some(ActionFeedback::AwaitingAcknowledgement {
            action: ActionKind::Playback(PlaybackTarget::Paused),
        })
    );
}
