# 権限確認

## 案件

Minecraft-Server-Manager

## 日付

2026-07-01

## 書き込み先

| 対象 | パス | 権限昇格の要否 | 備考 |
| --- | --- | --- | --- |
| プロジェクト | /Volumes/Extended_SSD/Workspace/Projects/repos/Minecraft-Server-Manager | 不要 | workspace-write |
| `.ai-team` | /Volumes/Extended_SSD/Workspace/Projects/repos/Minecraft-Server-Manager/.ai-team | 不要 | 成果物更新 |
| npm registry | 外部ネットワーク | 必要 | `npm audit` / `npm audit fix` |

## 実行予定コマンド

| コマンド | 目的 | 権限昇格の要否 | 備考 |
| --- | --- | --- | --- |
| `npm audit fix` | 依存脆弱性修正 | 必要 | 実行済み |
| `npm audit --audit-level=moderate` | 脆弱性確認 | 必要 | 実行済み |
| `npm test` | フロントテスト | 不要 | 実行済み |
| `cargo fmt --check` | Rust整形確認 | 不要 | 実行済み |
| `cargo test` | Rust単体テスト | 不要 | 実行済み |
| `cargo check` | Rustコンパイル確認 | 不要 | 実行済み |

## 確認項目

- [ ] サンドボックス外への書き込みがある
- [x] 外部ボリュームへの書き込みがある
- [ ] ホーム配下の設定ファイルを変更する
- [ ] ブラウザまたはGUIを起動する
- [x] ネットワークアクセスが必要である
- [ ] 依存関係のインストールが必要である
- [ ] Dockerなど外部ランタイムを使用する
- [ ] 破壊的操作を実行する
- [ ] 本番環境または本番データに触れる
- [ ] 秘密情報を参照する可能性がある

## askQuestion

```text
askQuestion:
  id: permission-001
  target: human
  phase: planning
  question: {権限昇格が必要な操作を実行してよいか？}
  reason: {sandbox外または制限対象へのアクセスが必要なため}
  impact_if_unanswered: {作業または検証が停止する}
  options:
    - 許可する
    - 代替手段で進める
    - 対象範囲を変更する
  recommendation: 許可する
```

## 代替手段

ネットワーク不可の場合は audit 結果を未確認リスクとして残す。

## 未確認リスク

`cargo audit` は未導入。
