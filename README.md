# Live Archive

跨平台直播场控与录制工具（支持抖音直播与微信视频号），由 Rust 核心服务、本地中控台 Web UI 以及 Windows Tauri 桌面壳组成。

## 核心能力

- **统一场控与多房间并发**：单中控进程管理多平台、多直播间任务，独立房间配置与跨房间共享账号频率预算。
- **自动互动规则**：礼物合批感谢（支持价值分档话术池与不重复随机）、进场合并欢迎、高灯牌/粉丝团欢迎、升级祝贺、定时文案与评论关键词自动回复。
- **实时时间线与 AI 辅助回复**：整合主播本地实时语音转写（FunASR / FireRedASR2）与公屏留言，支持本地留言评分与可选的 DeepSeek 回复建议（人工确认发送，API Key 存于系统凭据管理器）。
- **集成直播录制**：在直播页直接触发录制，基于 FFmpeg 输出 `.ts` 分段，通过共享下载任务列表暂停、继续或移除；支持自动监控、指数退避重试与优雅收尾。
- **独立审计与留存**：SQLite（WAL 模式）持久化任务、原始抓取与动作审计，支持自动过期清理与空闲磁盘回收。

> 抖音/视频号媒体与互动流程均基于用户已授权的本机会话，不绕过 DRM 或访问控制。

## 快速上手

### 统一中控入口（推荐）

- **Windows（0.5.x 发布包）**：双击 `启动场控.exe` 打开 Tauri 桌面中控台，详见 [Windows 使用说明](docs/windows.md) 与 [统一入口说明](docs/moderation-unified.md)。
- **macOS**：双击 `启动场控.command` 或执行 `./run.sh` 打开本地浏览器控制页。

### 常用 CLI 命令

```sh
# 校验配置
cargo run -- moderation check --config release/douyin-auto.yml
cargo run -- moderation check-controller --config release/unified.yml

# 启动统一中控
cargo run -- moderation serve --config release/unified.yml

# 传统单流录制与配置管理
cargo run -- config init
cargo run -- config apply
cargo run -- list
cargo run -- doctor
cargo run -- record <task-id> 'https://example.com/authorized-live.m3u8'
cargo run -- watch <task-id> 'https://example.com/authorized-live.m3u8' --offline-poll-seconds 30
cargo run -- wechat-capture --consent
```

未指定 `--config` 时，优先使用当前目录下的 `live-archive.toml`，否则使用平台默认配置路径。凭据保存在操作系统凭据管理器中，不写入 SQLite。

## 本地开发与打包

- **开发构建**：`cargo build -p live-archive-core`
- **发布构建**：`cargo build -p live-archive-core --release --locked`
- **本地打包**：`python -X utf8 release/package.py`
  - 自动继承 `dist/` 中上一版本的 `config` 目录（保留用户配置，新配置使用模板默认值），校验通过后替换并生成安装包与 `.sha256`。
  - 修复已生成版本可使用 `--inherit-config-only`（原配置会备份到 `config.before-inherit`）。
- **云端发布**：推送 `v<版本号>` 标签后，[.github/workflows/build.yml](.github/workflows/build.yml) 会在原生 Windows x64 与 macOS arm64 构建机上运行测试并同步发布 GitHub Release。

## 架构概览

- `src/`：核心 Rust 库与 CLI（录制、SQLite 存储、代理/注入生命周期、场控引擎 `src/moderation/`）。
- `crates/live-archive-tauri/`：Windows 桌面中控壳（Tauri v2，复用本地 Web 中控台）。
- `assets/moderation/`：中控台前端（`dashboard.html`）、抖音用户脚本与平台适配脚本、mitmproxy 插件。
- `assets/wechat_capture/`：视频号直播页面兼容资源。
- `tools/`：本地 ASR（FunASR）、StartLux 评分服务与原始日志读取脚本。
- `release/`：默认配置模板、启动脚本与打包校验脚本。

## 专题文档

- 统一入口与配置：[统一入口说明](docs/moderation-unified.md) · [YAML 配置说明](docs/moderation-config.md) · [Windows 使用说明](docs/windows.md)
- 互动规则：[进场欢迎](docs/moderation-welcome.md) · [关键词回复](docs/moderation-keywords.md) · [点赞配置](docs/moderation-likes.md) · [定时文案](docs/moderation-release-0.3.6.md)
- 录制与语音：[场控内录制](docs/moderation-recording.md) · [本地 ASR 开发指南](docs/asr-local-development.md)
- AI 辅助：[本地留言评分](docs/moderation-decision.md) · [DeepSeek 自动回复建议](docs/moderation-deepseek.md)
- 许可与第三方声明：[LICENSE](LICENSE) · [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
