# 要件定義書

## 目的

全体レビューで指摘したセキュリティ懸念の妥当性を検証し、妥当なものを最小範囲で修正する。

## 背景

Tauri アプリがローカルファイル、サーバープロセス、Slack Webhook、バックアップ世代削除を扱うため、設定値や永続化ファイルを信頼しすぎる実装は被害範囲を広げる。

## ゴール

- 既知の npm 脆弱性を解消する。
- Tauri の CSP 無効設定をやめる。
- バックアップ履歴改ざんによる任意ディレクトリ削除を防ぐ。
- Slack Webhook URL を Slack 公式 Webhook に制限する。

## スコープ

- `package.json` / `package-lock.json` の依存更新
- `src-tauri/tauri.conf.json` の CSP 設定
- `src-tauri/src/main.rs` のバックアップ削除パス検証
- `src-tauri/src/main.rs` の Slack Webhook URL 検証
- 既存テストの実行

## 非スコープ

- Minecraft サーバー管理機能の仕様変更
- Java 実行パス設定の権限制御追加
- 新規認証機構や権限モデルの導入
- Rust 依存の監査ツール導入

## 受け入れ条件

- `npm audit --audit-level=moderate` が既知脆弱性なしで完了する。
- `npm test` が成功する。
- `cargo check` が成功する。
- CSP が `null` ではなく明示設定される。
- バックアップ履歴の削除対象が現在のバックアップ保存先配下に限定される。
- Slack Webhook URL が `https://hooks.slack.com/services/` 以外の場合は送信されない。

## 制約

- 最小差分で修正する。
- 既存の設定ファイル形式を壊さない。
- 外部通信は `npm audit` の確認に限る。

## 前提

- ローカルアプリの利用者はサーバー管理者である。
- Java 実行パスとサーバー jar パスの任意指定はアプリの主要機能として扱う。

## 未決事項

- Rust 依存の脆弱性監査は `cargo-audit` 未導入のため未実施。

## 人間への確認事項

- なし。ユーザーが修正実施を明示済み。
