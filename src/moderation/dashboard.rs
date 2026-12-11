//! Loopback-only unified controls with SSE push. A per-run bearer stays in the URL fragment.
use super::{
    ai::{AiHub, RoomDeliveryStatus},
    bridge::{AiRoomSnapshot, ProbeBridge},
    control::Controller,
    http::{self, ReadLimits},
    userscript::UserscriptHub,
};
use crate::download_task_bridge::DownloadTaskBridge;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::{Semaphore, broadcast, watch},
    task::{JoinHandle, JoinSet},
};

const MAX_CONCURRENT_CONNECTIONS: usize = 64;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_DEFAULT_BODY_BYTES: usize = 4 * 1024;
const MAX_DEEPSEEK_BODY_BYTES: usize = 64 * 1024;

fn update_channel() -> &'static broadcast::Sender<()> {
    static TX: OnceLock<broadcast::Sender<()>> = OnceLock::new();
    TX.get_or_init(|| broadcast::channel(64).0)
}

/// Signal connected dashboard SSE clients that room, timeline, or download state changed.
pub(crate) fn notify_update() {
    let _ = update_channel().send(());
}

struct Room {
    id: String,
    label: String,
    url: String,
    platform: String,
    bridge: Arc<Mutex<ProbeBridge>>,
}

pub struct Dashboard {
    pub url: String,
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl Dashboard {
    pub async fn bind(
        controller: &Controller,
        recordings: Option<DownloadTaskBridge>,
    ) -> Result<Self> {
        Self::bind_with_userscript(controller, recordings, None).await
    }

    pub async fn bind_with_userscript(
        controller: &Controller,
        recordings: Option<DownloadTaskBridge>,
        install_url: Option<String>,
    ) -> Result<Self> {
        let hub = controller.userscript.clone();
        let ai_hub = controller.ai_hub.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let rooms: Arc<Vec<Room>> = Arc::new(
            controller
                .tasks
                .values()
                .map(|t| Room {
                    id: t.id.clone(),
                    label: t.label.clone(),
                    url: t.scope.room_url.to_string(),
                    platform: t.scope.platform().into(),
                    bridge: t.server.bridge.clone(),
                })
                .collect(),
        );
        let (stop, mut stopped) = watch::channel(false);
        let auth = token.clone();
        let task = tokio::spawn(async move {
            let limit = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    _ = stopped.changed() => break,
                    Some(_) = clients.join_next(), if !clients.is_empty() => {}
                    accepted = listener.accept() => {
                        let Ok((socket, peer)) = accepted else { break; };
                        if !peer.ip().is_loopback() {
                            continue;
                        }
                        let Ok(permit) = limit.clone().try_acquire_owned() else {
                            continue;
                        };
                        let rooms = rooms.clone();
                        let auth = auth.clone();
                        let recordings = recordings.clone();
                        let hub = hub.clone();
                        let ai_hub = ai_hub.clone();
                        let install_url = install_url.clone();
                        let shutdown = stopped.clone();
                        clients.spawn(async move {
                            let _permit = permit;
                            let _ = handle(
                                socket,
                                address,
                                &auth,
                                &rooms,
                                recordings,
                                hub,
                                ai_hub,
                                install_url,
                                shutdown,
                            )
                            .await;
                        });
                    }
                }
            }
            clients.abort_all();
            while clients.join_next().await.is_some() {}
        });
        Ok(Self {
            url: format!("http://{address}/#{token}"),
            stop,
            task: Some(task),
        })
    }

    pub async fn stop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle(
    mut socket: TcpStream,
    address: SocketAddr,
    token: &str,
    rooms: &[Room],
    recordings: Option<DownloadTaskBridge>,
    hub: Option<UserscriptHub>,
    ai_hub: AiHub,
    install_url: Option<String>,
    shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let limits = ReadLimits {
        max_header_bytes: MAX_HEADER_BYTES,
        max_body_bytes: MAX_DEFAULT_BODY_BYTES,
        require_json_post: false,
        require_post_content_length: false,
        require_http_1_1: false,
    };
    let request = match tokio::time::timeout(
        Duration::from_secs(10),
        http::read_request_with(&mut socket, address, limits, |path| {
            if matches!(path, "/api/deepseek-reply" | "/api/deepseek-key")
                || path.starts_with("/api/ai/")
            {
                Some(MAX_DEEPSEEK_BODY_BYTES)
            } else {
                None
            }
        }),
    )
    .await
    {
        Ok(Ok(request)) => request,
        Ok(Err(error)) if error.to_string() == "invalid host or framing" => {
            return http::respond(&mut socket, 403, "application/json", b"{}").await;
        }
        _ => return Ok(()),
    };

    if request.method == "GET" && (request.path == "/" || request.path.starts_with("/?")) {
        return http::respond(
            &mut socket,
            200,
            "text/html; charset=utf-8",
            include_bytes!("../../assets/moderation/dashboard.html"),
        )
        .await;
    }
    if request.method == "GET" && (request.path == "/ai" || request.path.starts_with("/ai?")) {
        return http::respond(
            &mut socket,
            200,
            "text/html; charset=utf-8",
            include_bytes!("../../assets/moderation/ai_studio.html"),
        )
        .await;
    }

    let origin = format!("http://{address}");
    if request.bearer != token || (!request.origin.is_empty() && request.origin != origin) {
        return http::respond(&mut socket, 403, "application/json", b"{}").await;
    }

    if request.method == "GET" && request.path == "/api/events" {
        return stream_events(&mut socket, shutdown).await;
    }

    let is_mutation = request.method == "POST"
        && !matches!(
            request.path.as_str(),
            "/api/timeline" | "/api/room-settings" | "/api/deepseek-reply"
        )
        && !request.path.starts_with("/api/ai/");
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        dispatch_api(
            &request.method,
            &request.path,
            request.content_type.as_deref(),
            &request.body,
            rooms,
            recordings,
            hub,
            &ai_hub,
            install_url,
        ),
    )
    .await
    .map_err(|_| anyhow::anyhow!("request timed out"))
    .and_then(|inner| inner);

    if is_mutation && result.is_ok() {
        notify_update();
    }

    let (status, value) = match result {
        Ok(value) => (200, value),
        Err(error) => (422, json!({ "error": error.to_string() })),
    };
    http::respond(
        &mut socket,
        status,
        "application/json",
        &serde_json::to_vec(&value)?,
    )
    .await
}

async fn stream_events(
    socket: &mut TcpStream,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n";
    socket.write_all(header.as_bytes()).await?;
    socket.write_all(b"data: {\"type\":\"connected\"}\n\n").await?;
    let mut updates = update_channel().subscribe();
    let mut keepalive = tokio::time::interval(Duration::from_secs(15));
    keepalive.tick().await;
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            event = updates.recv() => {
                match event {
                    Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Coalesce rapid event bursts into a single client refresh.
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        while updates.try_recv().is_ok() {}
                        if socket.write_all(b"data: {\"type\":\"update\"}\n\n").await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = keepalive.tick() => {
                if socket.write_all(b": keepalive\n\n").await.is_err() {
                    break;
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_api(
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body_bytes: &[u8],
    rooms: &[Room],
    recordings: Option<DownloadTaskBridge>,
    hub: Option<UserscriptHub>,
    ai_hub: &AiHub,
    install_url: Option<String>,
) -> Result<Value> {
    if method == "GET" && path == "/api/state" {
        return handle_state(rooms, recordings, hub, ai_hub, install_url).await;
    }
    if method == "GET" && path == "/api/ai/state" {
        let rows = collect_room_rows(rooms, hub.as_ref());
        let mut st = ai_hub.bootstrap_state(&rows)?;
        st["userscript_install_url"] = json!(install_url);
        return Ok(st);
    }
    if method == "GET" && path == "/api/deepseek-key" {
        return super::deepseek::key_status();
    }
    if method != "POST" || content_type != Some("application/json") {
        bail!("invalid action");
    }
    let body: Value = serde_json::from_slice(body_bytes)?;
    if path.starts_with("/api/ai/") {
        let mut out = dispatch_ai_api(path, &body, rooms, hub.as_ref(), ai_hub).await?;
        if out.get("config").is_some() && out.get("queue").is_some() {
            out["userscript_install_url"] = json!(install_url);
        } else if let Some(inner) = out.get_mut("state").and_then(Value::as_object_mut) {
            inner.insert("userscript_install_url".into(), json!(install_url));
        }
        return Ok(out);
    }
    if path == "/api/scoring" {
        let enabled = body["enabled"].as_bool().context("enabled required")?;
        super::decision::set_enabled(enabled);
        return Ok(json!({ "scoring_enabled": super::decision::is_enabled() }));
    }
    if path == "/api/deepseek-key" {
        return match body["action"].as_str() {
            Some("save") => {
                super::deepseek::save_key(body["key"].as_str().context("请输入 API Key")?)
            }
            Some("save_settings") => super::deepseek::save_settings(
                body["model"].as_str(),
                body["base_url"].as_str(),
                body["system_prompt"].as_str(),
            ),
            Some("delete") => super::deepseek::delete_key(),
            _ => bail!("invalid action"),
        };
    }
    let id = body["id"].as_str().context("id required")?;
    if path == "/api/deepseek-reply" {
        let room_exists = rooms.iter().any(|r| {
            r.id == id
                || r.bridge
                    .lock()
                    .ok()
                    .and_then(|b| b.dashboard_connection(&r.id, id))
                    .is_some()
        }) || hub
            .as_ref()
            .is_some_and(|h| h.rows().iter().any(|r| r["id"] == id));
        if !room_exists {
            bail!("unknown room");
        }
        return super::deepseek::suggest(&body).await;
    }
    if path == "/api/download" {
        let tasks = recordings.as_ref().context("recording unavailable")?;
        let task = match body["action"].as_str() {
            Some("pause") => tasks.pause(id).await,
            Some("start") => tasks.start(id).await,
            Some("delete") => tasks.delete(id).await,
            _ => None,
        };
        return Ok(json!({ "task": task.context("unknown recording task or action")? }));
    }
    for room in rooms.iter().filter(|r| r.platform == "wechat_channels") {
        let mut bridge = room
            .bridge
            .lock()
            .map_err(|_| anyhow::anyhow!("bridge unavailable"))?;
        if let Some(connection) = bridge.dashboard_connection(&room.id, id) {
            return dispatch_wechat_connection(&mut bridge, &connection, path, &body);
        }
    }
    if !rooms.iter().any(|r| r.id == id) {
        let hub = hub.as_ref().context("unknown room")?;
        return dispatch_userscript_room(hub, id, path, &body);
    }
    let room = rooms.iter().find(|r| r.id == id).context("unknown room")?;
    let mut bridge = room
        .bridge
        .lock()
        .map_err(|_| anyhow::anyhow!("bridge unavailable"))?;
    if room.platform == "wechat_channels"
        && !bridge
            .dashboard_rooms(&room.id, &room.label, &room.url)
            .is_empty()
    {
        bail!("请选择具体直播间");
    }
    dispatch_direct_room(&mut bridge, path, &body)
}

fn collect_room_rows(rooms: &[Room], hub: Option<&UserscriptHub>) -> Vec<Value> {
    let mut rows: Vec<_> = rooms
        .iter()
        .flat_map(|r| {
            let bridge = r.bridge.lock().ok();
            if r.platform == "wechat_channels" {
                if let Some(b) = bridge.as_ref() {
                    let active = b.dashboard_rooms(&r.id, &r.label, &r.url);
                    if !active.is_empty() {
                        return active;
                    }
                }
            }
            let name = bridge.as_ref().and_then(|b| b.anchor_name());
            let identity = if r.platform == "douyin" {
                bridge.as_ref().map(|b| b.scope.room_key.clone())
            } else {
                None
            };
            vec![json!({
                "id": r.id,
                "label": name.unwrap_or(&r.label),
                "anchor_name": name,
                "room_identity": identity,
                "timed_summary": bridge.as_ref().map(|b| b.timed_summary()),
                "url": r.url,
                "platform": r.platform,
                "control": bridge.as_ref().map(|b| b.control_status())
            })]
        })
        .collect();
    if let Some(hub) = hub {
        rows.extend(hub.rows());
    }
    rows
}

async fn handle_state(
    rooms: &[Room],
    recordings: Option<DownloadTaskBridge>,
    hub: Option<UserscriptHub>,
    ai_hub: &AiHub,
    install_url: Option<String>,
) -> Result<Value> {
    let mut rows = collect_room_rows(rooms, hub.as_ref());
    for row in &mut rows {
        let dash_id = row["id"].as_str().unwrap_or("");
        let platform = row["platform"].as_str().unwrap_or("");
        let identity = row["room_identity"].as_str();
        let anchor = row["anchor_name"].as_str();
        let room_key = super::ai::config_store::make_room_key(platform, identity, dash_id);
        row["latest_ai_draft"] = ai_hub
            .latest_pending_for_room(dash_id, &room_key, anchor, platform)
            .unwrap_or(Value::Null);
    }
    let downloads = if let Some(t) = &recordings {
        t.list().await
    } else {
        vec![]
    };
    Ok(json!({
        "rooms": rows,
        "ai_enabled": ai_hub.is_enabled(),
        "ai_unread_count": if ai_hub.is_enabled() { ai_hub.unread_review_count() } else { 0 },
        "scoring_enabled": super::decision::is_enabled(),
        "scoring_model": ai_hub.scoring_model_summary(),
        "userscript_install_url": install_url,
        "downloads": downloads
    }))
}

fn resolve_ai_room(
    rooms: &[Room],
    hub: Option<&UserscriptHub>,
    id: &str,
) -> Result<AiRoomSnapshot> {
    for room in rooms.iter().filter(|r| r.platform == "wechat_channels") {
        let bridge = room
            .bridge
            .lock()
            .map_err(|_| anyhow::anyhow!("bridge unavailable"))?;
        if let Some(conn) = bridge.dashboard_connection(&room.id, id) {
            return Ok(bridge.ai_snapshot(id, &room.label, Some(&conn)));
        }
    }
    if let Some(room) = rooms.iter().find(|r| r.id == id) {
        let bridge = room
            .bridge
            .lock()
            .map_err(|_| anyhow::anyhow!("bridge unavailable"))?;
        if room.platform == "wechat_channels"
            && !bridge
                .dashboard_rooms(&room.id, &room.label, &room.url)
                .is_empty()
        {
            bail!("请选择具体直播间");
        }
        return Ok(bridge.ai_snapshot(id, &room.label, None));
    }
    let hub = hub.context("直播间未连接或已关闭")?;
    hub.ai_snapshot(id)
}

fn send_to_dashboard_room(
    rooms: &[Room],
    hub: Option<&UserscriptHub>,
    id: &str,
    text: &str,
) -> Result<Value> {
    let payload = json!({ "id": id, "text": text });
    for room in rooms.iter().filter(|r| r.platform == "wechat_channels") {
        let mut bridge = room
            .bridge
            .lock()
            .map_err(|_| anyhow::anyhow!("bridge unavailable"))?;
        if let Some(connection) = bridge.dashboard_connection(&room.id, id) {
            return dispatch_wechat_connection(&mut bridge, &connection, "/api/send-message", &payload);
        }
    }
    if !rooms.iter().any(|r| r.id == id) {
        let hub = hub.context("直播间未连接或已关闭")?;
        return dispatch_userscript_room(hub, id, "/api/send-message", &payload);
    }
    let room = rooms.iter().find(|r| r.id == id).context("unknown room")?;
    let mut bridge = room
        .bridge
        .lock()
        .map_err(|_| anyhow::anyhow!("bridge unavailable"))?;
    if room.platform == "wechat_channels"
        && !bridge
            .dashboard_rooms(&room.id, &room.label, &room.url)
            .is_empty()
    {
        bail!("请选择具体直播间");
    }
    dispatch_direct_room(&mut bridge, "/api/send-message", &payload)
}

async fn dispatch_ai_api(
    path: &str,
    body: &Value,
    rooms: &[Room],
    hub: Option<&UserscriptHub>,
    ai_hub: &AiHub,
) -> Result<Value> {
    match path {
        "/api/ai/providers" => {
            let rows = collect_room_rows(rooms, hub);
            ai_hub.handle_provider_action(body, &rows).await
        }
        "/api/ai/settings" => {
            ai_hub.update_settings(body)?;
            let rows = collect_room_rows(rooms, hub);
            ai_hub.bootstrap_state(&rows)
        }
        "/api/ai/room-profile" => {
            let room_key = body["room_key"].as_str().context("room_key required")?;
            let profile = &body["profile"];
            ai_hub.update_room_profile(room_key, profile)?;
            let rows = collect_room_rows(rooms, hub);
            ai_hub.bootstrap_state(&rows)
        }
        "/api/ai/queue" => {
            let action = body["action"].as_str().context("action required")?;
            ai_hub.mutate_queue(
                action,
                body["draft_id"].as_str(),
                body["text"].as_str(),
                body["room_id"].as_str(),
            )?;
            let rows = collect_room_rows(rooms, hub);
            ai_hub.bootstrap_state(&rows)
        }
        "/api/ai/generate" => {
            let skill_id = body["skill_id"].as_str().context("请选择生成场景")?;
            let universal = body["universal"].as_bool().unwrap_or(false);
            let rows = collect_room_rows(rooms, hub);
            let has_douyin = rows.iter().any(|r| r["platform"] == "douyin");
            let room_id = body["room_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let (dash_id, room_key, platform, label, anchor, seeds, timeline) =
                if let Some(id) = room_id.filter(|_| !universal) {
                    let snap = resolve_ai_room(rooms, hub, id)?;
                    (
                        Some(snap.dashboard_id),
                        Some(snap.room_key),
                        snap.platform,
                        Some(snap.label),
                        snap.anchor_name,
                        snap.seed_messages,
                        Some(snap.timeline),
                    )
                } else {
                    (
                        None,
                        None,
                        if has_douyin {
                            "douyin".to_owned()
                        } else {
                            "wechat_channels".to_owned()
                        },
                        Some("双房通用".to_owned()),
                        None,
                        vec![],
                        None,
                    )
                };

            let items = ai_hub
                .generate_manual(
                    skill_id,
                    universal,
                    dash_id,
                    room_key,
                    &platform,
                    label,
                    anchor,
                    body["talent_name"].as_str().map(str::to_owned),
                    body["dedicate_to"].as_str().map(str::to_owned),
                    body["user_hint"].as_str().map(str::to_owned),
                    seeds,
                    timeline,
                )
                .await?;
            let next_rows = collect_room_rows(rooms, hub);
            Ok(json!({
                "items": items,
                "state": ai_hub.bootstrap_state(&next_rows)?
            }))
        }
        "/api/ai/send" => {
            let text = body["text"].as_str().context("请输入要发送的文案")?;
            let draft_id = body["draft_id"].as_str();
            let raw_ids = body["room_ids"]
                .as_array()
                .context("请至少勾选一个要发送的直播间")?;
            if raw_ids.is_empty() || raw_ids.len() > 8 {
                bail!("请选择 1 至 8 个目标直播间");
            }
            let mut target_ids = Vec::new();
            for item in raw_ids {
                let id = item.as_str().context("直播间编号格式无效")?.trim();
                if !id.is_empty() && !target_ids.iter().any(|x| x == id) {
                    target_ids.push(id.to_owned());
                }
            }
            if target_ids.is_empty() {
                bail!("请至少勾选一个要发送的直播间");
            }

            let mut results = serde_json::Map::new();
            let mut seen_platforms = std::collections::HashSet::new();
            for room_id in &target_ids {
                match resolve_ai_room(rooms, hub, room_id) {
                    Ok(snap) => {
                        match ai_hub.prepare_text_for_room(
                            text,
                            &snap.room_key,
                            snap.anchor_name.as_deref(),
                            &snap.platform,
                        ) {
                            Ok(rendered) => {
                                // Stagger same-platform multi-room dispatch to avoid cross-room anti-spam throttling.
                                if !seen_platforms.insert(snap.platform.clone()) {
                                    tokio::time::sleep(Duration::from_millis(1600)).await;
                                }
                                match send_to_dashboard_room(rooms, hub, room_id, &rendered) {
                                    Ok(resp) => {
                                        let action_id =
                                            resp["action_id"].as_str().map(str::to_owned);
                                        ai_hub.record_delivery(
                                            draft_id,
                                            text,
                                            room_id,
                                            &snap.room_key,
                                            &rendered,
                                            RoomDeliveryStatus {
                                                state: "queued".into(),
                                                action_id: action_id.clone(),
                                                error: None,
                                            },
                                        );
                                        results.insert(
                                            room_id.clone(),
                                            json!({
                                                "ok": true,
                                                "state": "queued",
                                                "action_id": action_id,
                                                "rendered_text": rendered,
                                            }),
                                        );
                                    }
                                    Err(err) => {
                                        let msg = err.to_string();
                                        ai_hub.record_delivery(
                                            draft_id,
                                            text,
                                            room_id,
                                            &snap.room_key,
                                            &rendered,
                                            RoomDeliveryStatus {
                                                state: "error".into(),
                                                action_id: None,
                                                error: Some(msg.clone()),
                                            },
                                        );
                                        results.insert(
                                            room_id.clone(),
                                            json!({ "ok": false, "error": msg }),
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                ai_hub.record_delivery(
                                    draft_id,
                                    text,
                                    room_id,
                                    &snap.room_key,
                                    text,
                                    RoomDeliveryStatus {
                                        state: "error".into(),
                                        action_id: None,
                                        error: Some(msg.clone()),
                                    },
                                );
                                results.insert(
                                    room_id.clone(),
                                    json!({ "ok": false, "error": msg }),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        let msg = if err.to_string() == "unknown room" {
                            "直播间已关闭或未连接".to_owned()
                        } else {
                            err.to_string()
                        };
                        results.insert(room_id.clone(), json!({ "ok": false, "error": msg }));
                    }
                }
            }
            notify_update();
            let next_rows = collect_room_rows(rooms, hub);
            Ok(json!({
                "results": results,
                "state": ai_hub.bootstrap_state(&next_rows)?
            }))
        }
        _ => bail!("unknown AI action"),
    }
}

fn parse_like_burst_count(body: &Value) -> Result<u32> {
    body["count"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .context("count required")
}

fn dispatch_wechat_connection(
    bridge: &mut ProbeBridge,
    connection: &str,
    path: &str,
    body: &Value,
) -> Result<Value> {
    match path {
        "/api/moderation" => bridge.dashboard_set_enabled(
            connection,
            body["enabled"].as_bool().context("enabled required")?,
        ),
        "/api/timeline" => bridge.dashboard_timeline(connection),
        "/api/reply-suggestions" => bridge.dashboard_replies(
            connection,
            body["entry_id"].as_str().context("entry_id required")?,
        ),
        "/api/speech" => bridge.dashboard_speech(
            connection,
            body["enabled"].as_bool().context("enabled required")?,
        ),
        "/api/record" => bridge.dashboard_record(connection),
        "/api/like-burst" => bridge.dashboard_like_burst(connection, parse_like_burst_count(body)?),
        "/api/send-message" => bridge.dashboard_send(
            Some(connection),
            body["text"].as_str().context("text required")?,
        ),
        "/api/room-settings" => bridge.dashboard_settings(connection),
        "/api/room-rules" => {
            let identity = bridge
                .dashboard_identity(connection)
                .context("直播间身份尚未识别")?;
            if body["room_id"].as_str() != Some(identity.as_str()) {
                bail!("直播间身份不匹配");
            }
            bridge.patch_room_rules(
                &identity,
                serde_json::from_value(body["rules"].clone())?,
                body["revision"].as_str(),
            )
        }
        _ => bail!("unknown action"),
    }
}

fn dispatch_userscript_room(
    hub: &UserscriptHub,
    id: &str,
    path: &str,
    body: &Value,
) -> Result<Value> {
    match path {
        "/api/moderation" => {
            hub.action(id, Some(body["enabled"].as_bool().context("enabled required")?))
        }
        "/api/record" => hub.action(id, None),
        "/api/like-burst" => hub.like_burst(id, parse_like_burst_count(body)?),
        "/api/send-message" => {
            hub.send_message(id, body["text"].as_str().context("text required")?)
        }
        "/api/timeline" => hub.timeline(id),
        "/api/room-settings" => hub.room_settings(id),
        "/api/room-rules" => hub.patch_room_rules(
            id,
            body["room_id"].as_str().context("room_id required")?,
            serde_json::from_value(body["rules"].clone())?,
            body["revision"].as_str(),
        ),
        "/api/reply-suggestions" => hub.request_replies(
            id,
            body["entry_id"].as_str().context("entry_id required")?,
        ),
        "/api/speech" => {
            hub.speech_action(id, body["enabled"].as_bool().context("enabled required")?)
        }
        _ => bail!("unknown action"),
    }
}

fn dispatch_direct_room(bridge: &mut ProbeBridge, path: &str, body: &Value) -> Result<Value> {
    match path {
        "/api/moderation" => {
            bridge.set_moderation_enabled(body["enabled"].as_bool().context("enabled required")?)
        }
        "/api/record" => bridge.request_recording(),
        "/api/like-burst" => bridge.request_like_burst(parse_like_burst_count(body)?),
        "/api/send-message" => {
            bridge.dashboard_send(None, body["text"].as_str().context("text required")?)
        }
        "/api/timeline" => Ok(bridge.timeline()),
        "/api/room-settings" => Ok(bridge.room_settings()),
        "/api/room-rules" => bridge.patch_room_rules(
            body["room_id"].as_str().context("room_id required")?,
            serde_json::from_value(body["rules"].clone())?,
            body["revision"].as_str(),
        ),
        "/api/reply-suggestions" => {
            bridge.request_replies(body["entry_id"].as_str().context("entry_id required")?)
        }
        "/api/speech" => {
            bridge.request_speech(body["enabled"].as_bool().context("enabled required")?)
        }
        _ => bail!("unknown action"),
    }
}
