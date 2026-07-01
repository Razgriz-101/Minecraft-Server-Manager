# Minecraft Server Manager

Minecraft サーバーをローカルで起動、停止、監視、バックアップする Tauri + Vue アプリです。

## Features

- サーバープロセスの起動、停止、再起動、強制停止
- コンソールコマンド送信とログ表示
- プレイヤー一覧とメトリクス表示
- 手動バックアップ、自動バックアップ、世代管理
- 停止前通知、Slack 通知
- Apple Silicon 向け macOS アプリビルド

## Requirements

- Node.js
- npm
- Rust
- Tauri の macOS ビルド要件
- Java
- Minecraft server jar

## Setup

```sh
npm install
```

Minecraft server jar を `server/server.jar` に配置します。必要に応じて `config/server-config.json` の `javaPath`、`serverJarPath`、`workingDirectory`、JVM 引数を変更してください。

## Development

```sh
npm run tauri -- dev
```

フロントエンドのみ確認する場合:

```sh
npm run dev
```

## Test

```sh
npm test
cd src-tauri
cargo test
cargo check
```

## Build

Apple Silicon 向け `.app` バンドル:

```sh
npm run tauri -- build --target aarch64-apple-darwin --bundles app
```

成果物:

```text
src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Minecraft Server Manager.app
```

## Configuration

- `config/server-config.json`: サーバー起動、バックアップ、Slack 通知設定
- `config/appsettings.json`: UI と通知設定
- `config/*.local.json`: ローカル専用設定。Git 管理対象外

## Security Notes

- Slack Webhook URL は `https://hooks.slack.com/services/` のみ送信対象です。
- バックアップ世代削除は、現在のバックアップ保存先配下の子ディレクトリだけを対象にします。
- 生成物、ログ、依存ライブラリ、実行時データは `.gitignore` で除外しています。

## License

MIT
