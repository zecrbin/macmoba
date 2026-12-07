# MobaMac Phase 0 实测 · 2026-12-07

**原生 GPUI 路线可以继续验证。** 在 Apple M5 Pro 上启动了 1120×720 的 WindowServer 窗口，并观察到该进程启动的 Zsh。桌面 IME、帧延迟和广域网传输仍需要单独验收。

## 环境与依赖

macOS 27.0（26A428），aarch64-apple-darwin，Rust/Cargo 1.100.1，Apple clang 21.0.0，macOS SDK 27.2。本机仅选用了 Command Line Tools，`xcodebuild -version` 和 `xcrun -f metal` 均失败。GPUI 的 `runtime_shaders` 在构建时拼接 shader 源码，打开窗口时交给系统 Metal 驱动编译。产物为 arm64 Mach-O。[GPUI 特性表](https://docs.rs/crate/gpui/0.2.2/features)

| 组件 | Cargo.lock 版本 | 本机核对结果 |
| --- | --- | --- |
| gpui / gpui-component | 0.2.2 / 0.5.1 | 两者均为 Apache-2.0。0.5.1 可在同一个 `gpui::App` 初始化。0.12.0 改用 `gpui-pre` 0.3.15。原生 Window 实现 HasWindowHandle，macOS 后端注册了预编辑、提交和候选框位置回调。 |
| alacritty_terminal / portable-pty | 0.26.0 / 0.9.0 | 直接向 Term 喂字节，独立线程读 PTY。VTE 0.15 的 OSC 分派未提供 7/133 通知，旁路状态机已实测跨块、校验主机及保留非 UTF-8 路径。 |
| russh / tokio | 0.66.1 / 1.54.1 | 使用 russh::keys。双堡垒测试逐跳验证主机密钥，再通过 direct-tcpip 和 connect_stream 握手。已测试错误密钥拒绝、密码、keyboard-interactive 和隔离的 Ed25519 agent 签名。 |
| russh-sftp | 4.0.0 | raw-string 保留文件名字节。RawSftpSession 可接 AsyncRead + AsyncWrite。锁定版提供 posix_rename、fsync、limits 和 statvfs 方法，实际支持取决于服务端协商。本轮传输测试使用 limits。 |

三个引擎 crate 的正常依赖树均无 GPUI。桌面终端 Element 在本仓库实现，按 Alacritty damage 更新行，比较内容哈希后决定是否重新塑形，将相邻同背景色的单元格合成矩形。SSH 客户端使用逐跳固定公钥。russh 的 known_hosts helper 支持带端口的名称，哈希条目需要 hash-sha1 特性；其解析器未处理 @cert-authority 和 @revoked。OpenSSH 用户证书有 authenticate_openssh_cert API，本轮未做证书互操作测试。

## 可复跑基线

| 命令与口径 | 单次实测 |
| --- | --- |
| `MOBAMAC_PARSE_MIB=200 cargo test --release -p mobamac-term --test engine large_parse_baseline -- --nocapture` · 200×60 网格，64 KiB 输入块，OSC 和 VTE 均启用 | 200 MiB / 0.767 s，**260.76 MiB/s** |
| `cargo test -p mobamac-ssh -- --nocapture` · debug，双堡垒 TCP 环回，OpenSSH 10.3p1 sftp-server，4,194,321 字节，32 KiB 分块，最多 16 个在途请求 | **上传 30.89 MiB/s、下载 40.42 MiB/s**，SHA-256 一致，摘要为 `6f6b8e85cd31b4b918ed2b932c7622a87d603a4616faac645d7586aef2542b05` |

解析计时截止于终端引擎。方案 §7 的桌面 p99 帧耗时，以及 30–50 ms RTT 下的 1 GB OpenSSH CLI 对照，均待实测。

## 真机中文输入验收

1. 在仓库根目录运行 `cargo run --locked -p mobamac-desktop`。点终端，执行 `printf '中文 OK\n'`。
2. 按 ⌘D 分屏，在右窗格切到系统简体拼音。输入 `zhongwen`，确认预编辑带下划线，候选框贴着当前窗格的光标。用退格修改、Esc 取消，再输入并选词，确认只送出一次“中文”。
3. 运行 `vim -Nu NONE`，按 `i`，重复选词与取消，再切换窗格和调整窗口大小。检查候选框跟随光标、取消后文档未插入拼音。用 `Esc`、`:q!` 退出。

## 验收结果

`cargo check --workspace`、`cargo test --workspace`、`cargo build -p mobamac-desktop` 退出码均为 0。10 项测试全部通过，包括 GPUI 内部按键驱动的分屏测试：第二个 Zsh 执行命令后，只有对应窗格的排版结果包含展开后的输出。WindowServer 启动检查与系统输入法手测分别记录；拼音候选位置仍待人工确认。当前 Cargo 同时提示传递依赖 block 0.1.6 和 proc-macro-error2 2.0.1 存在未来 Rust 版本兼容警告。
