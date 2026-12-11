# 0.6.12 多平台模型配置与本机独立 API Key 管理

## 本次更新

- **多平台本机独立 API Key 存储**：内置 **TokenPlus（词元优选 · 统一 API）**、DeepSeek 官方、硅基流动（SiliconFlow）、阿里云百炼（DashScope）、火山方舟（豆包/Ark）、智谱 GLM、月之暗面 Kimi、OpenRouter、OpenAI、Anthropic（Claude）、本机 Ollama / LM Studio 共 11 个预设平台，并支持新增自定义网关平台。各平台的 API Key 在系统凭据管理器中独立加密保存，切换平台无需重新输入密钥，互不覆盖，且绝不写入 YAML 配置文件、数据库或日志。
- **TokenPlus 统一 API 完整接入**：支持 `https://api.tokenplus.cn/v1` 下的 **OpenAI Chat Completions**（`/v1/chat/completions`）、**Anthropic Messages**（`/v1/messages`，`X-Api-Key`）与 **OpenAI Responses**（`/v1/responses`）三种协议；支持一键「🔄 拉取可用模型」搜索选用、模型收藏快捷切换、「🔌 测试连通性」、`?provider=` 服务商后缀、备选模型自动切换（`models` fallback）及服务商路由排序策略（`price` / `throughput` / `latency` 与 `provider.order`）。
- **顶部快捷切换栏**：在 AI 场控台顶部工具栏可直接一键切换已配置密钥的云端平台与常用收藏模型。

## 升级说明

- 新版本 `0.6.12` 独立构建并打包，自动继承本机上一版本 `config` 目录及已保存在系统凭据管理器中的历史密钥，旧版本完整保留。
