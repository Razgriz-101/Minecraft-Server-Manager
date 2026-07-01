import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  BackupRecord,
  CommandHistoryRecord,
  MetricRecord,
  ServerConfig,
  ServerStatus
} from "../types/models";

/**
 * Tauri invoke の呼び出しを集約したフロントエンド API。
 * 各メソッドは `src-tauri` 側の command 名と1対1で対応する。
 */
export const tauriApi = {
  startServer: () => invoke<ServerStatus>("start_server"),
  stopServer: () => invoke<ServerStatus>("stop_server"),
  restartServer: () => invoke<ServerStatus>("restart_server"),
  forceStopServer: () => invoke<ServerStatus>("force_stop_server"),
  sendConsoleCommand: (command: string) =>
    invoke<void>("send_console_command", { command }),

  loadAppSettings: () => invoke<AppSettings>("load_app_settings"),
  saveAppSettings: (settings: AppSettings) =>
    invoke<void>("save_app_settings", { settings }),

  loadServerConfig: () => invoke<ServerConfig>("load_server_config"),
  saveServerConfig: (config: ServerConfig) =>
    invoke<void>("save_server_config", { config }),

  getServerStatus: () => invoke<ServerStatus>("get_server_status"),
  getPlayers: () => invoke<string[]>("get_players"),

  runBackup: () => invoke<BackupRecord>("run_backup"),
  getBackupHistory: () => invoke<BackupRecord[]>("get_backup_history"),
  openBackupDirectory: () => invoke<void>("open_backup_directory"),

  getLatestMetrics: () => invoke<MetricRecord | null>("get_latest_metrics"),
  getMetricsHistory: (from: string, to: string) =>
    invoke<MetricRecord[]>("get_metrics_history", { from, to }),

  getCommandHistory: () => invoke<CommandHistoryRecord[]>("get_command_history"),
  testSlackNotification: () => invoke<void>("test_slack_notification"),
  openServerProperty: () => invoke<void>("open_server_property"),
  confirmAppExit: () => invoke<void>("confirm_app_exit")
};
