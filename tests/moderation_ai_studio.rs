use live_archive_core::{
    credentials::{CredentialStore, MemoryCredentialStore},
    moderation::{
        control::{Controller, LoadedControl},
        dashboard::Dashboard,
        protocol::{EventBatch, Hello, Poll},
    },
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[tokio::test]
async fn ai_studio_persists_profiles_generates_talent_intro_handles_vip_and_periodic_and_broadcasts() {
    let dir = tempfile::tempdir().unwrap();
    for (id, rid) in [("room1", "111"), ("room2", "222")] {
        std::fs::write(
            dir.path().join(format!("{id}.yml")),
            format!(
                "version: 1\nmode: fill_only\nsending: {{automatic: true}}\ntimed_messages:\n  enabled: true\n  interval_seconds: 1\n  min_comments: 1\n  count_scope: comments\n  messages: ['点点关注不迷路']\nroom:\n  platform: douyin\n  adapter: douyin.live_page\n  url: https://live.douyin.com/{rid}\n"
            ),
        )
        .unwrap();
    }
    std::fs::write(
        dir.path().join("unified.yml"),
        "version: 2\ndashboard: true\nstart_enabled: true\ndirectory: data\naccounts:\n  - id: acc1\n    platform: douyin\n  - id: acc2\n    platform: douyin\ntasks:\n  - id: room1\n    label: 直播间一\n    account_id: acc1\n    config: room1.yml\n  - id: room2\n    label: 直播间二\n    account_id: acc2\n    config: room2.yml\n",
    )
    .unwrap();

    let loaded = LoadedControl::load(&dir.path().join("unified.yml")).unwrap();
    let mut controller = Controller::bind(&loaded).await.unwrap();
    let mut dashboard = Dashboard::bind(&controller, None).await.unwrap();
    let mut url = url::Url::parse(&dashboard.url).unwrap();
    let token = url.fragment().unwrap().to_owned();
    url.set_fragment(None);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Standalone /ai HTML route serves cleanly
    let ai_page = client.get(url.join("ai").unwrap()).send().await.unwrap();
    assert_eq!(ai_page.status(), 200);
    assert!(ai_page.text().await.unwrap().contains("AI 场控台"));

    // Connect both rooms with current client_version so manual send works
    let mut sessions = Vec::new();
    for (task_id, rid, anchor_name) in [("room1", "111", "小心怡"), ("room2", "222", "阿泽")] {
        let mut bridge = controller.tasks[task_id].server.bridge.lock().unwrap();
        bridge.configure_ui(false, true);
        let relay = bridge.relay_token.clone();
        let boot = bridge.bootstrap_config(&relay).unwrap();
        let page_url = format!("https://live.douyin.com/{rid}");
        let hello = bridge
            .hello(
                serde_json::from_value::<Hello>(json!({
                    "v": 1,
                    "ticket": boot["ticket"],
                    "page_url": page_url,
                    "document_id": task_id,
                    "adapter_id": "douyin.live_page",
                    "client_version": env!("CARGO_PKG_VERSION")
                }))
                .unwrap(),
            )
            .unwrap();
        let profile_batch = json!({
            "v": 1,
            "connection_id": hello["connection_id"],
            "binding_id": hello["binding_id"],
            "first_seq": 1,
            "events": [{
                "seq": 1,
                "event_id": "p1",
                "event_type": "room.profile",
                "source_kind": "diagnostic",
                "payload": { "nickname": anchor_name }
            }]
        });
        bridge
            .events(
                hello["token"].as_str().unwrap(),
                serde_json::from_value::<EventBatch>(profile_batch).unwrap(),
            )
            .unwrap();
        sessions.push((task_id, page_url, hello));
    }

    let post = |path: &str, body: Value| {
        client
            .post(url.join(path).unwrap())
            .bearer_auth(&token)
            .json(&body)
    };

    // 1. Save persistent room profiles for room1 & room2 and verify ai-studio.yml is written
    for (rkey, nick, periodic_mode) in [
        ("douyin:111", "小心怡", "ai"),
        ("douyin:222", "阿泽", "fixed"),
    ] {
        let r = post(
            "api/ai/room-profile",
            json!({
                "room_key": rkey,
                "profile": {
                    "host_nickname": nick,
                    "talent_type": "唱歌",
                    "audience_call": "直播间家人们",
                    "favorite_emojis": ["[抱拳]"],
                    "periodic_mode": periodic_mode
                }
            }),
        )
        .send()
        .await
        .unwrap();
        assert_eq!(r.status(), 200);
    }
    assert!(dir.path().join("ai-studio.yml").is_file());

    // 1b. Verify AI model copy generation is OFF by default on startup (blocks manual & VIP background calls until manually enabled)
    let init_ai_state: Value = client
        .get(url.join("api/ai/state").unwrap())
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(init_ai_state["enabled"], false, "AI copy generation must default to off on startup");
    assert_eq!(
        post(
            "api/ai/generate",
            json!({ "skill_id": "talent-intro", "universal": false, "room_id": "room1", "talent_name": "求佛" })
        )
        .send()
        .await
        .unwrap()
        .status(),
        422,
        "manual model generation is blocked while master switch is off"
    );

    // Manually enable AI copy generation for this session
    let enabled_state: Value = post("api/ai/settings", json!({ "enabled": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(enabled_state["enabled"], true);

    // 2. Generate Talent Intro (`求佛` for `小心怡`) in zero-token mode
    let generated: Value = post(
        "api/ai/generate",
        json!({
            "skill_id": "talent-intro",
            "universal": false,
            "room_id": "room1",
            "talent_name": "求佛"
        }),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let items = generated["items"].as_array().unwrap();
    assert!(!items.is_empty());
    for item in items {
        let txt = item["text"].as_str().unwrap();
        assert!(txt.contains("《求佛》"), "intro must contain talent name: {txt}");
        assert!(txt.contains("小心怡"), "intro must contain host nickname: {txt}");
        assert!(txt.encode_utf16().count() <= 50, "must fit Douyin 50 UTF-16 limit: {txt}");
    }
    // Recent talents persisted!
    assert_eq!(
        generated["state"]["config"]["rooms"]["douyin:111"]["recent_talents"][0],
        "求佛"
    );

    // Main dashboard /api/state exposes ONLY the single newest AI suggestion for room1 (and null for room2)
    let dash_state: Value = client
        .get(url.join("api/state").unwrap())
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let r1_row = dash_state["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "room1")
        .unwrap();
    let r2_row = dash_state["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "room2")
        .unwrap();
    assert_eq!(
        r1_row["latest_ai_draft"]["id"],
        items[0]["id"],
        "main dashboard retains only the single newest candidate for room1"
    );
    assert!(r2_row["latest_ai_draft"].is_null());

    // 3. Feature category switch blocks disabled skill from consuming requests
    let _ = post(
        "api/ai/settings",
        json!({ "features": { "lively_cohost": false } }),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(
        post(
            "api/ai/generate",
            json!({ "skill_id": "lively-cohost", "universal": true })
        )
        .send()
        .await
        .unwrap()
        .status(),
        422
    );

    // 4. VIP Star Guardian (<12 badge!) & 12+ badge trigger exclusive reply, while low badge is ignored
    {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut b1 = controller.tasks["room1"].server.bridge.lock().unwrap();
        let h1 = &sessions[0].2;
        let batch = json!({
            "v": 1,
            "connection_id": h1["connection_id"],
            "binding_id": h1["binding_id"],
            "first_seq": 2,
            "events": [
                {
                    "seq": 2,
                    "event_id": "low1",
                    "native_event_id": "n-low",
                    "user_id": "u-low",
                    "nickname": "普通观众",
                    "event_type": "chat.received",
                    "source_kind": "network",
                    "payload": { "content": "普通留言", "fan_level": 5, "decoder": "douyin.pb.v1", "live_eligible": true, "observed_at_ms": now_ms }
                },
                {
                    "seq": 3,
                    "event_id": "sg-enter",
                    "native_event_id": "n-sg-enter",
                    "user_id": "u-guardian",
                    "nickname": "守护王哥",
                    "event_type": "member.entered",
                    "source_kind": "network",
                    "payload": { "supporter_title": "star_guardian", "observed_at_ms": now_ms }
                },
                {
                    "seq": 4,
                    "event_id": "sg-greet",
                    "native_event_id": "n-sg-greet",
                    "user_id": "u-guardian",
                    "nickname": "守护王哥",
                    "event_type": "chat.received",
                    "source_kind": "network",
                    "payload": { "content": "晚上好 [玫瑰][玫瑰]", "fan_level": 8, "decoder": "douyin.pb.v1", "live_eligible": true, "observed_at_ms": now_ms }
                },
                {
                    "seq": 5,
                    "event_id": "sg-chat",
                    "native_event_id": "n-sg-chat",
                    "user_id": "u-guardian",
                    "nickname": "守护王哥",
                    "event_type": "chat.received",
                    "source_kind": "network",
                    "payload": { "content": "待会能唱首后来吗", "fan_level": 8, "decoder": "douyin.pb.v1", "live_eligible": true, "observed_at_ms": now_ms }
                }
            ]
        });
        b1.events(
            h1["token"].as_str().unwrap(),
            serde_json::from_value::<EventBatch>(batch).unwrap(),
        )
        .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let ai_state: Value = client
        .get(url.join("api/ai/state").unwrap())
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let vip_items: Vec<_> = ai_state["queue"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["priority_vip"] == true)
        .collect();
    assert!(!vip_items.is_empty(), "Substantive Star Guardian song request must generate reply");
    for item in &vip_items {
        let reply_txt = item["text"].as_str().unwrap();
        assert!(!reply_txt.contains("守护王哥"), "must not include fan name unnecessarily: {reply_txt}");
        assert!(!reply_txt.contains("欢迎回家"), "must not contain hollow welcome: {reply_txt}");
        assert!(!reply_txt.contains("感谢陪伴"), "must not contain hollow thanks: {reply_txt}");
    }
    assert!(
        vip_items[0]["trigger_summary"]
            .as_str()
            .unwrap()
            .contains("星守护")
    );

    // 5. Periodic copy: room1 (periodic_mode = "ai") routes to AI review queue instead of auto-sending fixed text;
    //    room2 (periodic_mode = "fixed") still auto-enqueues fixed text!
    tokio::time::sleep(Duration::from_millis(1100)).await;
    {
        let now_ms = chrono::Utc::now().timestamp_millis();
        // Also send 1 comment to room2 so room2 meets min_comments = 1
        let mut b2 = controller.tasks["room2"].server.bridge.lock().unwrap();
        let h2 = &sessions[1].2;
        let c_batch = json!({
            "v": 1,
            "connection_id": h2["connection_id"],
            "binding_id": h2["binding_id"],
            "first_seq": 2,
            "events": [{
                "seq": 2,
                "event_id": "r2c1",
                "native_event_id": "nr2c1",
                "user_id": "viewer2",
                "nickname": "听众",
                "event_type": "chat.received",
                "source_kind": "network",
                "payload": { "content": "好听", "decoder": "douyin.pb.v1", "live_eligible": true, "observed_at_ms": now_ms }
            }]
        });
        b2.events(
            h2["token"].as_str().unwrap(),
            serde_json::from_value::<EventBatch>(c_batch).unwrap(),
        )
        .unwrap();
    }
    {
        // Poll room1 (AI periodic mode): must NOT emit auto timed command!
        let mut b1 = controller.tasks["room1"].server.bridge.lock().unwrap();
        let h1 = &sessions[0].2;
        let p1 = b1
            .poll(
                h1["token"].as_str().unwrap(),
                serde_json::from_value::<Poll>(json!({
                    "v": 1,
                    "connection_id": h1["connection_id"],
                    "binding_id": h1["binding_id"],
                    "page_url": sessions[0].1,
                    "input_ready": true
                }))
                .unwrap(),
            )
            .unwrap();
        assert_eq!(p1["commands"], json!([]), "AI periodic mode suppresses fixed auto-send");

        // Poll room2 (Fixed periodic mode): MUST emit fixed timed command!
        let mut b2 = controller.tasks["room2"].server.bridge.lock().unwrap();
        let h2 = &sessions[1].2;
        let p2 = b2
            .poll(
                h2["token"].as_str().unwrap(),
                serde_json::from_value::<Poll>(json!({
                    "v": 1,
                    "connection_id": h2["connection_id"],
                    "binding_id": h2["binding_id"],
                    "page_url": sessions[1].1,
                    "input_ready": true
                }))
                .unwrap(),
            )
            .unwrap();
        assert_eq!(p2["commands"][0]["text"], "点点关注不迷路");
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let after_periodic: Value = client
        .get(url.join("api/ai/state").unwrap())
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        after_periodic["queue"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["skill_id"] == "periodic-ops" && i["source_room_id"] == "room1"),
        "room1 periodic trigger must push AI draft into review queue"
    );

    // 6. Multi-room broadcast send with `{主播}` variable renders per-room host nicknames!
    let send_res: Value = post(
        "api/ai/send",
        json!({
            "text": "欢迎来到直播间 感谢大家支持守护{主播} [抱拳]",
            "room_ids": ["room1", "room2"]
        }),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(
        send_res["results"]["room1"]["rendered_text"],
        "欢迎来到直播间 感谢大家支持守护小心怡 [抱拳]"
    );
    assert_eq!(
        send_res["results"]["room2"]["rendered_text"],
        "欢迎来到直播间 感谢大家支持守护阿泽 [抱拳]"
    );

    dashboard.stop().await;
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn multi_provider_local_keys_and_tokenplus_unified_api_protocols_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("room1.yml"),
        "version: 1\nmode: fill_only\nsending: {automatic: true}\nroom:\n  platform: douyin\n  adapter: douyin.live_page\n  url: https://live.douyin.com/888\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("unified.yml"),
        "version: 2\ndashboard: true\nstart_enabled: true\ndirectory: data\naccounts:\n  - id: acc1\n    platform: douyin\ntasks:\n  - id: room1\n    label: 主直播间\n    account_id: acc1\n    config: room1.yml\n",
    )
    .unwrap();

    // Spin up a local mock Unified API gateway supporting /v1/models, /v1/chat/completions, /v1/messages, and /v1/responses
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let captured_requests: Arc<Mutex<Vec<(String, String, Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let captured_clone = captured_requests.clone();

    let mock_server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = mock_listener.accept().await {
            let captured = captured_clone.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(8192);
                let mut tmp = [0u8; 4096];
                let header_end = loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let mut lines = head_str.lines();
                let req_line = lines.next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let _method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("").to_owned();
                let mut content_len = 0usize;
                let mut auth_info = String::new();
                for line in lines {
                    let lower = line.to_ascii_lowercase();
                    if let Some(rest) = lower.strip_prefix("content-length:") {
                        content_len = rest.trim().parse().unwrap_or(0);
                    } else if lower.starts_with("authorization:") {
                        auth_info = line.split_once(':').unwrap().1.trim().to_owned();
                    } else if lower.starts_with("x-api-key:") {
                        auth_info = format!("x-api-key:{}", line.split_once(':').unwrap().1.trim());
                    }
                }
                while buf.len() < header_end + content_len {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body_json: Value = if content_len > 0 {
                    serde_json::from_slice(&buf[header_end..header_end + content_len])
                        .unwrap_or(Value::Null)
                } else {
                    Value::Null
                };
                captured
                    .lock()
                    .unwrap()
                    .push((path.clone(), auth_info, body_json));

                let resp_json = if path.starts_with("/v1/models") {
                    json!({
                        "data": [
                            { "id": "deepseek-chat", "name": "DeepSeek Chat" },
                            { "id": "claude-sonnet-4-20250514", "name": "Claude Sonnet 4" },
                            { "id": "qwen-plus", "name": "Qwen Plus" }
                        ]
                    })
                } else if path == "/v1/messages" {
                    json!({
                        "content": [{
                            "type": "text",
                            "text": "```json\n{\"skip\":false,\"candidates\":[{\"angle\":\"Messages\",\"text\":\"一首《求佛》送给家人们 感谢守护小心怡 [抱拳][抱拳]\"}]}\n```"
                        }],
                        "usage": { "input_tokens": 90, "output_tokens": 35 }
                    })
                } else if path == "/v1/responses" {
                    json!({
                        "output": [{
                            "type": "message",
                            "content": [{
                                "type": "output_text",
                                "text": "{\"skip\":false,\"candidates\":[{\"angle\":\"Responses\",\"text\":\"经典《求佛》送给家人们 多多支持守护小心怡 [玫瑰][玫瑰]\"}]}"
                            }]
                        }],
                        "usage": { "input_tokens": 80, "output_tokens": 30, "total_tokens": 110 }
                    })
                } else {
                    json!({
                        "choices": [{
                            "message": {
                                "content": "{\"skip\":false,\"candidates\":[{\"angle\":\"统一网关\",\"text\":\"一首走心的《求佛》送给家人们 感谢守护小心怡 [抱拳][抱拳]\"}]}"
                            }
                        }],
                        "usage": { "prompt_tokens": 100, "completion_tokens": 40, "total_tokens": 140 }
                    })
                };
                let body_bytes = serde_json::to_vec(&resp_json).unwrap();
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body_bytes.len()
                );
                let _ = sock.write_all(header.as_bytes()).await;
                let _ = sock.write_all(&body_bytes).await;
            });
        }
    });

    let loaded = LoadedControl::load(&dir.path().join("unified.yml")).unwrap();
    let mut controller = Controller::bind(&loaded).await.unwrap();
    let mem_store = Arc::new(MemoryCredentialStore::default());
    controller
        .ai_hub
        .replace_credential_store(mem_store.clone());

    let mut dashboard = Dashboard::bind(&controller, None).await.unwrap();
    let mut url = url::Url::parse(&dashboard.url).unwrap();
    let token = url.fragment().unwrap().to_owned();
    url.set_fragment(None);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |path: &str, body: Value| {
        client
            .post(url.join(path).unwrap())
            .bearer_auth(&token)
            .json(&body)
    };

    let _ = post(
        "api/ai/room-profile",
        json!({ "room_key": "douyin:888", "profile": { "host_nickname": "小心怡", "talent_type": "唱歌" } }),
    )
    .send()
    .await
    .unwrap();
    {
        let mut b = controller.tasks["room1"].server.bridge.lock().unwrap();
        b.configure_ui(false, true);
        let relay = b.relay_token.clone();
        let boot = b.bootstrap_config(&relay).unwrap();
        let _ = b
            .hello(
                serde_json::from_value::<Hello>(json!({
                    "v": 1,
                    "ticket": boot["ticket"],
                    "page_url": "https://live.douyin.com/888",
                    "document_id": "room1",
                    "adapter_id": "douyin.live_page",
                    "client_version": env!("CARGO_PKG_VERSION")
                }))
                .unwrap(),
            )
            .unwrap();
    }

    let base_v1 = format!("http://{mock_addr}/v1");

    // 1. Save distinct API keys for TokenPlus and DeepSeek locally; verify neither overwrites the other or leaks
    let st1: Value = post(
        "api/ai/providers",
        json!({
            "action": "save",
            "provider_id": "tokenplus",
            "protocol": "openai_chat",
            "base_url": base_v1,
            "model": "deepseek-chat?provider=siliconflow",
            "api_key": "sk-tokenplus-secret-key",
            "fallback_models": ["qwen-plus"],
            "provider_sort": "latency",
            "provider_order": ["siliconflow"],
            "saved_models": ["deepseek-chat?provider=siliconflow", "qwen-plus"],
            "set_active": true,
            "enable_cloud": true
        }),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(st1["engines"]["active_provider"], "tokenplus");
    assert_eq!(st1["engines"]["cloud_configured"], true);
    let st1_str = serde_json::to_string(&st1).unwrap();
    assert!(!st1_str.contains("sk-tokenplus-secret-key"), "API key must never echo in state");

    let st2: Value = post(
        "api/ai/providers",
        json!({
            "action": "save",
            "provider_id": "deepseek",
            "protocol": "openai_chat",
            "base_url": base_v1,
            "model": "deepseek-chat",
            "api_key": "sk-deepseek-official-key",
            "set_active": false
        }),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(st2["engines"]["configured_provider_count"], 2);
    assert_eq!(
        mem_store.get("ai-api-key:tokenplus").unwrap().as_deref(),
        Some("sk-tokenplus-secret-key")
    );
    assert_eq!(
        mem_store.get("deepseek-api-key").unwrap().as_deref(),
        Some("sk-deepseek-official-key")
    );
    let disk_yaml = std::fs::read_to_string(dir.path().join("ai-studio.yml")).unwrap();
    assert!(!disk_yaml.contains("sk-tokenplus"));
    assert!(!disk_yaml.contains("sk-deepseek"));

    // 2. Fetch available models & test connection on TokenPlus
    let fetched: Value = post(
        "api/ai/providers",
        json!({ "action": "fetch_models", "provider_id": "tokenplus" }),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(fetched["models"].as_array().unwrap().len(), 3);

    let conn_test: Value = post(
        "api/ai/providers",
        json!({ "action": "test", "provider_id": "tokenplus" }),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(conn_test["ok"], true);

    // Manually turn on session AI model generation switch (starts off by default)
    assert_eq!(st2["enabled"], false);
    let _ = post("api/ai/settings", json!({ "enabled": true }))
        .send()
        .await
        .unwrap();

    // 3. Generate via TokenPlus OpenAI Chat Completions (/v1/chat/completions) with unified routing fields
    let gen_chat: Value = post(
        "api/ai/generate",
        json!({
            "skill_id": "talent-intro",
            "universal": false,
            "room_id": "room1",
            "talent_name": "求佛"
        }),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert!(gen_chat["items"][0]["text"].as_str().unwrap().contains("《求佛》"));
    {
        let logs = captured_requests.lock().unwrap();
        let (path, auth, body) = logs.last().unwrap();
        assert_eq!(path, "/v1/chat/completions");
        assert_eq!(auth, "Bearer sk-tokenplus-secret-key");
        assert_eq!(body["model"], "deepseek-chat?provider=siliconflow");
        assert_eq!(body["models"], json!(["qwen-plus"]));
        assert_eq!(body["provider"]["sort"], "latency");
        assert_eq!(body["provider"]["order"], json!(["siliconflow"]));
    }

    // 4. Switch TokenPlus protocol to Anthropic Messages (/v1/messages with x-api-key) and generate!
    let _ = post(
        "api/ai/providers",
        json!({
            "action": "save",
            "provider_id": "tokenplus",
            "protocol": "anthropic_messages",
            "base_url": base_v1,
            "model": "claude-sonnet-4-20250514",
            "set_active": true,
            "enable_cloud": true
        }),
    )
    .send()
    .await
    .unwrap();
    let gen_msg: Value = post(
        "api/ai/generate",
        json!({
            "skill_id": "talent-intro",
            "universal": false,
            "room_id": "room1",
            "talent_name": "求佛"
        }),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(gen_msg["items"][0]["angle"], "Messages");
    {
        let logs = captured_requests.lock().unwrap();
        let (path, auth, body) = logs.last().unwrap();
        assert_eq!(path, "/v1/messages");
        assert_eq!(auth, "x-api-key:sk-tokenplus-secret-key");
        assert_eq!(body["model"], "claude-sonnet-4-20250514");
    }

    // 5. Switch TokenPlus protocol to OpenAI Responses (/v1/responses) and generate!
    let _ = post(
        "api/ai/providers",
        json!({
            "action": "save",
            "provider_id": "tokenplus",
            "protocol": "openai_responses",
            "base_url": base_v1,
            "model": "gpt-4o-mini",
            "set_active": true,
            "enable_cloud": true
        }),
    )
    .send()
    .await
    .unwrap();
    let gen_resp: Value = post(
        "api/ai/generate",
        json!({
            "skill_id": "talent-intro",
            "universal": false,
            "room_id": "room1",
            "talent_name": "求佛"
        }),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(gen_resp["items"][0]["angle"], "Responses");

    // 6. Switch active platform to DeepSeek without re-entering any key: uses DeepSeek's own saved key while keeping TokenPlus's key!
    let _ = post(
        "api/ai/providers",
        json!({
            "action": "select",
            "provider_id": "deepseek",
            "enable_cloud": true
        }),
    )
    .send()
    .await
    .unwrap();
    let _ = post(
        "api/ai/generate",
        json!({
            "skill_id": "talent-intro",
            "universal": false,
            "room_id": "room1",
            "talent_name": "求佛"
        }),
    )
    .send()
    .await
    .unwrap();
    {
        let logs = captured_requests.lock().unwrap();
        let (path, auth, _) = logs.last().unwrap();
        assert_eq!(path, "/v1/chat/completions");
        assert_eq!(auth, "Bearer sk-deepseek-official-key");
    }
    assert_eq!(
        mem_store.get("ai-api-key:tokenplus").unwrap().as_deref(),
        Some("sk-tokenplus-secret-key")
    );

    mock_server.abort();
    dashboard.stop().await;
    controller.stop().await.unwrap();
}
