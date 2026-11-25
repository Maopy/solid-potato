use anyhow::{Context, Result};
use chrono::Utc;
use live_archive_core::{
    model::{Platform, RecordingTask, TaskStatus},
    recorder::{FfmpegRecorder, RecorderConfig},
    service::{MonitorPolicy, RecordingService},
    store::TaskStore,
};
use std::path::PathBuf;
use std::sync::Arc;
use url::Url;
use uuid::Uuid;

async fn run_wechat_capture_with<C, M>(
    store: TaskStore,
    requested_id: Option<Uuid>,
    mitmdump: PathBuf,
    working_directory: PathBuf,
    ffmpeg: PathBuf,
    proxy: C,
    certificate: M,
) -> Result<()>
where
    C: live_archive_core::wechat_proxy::SystemProxyController,
    M: live_archive_core::wechat_proxy::LocalCertificateController,
{
    use live_archive_core::{
        capture_service::{CaptureIngestor, CapturePermit, LoopbackCaptureServer},
        capture_sidecar::{MitmproxySidecar, MitmproxySidecarConfig},
        download_task_bridge::DownloadTaskBridge,
        wechat::{WeChatCaptureStore, WeChatChannelsResolver},
        wechat_bridge::ChannelsBridge,
        wechat_proxy::ProxyConsent,
        wechat_runtime::WeChatCaptureRuntime,
    };
    if requested_id.is_some() {
        anyhow::bail!("WeChat Channels recordings are created only by an active listener");
    }
    // Video Channels tasks are runtime-only. Clear any rows left behind by an
    // interrupted listener before accepting a new capture session.
    remove_transient_wechat_tasks(&store)?;
    let captures = Arc::new(WeChatCaptureStore::default());
    let permit = CapturePermit::generate();
    let channels_bridge = ChannelsBridge::bind().await?;
    let task_bridge = DownloadTaskBridge::default();
    let task_bridge_address = task_bridge.clone().bind().await?;
    let endpoint = LoopbackCaptureServer::bind(Arc::new(
        CaptureIngestor::new(Arc::clone(&captures), permit.clone())
            .with_bridge(channels_bridge.clone())
            .with_task_bridge(task_bridge.clone()),
    ))
    .await?;
    let capture_url = Url::parse(&format!("http://{}/capture", endpoint.address))?;
    let sidecar = MitmproxySidecar::new(MitmproxySidecarConfig {
        executable: mitmdump,
        working_directory: working_directory.clone(),
        listen_port: 2023,
        capture_endpoint: capture_url,
        channels_ws_url: format!("ws://{}/ws/channels", channels_bridge.address),
        downloader_ws_url: format!("ws://{task_bridge_address}/ws/v1/download_task"),
        permit,
    })?;
    let mut runtime = WeChatCaptureRuntime::new(proxy, certificate, sidecar);
    if let Err(error) = runtime
        .start(ProxyConsent {
            install_local_ca: true,
            intercept_wechat_traffic: true,
        })
        .await
    {
        let _ = endpoint.stop();
        return Err(error);
    }
    println!(
        "WeChat capture is active. Click '录制直播' in WeChat to start. Commands: list | stop <number>|all | quit"
    );
    let mut started = std::collections::HashSet::new();
    let mut discovered = Vec::new();
    let mut active = std::collections::HashSet::new();
    let mut services: std::collections::HashMap<Uuid, Arc<RecordingService>> =
        std::collections::HashMap::new();
    let mut frontend_task_ids: std::collections::HashMap<Uuid, String> =
        std::collections::HashMap::new();
    let mut frontend_task_statuses: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut recordings = tokio::task::JoinSet::new();
    let mut command = tokio::task::spawn_blocking(|| -> Result<String> {
        use std::io::BufRead;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        Ok(line)
    });
    loop {
        for mut capture in captures.observed() {
            let Some(username) = capture.anchor_username.clone() else {
                continue;
            };
            if started.contains(&username) {
                continue;
            }
            let now = Utc::now();
            let task = RecordingTask {
                id: Uuid::new_v4(),
                platform: Platform::WeChatChannels,
                room_url: capture.page_url.clone(),
                display_name: format!("{} [{}]", capture.title, username),
                status: TaskStatus::Idle,
                output_dir: PathBuf::from("data/recordings/wechat_channels"),
                created_at: now,
                updated_at: now,
            };
            // This transient row is the GUI's cross-process handoff. It is
            // removed when the associated recording ends.
            store.insert(&task)?;
            println!("Discovered WeChat anchor: {} ({username})", capture.title);
            let frontend_task_id = capture.frontend_task_id.clone();
            capture.page_url = task.room_url.clone();
            captures.publish(capture)?;
            started.insert(username);
            discovered.push(task);
            println!(
                "Discovered [{}]: {}",
                discovered.len(),
                discovered.last().unwrap().display_name
            );
            // A page click is an explicit recording request, so begin FFmpeg
            // immediately. `start` remains available to resume a task after
            // it has been stopped from the terminal.
            let task = discovered.last().unwrap().clone();
            if active.insert(task.id) {
                if let Some(frontend_task_id) = frontend_task_id {
                    task_bridge
                        .publish(live_archive_core::download_task_bridge::TaskSnapshot {
                            id: frontend_task_id.clone(),
                            status: "downloading".into(),
                            name: task.display_name.clone(),
                            error: None,
                        })
                        .await;
                    frontend_task_statuses.insert(frontend_task_id.clone(), "downloading".into());
                    frontend_task_ids.insert(task.id, frontend_task_id);
                }
                let service = Arc::new(RecordingService::new(
                    store.reopen()?,
                    FfmpegRecorder::new(RecorderConfig {
                        ffmpeg_path: ffmpeg.clone(),
                        ..Default::default()
                    }),
                    vec![Arc::new(WeChatChannelsResolver::new(Arc::clone(&captures)))],
                ));
                let running = Arc::clone(&service);
                let task_id = task.id;
                recordings.spawn(async move {
                    (
                        task_id,
                        running.monitor(task, MonitorPolicy::default()).await,
                    )
                });
                services.insert(task_id, service);
                println!(
                    "Recording started: {}",
                    discovered.last().unwrap().display_name
                );
            }
        }
        tokio::select! {
            result = &mut command => {
                let line = result.context("waiting for CLI command")??;
                // The GUI owns this command's stdin. When it exits, read_line
                // returns EOF (an empty string), not an explicit `quit`.
                // Treat EOF as shutdown so mitmdump cannot outlive the GUI
                // and retain the fixed capture port.
                if line.is_empty() {
                    for (task_id, service) in &services { let _ = service.stop(*task_id).await; }
                    while recordings.join_next().await.is_some() {}
                    remove_transient_wechat_tasks(&store)?;
                    let _ = runtime.stop().await;
                    let _ = endpoint.stop();
                    return Ok(());
                }
                let parts = line.split_whitespace().collect::<Vec<_>>();
                match parts.as_slice() {
                    [] => {}
                    ["help"] => println!("Commands: list | start <number>|all | stop <number>|all | quit"),
                    ["list"] => for (index, task) in discovered.iter().enumerate() {
                        let status = match services.get(&task.id) {
                            Some(service) => service.task(task.id).await?.map(|task| task.status.as_str()).unwrap_or("unknown"),
                            None if active.contains(&task.id) => "starting",
                            None => "ready",
                        };
                        let (segments, bytes) = recording_output_summary(&task.output_dir);
                        println!("[{}] {} — {} · {} MP4 分段 · {}", index + 1, status, task.display_name, segments, format_byte_size(bytes));
                    },
                    ["start", selector] => {
                        let indices = selected_capture_indices(selector, &discovered)?;
                        for index in indices {
                            let task = discovered[index].clone();
                            if !active.insert(task.id) { continue; }
                            let service = Arc::new(RecordingService::new(
                                store.reopen()?,
                                FfmpegRecorder::new(RecorderConfig { ffmpeg_path: ffmpeg.clone(), ..Default::default() }),
                                vec![Arc::new(WeChatChannelsResolver::new(Arc::clone(&captures)))],
                            ));
                            let running = Arc::clone(&service);
                            let task_id = task.id;
                            recordings.spawn(async move {
                                (
                                    task_id,
                                    running.monitor(task, MonitorPolicy::default()).await,
                                )
                            });
                            services.insert(task_id, service);
                            println!("Recording started: {}", discovered[index].display_name);
                        }
                    }
                    ["stop", selector] => {
                        for index in selected_capture_indices(selector, &discovered)? {
                            let task_id = discovered[index].id;
                            if let Some(service) = services.get(&task_id) { service.stop(task_id).await?; }
                        }
                    }
                    ["quit"] | ["exit"] => {
                        for (task_id, service) in &services { let _ = service.stop(*task_id).await; }
                        while recordings.join_next().await.is_some() {}
                        remove_transient_wechat_tasks(&store)?;
                        let _ = runtime.stop().await;
                        let _ = endpoint.stop();
                        return Ok(());
                    }
                    _ => eprintln!("Unknown command. Use: list | start <number>|all | stop <number>|all | quit"),
                }
                command = tokio::task::spawn_blocking(|| -> Result<String> {
                    use std::io::BufRead;
                    let mut line = String::new();
                    std::io::stdin().lock().read_line(&mut line)?;
                    Ok(line)
                });
            }
            result = recordings.join_next(), if !recordings.is_empty() => {
                if let Some(result) = result {
                    let (task_id, outcome) = result.context("WeChat recording task panicked")?;
                    active.remove(&task_id);
                    let final_status = match services.get(&task_id) {
                        Some(service) => service.task(task_id).await?.map(|task| task.status),
                        None => None,
                    };
                    services.remove(&task_id);
                    match outcome {
                        Ok(()) => { if let Some(frontend_id) = frontend_task_ids.remove(&task_id) { let status = if final_status == Some(TaskStatus::Stopped) { "paused" } else { "finished" }; frontend_task_statuses.remove(&frontend_id); task_bridge.publish(live_archive_core::download_task_bridge::TaskSnapshot { id: frontend_id, status: status.into(), name: "微信视频号直播".into(), error: None }).await; } println!("Recording stopped: {task_id}") },
                        Err(error) => { if let Some(frontend_id) = frontend_task_ids.remove(&task_id) { frontend_task_statuses.remove(&frontend_id); task_bridge.publish(live_archive_core::download_task_bridge::TaskSnapshot { id: frontend_id, status: "failed".into(), name: "微信视频号直播".into(), error: Some(error.to_string()) }).await; } eprintln!("Recording failed for {task_id}: {error:#}") },
                    }
                    // The shared task row exists only while this capture is
                    // active, allowing the GUI list to mirror runtime state
                    // without retaining Video Channels history.
                    if let Err(error) = store.delete(task_id) {
                        tracing::warn!(%error, %task_id, "could not remove transient WeChat task");
                    }
                }
            }
            signal = tokio::signal::ctrl_c() => {
                signal?;
                for (task_id, service) in &services { let _ = service.stop(*task_id).await; }
                while recordings.join_next().await.is_some() {}
                remove_transient_wechat_tasks(&store)?;
                let _ = runtime.stop().await;
                let _ = endpoint.stop();
                return Ok(());
            }
            () = tokio::time::sleep(std::time::Duration::from_millis(200)) => {
                let mut updates = Vec::new();
                for (task_id, frontend_id) in &frontend_task_ids {
                    let Some(service) = services.get(task_id) else { continue };
                    let Some(task) = service.task(*task_id).await? else { continue };
                    let status = match task.status {
                        TaskStatus::Failed => "failed",
                        TaskStatus::Stopped => "paused",
                        TaskStatus::Completed => "finished",
                        TaskStatus::Idle | TaskStatus::Resolving | TaskStatus::Recording | TaskStatus::Retrying => "downloading",
                    };
                    if frontend_task_statuses.get(frontend_id).is_none_or(|current| current != status) {
                        updates.push((frontend_id.clone(), status.to_owned(), task.display_name));
                    }
                }
                for (frontend_id, status, name) in updates {
                    frontend_task_statuses.insert(frontend_id.clone(), status.clone());
                    task_bridge.publish(live_archive_core::download_task_bridge::TaskSnapshot { id: frontend_id, status, name, error: None }).await;
                }
            }
        }
    }
}

fn selected_capture_indices(selector: &str, tasks: &[RecordingTask]) -> Result<Vec<usize>> {
    if selector == "all" {
        return Ok((0..tasks.len()).collect());
    }
    if let Ok(id) = Uuid::parse_str(selector) {
        return tasks
            .iter()
            .position(|task| task.id == id)
            .map(|index| vec![index])
            .context("capture task ID is not active in this listener");
    }
    let index = selector
        .parse::<usize>()
        .context("capture selection must be a task ID, number, or 'all'")?;
    if index == 0 || index > tasks.len() {
        anyhow::bail!("capture selection {index} is out of range");
    }
    Ok(vec![index - 1])
}

fn remove_transient_wechat_tasks(store: &TaskStore) -> Result<()> {
    for task in store
        .list()?
        .into_iter()
        .filter(|task| task.platform == Platform::WeChatChannels)
    {
        store.delete(task.id)?;
    }
    Ok(())
}

fn recording_output_summary(directory: &std::path::Path) -> (usize, u64) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return (0, 0);
    };
    entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension().is_some_and(|extension| extension == "mp4"))
                .then(|| std::fs::metadata(path).ok().map(|metadata| metadata.len()))
                .flatten()
        })
        .fold((0, 0), |(count, bytes), size| (count + 1, bytes + size))
}

fn format_byte_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(target_os = "macos")]
pub(crate) async fn run_wechat_capture(
    store: TaskStore,
    id: Option<Uuid>,
    mitmdump: PathBuf,
    working_directory: PathBuf,
    ffmpeg: PathBuf,
) -> Result<()> {
    use live_archive_core::wechat_proxy::{
        LocalCaCertificate, MacOsNetworkSetupProxyController, MacOsSecurityCertificateController,
        active_macos_network_service,
    };
    let certificate = LocalCaCertificate {
        common_name: "mitmproxy".into(),
        certificate_path: working_directory.join("mitmproxy-ca-cert.pem"),
    };
    let network_service = active_macos_network_service()?;
    run_wechat_capture_with(
        store,
        id,
        mitmdump,
        working_directory,
        ffmpeg,
        MacOsNetworkSetupProxyController::new(network_service),
        MacOsSecurityCertificateController::new(certificate),
    )
    .await
}

#[cfg(target_os = "windows")]
pub(crate) async fn run_wechat_capture(
    store: TaskStore,
    id: Option<Uuid>,
    mitmdump: PathBuf,
    working_directory: PathBuf,
    ffmpeg: PathBuf,
) -> Result<()> {
    use live_archive_core::wechat_proxy::{
        LocalCaCertificate, WindowsCertUtilCertificateController,
        WindowsInternetSettingsProxyController,
    };
    let certificate = LocalCaCertificate {
        common_name: "mitmproxy".into(),
        certificate_path: working_directory.join("mitmproxy-ca-cert.pem"),
    };
    run_wechat_capture_with(
        store,
        id,
        mitmdump,
        working_directory,
        ffmpeg,
        WindowsInternetSettingsProxyController::new(),
        WindowsCertUtilCertificateController::new(certificate),
    )
    .await
}

#[cfg(target_os = "linux")]
pub(crate) async fn run_wechat_capture(
    store: TaskStore,
    id: Option<Uuid>,
    mitmdump: PathBuf,
    working_directory: PathBuf,
    ffmpeg: PathBuf,
) -> Result<()> {
    use live_archive_core::wechat_proxy::{
        GnomeProxyController, LinuxUpdateCaCertificateController, LocalCaCertificate,
    };
    let certificate = LocalCaCertificate {
        common_name: "mitmproxy".into(),
        certificate_path: working_directory.join("mitmproxy-ca-cert.pem"),
    };
    let installed_path =
        PathBuf::from("/usr/local/share/ca-certificates/live-archive-mitmproxy-ca.crt");
    run_wechat_capture_with(
        store,
        id,
        mitmdump,
        working_directory,
        ffmpeg,
        GnomeProxyController::new(),
        LinuxUpdateCaCertificateController::new(certificate, installed_path),
    )
    .await
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub(crate) async fn run_wechat_capture(
    _store: TaskStore,
    _id: Option<Uuid>,
    _mitmdump: PathBuf,
    _working_directory: PathBuf,
    _ffmpeg: PathBuf,
) -> Result<()> {
    anyhow::bail!("wechat-capture is not supported on this operating system")
}
