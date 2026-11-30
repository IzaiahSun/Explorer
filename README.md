# Explorer (WinExplorer)

像 Windows 资源管理器一样的 Mac 文件管理器，用 Rust + AppKit 编写。

## 安装

从 [Releases](https://github.com/IzaiahSun/Explorer/releases/latest) 下载 `.dmg`，打开后把 WinExplorer 拖进“应用程序”。
安装包已用 Developer ID 签名并通过 Apple 公证。

## 构建

```bash
cargo build --release
target/release/winexplorer --bundle WinExplorer.app   # 打包成 .app
```

## 自动更新

App 会从本仓库的 GitHub Releases 拉取新版本：启动时自动检查（可在 设置 › 关于 关闭），
也可以在 设置 › 关于 › 软件更新 手动点“检查更新”。发现新版本后点“下载并安装”，
会替换当前的 App 并自动重新打开。

## 发布新版本

1. 修改 `Cargo.toml` 里的 `version`（比如 `0.2.0`）
2. 运行 `scripts/release.sh`：构建、签名、公证，生成 `.dmg`（给人安装）和 `.zip`（给自动更新用），并发布 `v<版本>` 的 GitHub Release

更新程序按 tag 比较版本号，并下载与当前 Mac 架构（aarch64 / x86_64）匹配的 zip；
名字里带 `universal` 的 zip 也可以用。
