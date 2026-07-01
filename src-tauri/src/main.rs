#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, OnceLock,
    },
};

use chrono::{DateTime, Utc};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use rcon::Connection;
use reqwest::Client;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use tauri::{
    menu::{Menu, PredefinedMenuItem, Submenu},
    AppHandle, Emitter, Manager,
};
use tokio::{
    fs,
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::{Child, ChildStdin, Command},
    sync::Mutex,
    time::{sleep, Duration, Instant},
};

/// アプリ設定・履歴データの保存先ディレクトリ名。
const CONFIG_DIR: &str = "config";
const DATA_DIR: &str = "data";
const LOGS_DIR: &str = "logs";
const BACKUPS_DIR: &str = "backups";
const SERVER_DIR: &str = "server";
const TEMP_DIR: &str = "temp/backup-working";

/// 永続化に使う主要ファイル名。
const APP_SETTINGS_FILE: &str = "appsettings.json";
const SERVER_CONFIG_FILE: &str = "server-config.json";
const SERVER_CONFIG_LOCAL_FILE: &str = "server-config.local.json";
const METRICS_HISTORY_FILE: &str = "metrics-history.jsonl";
const BACKUP_HISTORY_FILE: &str = "backup-history.json";
const COMMAND_HISTORY_FILE: &str = "command-history.json";
const RUNTIME_STATE_FILE: &str = "runtime-state.json";
const APP_LOG_FILE: &str = "application.log";
const SERVER_LOG_FILE: &str = "server-console.log";
const METRICS_UPDATE_INTERVAL_MS: u64 = 1000;
const TICK_PROBE_INTERVAL_MS: u64 = METRICS_UPDATE_INTERVAL_MS;
const CONSOLE_LOG_BATCH_INTERVAL_MS: u64 = 80;
const CONSOLE_LOG_BATCH_MAX: usize = 120;
const RECOVER_PLAYER_POLL_INTERVAL_MS: u64 = 5000;

/// 開発時はワークスペース、配布時は app data へ向く保存ルート。
static APP_STORAGE_ROOT: OnceLock<PathBuf> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
/// サーバープロセスの実行状態。
pub enum ServerState {
    Stopped,
    Starting,
    Running,
    PreparingStop,
    Stopping,
    PreparingRestart,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// フロントエンドへ返すサーバー状態スナップショット。
pub struct ServerStatus {
    pub state: ServerState,
    pub pid: Option<u32>,
    pub started_at: Option<String>,
    pub stopped_at: Option<String>,
    pub exit_code: Option<i32>,
    pub message: Option<String>,
}

impl Default for ServerStatus {
    fn default() -> Self {
        Self {
            state: ServerState::Stopped,
            pid: None,
            started_at: None,
            stopped_at: None,
            exit_code: None,
            message: Some("Server is not running".to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// 自動セーブの実行設定。
pub struct AutoSaveConfig {
    pub enabled: bool,
    pub interval_minutes: u64,
}

impl Default for AutoSaveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_minutes: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// バックアップ実行ポリシー。
pub struct BackupConfig {
    pub enabled: bool,
    pub directory: String,
    pub interval_minutes: u64,
    pub max_generations: usize,
    pub run_save_before_backup: bool,
    #[serde(default)]
    pub exclude_patterns: Vec<String>,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            directory: "./backups".to_string(),
            interval_minutes: 60,
            max_generations: 72,
            run_save_before_backup: true,
            exclude_patterns: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// 停止前アナウンス1件分の設定。
pub struct ShutdownNoticeStep {
    pub before_seconds: u64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// 停止前アナウンスの全体設定。
pub struct ShutdownNoticeConfig {
    pub enabled: bool,
    pub steps: Vec<ShutdownNoticeStep>,
}

impl Default for ShutdownNoticeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            steps: vec![
                ShutdownNoticeStep {
                    before_seconds: 300,
                    message: "サーバーは5分後に停止します。".to_string(),
                },
                ShutdownNoticeStep {
                    before_seconds: 60,
                    message: "サーバーは1分後に停止します。".to_string(),
                },
                ShutdownNoticeStep {
                    before_seconds: 10,
                    message: "サーバーは10秒後に停止します。".to_string(),
                },
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// Slack 通知設定。
pub struct SlackConfig {
    pub enabled: bool,
    pub webhook_url: String,
    pub notify_join_leave: bool,
    pub notify_fatal_error: bool,
    pub join_leave_color: String,
    pub fatal_error_color: String,
}

impl Default for SlackConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            webhook_url: String::new(),
            notify_join_leave: true,
            notify_fatal_error: true,
            join_leave_color: "#36a64f".to_string(),
            fatal_error_color: "#ff0000".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// Minecraft サーバー起動と運用の設定セット。
pub struct ServerConfig {
    pub server_name: String,
    pub java_path: String,
    pub server_jar_path: String,
    pub working_directory: String,
    pub jvm_args: Vec<String>,
    pub server_args: Vec<String>,
    pub auto_save: AutoSaveConfig,
    pub backup: BackupConfig,
    pub shutdown_notice: ShutdownNoticeConfig,
    pub slack: SlackConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_name: "Minecraft Server".to_string(),
            java_path: "/usr/bin/java".to_string(),
            server_jar_path: "./server/server.jar".to_string(),
            working_directory: "./server".to_string(),
            jvm_args: vec!["-Xms2G".to_string(), "-Xmx6G".to_string()],
            server_args: vec!["nogui".to_string()],
            auto_save: AutoSaveConfig::default(),
            backup: BackupConfig::default(),
            shutdown_notice: ShutdownNoticeConfig::default(),
            slack: SlackConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// UI 挙動に関する設定。
pub struct UiSettings {
    pub auto_scroll_console: bool,
    pub console_max_lines: usize,
    pub show_metric_mini_panel: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            auto_scroll_console: true,
            console_max_lines: 5000,
            show_metric_mini_panel: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// 通知チャネルの有効/無効設定。
pub struct NotificationSettings {
    pub enable_desktop_notification: bool,
    pub enable_slack_notification: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enable_desktop_notification: true,
            enable_slack_notification: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// アプリ全体設定。
pub struct AppSettings {
    pub theme: String,
    pub language: String,
    pub log_directory: String,
    pub metrics_retention_days: u32,
    pub ui: UiSettings,
    pub notifications: NotificationSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: "system".to_string(),
            language: "ja".to_string(),
            log_directory: "./logs".to_string(),
            metrics_retention_days: 30,
            ui: UiSettings::default(),
            notifications: NotificationSettings::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
/// サーバーコンソール1行分のログイベント。
pub struct ConsoleLogEvent {
    pub timestamp: String,
    pub stream: String,
    pub line: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
/// UI へまとめて送るログバッチ。
pub struct ConsoleLogBatchEvent {
    pub entries: Vec<ConsoleLogEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// 定周期で収集するメトリクス1件分。
pub struct MetricRecord {
    pub timestamp: String,
    pub cpu_percent: f32,
    pub ram_mb: u64,
    pub ram_max_mb: u64,
    pub tick_rate: Option<f32>,
    pub players: usize,
    pub disk_free_mb: u64,
    pub world_size_mb: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// バックアップ履歴1件分。
pub struct BackupRecord {
    pub id: String,
    pub timestamp: String,
    pub reason: String,
    pub path: String,
    pub size_mb: u64,
    pub success: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// 通知イベント履歴1件分。
pub struct NotificationEvent {
    pub timestamp: String,
    pub kind: String,
    pub success: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// プレイヤー参加/退出イベント。
pub struct PlayerEvent {
    pub timestamp: String,
    pub player: String,
    pub players: Vec<String>,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// 実行コマンド履歴1件分。
pub struct CommandHistoryRecord {
    pub timestamp: String,
    pub command: String,
}

#[derive(Clone)]
/// サーバープロセスへの制御ハンドル種別。
enum RuntimeControl {
    Managed {
        child: Arc<Mutex<Child>>,
        stdin: Arc<Mutex<ChildStdin>>,
    },
    Recovered,
}

#[derive(Clone)]
/// 実行中サーバープロセスのランタイム情報。
struct ServerRuntime {
    id: u64,
    pid: u32,
    control: RuntimeControl,
}

impl ServerRuntime {
    fn managed(id: u64, pid: u32, child: Child, stdin: ChildStdin) -> Self {
        Self {
            id,
            pid,
            control: RuntimeControl::Managed {
                child: Arc::new(Mutex::new(child)),
                stdin: Arc::new(Mutex::new(stdin)),
            },
        }
    }

    fn recovered(id: u64, pid: u32) -> Self {
        Self {
            id,
            pid,
            control: RuntimeControl::Recovered,
        }
    }

    fn child_handle(&self) -> Option<Arc<Mutex<Child>>> {
        match &self.control {
            RuntimeControl::Managed { child, .. } => Some(child.clone()),
            RuntimeControl::Recovered => None,
        }
    }

    fn stdin_handle(&self) -> Option<Arc<Mutex<ChildStdin>>> {
        match &self.control {
            RuntimeControl::Managed { stdin, .. } => Some(stdin.clone()),
            RuntimeControl::Recovered => None,
        }
    }

    fn is_recovered(&self) -> bool {
        matches!(self.control, RuntimeControl::Recovered)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// 再起動後のプロセス復元に使う最小状態。
struct RuntimeState {
    pid: u32,
    started_at: Option<String>,
}

#[derive(Clone)]
/// RCON 接続に必要な情報。
struct RconConfig {
    port: u16,
    password: String,
}

type SharedRconConnection = Arc<Mutex<Connection<TcpStream>>>;

struct AppState {
    runtime: Mutex<Option<ServerRuntime>>,
    status: Mutex<ServerStatus>,
    players: Mutex<HashSet<String>>,
    latest_tick_rate: Mutex<Option<f32>>,
    latest_metrics: Mutex<Option<MetricRecord>>,
    console_log_buffer: Mutex<Vec<ConsoleLogEvent>>,
    rcon_connection: Mutex<Option<SharedRconConnection>>,
    stop_restart_job_running: AtomicBool,
    app_exit_approved: AtomicBool,
    process_seq: AtomicU64,
    backup_lock: Mutex<()>,
}

impl AppState {
    /// アプリ共有状態を初期化する。
    fn new() -> Self {
        Self {
            runtime: Mutex::new(None),
            status: Mutex::new(ServerStatus::default()),
            players: Mutex::new(HashSet::new()),
            latest_tick_rate: Mutex::new(None),
            latest_metrics: Mutex::new(None),
            console_log_buffer: Mutex::new(Vec::new()),
            rcon_connection: Mutex::new(None),
            stop_restart_job_running: AtomicBool::new(false),
            app_exit_approved: AtomicBool::new(false),
            process_seq: AtomicU64::new(0),
            backup_lock: Mutex::new(()),
        }
    }

    fn next_process_id(&self) -> u64 {
        self.process_seq.fetch_add(1, Ordering::SeqCst) + 1
    }
}

/// 現在時刻を RFC3339 文字列で返す。
fn now_string() -> String {
    Utc::now().to_rfc3339()
}

/// 開発ワークスペース構成かどうかを判定し、ルートを返す。
fn workspace_root_from_cwd(cwd: &Path) -> Option<PathBuf> {
    if cwd.join("package.json").exists() && cwd.join("src-tauri").exists() {
        return Some(cwd.to_path_buf());
    }
    if cwd.file_name().and_then(|name| name.to_str()) == Some("src-tauri") {
        if let Some(parent) = cwd.parent() {
            if parent.join("package.json").exists() {
                return Some(parent.to_path_buf());
            }
        }
    }
    None
}

/// 実行環境に応じた永続化ルートを解決する。
fn resolve_runtime_storage_root(app: &AppHandle) -> Result<PathBuf, String> {
    let cwd =
        std::env::current_dir().map_err(|err| format!("Failed to get current directory: {err}"))?;
    if let Some(root) = workspace_root_from_cwd(&cwd) {
        return Ok(root);
    }
    app.path()
        .app_data_dir()
        .map_err(|err| format!("Failed to resolve application data directory: {err}"))
}

/// プロジェクトルートを取得する。
fn project_root() -> Result<PathBuf, String> {
    if let Some(root) = APP_STORAGE_ROOT.get() {
        return Ok(root.clone());
    }
    let cwd =
        std::env::current_dir().map_err(|err| format!("Failed to get current directory: {err}"))?;
    if let Some(root) = workspace_root_from_cwd(&cwd) {
        return Ok(root);
    }
    Ok(cwd)
}

fn config_dir(root: &Path) -> PathBuf {
    root.join(CONFIG_DIR)
}

fn data_dir(root: &Path) -> PathBuf {
    root.join(DATA_DIR)
}

fn logs_dir(root: &Path) -> PathBuf {
    root.join(LOGS_DIR)
}

fn app_settings_path(root: &Path) -> PathBuf {
    config_dir(root).join(APP_SETTINGS_FILE)
}

fn server_config_path(root: &Path) -> PathBuf {
    config_dir(root).join(SERVER_CONFIG_FILE)
}

fn server_config_local_path(root: &Path) -> PathBuf {
    config_dir(root).join(SERVER_CONFIG_LOCAL_FILE)
}

fn metrics_history_path(root: &Path) -> PathBuf {
    data_dir(root).join(METRICS_HISTORY_FILE)
}

fn backup_history_path(root: &Path) -> PathBuf {
    data_dir(root).join(BACKUP_HISTORY_FILE)
}

fn command_history_path(root: &Path) -> PathBuf {
    data_dir(root).join(COMMAND_HISTORY_FILE)
}

fn runtime_state_path(root: &Path) -> PathBuf {
    data_dir(root).join(RUNTIME_STATE_FILE)
}

fn app_log_path(root: &Path) -> PathBuf {
    logs_dir(root).join(APP_LOG_FILE)
}

fn server_log_path(root: &Path) -> PathBuf {
    logs_dir(root).join(SERVER_LOG_FILE)
}

fn resolve_path(base: &Path, path_text: &str) -> PathBuf {
    let path = PathBuf::from(path_text);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

fn existing_path_for_df(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    while !current.exists() {
        if let Some(parent) = current.parent() {
            current = parent.to_path_buf();
        } else {
            break;
        }
    }
    if current.exists() {
        current
    } else {
        PathBuf::from("/")
    }
}

fn parse_server_level_name(server_properties: &str) -> Option<String> {
    for raw_line in server_properties.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(value) = line.strip_prefix("level-name=") {
            let name = value.trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

async fn detect_world_path(working_directory: &Path) -> PathBuf {
    let server_properties_path = working_directory.join("server.properties");
    if let Ok(content) = fs::read_to_string(&server_properties_path).await {
        if let Some(level_name) = parse_server_level_name(&content) {
            let level_path = PathBuf::from(level_name);
            if level_path.is_absolute() {
                return level_path;
            }
            return working_directory.join(level_path);
        }
    }
    working_directory.join("world")
}

fn parse_properties_value<'a>(content: &'a str, key: &str) -> Option<&'a str> {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((found_key, value)) = line.split_once('=') else {
            continue;
        };
        if found_key.trim() == key {
            return Some(value.trim());
        }
    }
    None
}

async fn load_rcon_config(root: &Path, config: &ServerConfig) -> Option<RconConfig> {
    let working_directory = resolve_path(root, &config.working_directory);
    let properties_path = working_directory.join("server.properties");
    let content = fs::read_to_string(properties_path).await.ok()?;
    if parse_properties_value(&content, "enable-rcon") != Some("true") {
        return None;
    }
    let password = parse_properties_value(&content, "rcon.password")?.to_string();
    if password.is_empty() {
        return None;
    }
    let port = parse_properties_value(&content, "rcon.port")
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(25575);
    Some(RconConfig { port, password })
}

async fn ensure_layout(root: &Path) -> Result<(), String> {
    for dir in [
        config_dir(root),
        data_dir(root),
        logs_dir(root),
        root.join(BACKUPS_DIR),
        root.join(SERVER_DIR),
        root.join(TEMP_DIR),
    ] {
        fs::create_dir_all(&dir)
            .await
            .map_err(|err| format!("Failed to create directory {:?}: {err}", dir))?;
    }
    Ok(())
}

async fn load_or_create_json<T>(path: &Path, default_value: T) -> Result<T, String>
where
    T: Serialize + DeserializeOwned + Clone,
{
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .await
            .map_err(|err| format!("Failed to create parent directory {:?}: {err}", parent))?;
    }

    if !path.exists() {
        let json = serde_json::to_string_pretty(&default_value)
            .map_err(|err| format!("Failed to serialize default JSON for {:?}: {err}", path))?;
        fs::write(path, json)
            .await
            .map_err(|err| format!("Failed to write default JSON at {:?}: {err}", path))?;
        return Ok(default_value);
    }

    let content = fs::read_to_string(path)
        .await
        .map_err(|err| format!("Failed to read JSON file {:?}: {err}", path))?;
    serde_json::from_str::<T>(&content)
        .map_err(|err| format!("Failed to parse JSON file {:?}: {err}", path))
}

async fn load_json_if_exists<T>(path: &Path) -> Result<Option<T>, String>
where
    T: DeserializeOwned,
{
    if !path.exists() {
        return Ok(None);
    }

    let content = fs::read_to_string(path)
        .await
        .map_err(|err| format!("Failed to read JSON file {:?}: {err}", path))?;
    let parsed = serde_json::from_str::<T>(&content)
        .map_err(|err| format!("Failed to parse JSON file {:?}: {err}", path))?;
    Ok(Some(parsed))
}

async fn save_json<T>(path: &Path, value: &T) -> Result<(), String>
where
    T: Serialize + ?Sized,
{
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .await
            .map_err(|err| format!("Failed to create parent directory {:?}: {err}", parent))?;
    }

    let json = serde_json::to_string_pretty(value)
        .map_err(|err| format!("Failed to serialize JSON for {:?}: {err}", path))?;
    fs::write(path, json)
        .await
        .map_err(|err| format!("Failed to write JSON at {:?}: {err}", path))
}

async fn append_line(path: &Path, line: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .await
            .map_err(|err| format!("Failed to create parent directory {:?}: {err}", parent))?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await
        .map_err(|err| format!("Failed to open append file {:?}: {err}", path))?;
    file.write_all(format!("{line}\n").as_bytes())
        .await
        .map_err(|err| format!("Failed to append to {:?}: {err}", path))
}

async fn append_application_log(level: &str, message: &str) {
    if let Ok(root) = project_root() {
        let _ = append_line(
            &app_log_path(&root),
            &format!("[{}] [{}] {}", now_string(), level, message),
        )
        .await;
    }
}

async fn flush_console_log_buffer(app: &AppHandle) {
    let entries = {
        let state = app.state::<AppState>();
        let mut guard = state.console_log_buffer.lock().await;
        if guard.is_empty() {
            return;
        }
        std::mem::take(&mut *guard)
    };
    let _ = app.emit("console-log-batch-added", ConsoleLogBatchEvent { entries });
}

async fn enqueue_console_log_event(app: &AppHandle, payload: ConsoleLogEvent) {
    let should_flush_now = {
        let state = app.state::<AppState>();
        let mut guard = state.console_log_buffer.lock().await;
        guard.push(payload);
        guard.len() >= CONSOLE_LOG_BATCH_MAX
    };
    if should_flush_now {
        flush_console_log_buffer(app).await;
    }
}

async fn console_log_batch_loop(app: AppHandle) {
    loop {
        sleep(Duration::from_millis(CONSOLE_LOG_BATCH_INTERVAL_MS)).await;
        flush_console_log_buffer(&app).await;
    }
}

async fn emit_console_log(app: &AppHandle, stream: &str, line: impl Into<String>) {
    let line = line.into();
    let payload = ConsoleLogEvent {
        timestamp: now_string(),
        stream: stream.to_string(),
        line: line.clone(),
    };
    enqueue_console_log_event(app, payload).await;

    if let Ok(root) = project_root() {
        let _ = append_line(
            &server_log_path(&root),
            &format!("[{}] [{}] {}", now_string(), stream, line),
        )
        .await;
    }
}

async fn set_status(app: &AppHandle, status: ServerStatus) -> Result<(), String> {
    {
        let state = app.state::<AppState>();
        let mut guard = state.status.lock().await;
        *guard = status.clone();
    }
    app.emit("server-status-changed", status)
        .map_err(|err| format!("Failed to emit status change event: {err}"))
}

async fn get_status(app: &AppHandle) -> ServerStatus {
    let state = app.state::<AppState>();
    let current = state.status.lock().await.clone();
    current
}

async fn active_runtime(app: &AppHandle) -> Option<ServerRuntime> {
    let state = app.state::<AppState>();
    let guard = state.runtime.lock().await;
    guard.as_ref().cloned()
}

async fn is_runtime_active(app: &AppHandle, process_id: u64) -> bool {
    let state = app.state::<AppState>();
    let guard = state.runtime.lock().await;
    guard
        .as_ref()
        .map(|runtime| runtime.id == process_id)
        .unwrap_or(false)
}

async fn complete_exit(
    app: &AppHandle,
    process_id: u64,
    exit_code: i32,
    message: String,
) -> Result<ServerStatus, String> {
    let state = app.state::<AppState>();
    let runtime_existed = {
        let mut runtime_guard = state.runtime.lock().await;
        if runtime_guard
            .as_ref()
            .map(|runtime| runtime.id == process_id)
            .unwrap_or(false)
        {
            runtime_guard.take();
            true
        } else {
            false
        }
    };

    if !runtime_existed {
        return Ok(get_status(app).await);
    }
    clear_cached_rcon_connection(app).await;

    let started_at = {
        let current = state.status.lock().await;
        current.started_at.clone()
    };
    {
        let mut players = state.players.lock().await;
        players.clear();
    }
    {
        let mut tick = state.latest_tick_rate.lock().await;
        *tick = None;
    }
    {
        let mut metrics = state.latest_metrics.lock().await;
        *metrics = None;
    }
    let _ = app.emit(
        "player-left",
        PlayerEvent {
            timestamp: now_string(),
            player: String::new(),
            players: Vec::new(),
            count: 0,
        },
    );

    let next_state = if exit_code == 0 {
        ServerState::Stopped
    } else {
        ServerState::Error
    };
    let next_status = ServerStatus {
        state: next_state,
        pid: None,
        started_at,
        stopped_at: Some(now_string()),
        exit_code: Some(exit_code),
        message: Some(message.clone()),
    };
    set_status(app, next_status.clone()).await?;
    append_application_log(
        if exit_code == 0 { "INFO" } else { "ERROR" },
        &format!("Server exited with code {}: {}", exit_code, message),
    )
    .await;

    if exit_code != 0 {
        emit_fatal_event(
            app,
            &format!("サーバーが異常終了しました。終了コード: {}", exit_code),
        )
        .await;
    }
    if let Err(err) = clear_runtime_state().await {
        append_application_log("WARN", &format!("Failed to clear runtime state: {err}")).await;
    }

    Ok(next_status)
}

async fn complete_force_stop(
    app: &AppHandle,
    process_id: u64,
    exit_code: i32,
    message: String,
) -> Result<ServerStatus, String> {
    let state = app.state::<AppState>();
    {
        let mut runtime_guard = state.runtime.lock().await;
        if let Some(runtime) = runtime_guard.as_ref() {
            if runtime.id == process_id {
                runtime_guard.take();
            } else {
                return Ok(get_status(app).await);
            }
        }
    }

    let started_at = {
        let current = state.status.lock().await;
        current.started_at.clone()
    };
    {
        let mut players = state.players.lock().await;
        players.clear();
    }
    {
        let mut tick = state.latest_tick_rate.lock().await;
        *tick = None;
    }
    {
        let mut metrics = state.latest_metrics.lock().await;
        *metrics = None;
    }
    let _ = app.emit(
        "player-left",
        PlayerEvent {
            timestamp: now_string(),
            player: String::new(),
            players: Vec::new(),
            count: 0,
        },
    );

    let next_status = ServerStatus {
        state: ServerState::Stopped,
        pid: None,
        started_at,
        stopped_at: Some(now_string()),
        exit_code: Some(exit_code),
        message: Some(message.clone()),
    };
    set_status(app, next_status.clone()).await?;
    append_application_log(
        "WARN",
        &format!("Server force-stopped with code {}: {}", exit_code, message),
    )
    .await;
    if let Err(err) = clear_runtime_state().await {
        append_application_log("WARN", &format!("Failed to clear runtime state: {err}")).await;
    }
    Ok(next_status)
}

fn parse_player_name(input: &str) -> Option<String> {
    let value = input.trim();
    if value.is_empty() || value.len() > 16 {
        return None;
    }
    if value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        Some(value.to_string())
    } else {
        None
    }
}

fn extract_player_event(line: &str, marker: &str) -> Option<String> {
    let index = line.find(marker)?;
    let before = &line[..index];
    let segment = before.rsplit(':').next().unwrap_or(before);
    let candidate = segment.split_whitespace().last()?;
    parse_player_name(candidate)
}

fn parse_players_from_list_response(response: &str) -> Option<Vec<String>> {
    for raw_line in response.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_lowercase();
        if !lower.contains("players online") {
            continue;
        }
        let mut players = Vec::new();
        if let Some((_, right)) = line.split_once(':') {
            for candidate in right.split(',') {
                if let Some(name) = parse_player_name(candidate) {
                    players.push(name);
                }
            }
        }
        players.sort();
        players.dedup();
        return Some(players);
    }
    None
}

async fn apply_players_snapshot(
    app: &AppHandle,
    players_snapshot: Vec<String>,
    player: Option<String>,
) {
    {
        let state = app.state::<AppState>();
        let mut players = state.players.lock().await;
        players.clear();
        for name in &players_snapshot {
            players.insert(name.clone());
        }
    }
    let payload = PlayerEvent {
        timestamp: now_string(),
        player: player.unwrap_or_default(),
        count: players_snapshot.len(),
        players: players_snapshot,
    };
    let _ = app.emit("players-updated", payload);
}

fn parse_first_float(text: &str) -> Option<f32> {
    let mut value = String::new();
    let mut started = false;
    let mut seen_dot = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            value.push(ch);
            started = true;
            continue;
        }
        if ch == '.' && started && !seen_dot {
            value.push(ch);
            seen_dot = true;
            continue;
        }
        if started {
            break;
        }
    }
    if value.ends_with('.') {
        value.pop();
    }
    if value.is_empty() {
        return None;
    }
    value.parse::<f32>().ok()
}

fn parse_last_float(text: &str) -> Option<f32> {
    for token in text.split_whitespace().rev() {
        let trimmed = token.trim_matches(|ch: char| !ch.is_ascii_digit() && ch != '.');
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(value) = trimmed.parse::<f32>() {
            return Some(value);
        }
    }
    None
}

fn detect_tick_rate(line: &str) -> Option<f32> {
    let lower = line.to_lowercase();

    for marker in [
        "average tick",
        "ave. tick",
        "avg tick",
        "mean tick time",
        "mspt",
    ] {
        if let Some(index) = lower.find(marker) {
            let tail = &lower[index + marker.len()..];
            if let Some(avg_ms) = parse_first_float(tail) {
                if avg_ms > 0.0 && avg_ms < 1000.0 {
                    return Some(avg_ms);
                }
            }
        }
    }

    let mut search_from = 0usize;
    while search_from < lower.len() {
        let Some(position) = lower[search_from..].find("tps") else {
            break;
        };
        let marker_end = search_from + position + 3;
        let mut tail = &lower[marker_end..];
        if let Some(colon_index) = tail.find(':') {
            tail = &tail[colon_index + 1..];
        }
        if let Some(value) = parse_first_float(tail) {
            if value > 0.0 && value <= 25.0 {
                return Some(1000.0 / value);
            }
        }
        search_from = marker_end;
    }

    // Example: "Can't keep up! ... Running 2003ms or 40 ticks behind"
    if let Some(behind_index) = lower.find("ticks behind") {
        let before_behind = &lower[..behind_index];
        if let Some(ticks) = parse_last_float(before_behind) {
            if let Some(running_index) = lower.find("running") {
                let running_tail = &lower[running_index + "running".len()..behind_index];
                if let Some(running_ms) = parse_first_float(running_tail) {
                    if running_ms > 0.0 && ticks > 0.0 {
                        let avg_ms = running_ms / ticks;
                        if avg_ms > 0.0 && avg_ms < 1000.0 {
                            return Some(avg_ms);
                        }
                    }
                }
            }
        }
    }

    None
}

fn detect_fatal_line(stream: &str, line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("fatal")
        || lower.contains("outofmemoryerror")
        || lower.contains("exception in server tick loop")
        || lower.contains("unexpectedly crashed")
        || (stream == "stderr" && (lower.contains("error") || lower.contains("exception")))
}

fn parse_xmx_mb(jvm_args: &[String]) -> u64 {
    for arg in jvm_args {
        if let Some(value) = arg.strip_prefix("-Xmx") {
            if let Some(mb) = parse_memory_to_mb(value) {
                return mb;
            }
        }
    }
    0
}

fn parse_memory_to_mb(text: &str) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    let mut digits = String::new();
    let mut unit = 'M';
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if ch.is_ascii_alphabetic() {
            unit = ch.to_ascii_uppercase();
        }
    }
    let value = digits.parse::<u64>().ok()?;
    match unit {
        'K' => Some(value / 1024),
        'M' => Some(value),
        'G' => Some(value * 1024),
        'T' => Some(value * 1024 * 1024),
        _ => Some(value),
    }
}

#[derive(Debug)]
struct BackupExcludeMatcher {
    source_dir: PathBuf,
    gitignore: Gitignore,
    absolute_excluded_roots: Vec<PathBuf>,
}

impl BackupExcludeMatcher {
    fn should_exclude(&self, path: &Path, is_dir: bool) -> bool {
        if self
            .absolute_excluded_roots
            .iter()
            .any(|root| path.starts_with(root))
        {
            return true;
        }

        let Ok(relative) = path.strip_prefix(&self.source_dir) else {
            return false;
        };
        self.gitignore
            .matched_path_or_any_parents(relative, is_dir)
            .is_ignore()
    }
}

fn build_backup_exclude_matcher(
    source_dir: &Path,
    backup_base: &Path,
    raw_patterns: &[String],
) -> Result<BackupExcludeMatcher, String> {
    let mut builder = GitignoreBuilder::new(source_dir);
    for raw_pattern in raw_patterns {
        let pattern = raw_pattern.trim();
        if pattern.is_empty() || pattern.starts_with('#') {
            continue;
        }
        builder
            .add_line(None, pattern)
            .map_err(|err| format!("Invalid backup exclude pattern {pattern:?}: {err}"))?;
    }
    let gitignore = builder
        .build()
        .map_err(|err| format!("Failed to build backup exclude matcher: {err}"))?;

    let mut absolute_excluded_roots = Vec::new();
    if backup_base.starts_with(source_dir) {
        absolute_excluded_roots.push(backup_base.to_path_buf());
    }

    Ok(BackupExcludeMatcher {
        source_dir: source_dir.to_path_buf(),
        gitignore,
        absolute_excluded_roots,
    })
}

fn removable_backup_path(path: &Path, backup_base: &Path) -> bool {
    let Ok(base) = std::fs::canonicalize(backup_base) else {
        return false;
    };
    let Ok(target) = std::fs::canonicalize(path) else {
        return false;
    };
    target != base && target.starts_with(base) && target.is_dir()
}

fn copy_dir_recursive_sync(
    src: &Path,
    dst: &Path,
    matcher: &BackupExcludeMatcher,
) -> std::io::Result<u64> {
    if !src.exists() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst)?;
    let mut total_bytes = 0u64;

    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let metadata = entry.metadata()?;
        if matcher.should_exclude(&from, metadata.is_dir()) {
            continue;
        }
        if metadata.is_dir() {
            total_bytes += copy_dir_recursive_sync(&from, &to, matcher)?;
        } else if metadata.is_file() {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&from, &to)?;
            total_bytes += metadata.len();
        }
    }
    Ok(total_bytes)
}

fn dir_size_sync(path: &Path) -> std::io::Result<u64> {
    if !path.exists() {
        return Ok(0);
    }
    let mut total = 0u64;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            total += dir_size_sync(&entry.path())?;
        } else if metadata.is_file() {
            total += metadata.len();
        }
    }
    Ok(total)
}

async fn load_or_create_app_settings() -> Result<AppSettings, String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let settings = load_or_create_json(&app_settings_path(&root), AppSettings::default()).await?;
    Ok(normalize_app_settings(settings))
}

async fn load_or_create_server_config() -> Result<ServerConfig, String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    if let Some(local_config) = load_json_if_exists(&server_config_local_path(&root)).await? {
        let normalized = normalize_server_config(local_config);
        save_json(&server_config_path(&root), &normalized).await?;
        let _ = fs::remove_file(server_config_local_path(&root)).await;
        return Ok(normalized);
    }
    let config = load_or_create_json(&server_config_path(&root), ServerConfig::default()).await?;
    Ok(normalize_server_config(config))
}

async fn load_backup_history() -> Result<Vec<BackupRecord>, String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    load_or_create_json(&backup_history_path(&root), Vec::<BackupRecord>::new()).await
}

async fn save_backup_history(history: &[BackupRecord]) -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    save_json(&backup_history_path(&root), history).await
}

async fn load_command_history() -> Result<Vec<CommandHistoryRecord>, String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    load_or_create_json(
        &command_history_path(&root),
        Vec::<CommandHistoryRecord>::new(),
    )
    .await
}

async fn save_command_history(history: &[CommandHistoryRecord]) -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    save_json(&command_history_path(&root), history).await
}

async fn load_runtime_state() -> Result<Option<RuntimeState>, String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let path = runtime_state_path(&root);
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(&path)
        .await
        .map_err(|err| format!("Failed to read runtime state {:?}: {err}", path))?;
    let parsed = serde_json::from_str::<RuntimeState>(&content)
        .map_err(|err| format!("Failed to parse runtime state {:?}: {err}", path))?;
    Ok(Some(parsed))
}

async fn save_runtime_state(state: &RuntimeState) -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    save_json(&runtime_state_path(&root), state).await
}

async fn clear_runtime_state() -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let path = runtime_state_path(&root);
    if !path.exists() {
        return Ok(());
    }
    fs::remove_file(&path)
        .await
        .map_err(|err| format!("Failed to clear runtime state {:?}: {err}", path))
}

fn normalize_path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn command_line_matches_server(command_line: &str, root: &Path, config: &ServerConfig) -> bool {
    let command_lower = command_line.to_lowercase();
    if !command_lower.contains("java") {
        return false;
    }
    let normalized = command_line.replace('\\', "/");

    let jar_path = resolve_path(root, &config.server_jar_path);
    let jar_path_text = normalize_path_text(&jar_path);
    if !jar_path_text.is_empty()
        && (normalized.contains(&jar_path_text)
            || jar_path
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| normalized.contains(name))
                .unwrap_or(false))
    {
        return true;
    }

    if let Some(parent) = jar_path.parent() {
        let unix_args = normalize_path_text(&parent.join("unix_args.txt"));
        let win_args = normalize_path_text(&parent.join("win_args.txt"));
        if normalized.contains(&format!("@{unix_args}"))
            || normalized.contains(&format!("@{win_args}"))
            || normalized.contains(&unix_args)
            || normalized.contains(&win_args)
        {
            return true;
        }
    }

    false
}

async fn find_server_process_candidates(
    root: &Path,
    config: &ServerConfig,
) -> Result<Vec<u32>, String> {
    #[cfg(unix)]
    {
        let output = Command::new("ps")
            .args(["-axo", "pid=,command="])
            .output()
            .await
            .map_err(|err| format!("Failed to list process table: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "Failed to list process table: status={}",
                output.status
            ));
        }
        let mut result = Vec::new();
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            let trimmed = line.trim_start();
            if trimmed.is_empty() {
                continue;
            }
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let Some(pid_text) = parts.next() else {
                continue;
            };
            let Some(command_line) = parts.next() else {
                continue;
            };
            let Ok(pid) = pid_text.parse::<u32>() else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            if command_line_matches_server(command_line.trim_start(), root, config) {
                result.push(pid);
            }
        }
        Ok(result)
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        let _ = config;
        Ok(Vec::new())
    }
}

async fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .await
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

async fn signal_pid(pid: u32, force: bool) -> Result<(), String> {
    #[cfg(unix)]
    {
        let signal = if force { "-KILL" } else { "-TERM" };
        let status = Command::new("kill")
            .args([signal, &pid.to_string()])
            .status()
            .await
            .map_err(|err| format!("Failed to run kill for pid {pid}: {err}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!(
                "kill {signal} failed for pid {pid} (status={status})"
            ))
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        let _ = force;
        Err("Signaling pid is not supported on this platform".to_string())
    }
}

async fn wait_for_pid_exit(pid: u32, timeout: Duration) -> bool {
    let intervals = (timeout.as_millis() / 250).max(1) as usize;
    for _ in 0..intervals {
        if !is_pid_alive(pid).await {
            return true;
        }
        sleep(Duration::from_millis(250)).await;
    }
    false
}

async fn append_metric_history(record: &MetricRecord) -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let text = serde_json::to_string(record)
        .map_err(|err| format!("Failed to serialize metric record: {err}"))?;
    append_line(&metrics_history_path(&root), &text).await
}

async fn read_metric_history() -> Result<Vec<MetricRecord>, String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let path = metrics_history_path(&root);
    if !path.exists() {
        fs::write(&path, "")
            .await
            .map_err(|err| format!("Failed to initialize metrics history {:?}: {err}", path))?;
    }
    let content = fs::read_to_string(&path)
        .await
        .map_err(|err| format!("Failed to read metrics history {:?}: {err}", path))?;
    let retention_days = load_or_create_app_settings()
        .await
        .map(|settings| settings.metrics_retention_days.max(1))
        .unwrap_or(30);
    let cutoff = Utc::now() - chrono::Duration::days(i64::from(retention_days));
    let mut records = Vec::new();
    let mut kept_lines = Vec::new();
    let mut removed_any = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(record) = serde_json::from_str::<MetricRecord>(trimmed) {
            let within_retention = DateTime::parse_from_rfc3339(&record.timestamp)
                .map(|timestamp| timestamp.with_timezone(&Utc) >= cutoff)
                .unwrap_or(false);
            if within_retention {
                kept_lines.push(trimmed.to_string());
                records.push(record);
            } else {
                removed_any = true;
            }
        } else {
            removed_any = true;
        }
    }
    if removed_any {
        let next_content = if kept_lines.is_empty() {
            String::new()
        } else {
            format!("{}\n", kept_lines.join("\n"))
        };
        fs::write(&path, next_content)
            .await
            .map_err(|err| format!("Failed to prune metrics history {:?}: {err}", path))?;
    }
    Ok(records)
}

async fn send_raw_command(runtime: &ServerRuntime, command: &str) -> Result<(), String> {
    let stdin_handle = runtime.stdin_handle().ok_or_else(|| {
        "Recovered process does not have stdin attached. Please use stop/force stop/restart."
            .to_string()
    })?;
    let mut stdin = stdin_handle.lock().await;
    stdin
        .write_all(command.trim().as_bytes())
        .await
        .map_err(|err| format!("Failed to write command to stdin: {err}"))?;
    stdin
        .write_all(b"\n")
        .await
        .map_err(|err| format!("Failed to write command newline: {err}"))?;
    stdin
        .flush()
        .await
        .map_err(|err| format!("Failed to flush command: {err}"))
}

async fn connect_rcon(config: &RconConfig) -> Result<Connection<TcpStream>, String> {
    Connection::builder()
        .enable_minecraft_quirks(true)
        .connect(("127.0.0.1", config.port), config.password.as_str())
        .await
        .map_err(|err| format!("Failed to connect RCON on port {}: {err}", config.port))
}

async fn get_or_connect_rcon(
    app: &AppHandle,
    config: &RconConfig,
) -> Result<SharedRconConnection, String> {
    let state = app.state::<AppState>();
    {
        let guard = state.rcon_connection.lock().await;
        if let Some(connection) = guard.as_ref() {
            return Ok(connection.clone());
        }
    }

    let connection = Arc::new(Mutex::new(connect_rcon(config).await?));
    let mut guard = state.rcon_connection.lock().await;
    if let Some(existing) = guard.as_ref() {
        return Ok(existing.clone());
    }
    *guard = Some(connection.clone());
    Ok(connection)
}

async fn clear_cached_rcon_connection(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut guard = state.rcon_connection.lock().await;
    guard.take();
}

async fn send_rcon_command(
    app: &AppHandle,
    config: &RconConfig,
    command: &str,
) -> Result<String, String> {
    let connection = get_or_connect_rcon(app, config).await?;
    let first_error = {
        let mut guard = connection.lock().await;
        match guard.cmd(command).await {
            Ok(response) => return Ok(response),
            Err(err) => err.to_string(),
        }
    };

    clear_cached_rcon_connection(app).await;
    let connection = get_or_connect_rcon(app, config).await?;
    let mut guard = connection.lock().await;
    guard.cmd(command).await.map_err(|err| {
        format!("Failed to execute RCON command: {err} (first attempt: {first_error})")
    })
}

async fn load_active_rcon_config() -> Result<Option<RconConfig>, String> {
    let root = project_root()?;
    let config = load_or_create_server_config().await?;
    Ok(load_rcon_config(&root, &config).await)
}

async fn send_server_command_with_response(
    app: &AppHandle,
    runtime: &ServerRuntime,
    command: &str,
) -> Result<Option<String>, String> {
    match send_raw_command(runtime, command).await {
        Ok(()) => Ok(None),
        Err(stdin_err) => {
            let Some(rcon_config) = load_active_rcon_config().await? else {
                if runtime.is_recovered() {
                    return Err(format!(
                        "{stdin_err} RCON fallback is unavailable because enable-rcon/rcon.password is not configured."
                    ));
                }
                return Err(stdin_err);
            };
            send_rcon_command(app, &rcon_config, command)
                .await
                .map(Some)
                .map_err(|rcon_err| format!("{stdin_err} RCON fallback failed: {rcon_err}"))
        }
    }
}

async fn send_server_command(
    app: &AppHandle,
    runtime: &ServerRuntime,
    command: &str,
) -> Result<(), String> {
    send_server_command_with_response(app, runtime, command)
        .await
        .map(|_| ())
}

async fn set_latest_tick_from_line(app: &AppHandle, line: &str) {
    if let Some(tick) = detect_tick_rate(line) {
        let state = app.state::<AppState>();
        let mut guard = state.latest_tick_rate.lock().await;
        *guard = Some(tick);
    }
}

async fn send_tick_probe(app: &AppHandle, rcon_config: &RconConfig) -> Result<(), String> {
    let response = send_rcon_command(app, rcon_config, "forge tps").await?;
    for line in response.lines() {
        set_latest_tick_from_line(app, line).await;
    }
    Ok(())
}

async fn sync_players_from_rcon(app: &AppHandle, rcon_config: &RconConfig) -> Result<(), String> {
    let response = send_rcon_command(app, rcon_config, "list").await?;
    if let Some(players) = parse_players_from_list_response(&response) {
        apply_players_snapshot(app, players, None).await;
    }
    Ok(())
}

async fn record_command(command: &str) -> Result<(), String> {
    let mut history = load_command_history().await?;
    history.push(CommandHistoryRecord {
        timestamp: now_string(),
        command: command.to_string(),
    });
    if history.len() > 500 {
        let drop_count = history.len() - 500;
        history.drain(0..drop_count);
    }
    save_command_history(&history).await
}

async fn send_console_command_internal(
    app: &AppHandle,
    command: &str,
    persist_history: bool,
) -> Result<(), String> {
    let runtime = active_runtime(app)
        .await
        .ok_or_else(|| "Server is not running".to_string())?;
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("Command must not be empty".to_string());
    }
    let rcon_response = send_server_command_with_response(app, &runtime, trimmed).await?;
    emit_console_log(app, "stdout", format!("> {trimmed}")).await;
    if let Some(response) = rcon_response {
        for line in response.lines() {
            handle_console_line(app, "stdout", line.to_string()).await;
        }
        if trimmed.eq_ignore_ascii_case("list") {
            if let Some(players) = parse_players_from_list_response(&response) {
                apply_players_snapshot(app, players, None).await;
            }
        }
    }
    if persist_history {
        record_command(trimmed).await?;
    }
    Ok(())
}

async fn wait_for_exit(child: Arc<Mutex<Child>>, timeout: Duration) -> Result<Option<i32>, String> {
    let intervals = (timeout.as_millis() / 250).max(1) as usize;
    for _ in 0..intervals {
        let maybe_status = {
            let mut guard = child.lock().await;
            guard
                .try_wait()
                .map_err(|err| format!("Failed while waiting process exit: {err}"))?
        };
        if let Some(status) = maybe_status {
            return Ok(Some(status.code().unwrap_or(-1)));
        }
        sleep(Duration::from_millis(250)).await;
    }
    Ok(None)
}

async fn wait_with_runtime_check(app: &AppHandle, process_id: u64, seconds: u64) -> bool {
    for _ in 0..seconds {
        sleep(Duration::from_secs(1)).await;
        if !is_runtime_active(app, process_id).await {
            return false;
        }
    }
    true
}

async fn emit_notification_event(app: &AppHandle, kind: &str, success: bool, message: String) {
    let payload = NotificationEvent {
        timestamp: now_string(),
        kind: kind.to_string(),
        success,
        message,
    };
    let _ = app.emit("notification-sent", payload);
}

async fn send_slack_webhook(
    app: &AppHandle,
    webhook_url: &str,
    color: &str,
    text: String,
    kind: &str,
) -> Result<(), String> {
    if !is_valid_slack_webhook_url(webhook_url) {
        return Err(
            "Slack webhook URL must start with https://hooks.slack.com/services/".to_string(),
        );
    }

    let client = Client::new();
    let body = json!({
        "attachments": [
            {
                "color": color,
                "text": text
            }
        ]
    });
    let response = client
        .post(webhook_url)
        .json(&body)
        .send()
        .await
        .map_err(|err| format!("Failed to send Slack webhook: {err}"))?;

    if response.status().is_success() {
        emit_notification_event(app, kind, true, "Slack notification sent".to_string()).await;
        Ok(())
    } else {
        let error_message = format!("Slack webhook failed with status {}", response.status());
        emit_notification_event(app, kind, false, error_message.clone()).await;
        Err(error_message)
    }
}

fn is_valid_slack_webhook_url(webhook_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(webhook_url.trim()) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str() == Some("hooks.slack.com")
        && url.path().starts_with("/services/")
}

async fn emit_fatal_event(app: &AppHandle, message: &str) {
    let payload = NotificationEvent {
        timestamp: now_string(),
        kind: "fatal-error".to_string(),
        success: false,
        message: message.to_string(),
    };
    let _ = app.emit("fatal-error-detected", payload.clone());
    let _ = app.emit("notification-sent", payload.clone());
    append_application_log("ERROR", message).await;

    if let Ok(config) = load_or_create_server_config().await {
        if config.slack.enabled
            && slack_notifications_enabled().await
            && config.slack.notify_fatal_error
            && !config.slack.webhook_url.trim().is_empty()
        {
            let _ = send_slack_webhook(
                app,
                &config.slack.webhook_url,
                &config.slack.fatal_error_color,
                format!("[Fatal] {message}"),
                "slack-fatal",
            )
            .await;
        }
    }
}

async fn handle_player_join_leave(app: &AppHandle, player: String, joined: bool) {
    let players_snapshot = {
        let state = app.state::<AppState>();
        let mut players = state.players.lock().await;
        if joined {
            players.insert(player.clone());
        } else {
            players.remove(&player);
        }
        let mut list = players.iter().cloned().collect::<Vec<String>>();
        list.sort();
        list
    };

    let payload = PlayerEvent {
        timestamp: now_string(),
        player: player.clone(),
        count: players_snapshot.len(),
        players: players_snapshot.clone(),
    };
    let event_name = if joined {
        "player-joined"
    } else {
        "player-left"
    };
    let _ = app.emit(event_name, payload);
    apply_players_snapshot(app, players_snapshot.clone(), Some(player.clone())).await;

    if let Ok(config) = load_or_create_server_config().await {
        if config.slack.enabled
            && slack_notifications_enabled().await
            && config.slack.notify_join_leave
            && !config.slack.webhook_url.trim().is_empty()
        {
            let suffix = if players_snapshot.is_empty() {
                "なし".to_string()
            } else {
                players_snapshot.join("\n")
            };
            let action = if joined { "Join" } else { "Leave" };
            let message = if joined {
                format!(
                    "[{}] {} が参加しました\n現在 ({}人):\n{}",
                    action,
                    player,
                    players_snapshot.len(),
                    suffix
                )
            } else {
                format!(
                    "[{}] {} が退出しました\n現在 ({}人):\n{}",
                    action,
                    player,
                    players_snapshot.len(),
                    suffix
                )
            };
            let _ = send_slack_webhook(
                app,
                &config.slack.webhook_url,
                &config.slack.join_leave_color,
                message,
                "slack-join-leave",
            )
            .await;
        }
    }
}

async fn handle_console_line(app: &AppHandle, stream: &str, line: String) {
    emit_console_log(app, stream, line.clone()).await;

    set_latest_tick_from_line(app, &line).await;

    if let Some(player) = extract_player_event(&line, " joined the game") {
        handle_player_join_leave(app, player, true).await;
    }
    if let Some(player) = extract_player_event(&line, " left the game") {
        handle_player_join_leave(app, player, false).await;
    }

    if detect_fatal_line(stream, &line) {
        emit_fatal_event(app, &format!("ログで致命的エラーを検知: {}", line)).await;
    }
}

async fn read_stream<R>(app: AppHandle, stream_name: &'static str, stream: R)
where
    R: tokio::io::AsyncRead + Send + Unpin + 'static,
{
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        handle_console_line(&app, stream_name, line).await;
    }
}

async fn parse_process_metrics(pid: u32) -> (f32, u64) {
    let output = Command::new("ps")
        .args(["-axo", "pid=,ppid=,%cpu=,rss="])
        .output()
        .await;

    let Ok(output) = output else {
        return (0.0, 0);
    };
    if !output.status.success() {
        return (0.0, 0);
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut usage_map: HashMap<u32, (f32, u64)> = HashMap::new();

    for line in text.lines() {
        let cols = line.split_whitespace().collect::<Vec<&str>>();
        if cols.len() < 4 {
            continue;
        }
        let parsed_pid = cols[0].parse::<u32>().ok();
        let parsed_ppid = cols[1].parse::<u32>().ok();
        let parsed_cpu = cols[2].parse::<f32>().ok();
        let parsed_rss_kb = cols[3].parse::<u64>().ok();
        if let (Some(parsed_pid), Some(parsed_ppid), Some(parsed_cpu), Some(parsed_rss_kb)) =
            (parsed_pid, parsed_ppid, parsed_cpu, parsed_rss_kb)
        {
            children.entry(parsed_ppid).or_default().push(parsed_pid);
            usage_map.insert(parsed_pid, (parsed_cpu, parsed_rss_kb));
        }
    }

    let mut stack = vec![pid];
    let mut visited = HashSet::new();
    let mut total_cpu = 0.0f32;
    let mut total_rss_kb = 0u64;

    while let Some(current_pid) = stack.pop() {
        if !visited.insert(current_pid) {
            continue;
        }
        if let Some((cpu, rss_kb)) = usage_map.get(&current_pid) {
            total_cpu += *cpu;
            total_rss_kb += *rss_kb;
        }
        if let Some(next_pids) = children.get(&current_pid) {
            stack.extend(next_pids.iter().copied());
        }
    }

    (total_cpu, total_rss_kb / 1024)
}

async fn parse_java_used_mb(pid: u32) -> Option<u64> {
    let output = Command::new("jstat")
        .args(["-gc", &pid.to_string()])
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let header_line = lines.next()?;
    let value_line = lines.next()?;

    let headers = header_line.split_whitespace().collect::<Vec<&str>>();
    let values = value_line.split_whitespace().collect::<Vec<&str>>();
    if headers.len() != values.len() {
        return None;
    }

    let mut by_name = HashMap::<&str, f64>::new();
    for (name, value) in headers.iter().zip(values.iter()) {
        if let Ok(parsed) = value.parse::<f64>() {
            by_name.insert(*name, parsed);
        }
    }

    let mut used_kb = 0.0f64;
    for key in ["S0U", "S1U", "EU", "OU", "MU", "CCSU"] {
        if let Some(value) = by_name.get(key) {
            used_kb += *value;
        }
    }
    if used_kb <= 0.0 {
        return None;
    }
    Some((used_kb / 1024.0).round() as u64)
}

async fn parse_disk_free_mb(path: &Path) -> u64 {
    let target_path = existing_path_for_df(path);
    let output = Command::new("df")
        .arg("-k")
        .arg(&target_path)
        .output()
        .await;
    if let Ok(output) = output {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Some(line) = text.lines().nth(1) {
                let cols = line.split_whitespace().collect::<Vec<&str>>();
                if let Some(kb) = cols.get(3).and_then(|v| v.parse::<u64>().ok()) {
                    return kb / 1024;
                }
            }
        }
    }
    0
}

async fn collect_metric_record(
    app: &AppHandle,
    pid: u32,
    disk_free_mb: u64,
    world_size_mb: u64,
    ram_max_mb: u64,
) -> Result<MetricRecord, String> {
    let (cpu_percent, fallback_ram_mb) = parse_process_metrics(pid).await;
    let ram_mb = parse_java_used_mb(pid).await.unwrap_or(fallback_ram_mb);

    let (players, tick_rate) = {
        let state = app.state::<AppState>();
        let players = state.players.lock().await.len();
        let tick_rate = *state.latest_tick_rate.lock().await;
        (players, tick_rate)
    };

    Ok(MetricRecord {
        timestamp: now_string(),
        cpu_percent,
        ram_mb,
        ram_max_mb,
        tick_rate,
        players,
        disk_free_mb,
        world_size_mb,
    })
}

async fn metrics_loop(
    app: AppHandle,
    process_id: u64,
    pid: u32,
    world_path: PathBuf,
    ram_max_mb: u64,
) {
    let mut cached_disk_free_mb = 0u64;
    let mut cached_world_size_mb = 0u64;
    let mut next_storage_refresh = Instant::now();

    loop {
        if !is_runtime_active(&app, process_id).await {
            break;
        }
        if Instant::now() >= next_storage_refresh {
            cached_disk_free_mb = parse_disk_free_mb(&world_path).await;
            let world_path_clone = world_path.clone();
            match tokio::task::spawn_blocking(move || dir_size_sync(&world_path_clone)).await {
                Ok(Ok(size_bytes)) => {
                    cached_world_size_mb = size_bytes / 1024 / 1024;
                }
                Ok(Err(err)) => {
                    append_application_log("WARN", &format!("Failed to get world size: {err}"))
                        .await;
                }
                Err(err) => {
                    append_application_log(
                        "WARN",
                        &format!("Failed to join world size task: {err}"),
                    )
                    .await;
                }
            }
            next_storage_refresh = Instant::now() + Duration::from_secs(30);
        }

        match collect_metric_record(
            &app,
            pid,
            cached_disk_free_mb,
            cached_world_size_mb,
            ram_max_mb,
        )
        .await
        {
            Ok(record) => {
                let _ = append_metric_history(&record).await;
                {
                    let state = app.state::<AppState>();
                    let mut latest = state.latest_metrics.lock().await;
                    *latest = Some(record.clone());
                }
                let _ = app.emit("metrics-updated", record);
            }
            Err(err) => {
                append_application_log("WARN", &format!("Metrics collection failed: {err}")).await;
            }
        }
        sleep(Duration::from_millis(METRICS_UPDATE_INTERVAL_MS)).await;
    }
}

async fn tick_probe_loop(app: AppHandle, process_id: u64) {
    let root = match project_root() {
        Ok(root) => root,
        Err(err) => {
            append_application_log("WARN", &format!("Tick probe disabled: {err}")).await;
            return;
        }
    };
    let config = match load_or_create_server_config().await {
        Ok(config) => config,
        Err(err) => {
            append_application_log("WARN", &format!("Tick probe disabled: {err}")).await;
            return;
        }
    };
    let rcon_config = match load_rcon_config(&root, &config).await {
        Some(config) => config,
        None => {
            append_application_log("WARN", "Tick probe disabled: RCON is not enabled").await;
            return;
        }
    };

    let mut failure_count = 0u64;
    loop {
        sleep(Duration::from_millis(TICK_PROBE_INTERVAL_MS)).await;
        let Some(runtime) = active_runtime(&app).await else {
            break;
        };
        if runtime.id != process_id {
            break;
        }
        if let Err(err) = send_tick_probe(&app, &rcon_config).await {
            failure_count += 1;
            if failure_count == 1 || failure_count.is_multiple_of(120) {
                append_application_log("WARN", &format!("Tick probe failed: {err}")).await;
            }
        } else {
            failure_count = 0;
        }
    }
}

async fn recover_player_probe_loop(app: AppHandle, process_id: u64, rcon_config: RconConfig) {
    let mut failure_count = 0u64;
    loop {
        sleep(Duration::from_millis(RECOVER_PLAYER_POLL_INTERVAL_MS)).await;
        let Some(runtime) = active_runtime(&app).await else {
            break;
        };
        if runtime.id != process_id {
            break;
        }
        if !runtime.is_recovered() {
            break;
        }
        if let Err(err) = sync_players_from_rcon(&app, &rcon_config).await {
            failure_count += 1;
            if failure_count == 1 || failure_count.is_multiple_of(24) {
                append_application_log("WARN", &format!("Recover player sync failed: {err}")).await;
            }
        } else {
            failure_count = 0;
        }
    }
}

async fn autosave_loop(app: AppHandle, process_id: u64, interval_minutes: u64) {
    if interval_minutes == 0 {
        return;
    }
    let interval = Duration::from_secs(interval_minutes * 60);
    loop {
        sleep(interval).await;
        if !is_runtime_active(&app, process_id).await {
            break;
        }
        if let Some(runtime) = active_runtime(&app).await {
            if runtime.id != process_id {
                break;
            }
            if let Err(err) = send_server_command(&app, &runtime, "save-all").await {
                emit_console_log(
                    &app,
                    "stderr",
                    format!("[auto-save] save-all skipped: {err}"),
                )
                .await;
            } else {
                emit_console_log(&app, "stdout", "[auto-save] save-all").await;
            }
        }
    }
}

async fn run_backup_internal(app: &AppHandle, reason: &str) -> Result<BackupRecord, String> {
    let state = app.state::<AppState>();
    let _guard = state.backup_lock.lock().await;

    let root = project_root()?;
    ensure_layout(&root).await?;
    let config = load_or_create_server_config().await?;
    let source_dir = resolve_path(&root, &config.working_directory);
    if !source_dir.exists() {
        return Err(format!(
            "Backup source directory does not exist: {:?}",
            source_dir
        ));
    }

    if config.backup.run_save_before_backup {
        if let Some(runtime) = active_runtime(app).await {
            if let Err(err) = send_server_command(app, &runtime, "save-all").await {
                emit_console_log(app, "stderr", format!("[backup] save-all skipped: {err}")).await;
            } else {
                emit_console_log(app, "stdout", "[backup] save-all").await;
                sleep(Duration::from_secs(2)).await;
            }
        }
    }

    let backup_base = resolve_path(&root, &config.backup.directory);
    fs::create_dir_all(&backup_base).await.map_err(|err| {
        format!(
            "Failed to create backup base directory {:?}: {err}",
            backup_base
        )
    })?;

    let backup_id = format!("{}-{}", Utc::now().format("%Y%m%d-%H%M%S"), reason);
    let destination = backup_base.join(&backup_id);
    let backup_matcher =
        build_backup_exclude_matcher(&source_dir, &backup_base, &config.backup.exclude_patterns)?;

    let source_clone = source_dir.clone();
    let destination_clone = destination.clone();
    let matcher_clone = backup_matcher;
    let copied_bytes = tokio::task::spawn_blocking(move || {
        copy_dir_recursive_sync(&source_clone, &destination_clone, &matcher_clone)
    })
    .await
    .map_err(|err| format!("Failed to join backup copy task: {err}"))?
    .map_err(|err| format!("Failed to copy backup files: {err}"))?;

    let record = BackupRecord {
        id: backup_id,
        timestamp: now_string(),
        reason: reason.to_string(),
        path: destination.to_string_lossy().to_string(),
        size_mb: copied_bytes / 1024 / 1024,
        success: true,
        message: "Backup completed".to_string(),
    };

    let mut history = load_backup_history().await?;
    history.push(record.clone());
    history.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    if history.len() > config.backup.max_generations {
        let removed = history.split_off(config.backup.max_generations);
        for old in removed {
            if old.success && !old.path.trim().is_empty() {
                let path = PathBuf::from(old.path);
                if removable_backup_path(&path, &backup_base) {
                    let _ =
                        tokio::task::spawn_blocking(move || std::fs::remove_dir_all(path)).await;
                }
            }
        }
    }
    save_backup_history(&history).await?;

    let _ = app.emit("backup-status-changed", record.clone());
    append_application_log("INFO", &format!("Backup completed ({reason})")).await;
    Ok(record)
}

async fn autobackup_loop(app: AppHandle, process_id: u64, interval_minutes: u64) {
    if interval_minutes == 0 {
        return;
    }
    let interval = Duration::from_secs(interval_minutes * 60);
    loop {
        sleep(interval).await;
        if !is_runtime_active(&app, process_id).await {
            break;
        }
        if let Err(err) = run_backup_internal(&app, "auto").await {
            append_application_log("ERROR", &format!("Auto backup failed: {err}")).await;
        }
    }
}

async fn run_shutdown_notice(
    app: &AppHandle,
    runtime: &ServerRuntime,
    process_id: u64,
    steps: &[ShutdownNoticeStep],
) -> Result<(), String> {
    if steps.is_empty() {
        return Ok(());
    }
    let mut ordered = steps.to_vec();
    ordered.sort_by(|a, b| b.before_seconds.cmp(&a.before_seconds));

    for (index, step) in ordered.iter().enumerate() {
        if !is_runtime_active(app, process_id).await {
            return Err("Server process changed during shutdown notice".to_string());
        }
        let say = format!("say \u{00a7}e{}\u{00a7}r", step.message);
        send_server_command(app, runtime, &say).await?;
        emit_console_log(app, "stdout", format!("[notice] {}", step.message)).await;

        if let Some(next) = ordered.get(index + 1) {
            if step.before_seconds > next.before_seconds {
                let delta = step.before_seconds - next.before_seconds;
                if !wait_with_runtime_check(app, process_id, delta).await {
                    return Err("Server process changed during shutdown countdown".to_string());
                }
            }
        } else if step.before_seconds > 0
            && !wait_with_runtime_check(app, process_id, step.before_seconds).await
        {
            return Err("Server process changed during final countdown".to_string());
        }
    }
    Ok(())
}

async fn execute_stop_flow(
    app: &AppHandle,
    restart_after_stop: bool,
) -> Result<ServerStatus, String> {
    let runtime = active_runtime(app)
        .await
        .ok_or_else(|| "Server is not running".to_string())?;
    let config = load_or_create_server_config().await?;
    let started_at = get_status(app).await.started_at;

    if config.shutdown_notice.enabled && !config.shutdown_notice.steps.is_empty() {
        let preparing_state = if restart_after_stop {
            ServerState::PreparingRestart
        } else {
            ServerState::PreparingStop
        };
        set_status(
            app,
            ServerStatus {
                state: preparing_state,
                pid: Some(runtime.pid),
                started_at: started_at.clone(),
                stopped_at: None,
                exit_code: None,
                message: Some("Notifying players before stop".to_string()),
            },
        )
        .await?;
        if let Err(err) =
            run_shutdown_notice(app, &runtime, runtime.id, &config.shutdown_notice.steps).await
        {
            if runtime.is_recovered() {
                emit_console_log(
                    app,
                    "stderr",
                    format!("[notice] skipped for recovered process: {err}"),
                )
                .await;
            } else {
                return Err(err);
            }
        }
    }

    set_status(
        app,
        ServerStatus {
            state: ServerState::Stopping,
            pid: Some(runtime.pid),
            started_at: started_at.clone(),
            stopped_at: None,
            exit_code: None,
            message: Some("Sending stop command".to_string()),
        },
    )
    .await?;

    let _ = send_server_command(app, &runtime, "save-all").await;
    sleep(Duration::from_secs(2)).await;
    let mut used_signal_fallback = false;
    match send_server_command(app, &runtime, "stop").await {
        Ok(()) => {
            emit_console_log(app, "stdout", "Sent graceful stop command").await;
        }
        Err(err) => {
            emit_console_log(app, "stderr", format!("Failed to send stop command: {err}")).await;
            if runtime.is_recovered() {
                used_signal_fallback = true;
                emit_console_log(
                    app,
                    "stdout",
                    format!(
                        "Recovered process fallback: sending TERM signal to pid {}.",
                        runtime.pid
                    ),
                )
                .await;
                let _ = signal_pid(runtime.pid, false).await;
            } else {
                return Err(err);
            }
        }
    }

    if runtime.is_recovered() {
        let mut exited = wait_for_pid_exit(runtime.pid, Duration::from_secs(60)).await;
        if !exited {
            emit_console_log(
                app,
                "stderr",
                format!(
                    "Recovered process graceful stop timed out (pid: {}). Sending KILL signal.",
                    runtime.pid
                ),
            )
            .await;
            let _ = signal_pid(runtime.pid, true).await;
            exited = wait_for_pid_exit(runtime.pid, Duration::from_secs(5)).await;
        }
        let exit_code = if exited { 0 } else { -1 };
        let stopped_status = complete_exit(
            app,
            runtime.id,
            exit_code,
            if exited {
                if used_signal_fallback {
                    "Recovered process stopped (signal fallback)".to_string()
                } else {
                    "Recovered process stopped".to_string()
                }
            } else {
                "Recovered process did not stop cleanly".to_string()
            },
        )
        .await?;

        if restart_after_stop {
            if exit_code != 0 {
                return Ok(stopped_status);
            }
            let restarted = start_server(app.clone()).await?;
            return Ok(ServerStatus {
                message: Some("Server restarted".to_string()),
                ..restarted
            });
        }

        return Ok(stopped_status);
    }

    let child_handle = runtime
        .child_handle()
        .ok_or_else(|| "Managed child handle is unavailable".to_string())?;
    let exit_code =
        if let Some(code) = wait_for_exit(child_handle.clone(), Duration::from_secs(60)).await? {
            code
        } else {
            emit_console_log(
                app,
                "stderr",
                "Graceful stop timed out. Killing process forcibly.",
            )
            .await;
            {
                let mut child = child_handle.lock().await;
                let _ = child.kill().await;
            }
            wait_for_exit(child_handle, Duration::from_secs(5))
                .await?
                .unwrap_or(-1)
        };

    let stopped_status = complete_exit(
        app,
        runtime.id,
        exit_code,
        if exit_code == 0 {
            "Server stopped".to_string()
        } else {
            "Server stopped with errors".to_string()
        },
    )
    .await?;

    if restart_after_stop {
        if exit_code != 0 {
            return Ok(stopped_status);
        }
        let restarted = start_server(app.clone()).await?;
        return Ok(ServerStatus {
            message: Some("Server restarted".to_string()),
            ..restarted
        });
    }

    Ok(stopped_status)
}

async fn enqueue_stop_or_restart(
    app: &AppHandle,
    restart_after_stop: bool,
) -> Result<ServerStatus, String> {
    let Some(runtime) = active_runtime(app).await else {
        return Ok(get_status(app).await);
    };

    let state = app.state::<AppState>();
    if state
        .stop_restart_job_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        emit_console_log(
            app,
            "stderr",
            "A stop/restart job is already running. Ignoring duplicate request.",
        )
        .await;
        return Ok(get_status(app).await);
    }

    let started_at = get_status(app).await.started_at;
    let queued_status = ServerStatus {
        state: if restart_after_stop {
            ServerState::PreparingRestart
        } else {
            ServerState::PreparingStop
        },
        pid: Some(runtime.pid),
        started_at,
        stopped_at: None,
        exit_code: None,
        message: Some(if restart_after_stop {
            "Restart requested. Running asynchronously.".to_string()
        } else {
            "Stop requested. Running asynchronously.".to_string()
        }),
    };
    if let Err(err) = set_status(app, queued_status.clone()).await {
        state
            .stop_restart_job_running
            .store(false, Ordering::SeqCst);
        return Err(err);
    }
    emit_console_log(
        app,
        "stdout",
        if restart_after_stop {
            "Accepted restart request (async job)"
        } else {
            "Accepted stop request (async job)"
        },
    )
    .await;

    let app_handle = app.clone();
    tokio::spawn(async move {
        let action = if restart_after_stop {
            "restart"
        } else {
            "stop"
        };
        if let Err(err) = execute_stop_flow(&app_handle, restart_after_stop).await {
            append_application_log("ERROR", &format!("Async {action} job failed: {err}")).await;
            emit_console_log(
                &app_handle,
                "stderr",
                format!("Async {action} job failed: {err}"),
            )
            .await;
            emit_notification_event(&app_handle, action, false, err.clone()).await;
            let current = get_status(&app_handle).await;
            let _ = set_status(
                &app_handle,
                ServerStatus {
                    state: ServerState::Error,
                    pid: current.pid,
                    started_at: current.started_at.clone(),
                    stopped_at: current.stopped_at.clone(),
                    exit_code: current.exit_code,
                    message: Some(format!("Async {action} job failed: {err}")),
                },
            )
            .await;
        }
        let state = app_handle.state::<AppState>();
        state
            .stop_restart_job_running
            .store(false, Ordering::SeqCst);
    });

    Ok(queued_status)
}

async fn watch_process(app: AppHandle, process_id: u64, child: Arc<Mutex<Child>>) {
    loop {
        let maybe_code = {
            let mut guard = child.lock().await;
            match guard.try_wait() {
                Ok(status) => status.map(|value| value.code().unwrap_or(-1)),
                Err(err) => {
                    emit_console_log(
                        &app,
                        "stderr",
                        format!("Process monitor failed to poll process status: {err}"),
                    )
                    .await;
                    Some(-1)
                }
            }
        };

        if let Some(code) = maybe_code {
            let _ = complete_exit(
                &app,
                process_id,
                code,
                format!("Server process exited with code {code}"),
            )
            .await;
            break;
        }

        if !is_runtime_active(&app, process_id).await {
            break;
        }
        sleep(Duration::from_millis(500)).await;
    }
}

async fn watch_recovered_process(app: AppHandle, process_id: u64, pid: u32) {
    loop {
        if !is_runtime_active(&app, process_id).await {
            break;
        }
        if !is_pid_alive(pid).await {
            let _ = complete_exit(
                &app,
                process_id,
                0,
                format!("Recovered process exited (pid: {pid})"),
            )
            .await;
            break;
        }
        sleep(Duration::from_millis(500)).await;
    }
}

async fn recover_runtime_on_startup(app: &AppHandle) -> Result<(), String> {
    if active_runtime(app).await.is_some() {
        return Ok(());
    }

    let root = project_root()?;
    ensure_layout(&root).await?;
    let config = load_or_create_server_config().await?;

    let mut recovered_pid: Option<u32> = None;
    let mut started_at: Option<String> = None;

    if let Some(saved) = load_runtime_state().await? {
        if is_pid_alive(saved.pid).await {
            recovered_pid = Some(saved.pid);
            started_at = saved.started_at;
        } else {
            let _ = clear_runtime_state().await;
        }
    }

    if recovered_pid.is_none() {
        let candidates = find_server_process_candidates(&root, &config).await?;
        match candidates.len() {
            0 => {}
            1 => {
                recovered_pid = candidates.first().copied();
            }
            _ => {
                append_application_log(
                    "WARN",
                    &format!(
                        "Found multiple server-like java processes at startup: {:?}. Skip auto recover.",
                        candidates
                    ),
                )
                .await;
            }
        }
    }

    let Some(pid) = recovered_pid else {
        return Ok(());
    };

    if !is_pid_alive(pid).await {
        let _ = clear_runtime_state().await;
        return Ok(());
    }

    let state = app.state::<AppState>();
    let process_id = state.next_process_id();
    let runtime = ServerRuntime::recovered(process_id, pid);
    {
        let mut runtime_guard = state.runtime.lock().await;
        *runtime_guard = Some(runtime);
    }
    {
        let mut players = state.players.lock().await;
        players.clear();
    }
    {
        let mut tick = state.latest_tick_rate.lock().await;
        *tick = None;
    }

    let status = ServerStatus {
        state: ServerState::Running,
        pid: Some(pid),
        started_at,
        stopped_at: None,
        exit_code: None,
        message: Some("Recovered existing server process".to_string()),
    };
    set_status(app, status.clone()).await?;
    if let Err(err) = save_runtime_state(&RuntimeState {
        pid,
        started_at: status.started_at.clone(),
    })
    .await
    {
        append_application_log(
            "WARN",
            &format!("Failed to save recovered runtime state: {err}"),
        )
        .await;
    }

    emit_console_log(
        app,
        "stdout",
        format!(
            "Recovered server process (pid: {pid}). Commands are routed via RCON when available."
        ),
    )
    .await;

    if let Some(rcon_config) = load_rcon_config(&root, &config).await {
        if let Err(err) = sync_players_from_rcon(app, &rcon_config).await {
            append_application_log("WARN", &format!("Recover player sync failed: {err}")).await;
        }
        tokio::spawn(recover_player_probe_loop(
            app.clone(),
            process_id,
            rcon_config.clone(),
        ));
    } else {
        append_application_log(
            "WARN",
            "Recover player sync disabled: RCON is not enabled or password is missing",
        )
        .await;
    }

    let working_dir = resolve_path(&root, &config.working_directory);
    let world_dir = detect_world_path(&working_dir).await;
    let ram_max_mb = parse_xmx_mb(&config.jvm_args);
    tokio::spawn(watch_recovered_process(app.clone(), process_id, pid));
    tokio::spawn(metrics_loop(
        app.clone(),
        process_id,
        pid,
        world_dir,
        ram_max_mb,
    ));
    tokio::spawn(tick_probe_loop(app.clone(), process_id));
    Ok(())
}

async fn open_path_with_default_app(path: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "windows")]
        {
            std::process::Command::new("explorer")
                .arg(&path)
                .spawn()
                .map_err(|err| format!("Failed to open path with explorer: {err}"))?;
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg(&path)
                .spawn()
                .map_err(|err| format!("Failed to open path with open: {err}"))?;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::process::Command::new("xdg-open")
                .arg(&path)
                .spawn()
                .map_err(|err| format!("Failed to open path with xdg-open: {err}"))?;
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|err| format!("Failed to join open path task: {err}"))?
}

async fn initialize_persistent_files() -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let _ = load_or_create_json(&app_settings_path(&root), AppSettings::default()).await?;
    let _ = load_or_create_server_config().await?;
    let _ = load_or_create_json(&backup_history_path(&root), Vec::<BackupRecord>::new()).await?;
    let _ = load_or_create_json(
        &command_history_path(&root),
        Vec::<CommandHistoryRecord>::new(),
    )
    .await?;

    let metrics_path = metrics_history_path(&root);
    if !metrics_path.exists() {
        fs::write(&metrics_path, "").await.map_err(|err| {
            format!(
                "Failed to initialize metrics history {:?}: {err}",
                metrics_path
            )
        })?;
    }
    Ok(())
}

fn is_japanese_language(language: &str) -> bool {
    language.trim().to_ascii_lowercase().starts_with("ja")
}

fn normalize_app_settings(mut settings: AppSettings) -> AppSettings {
    settings.theme = match settings.theme.trim().to_ascii_lowercase().as_str() {
        "light" => "light".to_string(),
        "dark" => "dark".to_string(),
        _ => "system".to_string(),
    };
    settings.language = if is_japanese_language(&settings.language) {
        "ja".to_string()
    } else {
        "en".to_string()
    };
    settings.log_directory = if settings.log_directory.trim().is_empty() {
        "./logs".to_string()
    } else {
        settings.log_directory.trim().to_string()
    };
    settings.metrics_retention_days = settings.metrics_retention_days.max(1);
    settings.ui.console_max_lines = settings.ui.console_max_lines.clamp(100, 20_000);
    settings
}

fn normalize_server_config(mut config: ServerConfig) -> ServerConfig {
    config.server_name = if config.server_name.trim().is_empty() {
        "Minecraft Server".to_string()
    } else {
        config.server_name.trim().to_string()
    };
    config.java_path = if config.java_path.trim().is_empty() {
        "/usr/bin/java".to_string()
    } else {
        config.java_path.trim().to_string()
    };
    config.server_jar_path = if config.server_jar_path.trim().is_empty() {
        "./server/server.jar".to_string()
    } else {
        config.server_jar_path.trim().to_string()
    };
    config.working_directory = if config.working_directory.trim().is_empty() {
        "./server".to_string()
    } else {
        config.working_directory.trim().to_string()
    };
    config.jvm_args.retain(|value| !value.trim().is_empty());
    if config.jvm_args.is_empty() {
        config.jvm_args = ServerConfig::default().jvm_args;
    }
    config.server_args.retain(|value| !value.trim().is_empty());
    if config.server_args.is_empty() {
        config.server_args = ServerConfig::default().server_args;
    }
    config.auto_save.interval_minutes = config.auto_save.interval_minutes.max(1);
    config.backup.directory = if config.backup.directory.trim().is_empty() {
        "./backups".to_string()
    } else {
        config.backup.directory.trim().to_string()
    };
    config.backup.interval_minutes = config.backup.interval_minutes.max(1);
    config.backup.max_generations = config.backup.max_generations.max(1);
    let mut seen_backup_exclude_patterns = HashSet::new();
    config.backup.exclude_patterns = config
        .backup
        .exclude_patterns
        .into_iter()
        .map(|value| value.trim().replace('\\', "/"))
        .filter(|value| !value.is_empty())
        .filter(|value| seen_backup_exclude_patterns.insert(value.to_ascii_lowercase()))
        .collect();
    config
        .shutdown_notice
        .steps
        .retain(|step| !step.message.trim().is_empty());
    config
        .shutdown_notice
        .steps
        .sort_by(|a, b| b.before_seconds.cmp(&a.before_seconds));
    config.slack.webhook_url = config.slack.webhook_url.trim().to_string();
    config.slack.join_leave_color = if config.slack.join_leave_color.trim().is_empty() {
        "#36a64f".to_string()
    } else {
        config.slack.join_leave_color.trim().to_string()
    };
    config.slack.fatal_error_color = if config.slack.fatal_error_color.trim().is_empty() {
        "#ff0000".to_string()
    } else {
        config.slack.fatal_error_color.trim().to_string()
    };
    config
}

async fn slack_notifications_enabled() -> bool {
    load_or_create_app_settings()
        .await
        .map(|settings| settings.notifications.enable_slack_notification)
        .unwrap_or(true)
}

fn apply_localized_window_menu(app: &AppHandle, language: &str) -> Result<(), String> {
    let is_ja = is_japanese_language(language);

    let app_submenu = Submenu::with_items(
        app,
        if is_ja { "アプリ" } else { "App" },
        true,
        &[
            &PredefinedMenuItem::about(
                app,
                if is_ja {
                    Some("Minecraft Server Managerについて")
                } else {
                    None
                },
                None,
            )
            .map_err(|err| format!("Failed to create About menu item: {err}"))?,
            &PredefinedMenuItem::separator(app)
                .map_err(|err| format!("Failed to create separator menu item: {err}"))?,
            &PredefinedMenuItem::quit(app, if is_ja { Some("終了") } else { None })
                .map_err(|err| format!("Failed to create Quit menu item: {err}"))?,
        ],
    )
    .map_err(|err| format!("Failed to create App submenu: {err}"))?;

    let edit_submenu = Submenu::with_items(
        app,
        if is_ja { "編集" } else { "Edit" },
        true,
        &[
            &PredefinedMenuItem::undo(app, if is_ja { Some("元に戻す") } else { None })
                .map_err(|err| format!("Failed to create Undo menu item: {err}"))?,
            &PredefinedMenuItem::redo(app, if is_ja { Some("やり直す") } else { None })
                .map_err(|err| format!("Failed to create Redo menu item: {err}"))?,
            &PredefinedMenuItem::separator(app)
                .map_err(|err| format!("Failed to create separator menu item: {err}"))?,
            &PredefinedMenuItem::cut(app, if is_ja { Some("切り取り") } else { None })
                .map_err(|err| format!("Failed to create Cut menu item: {err}"))?,
            &PredefinedMenuItem::copy(app, if is_ja { Some("コピー") } else { None })
                .map_err(|err| format!("Failed to create Copy menu item: {err}"))?,
            &PredefinedMenuItem::paste(app, if is_ja { Some("貼り付け") } else { None })
                .map_err(|err| format!("Failed to create Paste menu item: {err}"))?,
            &PredefinedMenuItem::select_all(app, if is_ja { Some("すべて選択") } else { None })
                .map_err(|err| format!("Failed to create Select All menu item: {err}"))?,
        ],
    )
    .map_err(|err| format!("Failed to create Edit submenu: {err}"))?;

    let window_submenu = Submenu::with_items(
        app,
        if is_ja { "ウィンドウ" } else { "Window" },
        true,
        &[
            &PredefinedMenuItem::minimize(app, if is_ja { Some("最小化") } else { None })
                .map_err(|err| format!("Failed to create Minimize menu item: {err}"))?,
            &PredefinedMenuItem::close_window(app, if is_ja { Some("閉じる") } else { None })
                .map_err(|err| format!("Failed to create Close Window menu item: {err}"))?,
        ],
    )
    .map_err(|err| format!("Failed to create Window submenu: {err}"))?;

    let menu = Menu::with_items(app, &[&app_submenu, &edit_submenu, &window_submenu])
        .map_err(|err| format!("Failed to build window menu: {err}"))?;
    app.set_menu(menu)
        .map_err(|err| format!("Failed to set window menu: {err}"))?;
    Ok(())
}

#[tauri::command]
async fn load_app_settings(app: AppHandle) -> Result<AppSettings, String> {
    let settings = load_or_create_app_settings().await?;
    apply_localized_window_menu(&app, &settings.language)?;
    Ok(settings)
}

#[tauri::command]
async fn save_app_settings(app: AppHandle, settings: AppSettings) -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let normalized = normalize_app_settings(settings);
    save_json(&app_settings_path(&root), &normalized).await?;
    apply_localized_window_menu(&app, &normalized.language)?;
    Ok(())
}

#[tauri::command]
async fn load_server_config() -> Result<ServerConfig, String> {
    load_or_create_server_config().await
}

#[tauri::command]
async fn save_server_config(config: ServerConfig) -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let normalized = normalize_server_config(config);
    save_json(&server_config_path(&root), &normalized).await
}

#[tauri::command]
async fn get_server_status(app: AppHandle) -> Result<ServerStatus, String> {
    let current = get_status(&app).await;
    let Some(runtime) = active_runtime(&app).await else {
        return Ok(current);
    };

    if !is_pid_alive(runtime.pid).await {
        return complete_exit(
            &app,
            runtime.id,
            0,
            format!("Server process exited (pid: {})", runtime.pid),
        )
        .await;
    }

    let active_state = matches!(
        current.state,
        ServerState::Starting
            | ServerState::Running
            | ServerState::PreparingStop
            | ServerState::Stopping
            | ServerState::PreparingRestart
    );
    if active_state && current.pid == Some(runtime.pid) {
        return Ok(current);
    }

    let synced = ServerStatus {
        state: ServerState::Running,
        pid: Some(runtime.pid),
        started_at: current.started_at.clone(),
        stopped_at: None,
        exit_code: None,
        message: Some(if runtime.is_recovered() {
            "Recovered existing server process".to_string()
        } else {
            "Server is running".to_string()
        }),
    };
    set_status(&app, synced.clone()).await?;
    Ok(synced)
}

#[tauri::command]
async fn get_players(app: AppHandle) -> Result<Vec<String>, String> {
    let state = app.state::<AppState>();
    let mut players = state
        .players
        .lock()
        .await
        .iter()
        .cloned()
        .collect::<Vec<String>>();
    players.sort();
    Ok(players)
}

#[tauri::command]
async fn start_server(app: AppHandle) -> Result<ServerStatus, String> {
    if active_runtime(&app).await.is_some() {
        return Err("Server process is already running".to_string());
    }

    let config = load_or_create_server_config().await?;
    let root = project_root()?;
    ensure_layout(&root).await?;
    let working_dir = resolve_path(&root, &config.working_directory);
    let jar_path = resolve_path(&root, &config.server_jar_path);
    let forge_args_path = jar_path.parent().map(|parent| {
        if cfg!(target_os = "windows") {
            parent.join("win_args.txt")
        } else {
            parent.join("unix_args.txt")
        }
    });
    let has_forge_args = forge_args_path
        .as_ref()
        .map(|path| path.exists())
        .unwrap_or(false);

    if !jar_path.exists() && !has_forge_args {
        return Err(format!(
            "Server start target does not exist. serverJarPath={:?}",
            jar_path
        ));
    }
    fs::create_dir_all(&working_dir).await.map_err(|err| {
        format!(
            "Failed to create working directory {:?}: {err}",
            working_dir
        )
    })?;

    set_status(
        &app,
        ServerStatus {
            state: ServerState::Starting,
            pid: None,
            started_at: None,
            stopped_at: None,
            exit_code: None,
            message: Some("Starting server process".to_string()),
        },
    )
    .await?;

    let mut command = Command::new(&config.java_path);
    command.args(&config.jvm_args);
    if has_forge_args {
        if let Some(path) = &forge_args_path {
            command.arg(format!("@{}", path.to_string_lossy()));
        }
    } else {
        command.arg("-jar").arg(&jar_path);
    }
    command.args(&config.server_args);
    command
        .current_dir(&working_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().map_err(|err| {
        format!(
            "Failed to spawn java process. Check javaPath/serverJarPath/JVM args in config: {err}"
        )
    })?;
    let pid = child
        .id()
        .ok_or_else(|| "Could not get process ID after spawn".to_string())?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture stdout".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Failed to capture stderr".to_string())?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Failed to capture stdin".to_string())?;

    let state = app.state::<AppState>();
    let process_id = state.next_process_id();
    let runtime = ServerRuntime::managed(process_id, pid, child, stdin);

    {
        let mut runtime_guard = state.runtime.lock().await;
        *runtime_guard = Some(runtime.clone());
    }
    {
        let mut players = state.players.lock().await;
        players.clear();
    }
    {
        let mut tick = state.latest_tick_rate.lock().await;
        *tick = None;
    }

    let status = ServerStatus {
        state: ServerState::Running,
        pid: Some(pid),
        started_at: Some(now_string()),
        stopped_at: None,
        exit_code: None,
        message: Some("Server started".to_string()),
    };
    set_status(&app, status.clone()).await?;
    if let Err(err) = save_runtime_state(&RuntimeState {
        pid,
        started_at: status.started_at.clone(),
    })
    .await
    {
        append_application_log("WARN", &format!("Failed to save runtime state: {err}")).await;
    }
    emit_console_log(
        &app,
        "stdout",
        format!("Server process started (pid: {pid})"),
    )
    .await;

    let world_dir = detect_world_path(&working_dir).await;
    let ram_max_mb = parse_xmx_mb(&config.jvm_args);

    tokio::spawn(read_stream(app.clone(), "stdout", stdout));
    tokio::spawn(read_stream(app.clone(), "stderr", stderr));
    if let Some(child_handle) = runtime.child_handle() {
        tokio::spawn(watch_process(app.clone(), process_id, child_handle));
    }
    tokio::spawn(metrics_loop(
        app.clone(),
        process_id,
        pid,
        world_dir,
        ram_max_mb,
    ));
    tokio::spawn(tick_probe_loop(app.clone(), process_id));
    if config.auto_save.enabled {
        tokio::spawn(autosave_loop(
            app.clone(),
            process_id,
            config.auto_save.interval_minutes,
        ));
    }
    if config.backup.enabled {
        tokio::spawn(autobackup_loop(
            app.clone(),
            process_id,
            config.backup.interval_minutes,
        ));
    }

    Ok(status)
}

#[tauri::command]
async fn send_console_command(app: AppHandle, command: String) -> Result<(), String> {
    send_console_command_internal(&app, &command, true).await
}

#[tauri::command]
async fn stop_server(app: AppHandle) -> Result<ServerStatus, String> {
    enqueue_stop_or_restart(&app, false).await
}

#[tauri::command]
async fn restart_server(app: AppHandle) -> Result<ServerStatus, String> {
    enqueue_stop_or_restart(&app, true).await
}

#[tauri::command]
async fn force_stop_server(app: AppHandle) -> Result<ServerStatus, String> {
    {
        let state = app.state::<AppState>();
        if state.stop_restart_job_running.load(Ordering::SeqCst) {
            return Err(
                "Stop/restart async job is running. Wait for completion before force stop."
                    .to_string(),
            );
        }
    }

    let Some(runtime) = active_runtime(&app).await else {
        return Ok(get_status(&app).await);
    };

    let started_at = get_status(&app).await.started_at;
    set_status(
        &app,
        ServerStatus {
            state: ServerState::Stopping,
            pid: Some(runtime.pid),
            started_at,
            stopped_at: None,
            exit_code: None,
            message: Some("Force stopping server process".to_string()),
        },
    )
    .await?;

    let exit_code = if let Some(child_handle) = runtime.child_handle() {
        {
            let mut child = child_handle.lock().await;
            child
                .kill()
                .await
                .map_err(|err| format!("Failed to kill server process: {err}"))?;
        }
        wait_for_exit(child_handle, Duration::from_secs(5))
            .await?
            .unwrap_or(-1)
    } else {
        signal_pid(runtime.pid, true).await?;
        if wait_for_pid_exit(runtime.pid, Duration::from_secs(5)).await {
            0
        } else {
            -1
        }
    };
    complete_force_stop(
        &app,
        runtime.id,
        exit_code,
        "Server force-stopped".to_string(),
    )
    .await
}

#[tauri::command]
async fn run_backup(app: AppHandle) -> Result<BackupRecord, String> {
    run_backup_internal(&app, "manual").await
}

#[tauri::command]
async fn open_backup_directory() -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let config = load_or_create_server_config().await?;
    let backup_directory = resolve_path(&root, &config.backup.directory);
    fs::create_dir_all(&backup_directory).await.map_err(|err| {
        format!(
            "Failed to create backup directory {:?}: {err}",
            backup_directory
        )
    })?;
    open_path_with_default_app(backup_directory).await
}

#[tauri::command]
async fn get_backup_history() -> Result<Vec<BackupRecord>, String> {
    load_backup_history().await
}

#[tauri::command]
async fn get_latest_metrics(app: AppHandle) -> Result<Option<MetricRecord>, String> {
    if active_runtime(&app).await.is_none() {
        return Ok(None);
    }
    let state = app.state::<AppState>();
    let current = state.latest_metrics.lock().await.clone();
    if current.is_some() {
        return Ok(current);
    }
    let records = read_metric_history().await?;
    Ok(records.into_iter().last())
}

#[tauri::command]
async fn get_metrics_history(from: String, to: String) -> Result<Vec<MetricRecord>, String> {
    let records = read_metric_history().await?;

    let from_date = DateTime::parse_from_rfc3339(&from).ok();
    let to_date = DateTime::parse_from_rfc3339(&to).ok();
    if from_date.is_none() && to_date.is_none() {
        return Ok(records);
    }

    let mut filtered = Vec::new();
    for record in records {
        if let Ok(ts) = DateTime::parse_from_rfc3339(&record.timestamp) {
            let include_from = from_date.map(|v| ts >= v).unwrap_or(true);
            let include_to = to_date.map(|v| ts <= v).unwrap_or(true);
            if include_from && include_to {
                filtered.push(record);
            }
        }
    }
    Ok(filtered)
}

#[tauri::command]
async fn get_command_history() -> Result<Vec<CommandHistoryRecord>, String> {
    load_command_history().await
}

#[tauri::command]
async fn test_slack_notification(app: AppHandle) -> Result<(), String> {
    let config = load_or_create_server_config().await?;
    if !config.slack.enabled || config.slack.webhook_url.trim().is_empty() {
        return Err("Slack is disabled or webhookUrl is empty".to_string());
    }
    send_slack_webhook(
        &app,
        &config.slack.webhook_url,
        &config.slack.join_leave_color,
        format!(
            "[Test] Minecraft Server Manager test message ({})",
            now_string()
        ),
        "slack-test",
    )
    .await
}

#[tauri::command]
async fn open_server_property() -> Result<(), String> {
    let root = project_root()?;
    ensure_layout(&root).await?;
    let config = load_or_create_server_config().await?;
    let working_directory = resolve_path(&root, &config.working_directory);
    fs::create_dir_all(&working_directory)
        .await
        .map_err(|err| {
            format!(
                "Failed to create working directory {:?}: {err}",
                working_directory
            )
        })?;

    let property_path = working_directory.join("server.properties");
    if !property_path.exists() {
        fs::write(&property_path, "# Minecraft server properties\n")
            .await
            .map_err(|err| {
                format!(
                    "Failed to initialize server.properties {:?}: {err}",
                    property_path
                )
            })?;
    }

    open_path_with_default_app(property_path).await
}

#[tauri::command]
fn confirm_app_exit(app: AppHandle) {
    let state = app.state::<AppState>();
    state.app_exit_approved.store(true, Ordering::SeqCst);
    app.exit(0);
}

fn emit_app_exit_requested(app: &AppHandle) {
    let _ = app.emit("app-exit-requested", true);
}

fn main() {
    let app = tauri::Builder::default()
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app_handle = window.app_handle();
                let state = app_handle.state::<AppState>();
                if state.app_exit_approved.load(Ordering::SeqCst) {
                    return;
                }
                api.prevent_close();
                emit_app_exit_requested(app_handle);
            }
        })
        .setup(|app| {
            let app_handle = app.handle().clone();
            let storage_root = resolve_runtime_storage_root(&app_handle)?;
            let _ = APP_STORAGE_ROOT.set(storage_root);
            let console_batch_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                console_log_batch_loop(console_batch_handle).await;
            });
            tauri::async_runtime::spawn(async move {
                if let Err(err) = initialize_persistent_files().await {
                    let _ = app_handle.emit(
                        "notification-sent",
                        NotificationEvent {
                            timestamp: now_string(),
                            kind: "startup".to_string(),
                            success: false,
                            message: err.clone(),
                        },
                    );
                    append_application_log("ERROR", &format!("Initialization failed: {err}")).await;
                } else {
                    match load_or_create_app_settings().await {
                        Ok(settings) => {
                            if let Err(err) =
                                apply_localized_window_menu(&app_handle, &settings.language)
                            {
                                append_application_log(
                                    "WARN",
                                    &format!("Failed to apply localized window menu: {err}"),
                                )
                                .await;
                            }
                        }
                        Err(err) => {
                            append_application_log(
                                "WARN",
                                &format!("Failed to load app settings for menu: {err}"),
                            )
                            .await;
                        }
                    }
                    append_application_log("INFO", "Application initialized").await;
                    if let Err(err) = recover_runtime_on_startup(&app_handle).await {
                        let _ = app_handle.emit(
                            "notification-sent",
                            NotificationEvent {
                                timestamp: now_string(),
                                kind: "startup-recover".to_string(),
                                success: false,
                                message: format!("Failed to recover runtime: {err}"),
                            },
                        );
                        append_application_log("ERROR", &format!("Runtime recovery failed: {err}"))
                            .await;
                    }
                }
            });
            Ok(())
        })
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            load_app_settings,
            save_app_settings,
            load_server_config,
            save_server_config,
            get_server_status,
            get_players,
            start_server,
            stop_server,
            restart_server,
            force_stop_server,
            send_console_command,
            run_backup,
            open_backup_directory,
            get_backup_history,
            get_latest_metrics,
            get_metrics_history,
            get_command_history,
            test_slack_notification,
            open_server_property,
            confirm_app_exit
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            let state = app_handle.state::<AppState>();
            if state.app_exit_approved.load(Ordering::SeqCst) {
                return;
            }
            api.prevent_exit();
            emit_app_exit_requested(app_handle);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(name: &str) -> PathBuf {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time should be after unix epoch")
            .as_nanos();
        std::env::temp_dir().join(format!("msm-{name}-{suffix}"))
    }

    #[test]
    fn slack_webhook_url_accepts_only_slack_https_services_url() {
        assert!(is_valid_slack_webhook_url(
            "https://hooks.slack.com/services/T000/B000/XXX"
        ));
        assert!(!is_valid_slack_webhook_url(
            "http://hooks.slack.com/services/T000/B000/XXX"
        ));
        assert!(!is_valid_slack_webhook_url(
            "https://example.com/services/T000/B000/XXX"
        ));
        assert!(!is_valid_slack_webhook_url("not a url"));
    }

    #[test]
    fn removable_backup_path_allows_only_child_directory() {
        let root = unique_temp_dir("backup-path");
        let backup_base = root.join("backups");
        let backup_child = backup_base.join("20260701-manual");
        let outside = root.join("outside");

        std::fs::create_dir_all(&backup_child).expect("create backup child");
        std::fs::create_dir_all(&outside).expect("create outside directory");

        assert!(removable_backup_path(&backup_child, &backup_base));
        assert!(!removable_backup_path(&backup_base, &backup_base));
        assert!(!removable_backup_path(&outside, &backup_base));

        std::fs::remove_dir_all(root).expect("cleanup temp directory");
    }
}
