/** サーバーの現在状態を表す列挙型。 */
export type ServerState =
  | "Stopped"
  | "Starting"
  | "Running"
  | "PreparingStop"
  | "Stopping"
  | "PreparingRestart"
  | "Error";

/** バックエンドから取得するサーバープロセスの状態。 */
export interface ServerStatus {
  state: ServerState;
  pid: number | null;
  startedAt: string | null;
  stoppedAt: string | null;
  exitCode: number | null;
  message: string | null;
}

/** Minecraft サーバー運用に必要な設定セット。 */
export interface ServerConfig {
  serverName: string;
  javaPath: string;
  serverJarPath: string;
  workingDirectory: string;
  jvmArgs: string[];
  serverArgs: string[];
  autoSave: AutoSaveConfig;
  backup: BackupConfig;
  shutdownNotice: ShutdownNoticeConfig;
  slack: SlackConfig;
}

/** コンソール1行分のイベント。 */
export interface ConsoleLogEvent {
  timestamp: string;
  stream: "stdout" | "stderr";
  line: string;
}

/** フロントエンドへまとめて配送されるコンソールログ。 */
export interface ConsoleLogBatchEvent {
  entries: ConsoleLogEvent[];
}

/** 自動 save-all 実行設定。 */
export interface AutoSaveConfig {
  enabled: boolean;
  intervalMinutes: number;
}

/** バックアップ実行ポリシー。 */
export interface BackupConfig {
  enabled: boolean;
  directory: string;
  intervalMinutes: number;
  maxGenerations: number;
  runSaveBeforeBackup: boolean;
  excludePatterns: string[];
}

/** 停止前アナウンス1ステップ分。 */
export interface ShutdownNoticeStep {
  beforeSeconds: number;
  message: string;
}

/** 停止前アナウンス全体設定。 */
export interface ShutdownNoticeConfig {
  enabled: boolean;
  steps: ShutdownNoticeStep[];
}

/** Slack 通知設定。 */
export interface SlackConfig {
  enabled: boolean;
  webhookUrl: string;
  notifyJoinLeave: boolean;
  notifyFatalError: boolean;
  joinLeaveColor: string;
  fatalErrorColor: string;
}

/** UI 全体のアプリケーション設定。 */
export interface AppSettings {
  theme: string;
  language: string;
  logDirectory: string;
  metricsRetentionDays: number;
  ui: {
    autoScrollConsole: boolean;
    consoleMaxLines: number;
    showMetricMiniPanel: boolean;
  };
  notifications: {
    enableDesktopNotification: boolean;
    enableSlackNotification: boolean;
  };
}

/** バックアップ履歴1件分。 */
export interface BackupRecord {
  id: string;
  timestamp: string;
  reason: string;
  path: string;
  sizeMb: number;
  success: boolean;
  message: string;
}

/** リソースメトリクス1サンプル分。 */
export interface MetricRecord {
  timestamp: string;
  cpuPercent: number;
  ramMb: number;
  ramMaxMb: number;
  tickRate: number | null;
  players: number;
  diskFreeMb: number;
  worldSizeMb: number;
}

/** 通知イベントログ。 */
export interface NotificationEvent {
  timestamp: string;
  kind: string;
  success: boolean;
  message: string;
}

/** プレイヤー参加/退出イベント。 */
export interface PlayerEvent {
  timestamp: string;
  player: string;
  players: string[];
  count: number;
}

/** 実行したコンソールコマンド履歴。 */
export interface CommandHistoryRecord {
  timestamp: string;
  command: string;
}
