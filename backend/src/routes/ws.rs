use std::collections::HashMap;

use axum::{
    extract::{
        Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::IntoResponse,
};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, info, warn};

use super::score_update_message;
use crate::app_state::AppState;
use crate::bandmap::{BandMapEvent, BandMapManager, BandMapSpot, BandMapSpotType};
use crate::db::{contact_log_id, contact_meta_value};
use crate::dxcluster::format_dxcluster_frequency_khz;
use crate::radio::{ClientMessage, ServerMessage};
use crate::validation;

pub(crate) async fn ws_handler(
    State(app_state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let session_id = params.get("session_id").cloned().unwrap_or_default();
    let radio_id = params
        .get("radio_id")
        .and_then(|value| value.parse::<i64>().ok());
    let log_id = params
        .get("log_id")
        .and_then(|value| value.parse::<i64>().ok());
    ws.on_upgrade(move |socket| handle_socket(socket, app_state, session_id, radio_id, log_id))
}

async fn handle_socket(
    socket: WebSocket,
    app_state: AppState,
    session_id: String,
    radio_id: Option<i64>,
    log_id: Option<i64>,
) {
    let Some(radio_id) = radio_id else {
        warn!(session_id, "backend websocket missing radio_id");
        return;
    };
    let Some(log_id) = log_id else {
        warn!(session_id, radio_id, "backend websocket missing log_id");
        return;
    };
    let mut log_events = app_state.log_events.subscribe();
    if let Err(error) = app_state.log_cache.ensure_loaded(log_id).await {
        warn!(log_id, %error, "cannot load websocket log");
        return;
    }

    info!(session_id, radio_id, "backend websocket connected");
    let (mut sender, mut receiver) = socket.split();

    if let Some(totals) = app_state.incremental_scoring.totals(log_id) {
        let score_update = score_update_message(log_id, &totals);
        if sender
            .send(Message::Text(
                serde_json::to_string(&score_update)
                    .expect("score update should serialize")
                    .into(),
            ))
            .await
            .is_err()
        {
            return;
        }
    }

    let (direct_tx, mut direct_rx) = mpsc::channel::<ServerMessage>(32);
    let mut bandmap_enabled = false;
    let mut bandmap_subscription: Option<tokio::task::JoinHandle<()>> = None;
    let outbound_session_id = session_id.clone();
    let outbound_log_id = Some(log_id);
    let outbound = tokio::spawn(async move {
        loop {
            let message = tokio::select! {
                event = log_events.recv() => match event {
                    Ok(event) => match websocket_log_event_for_client(event, outbound_session_id.as_str(), outbound_log_id) {
                        Some(event) => serde_json::to_string(&event).expect("log event should serialize"),
                        None => continue,
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                direct = direct_rx.recv() => match direct {
                    Some(message) => {
                        if let ServerMessage::Pong { request_id } = &message {
                            debug!(session_id = %outbound_session_id, radio_id, request_id, "sending websocket pong");
                        }
                        serde_json::to_string(&message).expect("direct message should serialize")
                    }
                    None => break,
                }
            };

            if sender.send(Message::Text(message.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(message)) = receiver.next().await {
        let Message::Text(text) = message else {
            continue;
        };
        match serde_json::from_str::<ClientMessage>(&text) {
            Ok(ClientMessage::Ping { request_id }) => {
                debug!(session_id, radio_id, request_id, "websocket ping received");
                debug!(session_id, radio_id, request_id, "queueing websocket pong");
                if direct_tx
                    .send(ServerMessage::Pong { request_id })
                    .await
                    .is_err()
                {
                    debug!(
                        session_id,
                        radio_id, "failed to queue websocket pong; session closed"
                    );
                    break;
                }
            }
            Ok(ClientMessage::SetDxClusterEnabled { enabled })
            | Ok(ClientMessage::SetBandMapEnabled { enabled }) => {
                debug!(
                    session_id,
                    radio_id, enabled, "websocket set_bandmap_enabled command received"
                );
                if bandmap_enabled == enabled {
                    continue;
                }
                bandmap_enabled = enabled;
                if let Some(subscription) = bandmap_subscription.take() {
                    subscription.abort();
                }
                if enabled {
                    bandmap_subscription = Some(spawn_bandmap_websocket_subscription(
                        app_state.bandmap.clone(),
                        direct_tx.clone(),
                        session_id.clone(),
                        radio_id,
                        Some(log_id),
                    ));
                    if direct_tx
                        .send(ServerMessage::BandMapSubscriptionReady)
                        .await
                        .is_err()
                    {
                        debug!(
                            session_id,
                            radio_id,
                            "failed to queue bandmap subscription ready message; session closed"
                        );
                        break;
                    }
                }
            }
            Ok(ClientMessage::SendDxClusterSpot {
                frequency_hz,
                call,
                comment,
            }) => {
                debug!(
                    session_id,
                    radio_id, frequency_hz, call, "websocket send_dxcluster_spot command received"
                );
                if let Err(error) =
                    validation::validate_dxcluster_spot_request(frequency_hz, &call, &comment)
                {
                    warn!(session_id, radio_id, frequency_hz, call, %error, "invalid websocket send_dxcluster_spot command");
                    continue;
                }
                let frequency_khz = format_dxcluster_frequency_khz(frequency_hz);
                let normalized_call = call.trim().to_uppercase();
                let text = format!(
                    "DX {} {} {}",
                    frequency_khz,
                    normalized_call,
                    comment.trim()
                );
                if let Err(error) = app_state.dxcluster.send_text(text).await {
                    warn!(session_id, radio_id, frequency_hz, call = %normalized_call, %error, "failed to send DX Cluster spot");
                }
            }
            Err(error) => warn!(session_id, radio_id, %error, "invalid websocket message"),
        }
    }

    if let Some(subscription) = bandmap_subscription {
        subscription.abort();
    }
    outbound.abort();
    info!(session_id, radio_id, "backend websocket disconnected");
}

fn spawn_bandmap_websocket_subscription(
    bandmap: BandMapManager,
    direct_tx: mpsc::Sender<ServerMessage>,
    session_id: String,
    radio_id: i64,
    log_id: Option<i64>,
) -> tokio::task::JoinHandle<()> {
    let mut events = bandmap.subscribe();
    tokio::spawn(async move {
        loop {
            let message = match events.recv().await {
                Ok(BandMapEvent::SpotUpserted { sequence, spot }) => {
                    if !bandmap_spot_visible_for_log(&spot, log_id) {
                        ServerMessage::BandMapSequence { sequence }
                    } else {
                        ServerMessage::BandMapSpot { sequence, spot }
                    }
                }
                Ok(BandMapEvent::SpotDeleted { sequence, id }) => {
                    ServerMessage::BandMapSpotDeleted { sequence, id }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(session_id = %session_id, radio_id, skipped, "websocket band map subscription lagged");
                    ServerMessage::BandMapSequence {
                        sequence: bandmap.current_sequence(),
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            };

            if direct_tx.send(message).await.is_err() {
                debug!(session_id = %session_id, radio_id, "websocket band map subscription closed");
                break;
            }
        }
    })
}

fn bandmap_spot_visible_for_log(spot: &BandMapSpot, log_id: Option<i64>) -> bool {
    if !matches!(spot.spot_type, BandMapSpotType::Local) {
        return true;
    }
    match (spot.log_id, log_id) {
        (Some(spot_log_id), Some(requested_log_id)) => spot_log_id == requested_log_id,
        (Some(_), None) => false,
        _ => true,
    }
}

pub(crate) fn websocket_log_event_for_client(
    event: ServerMessage,
    outbound_session_id: &str,
    outbound_log_id: Option<i64>,
) -> Option<ServerMessage> {
    let outbound_log_id = outbound_log_id?;
    match event {
        ServerMessage::LogEntry { contact } => {
            if contact_log_id(&contact) != Some(outbound_log_id) {
                return None;
            }
            let contact_session_id =
                contact_meta_value(&contact, "sessionId").and_then(serde_json::Value::as_str);
            if contact_session_id == Some(outbound_session_id) {
                return None;
            }
            Some(ServerMessage::LogEntry { contact })
        }
        ServerMessage::ContactDeleted { id, log_id } if log_id == outbound_log_id => {
            Some(ServerMessage::ContactDeleted { id, log_id })
        }
        ServerMessage::ScoreUpdate {
            log_id,
            qso_count,
            multipliers,
            bonus_points,
            total_score,
        } if log_id == outbound_log_id => Some(ServerMessage::ScoreUpdate {
            log_id,
            qso_count,
            multipliers,
            bonus_points,
            total_score,
        }),
        ServerMessage::SupercheckpartialUpdate { callsigns } => {
            Some(ServerMessage::SupercheckpartialUpdate { callsigns })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::committed_contact;

    #[test]
    fn websocket_log_entry_is_only_sent_to_matching_log() {
        let event = ServerMessage::LogEntry {
            contact: committed_contact(1, "origin-session"),
        };

        assert!(websocket_log_event_for_client(event.clone(), "other-session", Some(1)).is_some());
        assert!(websocket_log_event_for_client(event, "other-session", Some(2)).is_none());
    }

    #[test]
    fn websocket_log_entry_skips_same_session_echoes() {
        let event = ServerMessage::LogEntry {
            contact: committed_contact(1, "origin-session"),
        };

        assert!(websocket_log_event_for_client(event, "origin-session", Some(1)).is_none());
    }

    #[test]
    fn websocket_contact_deleted_and_score_updates_are_log_scoped() {
        let deleted = ServerMessage::ContactDeleted { id: 55, log_id: 7 };
        assert!(websocket_log_event_for_client(deleted.clone(), "session", Some(7)).is_some());
        assert!(websocket_log_event_for_client(deleted, "session", Some(8)).is_none());

        let score = ServerMessage::ScoreUpdate {
            log_id: 7,
            qso_count: 10,
            multipliers: 3,
            bonus_points: 5,
            total_score: 35,
        };
        assert!(websocket_log_event_for_client(score.clone(), "session", Some(7)).is_some());
        assert!(websocket_log_event_for_client(score, "session", Some(8)).is_none());
    }

    #[test]
    fn websocket_supercheckpartial_updates_are_broadcast_globally() {
        let update = ServerMessage::SupercheckpartialUpdate {
            callsigns: vec!["K1ABC".to_string()],
        };

        assert!(websocket_log_event_for_client(update.clone(), "session-a", Some(7)).is_some());
        assert!(websocket_log_event_for_client(update.clone(), "session-a", Some(8)).is_some());
        assert!(websocket_log_event_for_client(update, "session-a", None).is_none());
    }
}
