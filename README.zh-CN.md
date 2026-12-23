# Sweeper

[English](README.md) · **简体中文**

Sweeper 是用 Rust 编写的桌面清理工具，用于查看项目构建产物、共享开发缓存和 AI 编程工具的磁盘占用。你可以选择项目文件夹，也可以直接扫描本机缓存，逐层查看到单个文件，再将勾选项移入系统回收站。

![Sweeper 按语言列出缓存的实测大小与文件数，并分别统计可清理和仅供查看的占用](docs/images/dev-caches-zh.png)

## 在 macOS 上安装

从 [GitHub Releases](https://github.com/mrljdx/sweeper/releases/latest) 下载对应的 DMG。Apple 芯片选 `arm64`，Intel 芯片选 `x86_64`。打开磁盘映像，将 **Sweeper** 拖入 **Applications（应用程序）** 即可。两个版本均面向 macOS 13 及更高版本。

每次发布都附带 `SHA256SUMS`。可用 `shasum -a 256` 计算所下载 DMG 的摘要，与对应文件名的记录比对。应用使用 ad hoc 签名，未经 Apple 公证，首次启动时 macOS 可能要求手动确认。[Apple 关于打开下载应用的说明](https://support.apple.com/zh-cn/102445)

## 扫描范围

| 来源 | 扫描位置与识别规则 |
| --- | --- |
| 项目产物 | 扫描你选择的单个项目或包含多个项目的父目录。Sweeper 根据项目清单识别 Cargo 和 Maven 的 `target/`、Node 的 `node_modules/`、Swift 的 `.build/` 等目录。对 Node 项目的 `build/` 和 `dist/`，还会检查是否有匹配的忽略规则。 |
| 开发缓存 | 扫描本机已知工具链的缓存，按语言分组，并按实测占用排序。展开 Java/JVM 可查看 Gradle 和 Maven，展开 Python 可查看 pip 和 uv，展开 Rust 可查看 Cargo。Maven 本地仓库、uv 缓存等共享存储仅供查看。 |
| AI 工具缓存 | 识别 Codex、Claude、Gemini、Cursor、Windsurf 和 Antigravity 的本机缓存及任务输出。除工具自身的数据目录外，也会检查系统临时目录。只有符合工具规则且至少 24 小时未修改的内容才会列为候选。 |

## 编译与本地运行

克隆或下载本仓库，在仓库根目录打开终端。建议使用当前稳定版 Rust 和 Cargo，锁定的 CPUI 依赖要求 Rust 1.89 或更高版本。在 macOS 上，如果尚未安装 Xcode 命令行工具，可运行 `xcode-select --install` 安装。[安装 Rust](https://rustup.rs/)

```sh
# 以开发模式启动桌面应用
cargo run --locked

# 编译优化后的可执行文件并运行（macOS 或 Linux）
cargo build --release --locked
./target/release/sweeper
```

### macOS 打包（`.app` 与 `.dmg`）

`scripts/package-macos.sh` 默认只构建 `.app` 应用包，**必须显式传入 `--dmg` 参数才会生成 `.dmg` 安装镜像**（注意两种模式的输出目录不同）：

| 命令 | 输出路径 | 说明 |
| --- | --- | --- |
| `bash scripts/package-macos.sh` | `target/release/Sweeper.app` | 默认模式。编译发布版本、嵌入图标，并添加本机 ad hoc 签名。 |
| `bash scripts/package-macos.sh --dmg` | `target/dist/Sweeper-<version>-macos-<arch>.dmg` | 为当前 Mac 架构生成带拖拽安装布局的 ULMO 压缩 DMG 镜像。 |
| `bash scripts/package-macos.sh --dmg --target <triple>` | `target/dist/Sweeper-<version>-macos-<arch>.dmg` | 指定目标架构打包 DMG：`aarch64-apple-darwin`（`arm64`）或 `x86_64-apple-darwin`（`x86_64`）。`--target` 必须配合 `--dmg` 使用。 |

```sh
# 1. 仅构建本机 .app 应用包（输出到 target/release/Sweeper.app）
bash scripts/package-macos.sh
open target/release/Sweeper.app

# 2. 构建当前 Mac 架构的 .dmg 安装包（输出到 target/dist/）
bash scripts/package-macos.sh --dmg

# 3. 交叉构建 Apple 芯片与 Intel 双架构 .dmg 安装包
rustup target add aarch64-apple-darwin x86_64-apple-darwin
bash scripts/package-macos.sh --dmg --target aarch64-apple-darwin
bash scripts/package-macos.sh --dmg --target x86_64-apple-darwin
```

若设置了环境变量 `MACOS_SIGNING_IDENTITY`，脚本会自动切换为 Developer ID 签名（`--options runtime --timestamp`）；在 `--dmg` 模式下同时提供 `APPLE_API_KEY_PATH`、`APPLE_API_KEY_ID` 和 `APPLE_API_ISSUER_ID` 时，还会自动完成 Apple 公证（notarization）与票据装订（staple）。

[发布工作流](.github/workflows/release-macos.yml) 会在 `macos-26` 上构建两种架构。推送与 Cargo 包版本一致的标签（例如 `v0.2.9`）时，工作流会将两个 DMG 和校验清单发布到 GitHub Releases。也可手动运行工作流，下载构建产物。

macOS 应用包面向 macOS 13 及更高版本。Linux 桌面界面需要图形会话，移入回收站需要系统提供 `gio trash`。仓库提供 macOS 打包脚本。Windows 目前没有清理后端。

## 复核与恢复

1. 在**扫描中心**选择或拖入项目文件夹，点击**开始扫描**。也可以直接打开**开发缓存**或 **AI 工具缓存**，这两个页面会独立启动扫描。
2. 打开一种语言或一款 AI 工具，查看匹配的条目。打开目录详情可以逐层查看子目录和文件、核对大小与文件数，或复制完整路径。勾选需要清理的条目。
3. 在**待清理**中复核并确认。Sweeper 会重新检查文件或整棵目录，跳过扫描后已发生变化的条目。需要恢复时，可从系统回收站还原。清理后，下次构建可能需要重新编译或下载依赖。

在支持回收站的平台上，移入失败的条目需要单独确认才能尝试永久删除。执行前，Sweeper 会重新检查并再次尝试移入回收站。**操作记录**分别显示移入回收站的占用和磁盘可用空间的变化。文件留在回收站期间仍占用磁盘。macOS 的批次摘要保存在 `~/Library/Application Support/Sweeper/history/`，单个文件的路径仅在本次运行的明细中显示。

## 只读命令行

```sh
# 报告当前目录的项目产物
cargo run --release --locked -- --scan

# 扫描指定项目目录，同时报告本机 AI 工具缓存和开发缓存
cargo run --release --locked -- --scan --workspace "/path/to/projects" --include-ai --include-global
```

将 `/path/to/projects` 替换为实际存在的目录。命令行只输出中文报告，不执行清理。桌面界面可以在**偏好设置**中切换英文或简体中文。

## 技术栈

Sweeper 使用 Rust 2024。CPUI 0.1.4 在 CPU 上渲染桌面界面，Rayon 并行统计文件占用，`dirs` 用于定位当前用户的系统目录。macOS 版本通过 `objc2` 调用系统 API，包括将文件移入废纸篓。Cargo 按仓库中的锁文件解析依赖。[CPUI](https://cpui.io/) · [Rayon](https://github.com/rayon-rs/rayon) · [Cargo.toml](Cargo.toml)

## 参与贡献

新增缓存识别规则时，请说明工具、操作系统、目录结构，以及哪些文件可以重新生成。使用临时目录编写测试，便于其他贡献者在自己的机器上验证规则。提交信息采用 Conventional Commits 格式。[扫描规则与测试](src/scanner/) · [Conventional Commits 中文规范](https://www.conventionalcommits.org/zh-hans/v1.0.0/)

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

## 许可证

Sweeper 使用 [Apache License 2.0](LICENSE)。
