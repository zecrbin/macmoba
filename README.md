# MobaMac

MobaMac 是面向 Apple Silicon 的 macOS 终端和 SSH 客户端。

- 本地终端和 SSH 终端支持多标签、水平或垂直分屏。
- 保存 SSH 会话，按名称、主机或分组快速连接。支持密码、私钥、SSH Agent 和跳板机。
- 通过 SFTP 浏览、上传和下载文件。远程文件面板可跟随终端目录，Linux 主机可显示 CPU、内存和磁盘占用。

## 快捷键

| 快捷键 | 操作 |
| --- | --- |
| ⌘T / ⌘W | 新建标签 / 关闭当前窗格 |
| ⌘D / ⌘⇧D | 向右 / 向下分屏 |
| ⌘1–⌘9 | 切换到对应标签 |
| ⌘R | 重连当前聚焦的 SSH 窗格（仅限断线或连接失败时） |
| ⌘O | 搜索并连接已保存的 SSH 会话 |
| ⌘C / ⌘V / ⌘K | 复制 / 粘贴 / 清屏（终端内） |
| ⌘Q | 退出 |

## 开发与打包

需要 Apple Silicon Mac（macOS 13 或更高版本）、Rust 和 Xcode Command Line Tools。

```sh
cargo run --locked -p mobamac-desktop
cargo test --workspace
./scripts/package-dmg.sh
```

打开 `dist/MobaMac-0.1.2-arm64.dmg`，将 MobaMac 拖入「应用程序」。
