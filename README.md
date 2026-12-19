<h1 align="center">
  <img src="./src-tauri/icons/icon.png" alt="VergeN" width="128" />
  <br>
  VergeN — 客户端与自托管运维面板
  <br>
</h1>

VergeN 是基于 [clash-verge-rev](https://github.com/clash-verge-rev/clash-verge-rev)(GPL-3.0)二次开发的企业 VPN:桌面端基于 [Tauri 2](https://github.com/tauri-apps/tauri) 与 Rust,移动端为 Android 自研客户端(Clash Meta for Android fork),内核均为 [mihomo(Clash Meta)](https://github.com/MetaCubeX/mihomo);配套一个用 Go 写的运维面板,负责账号、订阅、公告与版本分发。

## 客户端特性

- 内置 mihomo 内核,支持切换 `Alpha` 版本内核
- 简洁美观的用户界面,支持自定义主题颜色、代理组/托盘图标以及 `CSS Injection`
- 配置文件管理和增强(Merge 和 Script),配置文件语法提示
- 系统代理和守卫、`TUN(虚拟网卡)` 模式。桌面端接管系统代理前会保存原设置；异常关机后，下次登录电脑时可自动还原，无需打开 VergeN。仅恢复有接管记录的设置，不重置后来更改的代理。
- 可视化节点和规则编辑
- WebDav 配置备份和同步
- 企业模式:
  - 钉钉登录优先打开本机应用，无法唤起时使用网页登录
  - 订阅等敏感配置 AES-256-GCM 加密落盘
  - 公司下发的订阅锁定为只读:不可编辑、复制、二维码分享;卡片不暴露流量/到期信息
  - 心跳保活(在线人数/版本分布看板),服务器变更订阅后自动重新拉取
  - 一键退出登录(服务器侧 token 吊销 + 本地会话清除)
  - 应用内自动更新:从自建更新服务拉取安装包并校验签名后静默安装

## Android 客户端

- 基于 [Clash Meta for Android](https://github.com/MetaCubeX/ClashMetaForAndroid) fork,应用名 `io.github.vergen.android`
- 企业能力:登录闸门(密码/钉钉登录，优先本机应用、网页兜底)、订阅 bootstrap(自动创建+激活)、5 分钟心跳、AndroidKeyStore 加密会话、崩溃兜底落盘
- 受管订阅由服务端统一推送;本地仅可删除或启动,更新由系统按 config_version 自动完成
- 本地构建(JDK 21):

  ```shell
  cd android
  ./gradlew :app:assembleAlphaRelease
  ```

  产物在 `android/app/build/outputs/apk/alpha/release/`。

## 运维面板特性

部署在服务器上(单二进制,面板内嵌为静态资源),浏览器访问 `/admin`:

- 员工账号管理:创建、停用、重置密码、绑定钉钉 UnionID
- 订阅管理:增删改、启停;客户端通过心跳拉取
- 公告管理：下发或撤回一条当前公告。已登录的桌面和 Android 客户端在前台弹窗展示；员工点「我知道了」并同步成功后，同一账号在其他设备上也不再收到这一版。离线确认会在恢复连接后补交。
- 版本发布:多版本管理(Windows / macOS / Linux / Android),客户端弹窗提示与一键更新
- 员工下载页：安装包和 Clash Mi 商店入口免登录，仅复制 iOS 个人订阅地址时需要公司钉钉身份
- 健康检查 `/healthz`,在线人数与版本分布看板

## 仓库结构

- `src/` — 客户端前端(React)
- `src-tauri/` — Tauri 客户端(Rust)
- `android/` — Android 客户端(CMFA fork,Kotlin;mihomo 内核以 submodule 引入)
- `server/` — 运维服务(Go)与面板前端(`server/web`,React,构建产物内嵌)
- `crates/` — 客户端附属 Rust 组件(内核管理、国际化等)
- `config/env/` — 桌面开发环境和本地打包配置
- `scripts/` — 开发、构建和发布工具；`tests/tooling/` 存放工具测试
- `docs/` — 贡献指南、翻译指南和隐私政策

完整工程入口和测试位置见[技术栈与目录](./constitution/tech-stack.md)。

## Release(CD)

在 GitHub Actions 中手动运行 Release 工作流,选择 `main` 分支即可,无需填写客户端版本号。CD 只有两个任务:构建 Linux amd64 运维服务(包含管理面板),然后部署并重启服务。客户端安装包由独立工作流或本地构建,不再由 CD 构建或上传。推送 tag 不会触发部署,服务器 CD 也不创建 GitHub Release。

首先配置 `DEPLOY_HOST`、`DEPLOY_USER`、`DEPLOY_SSH_KEY`。可选配置是 `DEPLOY_SSH_PORT`（默认 22）和 `DEPLOY_PORT`（服务监听本机端口，默认 8080）。缺少必填项或端口不在 1–65535 范围内，Release 会在构建前失败。部署账号需要免密 sudo，服务器需要 `curl` 和 `ss`（Ubuntu 的 `iproute2` 软件包）。对外访问仍走已有的 Caddy。程序 SHA256 未变时跳过二进制上传。

部署可以用健康版本替换已触发启动限流或正在等待自动重启的服务。若新版重启或健康检查失败，会还原原程序和 systemd 配置；即使 SSH 日志中断也会尝试恢复。回退后仍不健康时，服务器会保留备份和部署日志。首次安装没有旧版可恢复。这个过程不回滚数据库或已上传的安装包。

即使回退成功，本次 Release 仍显示失败。反过来，如果服务已成功上线，只是最后清理临时上传目录失败，Actions 会给出警告，不需要重新部署。

## GitHub 客户端打包

合并到 `main` 后,在 Actions 手动运行 `Client packages (draft)`,选择 `main`,填写:

- `tag`:未使用过的版本,例如 `v0.1.1`;所有安装包内部版本统一为 `0.1.1`。
- `android_version_code`:高于所有已分发 APK 的整数版本代码;换工作流也不能从 1 重新开始。
- `signed_updates`:需要桌面客户端内更新时勾选;默认仅生成下载安装包。

工作流并行构建 Windows x64 EXE、macOS arm64 DMG、Linux x64 DEB 和 Android arm64 APK,直接上传到对应版本的 **Draft Release(草稿)**。每个版本保留独立草稿,不会自动发布、上传客户端 Actions artifacts 或传包到服务器。在仓库 Releases 中登录下载草稿附件,再到运维面板「客户端管理 → 发布版本」上传即可。全部构建任务成功后再分发安装包;某个平台失败时,草稿可能只有部分附件。

同一版本、相同源码提交、Android versionCode 和签名模式可以重跑,补齐或替换对应安装包。换了源码、版本代码或 `signed_updates` 设置须使用新版本,避免一份草稿混入不同批次的包或失效签名。已有 Git tag、已发布 Release、未记录签名模式的旧草稿或来源不一致的草稿会被拒绝,工作流不会把公开 Release 改回草稿。

需要沿用仓库变量 `VITE_ENTERPRISE_SERVER_URL`,以及现有 Android 正式签名 secrets: `ANDROID_KEYSTORE_BASE64`、`ANDROID_SIGN_STORE_PASSWORD`、`ANDROID_SIGN_KEY_PASSWORD`(密钥 alias 为 `vergen`)。缺少配置会在开始构建前停止,不会退回 debug 签名。勾选 `signed_updates` 时还需要 `TAURI_SIGNING_PRIVATE_KEY`,以及密钥有密码时的 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`;该密钥必须与已安装客户端内置的公钥匹配,不要重新生成或替换。普通安装包构建不需要 Tauri updater 私钥。

macOS 默认对完整应用包进行 ad-hoc 签名,并在收集安装包前校验签名完整性;校验失败会停止发布。该签名不等于 Apple Developer ID 签名和公证,从网页下载后仍可能需要在「系统设置 → 隐私与安全性」中允许打开。要通过 macOS 的常规分发信任检查,还需配置 Apple Developer ID 签名及公证。`signed_updates` 只控制在线更新签名,与 Apple 应用签名无关。

Windows 打包需要 `WINDOWS_CERTIFICATE_BASE64`(带私钥 PFX 文件的 Base64)和 `WINDOWS_CERTIFICATE_PASSWORD` secrets,自动签名应用、服务程序与安装器,与 `signed_updates` 开关独立。上传前会校验安装器和内置应用的签名,并确认 Mihomo 内核未被签名过程改写,保留安装时的摘要校验。当前使用自签名证书,仅在 GitHub 临时构建机上信任其公开证书以完成校验,结束后删除证书和私钥;其他用户电脑不会自动信任,仍可能出现 SmartScreen 提示。当前未配置时间戳服务,签名有效性受证书有效期限制。

启用签名更新后,草稿还会包含 Windows EXE 和 Linux DEB 的同名 `.sig`,以及 macOS 的带版本号 `.app.tar.gz` 与同名 `.sig`。DMG 用于首次安装,macOS 客户端内更新使用 `.app.tar.gz`。Linux 仅生成 DEB 安装包,在线更新使用该 DEB 及其同名 `.sig`。

构建产物按系统、架构和用途使用中文命名,例如 `VergeN_0.1.1_苹果电脑_ARM64_安装包.dmg` 和 `VergeN_0.1.1_苹果电脑_ARM64_升级包.app.tar.gz`。Windows 和 Linux 统一标为「安装包」,Android 标为「安卓」。勾选 `signed_updates` 后,Windows 和 Linux 在线更新复用安装包并生成配套 `.sig`,macOS 另生成 `.app.tar.gz` 升级包及其 `.sig`;未勾选时只输出安装包。签名文件始终为对应包名加 `.sig`,文件内容保持不变。GitHub 会改写中文附件名,因此草稿列表使用中文显示名,实际下载文件名使用英文;本地构建产物和运维端均支持中文文件名。不额外生成 ZIP。

草稿及附件仅供拥有仓库写入权限的维护者访问;保持草稿状态,不要点击 Publish release。公开仓库的构建日志和输入版本号仍可能公开。员工可直接打开 `/download` 浏览版本、下载安装包或前往 App Store 下载 Clash Mi。只有点击「复制订阅地址」才需要公司钉钉登录，同一浏览器的登录会话保留 30 天。运维面板「钉钉接入」中须配置 AppKey、AppSecret 和企业 CorpId，复用客户端的钉钉回调地址。

运维面板「iOS 设置 → 导入订阅地址」支持粘贴链接或选择 UTF-8 `.txt` 文件，每行一条，最多 1000 条。先在家宽机启用个人链接，格式为 `https://主机[:端口]/sub/<64 位小写十六进制密钥>/clash.yaml`。列表、领取人、领取时间和撤销记录保存在运维服务的 SQLite 数据库（默认 `vergen.db`）。同一员工再次复制会拿到原地址。

面板撤销后，该地址停止发放，已领取的钉钉账号无法再领取。要使已复制的链接失效，请在家宽机停用对应密钥。使用仓库旧版 Nginx 配置时，只有 `/var/lib/vergen-ios-pool/assigned/` 中的密钥能下载订阅。

如旧地址池已有领取或撤销记录，先启动新版运维服务以初始化数据库，再从旧地址池目录的离线副本迁移历史，最后从面板导入已启用的待领取链接。迁移命令为 `python3 server/ops/ios-pool/migrate.py <旧地址池目录副本> <vergen.db 路径>`，目标数据库的 iOS 地址表须为空。

## 本地构建与安装包管理

先同步客户端版本,再构建需要的平台:

```shell
pnpm release-version 0.1.1
pnpm package:desktop 0.1.1
pnpm package:android 0.1.1 9
```

`release-version` 会修改仓库中的客户端版本文件。桌面命令构建当前系统和架构的安装包:macOS 上生成 DMG,Windows 上生成 EXE,Linux 上仅生成 DEB;Windows x64 和 Linux x64 安装包应在相应环境构建。Android 命令仅生成 arm64 APK,最后的 `9` 是版本代码示例,正式发布必须使用高于已发布版本的代码。

产物统一放在 `release-local/<版本>/desktop/` 和 `release-local/<版本>/android/`。本地构建配置放在不提交的 `config/env/.env.build.local`,用于指定服务端地址、Java 和 Android SDK 路径。构建沿用已有 Android 签名配置,不要更换已发布应用的签名密钥或包名。需要桌面客户端内更新时,设置 `VERGEN_BUILD_UPDATER=true` 和上述 Tauri 签名环境变量,再运行 `pnpm package:desktop`。

旧工作副本升级后，把自己创建的 Vite 环境文件（例如 `.env.local`、`.env.production`）和 `.env.build.local` 从仓库根移入 `config/env/`，保留原文件名。如果目标已有同名文件，先对照合并。本机配置和签名凭证应保留在 Git 之外。

在 Windows 本地签名打包时,先将 PFX 导入当前用户的个人证书存储,再设置 `WINDOWS_CERTIFICATE_THUMBPRINT` 为该证书的 SHA1 指纹;文件签名使用 SHA256。PFX 和密码应保存在仓库外,不要提交或作为发布附件上传。

管理员登录默认只在当前标签页有效。在自己的设备上可勾选「在此设备保持登录 7 天」，从本次登录起算；主动退出会取消记住登录。

登录运维面板后默认进入 Dashboard。展开「客户端管理」，进入「发布版本」,按以下顺序操作:

1. 填写与安装包一致的版本号和更新说明。
2. 为本次发布的平台上传或选择已有安装包。支持 `.dmg`、`.pkg`、`.exe`、`.msi`、`.deb`、`.rpm`、`.AppImage` 和 `.apk`,单个文件最大 512 MiB。
3. 如需桌面客户端内更新,勾选在线更新,选择各平台更新文件及同名 `.sig`;签名文件只需选择,无需填写链接或 JSON。未配置的平台使用下载安装,Android 目前仅支持下载安装。
4. 点击「发布版本」,版本说明、下载链接和在线更新配置一起生效。客户端发现更高版本后提示更新,用户点击后下载、验证签名并安装。

发布记录在「客户端管理 → 已有版本」中查看，员工下载页 `/download` 按版本展示。上传时按平台选择单个文件；上传本身不会发布版本或推送更新。**安装包上传后即可公开下载**，未归入版本的安装包会显示在「其他安装包」中。不要上传需要保密的测试包。同名文件不覆盖，请保留构建生成的带版本号文件名。正式在线更新地址应使用 HTTPS。

删除历史版本（包括批量删除）会同时清理该版本的本地安装包和更新文件，包括文件名明确属于该版本、发布时未选中的包。这项操作不可撤销；其他版本或在线更新仍在使用的文件会保留。撤回当前最新版则保留文件，并恢复上一条发布记录的在线更新配置。单独清理未使用的文件可到「客户端管理 → 文件库」操作。

安装包保存在 `/var/lib/vergen/downloads`，CD 会为服务账号准备该目录的写入权限。历史外链请使用无需凭据的公开下载地址；含授权参数的地址请改为上传本地安装包。

从钉钉点击安装包时，页面会尝试交给系统浏览器下载，进度在浏览器的下载列表中查看。若钉钉拦截跳转，可复制下载链接到浏览器打开。

## Development

See [CONTRIBUTING.md](./docs/CONTRIBUTING.md) for more details.

To run the development server, execute the following commands after all prerequisites for **Tauri** are installed:

```shell
pnpm i
pnpm run prebuild
pnpm dev
```

`pnpm dev` preserves the Development Channel's installed service state: an
existing service is used, while a previously uninstalled service remains
uninstalled and the app starts in Sidecar mode. Use `pnpm dev:service` to
explicitly install or update the isolated development service before launch,
or `pnpm dev:sidecar` to force the unprivileged Sidecar workflow.

运维服务本地启动:

```shell
cd server
go build -o vergen-server ./cmd/server
./vergen-server --add-admin 用户名:密码
```

创建账号及重置密码时，密码至少 4 位。

## Contributions

Issue and PR welcome!

## Acknowledgement

Based on or inspired by these projects and so on:

- [zzzgydi/clash-verge](https://github.com/zzzgydi/clash-verge): A Clash GUI based on tauri. Supports Windows, macOS and Linux.
- [clash-verge-rev/clash-verge-rev](https://github.com/clash-verge-rev/clash-verge-rev): The upstream this project is derived from (GPL-3.0).
- [tauri-apps/tauri](https://github.com/tauri-apps/tauri): Build smaller, faster, and more secure desktop applications with a web frontend.
- [Dreamacro/clash](https://github.com/Dreamacro/clash): A rule-based tunnel in Go.
- [MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo): A rule-based tunnel in Go.
- [Fndroid/clash_for_windows_pkg](https://github.com/Fndroid/clash_for_windows_pkg): A Windows/macOS GUI based on Clash.
- [vitejs/vite](https://github.com/vitejs/vite): Next generation frontend tooling. It's fast!

## Privacy

本应用不收集任何用户数据，配置与日志仅保存在本地。详见[隐私政策](./docs/PRIVACY.md)。

This application does not collect any user data; configuration and logs stay on
your own device. See the [Privacy Policy](./docs/PRIVACY.md) for details.

## License

GPL-3.0 License. See [License here](./LICENSE) for details.
