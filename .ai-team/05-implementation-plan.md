# 実装計画

## 対象

セキュリティレビュー指摘の妥当性検証と修正。

## 関連要件

`.ai-team/01-requirements.md`

## タスク分解

| ID | タスク | 担当 | 入力 | 出力 | 完了条件 |
| --- | --- | --- | --- | --- | --- |
| TASK-001 | npm 脆弱性対応 | Member | `npm audit` 結果 | 依存更新 | audit が通る |
| TASK-002 | CSP 設定 | Member | Tauri設定 | 明示CSP | `csp` が非null |
| TASK-003 | Slack URL検証 | Member | Webhook送信実装 | URL制限 | Slack公式URL以外を拒否 |
| TASK-004 | バックアップ削除検証 | Member | 世代削除実装 | パス制限 | 保存先配下のみ削除 |
| TASK-005 | 検証 | Test | 修正差分 | 実行結果 | npm/cargo検証成功 |

## ブランチ方針

現在の作業ブランチで修正する。

## PR分割方針

同一セキュリティ修正として1 PR。

## コミット粒度

`fix: セキュリティレビュー指摘を修正`

## レビュー担当

Review ロールで差分確認。

## テスト実行方針

- `npm audit --audit-level=moderate`
- `npm test`
- `cargo check`

## 停止条件への該当有無

セキュリティ判断に該当するが、ユーザーが「レビュー妥当性を検証、修正」を明示したため、スコープをレビュー済み指摘の是正に限定して進める。

## 権限確認

| 対象 | 操作 | 権限昇格の要否 | 確認状況 |
| --- | --- | --- | --- |
| workspace | ファイル編集 | 不要 | 確認済み |
| npm registry | audit / 依存更新 | 必要な場合あり | 必要時に昇格 |
| git | stage/commit/push | 必要な場合あり | 必要時に昇格 |

## 権限昇格が必要な操作

- `npm audit` / 依存更新でネットワークが必要な場合
- git index 更新、commit、push

## 代替手段

ネットワーク不可の場合は package manifest の手動更新とロックファイル更新を分離して報告する。
