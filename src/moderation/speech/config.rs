use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub(super) provider: String,
    pub(super) runner: PathBuf,
    #[serde(rename = "source")]
    pub(super) _source: PathBuf,
    pub(super) executable: PathBuf,
    pub(super) ffmpeg: PathBuf,
    pub(super) model: PathBuf,
    pub(super) model_sha256: String,
    pub(super) language: String,
    pub(super) threads: usize,
    pub(super) use_gpu: bool,
    pub(super) vad_model: PathBuf,
    pub(super) punc_model: PathBuf,
    pub(super) hotwords_file: PathBuf,
    pub(super) sentence_pause_ms: usize,
    pub(super) max_sentence_ms: usize,
    pub(super) speaker_model: PathBuf,
    pub(super) speaker_references: BTreeMap<String, PathBuf>,
    #[serde(skip)]
    pub(super) active_speaker_reference: PathBuf,
}
impl Default for Config {
    fn default() -> Self {
        let executable = std::env::current_exe().unwrap_or_default();
        let dist = executable
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("dist"));
        Self {
            provider: "funasr_paraformer".into(),
            runner: PathBuf::new(),
            _source: PathBuf::new(),
            executable: "python".into(),
            ffmpeg: "ffmpeg".into(),
            model: dist.join(".live-archive-models/FunASR-seaco-paraformer"),
            model_sha256: "3d491689244ec5dfbf9170ef3827c358aa10f1f20e42a7c59e15e688647946d1".into(),
            language: "zh".into(),
            threads: 4,
            use_gpu: true,
            vad_model: PathBuf::new(),
            punc_model: PathBuf::new(),
            hotwords_file: PathBuf::from("config/asr-hotwords.txt"),
            sentence_pause_ms: 250,
            max_sentence_ms: 60000,
            speaker_model: PathBuf::new(),
            speaker_references: BTreeMap::new(),
            active_speaker_reference: PathBuf::new(),
        }
    }
}
impl Config {
    pub(super) fn select_speaker(&mut self, room: Option<&str>) {
        self.active_speaker_reference = room
            .and_then(|key| self.speaker_references.get(key))
            .cloned()
            .unwrap_or_default();
    }
    pub(super) fn discover() -> Result<Self> {
        let executable = std::env::current_exe()?;
        let path = if let Some(path) = std::env::var_os("LIVE_ARCHIVE_ASR_CONFIG") {
            Some(PathBuf::from(path))
        } else {
            executable
                .ancestors()
                .skip(1)
                .take(4)
                .map(|p| p.join("asr.dev.json"))
                .find(|p| p.is_file())
        };
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let mut config: Self =
            serde_json::from_slice(&std::fs::read(&path).context("无法读取本地语音配置")?)
                .context("本地语音配置格式错误")?;
        let base = path.parent().context("语音配置路径无效")?;
        if config.model.is_relative() {
            config.model = base.join(&config.model);
        }
        if !config.vad_model.as_os_str().is_empty() && config.vad_model.is_relative() {
            config.vad_model = base.join(&config.vad_model);
        }
        if !config.punc_model.as_os_str().is_empty() && config.punc_model.is_relative() {
            config.punc_model = base.join(&config.punc_model);
        }
        if !config.hotwords_file.as_os_str().is_empty() && config.hotwords_file.is_relative() {
            config.hotwords_file = base.join(&config.hotwords_file);
        }
        if !config.speaker_model.as_os_str().is_empty() && config.speaker_model.is_relative() {
            config.speaker_model = base.join(&config.speaker_model);
        }
        for reference in config.speaker_references.values_mut() {
            if reference.is_relative() {
                *reference = base.join(&*reference);
            }
        }
        for p in [
            &mut config.ffmpeg,
            &mut config.executable,
            &mut config.runner,
        ] {
            if p.is_relative() && p.components().count() > 1 {
                *p = base.join(&*p);
            }
        }
        Ok(config)
    }
    pub(super) fn vad_path(&self) -> PathBuf {
        if !self.vad_model.as_os_str().is_empty() {
            return self.vad_model.clone();
        }
        self.model
            .parent()
            .unwrap_or(Path::new("."))
            .join("FunASR-fsmn-vad")
    }
    pub(super) fn punc_path(&self) -> PathBuf {
        if !self.punc_model.as_os_str().is_empty() {
            return self.punc_model.clone();
        }
        self.model
            .parent()
            .unwrap_or(Path::new("."))
            .join("FunASR-ct-punc")
    }
    pub(super) async fn validate(&self) -> Result<()> {
        if self.provider != "funasr_paraformer"
            || !(1..=16).contains(&self.threads)
            || !matches!(self.language.as_str(), "zh" | "auto" | "en")
            || self.model_sha256.len() != 64
            || !(200..=2000).contains(&self.sentence_pause_ms)
            || !(2000..=120000).contains(&self.max_sentence_ms)
            || self.sentence_pause_ms >= self.max_sentence_ms
        {
            bail!("本地语音配置无效：仅支持 FunASR")
        }
        if !self.runner.is_file()
            || !self.model.join("config.yaml").is_file()
            || !self.model.join("tokens.json").is_file()
        {
            bail!("FunASR 本地引擎或模型文件未安装")
        }
        if [self.vad_path(), self.punc_path()]
            .iter()
            .any(|p| !p.join("config.yaml").is_file() || !p.join("model.pt").is_file())
        {
            bail!("FunASR FSMN-VAD 或 CT-Transformer 模型未安装")
        }
        let path = self.model.join("model.pt");
        let expected = self.model_sha256.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            use std::io::Read;
            let mut file = std::fs::File::open(path).context("本地语音模型未安装")?;
            let mut digest = Sha256::new();
            let mut buffer = [0u8; 65536];
            loop {
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                digest.update(&buffer[..n]);
            }
            if format!("{:x}", digest.finalize()) != expected {
                bail!("本地语音模型校验失败")
            }
            Ok(())
        })
        .await??;
        Ok(())
    }
}
