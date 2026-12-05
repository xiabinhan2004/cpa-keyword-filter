# CPA keyword-filter

CLIProxyAPI 8.0.16 的 Rust 原生插件源码及跨平台发布工程，插件 ID 为 `keyword-filter`。

## 构建与发布

`Cargo.toml` 中 `[package].repository` 已指向本仓库；插件注册元数据从该字段生成。

GitHub Actions 为 Linux、macOS 和 Windows 的 `amd64`/`arm64` 以及 FreeBSD `amd64` 构建插件，执行 Rust 测试并对 ZIP 中的动态库进行加载、ABI 初始化和 `plugin.register` 冒烟检查。Linux 在 Debian bookworm 容器中构建，并在独立的 bookworm-slim 容器中验证；FreeBSD 在 14.4 虚拟机中验证；Windows 和 macOS 使用相应架构的 GitHub 托管运行器。运行器可用性受 GitHub 配额和策略影响；冒烟检查不等于实际 CPA 请求链路验证。

普通 push、pull request 或手动运行只上传工作流构建产物。推送与 `Cargo.toml` 版本一致的 `vX.Y.Z` 标签后，七个目标全部构建成功时，工作流创建一个 GitHub Release **草稿**，附带：

```text
keyword-filter_X.Y.Z_darwin_amd64.zip
keyword-filter_X.Y.Z_darwin_arm64.zip
keyword-filter_X.Y.Z_freebsd_amd64.zip
keyword-filter_X.Y.Z_linux_amd64.zip
keyword-filter_X.Y.Z_linux_arm64.zip
keyword-filter_X.Y.Z_windows_amd64.zip
keyword-filter_X.Y.Z_windows_arm64.zip
checksums.txt
```

macOS ZIP 根目录包含 `keyword-filter.dylib`，Windows 包含 `keyword-filter.dll`，Linux 和 FreeBSD 包含 `keyword-filter.so`；`checksums.txt` 使用 `sha256sum` 格式。Linux 插件以 Debian bookworm 为构建基线，较旧的 glibc 系统和 Alpine/musl 需要单独验证。Unix 平台需使用支持插件的 CPA 版本，`no-plugin` 宿主不加载这些插件。检查草稿的源码、产物、校验和及实际宿主行为后，由维护者手动发布草稿；草稿不会作为已发布的 latest release 供商店使用。版本标签必须是三段数字。

下次发布时，先在 `Cargo.toml` 更新版本并提交，再推送相同版本的标签；例如版本为 `0.1.0` 时：

```sh
git push origin main
git tag v0.1.0
git push origin v0.1.0
```

在仓库 Actions 页面查看构建结果；成功后进入 Releases 页面检查并发布草稿。发布时保持 `Cargo.toml`、`Cargo.lock`、Git 标签、所有 ZIP 文件名及二进制注册版本一致；不要把已有草稿改名为另一个版本，版本变化应重新构建。历史 `v0.1.1` 包含 `0.1.0` 文件名，无法通过 CPA 插件商店安装。

将仓库加入官方插件商店需要向 [官方注册表](https://github.com/router-for-me/CLIProxyAPI-Plugins-Store) 提交元数据 PR。也可自行提供 registry，并按 CPA 的 `plugins.store-sources` 接入；直接下载 Release 文件不依赖商店收录。

## 安装示例

下列 Linux 路径对应官方 Compose 默认挂载 `./plugins:/CLIProxyAPI/plugins` 且 `plugins.dir: plugins`；请根据实际部署调整。下载目标架构的 ZIP 与同一版本 `checksums.txt` 后，在下载目录校验：

```sh
sha256sum --check --ignore-missing checksums.txt
```

确认输出中目标 ZIP 显示 `OK`，再检查其仅有预期的 `keyword-filter.so`，解压并放到宿主机 `./plugins/linux/amd64/keyword-filter-vX.Y.Z.so`，ARM64 使用 `./plugins/linux/arm64/`。其他平台对应 `plugins/darwin/<架构>/keyword-filter-vX.Y.Z.dylib`、`plugins/windows/<架构>/keyword-filter-vX.Y.Z.dll` 或 `plugins/freebsd/amd64/keyword-filter-vX.Y.Z.so`；`<架构>` 为 `amd64` 或 `arm64`。不要直接覆盖正在加载的同版本文件。CPA 可能清理扫描目录内同一 ID 的旧文件；回滚备份放到整个插件扫描目录之外。

将 [配置示例](config.example.yaml) 合并到现有配置，保留其他配置和插件。全局 `plugins.enabled` 和 `plugins.configs.keyword-filter.enabled` 必须同时为 `true`。若该插件已有 `store.version` 或 `store.release-tag`，检查它们是否固定了旧版本。确认加载日志、选中模型和代表性请求符合预期后再投入实际使用。

## 规则与范围

`rules_json` 是由 `from` 和 `to` 组成的 JSON 数组；也可用 `rules` YAML 数组，但两者只能配置一种。规则区分大小写，按字面量及列表顺序替换，`from` 不得为空。`models` 接受逗号分隔的精确模型名或 YAML 字符串数组；留空或设置 `*` 匹配全部模型，同时比较 CPA 的 `RequestedModel` 和 `Model`。示例中的模型名需与实际请求或 CPA 规范化后的模型名一致。

规则作用于已识别文本位置：OpenAI Chat 的 `messages`/`system`、OpenAI Responses 的 `instructions`/`input`、Claude 的 `system`/消息文本块和工具结果、Gemini 的 system instruction/`parts.text`，以及工具声明和子 JSON Schema 的 `description`。它不是全请求字符串过滤：工具名和工具调用参数、JSON 键、`enum`/`default`/`const`/`examples`、元数据、结构化图片和二进制字段等不会改写；上游插件后续添加的文本也不在此拦截点覆盖范围。

`protect_opaque_tokens` 默认 `true`，用启发式跳过文本中的 URL、data/mailto、类似 base64 的 token；普通长英文词也可能被跳过，未识别的编码文本也可能未受保护。设置为 `false` 会对上述已识别文本位置直接作字面替换，包括其中的 URL 或编码文本，但仍保留独立的结构化二进制字段。

空规则或不匹配模型的请求保持原样。规则非空且模型匹配时，当前处理 `openai`、`openai-response`、`claude`、`gemini`；其他协议返回 HTTP 400，避免误以为已过滤。处理请求时遇到无效 JSON/base64 或可捕获的内部错误，也会返回终止响应。CPA v8.0.16 的插件宿主在插件加载、注册、重配置或调用发生错误时可能跳过该插件并继续转发，因此这不是故障安全的强制拦截机制。请验证实际加载状态与请求结果。

CPA 在客户端会话日志之外改写请求，因此客户端记录的历史与模型实际收到的文本可能不一致。插件只在请求前拦截点处理一次；使用其他宿主或插件重复投递已改写内容时，非幂等规则可能再次替换。

## 本地验证

[Windows 隔离联调脚本](tests/integration/README.md) 使用复制的 CPA、WorkBuddy 和本机模拟上游验证正反模型及流式/非流式请求，不读取现有认证文件。各平台插件在实际 CPA 中的加载和请求链路仍需分别验证。

## 已核验产物

以下文件来自最终冻结源码快照；这里只记录构建与静态检查结果，不把它们写成已通过 Linux 运行时联调。Windows 文件已完成本地隔离运行验证；Linux 文件仍未在 Linux 运行时加载：

| 平台 | 文件 | SHA-256 | 核验结果 |
| --- | --- | --- | --- |
| Windows x64 | `verification/windows/amd64/keyword-filter.dll` | `71B186082CD1C9F99EBCA7EDF37E5D459FC63F727E98AB15C15E1D4C5B3FC8FC` | `cargo fmt --check`、11 项 Rust 测试、Windows GNU release 构建；已通过隔离 CPA/WorkBuddy/loopback mock 四路请求 |
| Linux x86_64 | `verification/cross-build/linux/amd64/keyword-filter.so` | `63F56F08D4098B5B94A833A3CCE204F601470EF50A60CE505F0A2370DFE026E5` | ELF 静态检查；最高 GLIBC 需求 2.34；未在 Linux 运行时加载 |
| Linux ARM64 | `verification/cross-build/linux/arm64/keyword-filter.so` | `5A104199D0D107188A47A8C7E81F7FE46DF43371460DC4D3E76EB28ABBAD6EFC` | ELF 静态检查；最高 GLIBC 需求 2.34；未在 Linux/ARM64 运行时加载 |

这些文件是此前冻结源码快照的验证产物，不是 GitHub Release ZIP。提交 `df51373` 的 GitHub Actions 已在 Debian bookworm 容器中完成 Linux 双架构构建，并在独立容器中通过 ZIP 解压后的加载与注册冒烟检查；该检查不覆盖实际 CPA 请求链路。正式发布产物由版本标签对应的工作流重新构建并验证。
