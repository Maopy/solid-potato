use super::Config;
use anyhow::{Context, Result, bail};
use std::{
    path::Path,
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

pub(super) async fn classify_frames(vad: &mut FunAsrWorker, pcm: &[u8], finish: bool) -> Result<Vec<bool>> {
    use std::fmt::Write;
    let mut hex = String::with_capacity(pcm.len() * 2);
    for byte in pcm {
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    let request = serde_json::to_vec(&serde_json::json!({"pcm_hex":hex,"finish":finish}))?;
    vad.input.write_all(&request).await?;
    vad.input.write_all(b"\n").await?;
    vad.input.flush().await?;
    let response = tokio::time::timeout(Duration::from_secs(30), vad.response())
        .await
        .context("语音活动检测超时")??;
    response["speech"]
        .as_array()
        .context("语音活动检测结果无效")?
        .iter()
        .map(|value| value.as_bool().context("语音活动检测判断格式无效"))
        .collect()
}


pub(super) async fn recognize(config: &Config, pcm: &[u8]) -> Result<Vec<String>> {
    let temp = tempfile::tempdir().context("无法创建临时音频目录")?;
    let input = temp.path().join("audio.wav");
    let mut wav = tokio::fs::File::create(&input).await?;
    let size = pcm.len() as u32;
    let mut header = Vec::new();
    header.extend(b"RIFF");
    header.extend((36 + size).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16u32.to_le_bytes());
    header.extend(1u16.to_le_bytes());
    header.extend(1u16.to_le_bytes());
    header.extend(16000u32.to_le_bytes());
    header.extend(32000u32.to_le_bytes());
    header.extend(2u16.to_le_bytes());
    header.extend(16u16.to_le_bytes());
    header.extend(b"data");
    header.extend(size.to_le_bytes());
    wav.write_all(&header).await?;
    wav.write_all(pcm).await?;
    drop(wav);
    funasr_recognize(config, &input).await
}

// One resident model per process; the existing inference semaphore serializes rooms.
pub(super) static FUNASR: OnceLock<tokio::sync::Mutex<Option<(String, FunAsrWorker)>>> = OnceLock::new();
pub(super) struct FunAsrWorker {
    child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: BufReader<tokio::process::ChildStdout>,
}
impl Drop for FunAsrWorker {
    fn drop(&mut self) {
        crate::child_process::drop_proxy_child(&mut self.child);
    }
}
impl FunAsrWorker {
    async fn response(&mut self) -> Result<serde_json::Value> {
        let mut line = Vec::new();
        // Bound stdout even if the interpreter or dependency returns malformed data.
        (&mut self.output)
            .take(1024 * 1024)
            .read_until(b'\n', &mut line)
            .await?;
        if line.last() != Some(&b'\n') {
            bail!("语音引擎返回数据不完整")
        }
        let value: serde_json::Value = serde_json::from_slice(&line)?;
        if value.get("error").is_some() {
            bail!("语音引擎失败: {}", value["error"])
        }
        Ok(value)
    }
    pub(super) async fn spawn(config: &Config) -> Result<Self> {
        Self::spawn_mode(config, false).await
    }
    pub(super) async fn spawn_mode(config: &Config, vad: bool) -> Result<Self> {
        let mut command = Command::new(&config.executable);
        command
            .arg("-u")
            .arg(&config.runner)
            .arg("--model")
            .arg(&config.model)
            .arg("--threads")
            .arg(config.threads.to_string())
            .env("PYTHONUTF8", "1")
            .env("HF_HUB_OFFLINE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if vad {
            command.arg("--vad");
        }
        if !vad {
            command.arg("--punc-model").arg(config.punc_path());
            if !config.hotwords_file.as_os_str().is_empty() {
                command.arg("--hotwords-file").arg(&config.hotwords_file);
            }
        }
        if config.use_gpu {
            command.arg("--gpu");
        }
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let mut child = command.spawn().context("无法启动本地语音引擎")?;
        let input = child.stdin.take().context("FunASR stdin missing")?;
        let output = BufReader::new(child.stdout.take().context("FunASR stdout missing")?);
        let mut worker = Self {
            child,
            input,
            output,
        };
        let ready = tokio::time::timeout(Duration::from_secs(180), worker.response())
            .await
            .context("语音引擎加载模型超时")??;
        if ready["ready"] != true {
            bail!("语音引擎启动失败")
        }
        Ok(worker)
    }
}
pub(super) async fn funasr_recognize(config: &Config, wav: &Path) -> Result<Vec<String>> {
    let fingerprint = format!(
        "{:?}",
        (
            &config.executable,
            &config.runner,
            &config.model,
            &config.model_sha256,
            config.punc_path(),
            &config.hotwords_file,
            config.use_gpu,
            config.threads
        )
    );
    let mut cached = FUNASR
        .get_or_init(|| tokio::sync::Mutex::new(None))
        .lock()
        .await;
    // Own the worker across awaits: cancellation kills it rather than caching a stale reply.
    let mut worker = match cached.take() {
        Some((key, worker)) if key == fingerprint => worker,
        _ => FunAsrWorker::spawn(config).await?,
    };
    let request = serde_json::to_vec(&serde_json::json!({"wav": wav}))?;
    worker.input.write_all(&request).await?;
    worker.input.write_all(b"\n").await?;
    worker.input.flush().await?;
    let value = tokio::time::timeout(Duration::from_secs(90), worker.response())
        .await
        .context("本地语音识别超时")??;
    let text = value["text"]
        .as_str()
        .context("语音结果格式无效")?
        .to_owned();
    *cached = Some((fingerprint, worker));
    Ok(vec![text])
}
