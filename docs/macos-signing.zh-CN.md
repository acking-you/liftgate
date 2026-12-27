# macOS 发布签名与公证

[CLI Release](../.github/workflows/release.yml) 和 [Sidebar Release](../.github/workflows/sidebar-release.yml) 共用 [macOS 签名任务](../.github/workflows/sign-macos.yml)。两个流程保留现有的 Apple Silicon、Intel 和 `.tar.gz` 资产名称，安装命令不变。

| 触发方式 | macOS 处理 | 发布结果 |
| --- | --- | --- |
| PR 或普通分支手动运行 | 构建并验证，Sidebar 使用临时签名 | 仅 Actions 产物 |
| 在获准分支手动勾选 `sign_macos` | 两种架构都签名并提交 Apple 公证 | 仅 Actions 产物 |
| 推送 `vX.Y.Z` 或 `sidebar-vX.Y.Z` 系列标签 | 强制签名和公证 | 校验通过后发布 |
| 在版本标签上手动运行 | 强制签名和公证 | 仅勾选 `publish_draft` 时写入草稿 |

## 配置

在 GitHub 仓库的 Settings → Environments 创建 `macos-signing`，先限制部署来源，再保存凭据。允许 `main` 分支和版本标签 `v[0-9]*.[0-9]*.[0-9]*`、`sidebar-v[0-9]*.[0-9]*.[0-9]*`。维护者应限制创建和修改发布标签的权限，确认签名工作流和目标提交可信。

| 环境配置 | 名称 | 内容 |
| --- | --- | --- |
| Secret | `MACOS_CERTIFICATE_P12_BASE64` | 单个 Developer ID Application 签名身份的加密 PKCS#12，单行 Base64 |
| Secret | `MACOS_CERTIFICATE_PASSWORD` | 导出密码，建议使用长随机字母数字串 |
| Secret | `APPLE_NOTARY_PRIVATE_KEY` | App Store Connect 团队 API 私钥，保留原始换行 |
| Variable | `MACOS_SIGNING_IDENTITY` | 证书的 40 位 SHA-1 指纹，不含冒号 |
| Variable | `APPLE_TEAM_ID` | 对应的 Apple Developer 团队 ID |
| Variable | `APPLE_NOTARY_KEY_ID` | 公证密钥 ID |
| Variable | `APPLE_NOTARY_ISSUER_ID` | 公证密钥所属团队的 Issuer UUID |

[团队 API 密钥](https://developer.apple.com/help/app-store-connect/get-started/app-store-connect-api/)使用开发者角色，权限覆盖团队的应用。为此仓库单独生成密钥，在安全位置保管一次性下载的备份。使用 GitHub 环境设置或通过标准输入写入环境 Secret。不要把凭据写入命令参数、仓库、日志或工作流产物。

## 验收

构建和启动测试在无签名凭据的作业中完成。签名任务在独立的 macOS runner 上只下载当前运行中对应架构的 `mac-input-*` 产物。它使用临时钥匙串，核对证书指纹与团队，以安全时间戳和 hardened runtime 签名。结束时清理钥匙串和临时文件。

- Sidebar 要求 macOS 13 或更新版本。先检查架构、依赖路径和最低系统版本，再依次签署 FFI、Flutter 框架和应用，保留 Release entitlements。Apple 接受 ZIP 后将票据装订到应用。重新解压最终包，运行 `stapler validate`、`syspolicy_check distribution` 和 Gatekeeper 检查。
- CLI 对 `liftgate` 和 `lg-bench` 分别签名，从签好的 `liftgate` 复制出 `lg`。三者一起提交。Apple [不支持给独立可执行文件装订票据](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)，因此解压后逐个联网检查公证，并核对两个 CLI 名称的内容完全一致。首次运行时系统可能需要联网查询。

只有最终 `pkg-*` 产物进入 `SHA256SUMS`。签名失败、Apple 拒绝、等待超时或重新解压后验收失败都会阻止该次发布。Apple 返回的 submission ID 可用于 `xcrun notarytool log` 排查。超时后先查原提交状态。

本机可使用已配置的 `APPLE_NOTARY_PROFILE`、`MACOS_SIGNING_IDENTITY` 和 `APPLE_TEAM_ID` 运行同一脚本。输入目录应包含上游构建的归档，输出目录必须尚未创建。该操作会向 Apple 提交公证。

```sh
python3 scripts/release/macos_sign.py sidebar aarch64-apple-darwin dist signed-sidebar
python3 scripts/release/macos_sign.py cli aarch64-apple-darwin dist signed-cli
```
