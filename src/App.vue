<script setup lang="ts">
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { tauriApi } from "./api/tauriApi";
import type {
  AppSettings,
  BackupRecord,
  ConsoleLogBatchEvent,
  ConsoleLogEvent,
  MetricRecord,
  NotificationEvent,
  PlayerEvent,
  ServerConfig,
  ServerStatus,
  ShutdownNoticeStep
} from "./types/models";
import { createAppExitGuard } from "./utils/appExitGuard";

type TabKey = "main" | "backup" | "settings";
type ToastNotice = NotificationEvent & { id: number };
type ContextMenuAction = "undo" | "redo" | "cut" | "copy" | "paste" | "selectAll";
const contextMenuActions: ContextMenuAction[] = ["undo", "redo", "cut", "copy", "paste", "selectAll"];

function defaultStatus(): ServerStatus {
  return {
    state: "Stopped",
    pid: null,
    startedAt: null,
    stoppedAt: null,
    exitCode: null,
    message: null
  };
}

function defaultAppSettings(): AppSettings {
  return {
    theme: "system",
    language: "ja",
    logDirectory: "./logs",
    metricsRetentionDays: 30,
    ui: {
      autoScrollConsole: true,
      consoleMaxLines: 5000,
      showMetricMiniPanel: true
    },
    notifications: {
      enableDesktopNotification: true,
      enableSlackNotification: true
    }
  };
}

function defaultServerConfig(): ServerConfig {
  return {
    serverName: "Minecraft Server",
    javaPath: "/usr/bin/java",
    serverJarPath: "./server/server.jar",
    workingDirectory: "./server",
    jvmArgs: ["-Xms2G", "-Xmx6G"],
    serverArgs: ["nogui"],
    autoSave: {
      enabled: true,
      intervalMinutes: 10
    },
    backup: {
      enabled: true,
      directory: "./backups",
      intervalMinutes: 60,
      maxGenerations: 72,
      runSaveBeforeBackup: true,
      excludePatterns: []
    },
    shutdownNotice: {
      enabled: true,
      steps: [
        { beforeSeconds: 300, message: "サーバーは5分後に停止します。" },
        { beforeSeconds: 60, message: "サーバーは1分後に停止します。" },
        { beforeSeconds: 10, message: "サーバーは10秒後に停止します。" }
      ]
    },
    slack: {
      enabled: false,
      webhookUrl: "",
      notifyJoinLeave: true,
      notifyFatalError: true,
      joinLeaveColor: "#36a64f",
      fatalErrorColor: "#ff0000"
    }
  };
}

const activeTab = ref<TabKey>("main");
const status = ref<ServerStatus>(defaultStatus());
const appSettings = ref<AppSettings>(defaultAppSettings());
const serverConfig = ref<ServerConfig>(defaultServerConfig());
const logs = ref<ConsoleLogEvent[]>([]);
const players = ref<string[]>([]);
const notifications = ref<ToastNotice[]>([]);
const backups = ref<BackupRecord[]>([]);
const latestMetric = ref<MetricRecord | null>(null);
const metricsHistory = ref<MetricRecord[]>([]);
const command = ref("");
const logFilter = ref("");
const backupBusy = ref(false);
const settingsBusy = ref(false);
const utilityBusy = ref(false);
const jvmArgsInput = ref("");
const serverArgsInput = ref("");
const shutdownStepsInput = ref("");
const backupExcludePatternsInput = ref("");
const logPanel = ref<HTMLElement | null>(null);
const contextMenu = ref<{ visible: boolean; x: number; y: number }>({
  visible: false,
  x: 0,
  y: 0
});
const exitDialogVisible = ref(false);
const contextMenuTarget = ref<HTMLElement | null>(null);
const contextMenuElement = ref<HTMLElement | null>(null);
const unlisteners: UnlistenFn[] = [];
let notificationSeq = 0;
const notificationTimers = new Map<number, ReturnType<typeof setTimeout>>();
let systemThemeMedia: MediaQueryList | null = null;
let exitDialogResolver: ((confirmed: boolean) => void) | null = null;

function isServerActive(state: ServerStatus["state"]): boolean {
  return (
    state === "Running" ||
    state === "Starting" ||
    state === "Stopping" ||
    state === "PreparingStop" ||
    state === "PreparingRestart"
  );
}

const isRunning = computed(() => {
  return isServerActive(status.value.state);
});

const filteredLogs = computed(() => {
  const keyword = logFilter.value.trim().toLowerCase();
  if (!keyword) {
    return logs.value;
  }
  return logs.value.filter((entry) => entry.line.toLowerCase().includes(keyword));
});

const ramChartPoints = computed(() => {
  const samples = metricsHistory.value.slice(-48);
  if (samples.length === 0) {
    return "";
  }
  const width = 560;
  const height = 120;
  const pad = 8;
  const maxRam = Math.max(
    1,
    ...samples.map((item) => Math.max(item.ramMb ?? 0, item.ramMaxMb ?? 0))
  );
  return samples
    .map((sample, index) => {
      const ratio = samples.length <= 1 ? 0 : index / (samples.length - 1);
      const x = pad + ratio * (width - pad * 2);
      const used = Math.max(0, Math.min(sample.ramMb ?? 0, maxRam));
      const y = height - pad - (used / maxRam) * (height - pad * 2);
      return `${x.toFixed(2)},${y.toFixed(2)}`;
    })
    .join(" ");
});

const tickChartPoints = computed(() => {
  const samples = metricsHistory.value.slice(-48);
  if (samples.length === 0) {
    return "";
  }
  const width = 560;
  const height = 120;
  const pad = 8;
  const maxTick = Math.max(1, ...samples.map((item) => Math.max(0, item.tickRate ?? 0)));
  return samples
    .map((sample, index) => {
      const ratio = samples.length <= 1 ? 0 : index / (samples.length - 1);
      const x = pad + ratio * (width - pad * 2);
      const used = Math.max(0, Math.min(sample.tickRate ?? 0, maxTick));
      const y = height - pad - (used / maxTick) * (height - pad * 2);
      return `${x.toFixed(2)},${y.toFixed(2)}`;
    })
    .join(" ");
});

const ramUsageLabel = computed(() => {
  const latest = latestMetric.value;
  if (!latest || latest.ramMaxMb <= 0) {
    return "-";
  }
  const percent = Math.max(0, Math.min(100, (latest.ramMb / latest.ramMaxMb) * 100));
  return `${percent.toFixed(1)}% (${latest.ramMb} / ${latest.ramMaxMb} MB)`;
});
const isEnglish = computed(() => appSettings.value.language === "en");
const playerCountLabel = computed(() => {
  const count = players.value.length;
  if (isEnglish.value) {
    return `${count} ${count === 1 ? "player" : "players"}`;
  }
  return `${count}人`;
});

function t(ja: string, en: string): string {
  return isEnglish.value ? en : ja;
}

function formatDate(value: string | null): string {
  if (!value) {
    return "-";
  }
  const parsed = new Date(value);
  const locale = appSettings.value.language === "en" ? "en-US" : "ja-JP";
  return Number.isNaN(parsed.getTime()) ? value : parsed.toLocaleString(locale);
}

function contextMenuLabel(action: ContextMenuAction): string {
  switch (action) {
    case "undo":
      return t("元に戻す", "Undo");
    case "redo":
      return t("やり直す", "Redo");
    case "cut":
      return t("切り取り", "Cut");
    case "copy":
      return t("コピー", "Copy");
    case "paste":
      return t("貼り付け", "Paste");
    case "selectAll":
      return t("すべて選択", "Select All");
  }
}

function isTextInputElement(target: HTMLElement | null): target is HTMLInputElement | HTMLTextAreaElement {
  if (!target) {
    return false;
  }
  if (target instanceof HTMLTextAreaElement) {
    return true;
  }
  if (target instanceof HTMLInputElement) {
    const type = target.type.toLowerCase();
    return (
      type === "text" ||
      type === "search" ||
      type === "url" ||
      type === "tel" ||
      type === "password" ||
      type === "email" ||
      type === "number"
    );
  }
  return false;
}

function resolveContextTarget(start: EventTarget | null): HTMLElement | null {
  const element = start instanceof HTMLElement ? start : null;
  if (!element) {
    return null;
  }
  return element.closest(
    "input, textarea, .log-panel, .player-list-scroller, .table-wrap, .panel, code, p, li"
  ) as HTMLElement | null;
}

function isContextActionDisabled(action: ContextMenuAction): boolean {
  const target = contextMenuTarget.value;
  const editable = isTextInputElement(target);
  if (action === "undo" || action === "redo" || action === "cut" || action === "paste") {
    return !editable;
  }
  return false;
}

function closeContextMenu(): void {
  contextMenu.value.visible = false;
}

function handleContextMenu(event: MouseEvent): void {
  const target = resolveContextTarget(event.target);
  if (!target) {
    closeContextMenu();
    return;
  }
  event.preventDefault();
  contextMenuTarget.value = target;
  const margin = 12;
  const fallbackWidth = 210;
  const fallbackHeight = 260;
  const measuredWidth = contextMenuElement.value?.offsetWidth ?? fallbackWidth;
  const measuredHeight = contextMenuElement.value?.offsetHeight ?? fallbackHeight;
  const maxX = Math.max(margin, window.innerWidth - measuredWidth - margin);
  const maxY = Math.max(margin, window.innerHeight - measuredHeight - margin);
  contextMenu.value.x = Math.max(margin, Math.min(event.clientX, maxX));
  contextMenu.value.y = Math.max(margin, Math.min(event.clientY, maxY));
  contextMenu.value.visible = true;
}

function handleGlobalPointerDown(event: PointerEvent): void {
  if (!contextMenu.value.visible) {
    return;
  }
  if (contextMenuElement.value?.contains(event.target as Node)) {
    return;
  }
  closeContextMenu();
}

function selectAllInTarget(target: HTMLElement | null): void {
  if (!target) {
    return;
  }
  if (isTextInputElement(target)) {
    target.focus();
    target.select();
    return;
  }
  const selection = window.getSelection();
  if (!selection) {
    return;
  }
  const range = document.createRange();
  range.selectNodeContents(target);
  selection.removeAllRanges();
  selection.addRange(range);
}

async function executeContextMenuAction(action: ContextMenuAction): Promise<void> {
  if (isContextActionDisabled(action)) {
    return;
  }
  const target = contextMenuTarget.value;
  if (isTextInputElement(target)) {
    target.focus();
  }
  try {
    switch (action) {
      case "undo":
      case "redo":
      case "cut":
      case "copy":
        document.execCommand(action);
        break;
      case "paste": {
        if (!isTextInputElement(target)) {
          break;
        }
        const text = await navigator.clipboard.readText();
        const start = target.selectionStart ?? target.value.length;
        const end = target.selectionEnd ?? target.value.length;
        target.setRangeText(text, start, end, "end");
        target.dispatchEvent(new Event("input", { bubbles: true }));
        break;
      }
      case "selectAll":
        selectAllInTarget(target);
        break;
      default:
        break;
    }
  } catch {
    if (action === "paste") {
      document.execCommand("paste");
    }
  } finally {
    closeContextMenu();
  }
}

function handleGlobalKeyDown(event: KeyboardEvent): void {
  if (event.key === "Escape" && exitDialogVisible.value) {
    resolveAppExitConfirmation(false);
    return;
  }
  if (event.key === "Escape") {
    closeContextMenu();
  }
}

function pushNotification(kind: string, success: boolean, message: string): void {
  const id = ++notificationSeq;
  notifications.value.unshift({
    id,
    timestamp: new Date().toISOString(),
    kind,
    success,
    message
  });
  if (notifications.value.length > 6) {
    const removed = notifications.value.splice(6);
    for (const notice of removed) {
      const timer = notificationTimers.get(notice.id);
      if (timer) {
        clearTimeout(timer);
      }
      notificationTimers.delete(notice.id);
    }
  }
  const timer = setTimeout(() => {
    dismissNotification(id);
  }, 5500);
  notificationTimers.set(id, timer);
}

function dismissNotification(id: number): void {
  const timer = notificationTimers.get(id);
  if (timer) {
    clearTimeout(timer);
  }
  notificationTimers.delete(id);
  const index = notifications.value.findIndex((notice) => notice.id === id);
  if (index >= 0) {
    notifications.value.splice(index, 1);
  }
}

function showIncomingNotification(notice: NotificationEvent): void {
  pushNotification(notice.kind, notice.success, notice.message);
}

function appendLogs(entries: ConsoleLogEvent[]): void {
  if (entries.length === 0) {
    return;
  }
  logs.value.push(...entries);
  const maxLines = Math.min(20000, Math.max(100, appSettings.value.ui.consoleMaxLines));
  if (logs.value.length > maxLines) {
    logs.value.splice(0, logs.value.length - maxLines);
  }
  if (!appSettings.value.ui.autoScrollConsole) {
    return;
  }
  void nextTick(() => {
    scrollConsoleToBottom();
  });
}

function pushLog(entry: ConsoleLogEvent): void {
  appendLogs([entry]);
}

function scrollConsoleToBottom(): void {
  if (!logPanel.value) {
    return;
  }
  logPanel.value.scrollTop = logPanel.value.scrollHeight;
}

function pushError(error: unknown): void {
  const message = String(error);
  pushNotification("error", false, message);
  pushLog({
    timestamp: new Date().toISOString(),
    stream: "stderr",
    line: message
  });
}

function clearMetricsDisplay(): void {
  latestMetric.value = null;
  metricsHistory.value = [];
}

function requestAppExitConfirmation(): Promise<boolean> {
  if (exitDialogResolver) {
    return Promise.resolve(false);
  }
  exitDialogVisible.value = true;
  closeContextMenu();
  return new Promise((resolve) => {
    exitDialogResolver = resolve;
  });
}

function resolveAppExitConfirmation(confirmed: boolean): void {
  exitDialogVisible.value = false;
  const resolve = exitDialogResolver;
  exitDialogResolver = null;
  resolve?.(confirmed);
}

const appExitGuard = createAppExitGuard({
  confirm: () => requestAppExitConfirmation(),
  performExit: () => tauriApi.confirmAppExit(),
  onError: (error) => {
    pushError(error);
  }
});

function formatAverageTickMs(value: number | null | undefined): string {
  if (value == null || Number.isNaN(value) || value <= 0) {
    return "-";
  }
  return `${value.toFixed(3)} ms`;
}

function resolveTheme(theme: string): "light" | "dark" {
  if (theme === "light" || theme === "dark") {
    return theme;
  }
  if (typeof window !== "undefined" && window.matchMedia("(prefers-color-scheme: dark)").matches) {
    return "dark";
  }
  return "light";
}

function applyUiPreferences(): void {
  if (typeof document === "undefined") {
    return;
  }
  document.documentElement.setAttribute("data-theme", resolveTheme(appSettings.value.theme));
  document.documentElement.lang = appSettings.value.language === "en" ? "en" : "ja";
}

function onSystemThemeChanged(): void {
  if (appSettings.value.theme === "system") {
    applyUiPreferences();
  }
}

function syncConfigInputFromObject(): void {
  jvmArgsInput.value = serverConfig.value.jvmArgs.join(" ");
  serverArgsInput.value = serverConfig.value.serverArgs.join(" ");
  shutdownStepsInput.value = JSON.stringify(serverConfig.value.shutdownNotice.steps, null, 2);
  backupExcludePatternsInput.value = serverConfig.value.backup.excludePatterns.join("\n");
}

function parseShutdownSteps(): ShutdownNoticeStep[] {
  const parsed = JSON.parse(shutdownStepsInput.value) as unknown;
  if (!Array.isArray(parsed)) {
    throw new Error(
      t(
        "停止通知ステップは配列(JSON)で入力してください。",
        "Shutdown notice steps must be provided as a JSON array."
      )
    );
  }
  const steps: ShutdownNoticeStep[] = [];
  for (const item of parsed) {
    if (
      typeof item !== "object" ||
      item === null ||
      typeof (item as { beforeSeconds?: unknown }).beforeSeconds !== "number" ||
      typeof (item as { message?: unknown }).message !== "string"
    ) {
      throw new Error(
        t("停止通知ステップの形式が不正です。", "Invalid shutdown notice step format.")
      );
    }
    steps.push({
      beforeSeconds: Math.max(0, Math.floor((item as { beforeSeconds: number }).beforeSeconds)),
      message: (item as { message: string }).message
    });
  }
  return steps;
}

function parseBackupExcludePatterns(): string[] {
  return backupExcludePatternsInput.value
    .split(/\r?\n/)
    .map((line) => line.trim().replace(/\\/g, "/"))
    .filter((line) => line.length > 0 && !line.startsWith("#"));
}

async function loadInitialData(): Promise<void> {
  const [loadedAppSettings, loadedServerConfig, loadedStatus] = await Promise.all([
    tauriApi.loadAppSettings(),
    tauriApi.loadServerConfig(),
    tauriApi.getServerStatus()
  ]);
  appSettings.value = loadedAppSettings;
  serverConfig.value = loadedServerConfig;
  status.value = loadedStatus;
  syncConfigInputFromObject();

  const [loadedPlayers, loadedBackups, loadedLatestMetric] = await Promise.all([
    tauriApi.getPlayers(),
    tauriApi.getBackupHistory(),
    tauriApi.getLatestMetrics()
  ]);
  players.value = loadedPlayers;
  backups.value = loadedBackups;
  latestMetric.value = loadedLatestMetric;

  const to = new Date().toISOString();
  const from = new Date(Date.now() - 1000 * 60 * 60 * 24).toISOString();
  metricsHistory.value = await tauriApi.getMetricsHistory(from, to);
  if (!isServerActive(loadedStatus.state)) {
    clearMetricsDisplay();
  }
}

async function startServer(): Promise<void> {
  try {
    status.value = {
      ...status.value,
      state: "Starting",
      message: t("サーバー起動を開始しています。", "Starting server process.")
    };
    status.value = await tauriApi.startServer();
  } catch (error) {
    pushError(error);
  }
}

async function stopServer(): Promise<void> {
  try {
    status.value = {
      ...status.value,
      state:
        serverConfig.value.shutdownNotice.enabled && serverConfig.value.shutdownNotice.steps.length > 0
          ? "PreparingStop"
          : "Stopping",
      message:
        serverConfig.value.shutdownNotice.enabled && serverConfig.value.shutdownNotice.steps.length > 0
          ? t("停止前通知を送信しています。", "Sending pre-shutdown notices.")
          : t("サーバー停止を開始しています。", "Stopping server process.")
    };
    status.value = await tauriApi.stopServer();
  } catch (error) {
    pushError(error);
  }
}

async function restartServer(): Promise<void> {
  try {
    status.value = {
      ...status.value,
      state:
        serverConfig.value.shutdownNotice.enabled && serverConfig.value.shutdownNotice.steps.length > 0
          ? "PreparingRestart"
          : "Stopping",
      message:
        serverConfig.value.shutdownNotice.enabled && serverConfig.value.shutdownNotice.steps.length > 0
          ? t("再起動前通知を送信しています。", "Sending pre-restart notices.")
          : t("サーバー再起動を開始しています。", "Restarting server process.")
    };
    status.value = await tauriApi.restartServer();
  } catch (error) {
    pushError(error);
  }
}

async function forceStopServer(): Promise<void> {
  try {
    status.value = await tauriApi.forceStopServer();
  } catch (error) {
    pushError(error);
  }
}

async function sendCommand(): Promise<void> {
  const value = command.value.trim();
  if (!value) {
    return;
  }
  const raw = command.value;
  command.value = "";
  try {
    await tauriApi.sendConsoleCommand(raw);
  } catch (error) {
    pushError(error);
  }
}

async function sendSaveAll(): Promise<void> {
  if (!isRunning.value) {
    return;
  }
  try {
    await tauriApi.sendConsoleCommand("save-all");
    pushNotification("command", true, t("save-all を送信しました。", "Sent save-all."));
  } catch (error) {
    pushError(error);
  }
}

async function runBackup(): Promise<void> {
  if (backupBusy.value) {
    return;
  }
  backupBusy.value = true;
  try {
    await tauriApi.runBackup();
    pushNotification("backup", true, t("手動バックアップが完了しました。", "Manual backup completed."));
  } catch (error) {
    pushError(error);
  } finally {
    backupBusy.value = false;
  }
}

async function saveAppSettings(): Promise<void> {
  if (settingsBusy.value) {
    return;
  }
  settingsBusy.value = true;
  try {
    await tauriApi.saveAppSettings(appSettings.value);
    pushNotification("settings", true, t("アプリ設定を保存しました。", "App settings saved."));
  } catch (error) {
    pushError(error);
  } finally {
    settingsBusy.value = false;
  }
}

async function saveServerConfig(): Promise<void> {
  if (settingsBusy.value) {
    return;
  }
  settingsBusy.value = true;
  try {
    const parsedSteps = parseShutdownSteps();
    const parsedExcludePatterns = parseBackupExcludePatterns();
    serverConfig.value.jvmArgs = jvmArgsInput.value
      .split(/\s+/)
      .map((item) => item.trim())
      .filter(Boolean);
    serverConfig.value.serverArgs = serverArgsInput.value
      .split(/\s+/)
      .map((item) => item.trim())
      .filter(Boolean);
    serverConfig.value.shutdownNotice.steps = parsedSteps;
    serverConfig.value.backup.excludePatterns = parsedExcludePatterns;
    await tauriApi.saveServerConfig(serverConfig.value);
    pushNotification("settings", true, t("サーバー設定を保存しました。", "Server settings saved."));
  } catch (error) {
    pushError(error);
  } finally {
    settingsBusy.value = false;
  }
}

async function testSlack(): Promise<void> {
  try {
    await tauriApi.testSlackNotification();
  } catch (error) {
    pushError(error);
  }
}

async function openBackupDirectory(): Promise<void> {
  if (utilityBusy.value) {
    return;
  }
  utilityBusy.value = true;
  try {
    await tauriApi.openBackupDirectory();
    pushNotification(
      "backup",
      true,
      t("バックアップ保存先を開きました。", "Backup destination opened.")
    );
  } catch (error) {
    pushError(error);
  } finally {
    utilityBusy.value = false;
  }
}

async function openServerProperty(): Promise<void> {
  if (utilityBusy.value) {
    return;
  }
  utilityBusy.value = true;
  try {
    await tauriApi.openServerProperty();
    pushNotification("settings", true, t("server.properties を開きました。", "Opened server.properties."));
  } catch (error) {
    pushError(error);
  } finally {
    utilityBusy.value = false;
  }
}

async function registerEventListeners(): Promise<void> {
  unlisteners.push(
    await getCurrentWindow().onCloseRequested(async (event) => {
      if (appExitGuard.isExitAllowed()) {
        return;
      }
      event.preventDefault();
      await appExitGuard.requestExit();
    })
  );
  unlisteners.push(
    await listen<boolean>("app-exit-requested", async () => {
      await appExitGuard.requestExit();
    })
  );
  unlisteners.push(
    await listen<ServerStatus>("server-status-changed", (event) => {
      status.value = event.payload;
      if (
        event.payload.state === "Stopped" ||
        event.payload.state === "Error" ||
        event.payload.state === "Starting"
      ) {
        players.value = [];
        clearMetricsDisplay();
        if (event.payload.state === "Stopped" || event.payload.state === "Error") {
          appExitGuard.reset();
        }
      }
    })
  );
  unlisteners.push(
    await listen<ConsoleLogBatchEvent>("console-log-batch-added", (event) => {
      appendLogs(event.payload.entries);
    })
  );
  unlisteners.push(
    await listen<ConsoleLogEvent>("console-log-added", (event) => {
      appendLogs([event.payload]);
    })
  );
  unlisteners.push(
    await listen<MetricRecord>("metrics-updated", (event) => {
      if (!isRunning.value) {
        return;
      }
      latestMetric.value = event.payload;
      metricsHistory.value.push(event.payload);
      if (metricsHistory.value.length > 500) {
        metricsHistory.value.splice(0, metricsHistory.value.length - 500);
      }
    })
  );
  unlisteners.push(
    await listen<BackupRecord>("backup-status-changed", (event) => {
      backups.value.unshift(event.payload);
      if (backups.value.length > 200) {
        backups.value.length = 200;
      }
    })
  );
  unlisteners.push(
    await listen<PlayerEvent>("player-joined", (event) => {
      if (!isRunning.value) {
        return;
      }
      players.value = event.payload.players;
    })
  );
  unlisteners.push(
    await listen<PlayerEvent>("player-left", (event) => {
      if (!isRunning.value) {
        return;
      }
      players.value = event.payload.players;
    })
  );
  unlisteners.push(
    await listen<PlayerEvent>("players-updated", (event) => {
      if (!isRunning.value) {
        return;
      }
      players.value = event.payload.players;
    })
  );
  unlisteners.push(
    await listen<NotificationEvent>("notification-sent", (event) => {
      showIncomingNotification(event.payload);
    })
  );
}

onMounted(async () => {
  try {
    await registerEventListeners();
    await loadInitialData();
    status.value = await tauriApi.getServerStatus();
    applyUiPreferences();
  } catch (error) {
    pushError(error);
  }

  if (typeof window !== "undefined") {
    systemThemeMedia = window.matchMedia("(prefers-color-scheme: dark)");
    systemThemeMedia.addEventListener("change", onSystemThemeChanged);
    window.addEventListener("contextmenu", handleContextMenu);
    window.addEventListener("pointerdown", handleGlobalPointerDown);
    window.addEventListener("keydown", handleGlobalKeyDown);
    window.addEventListener("scroll", closeContextMenu, true);
    window.addEventListener("resize", closeContextMenu);
  }
});

onBeforeUnmount(() => {
  if (exitDialogResolver) {
    resolveAppExitConfirmation(false);
  }
  if (systemThemeMedia) {
    systemThemeMedia.removeEventListener("change", onSystemThemeChanged);
    systemThemeMedia = null;
  }
  if (typeof window !== "undefined") {
    window.removeEventListener("contextmenu", handleContextMenu);
    window.removeEventListener("pointerdown", handleGlobalPointerDown);
    window.removeEventListener("keydown", handleGlobalKeyDown);
    window.removeEventListener("scroll", closeContextMenu, true);
    window.removeEventListener("resize", closeContextMenu);
  }
  for (const timer of notificationTimers.values()) {
    clearTimeout(timer);
  }
  notificationTimers.clear();
  for (const unlisten of unlisteners) {
    unlisten();
  }
});

watch(
  () => appSettings.value.theme,
  () => {
    applyUiPreferences();
  }
);

watch(
  () => appSettings.value.language,
  () => {
    applyUiPreferences();
  }
);

watch(
  () => activeTab.value,
  (tab) => {
    if (tab !== "main") {
      return;
    }
    void nextTick(() => {
      scrollConsoleToBottom();
    });
  }
);
</script>

<template>
  <main class="app-shell">
    <header class="hero">
      <nav class="tabs">
        <button class="tab" :data-active="activeTab === 'main'" @click="activeTab = 'main'">
          {{ t("メイン", "Main") }}
        </button>
        <button class="tab" :data-active="activeTab === 'backup'" @click="activeTab = 'backup'">
          {{ t("バックアップ", "Backup") }}
        </button>
        <button
          class="tab"
          :data-active="activeTab === 'settings'"
          @click="activeTab = 'settings'"
        >
          {{ t("設定", "Settings") }}
        </button>
      </nav>
      <p class="eyebrow hero-brand">MINECRAFT SERVER MANAGER</p>
    </header>

    <TransitionGroup name="toast" tag="section" class="toast-stack">
      <article class="toast" v-for="notice in notifications" :key="notice.id">
        <p class="toast-title">[{{ notice.kind }}]</p>
        <p class="toast-message">{{ notice.message }}</p>
        <div class="row between">
          <small>{{ formatDate(notice.timestamp) }}</small>
          <button class="toast-confirm" @click="dismissNotification(notice.id)">
            {{ t("確認", "Acknowledge") }}
          </button>
        </div>
      </article>
    </TransitionGroup>

    <section v-if="activeTab === 'main'" class="panel-grid main-grid">
      <fieldset class="panel control-panel framed-panel">
        <legend>{{ t("サーバー制御", "Server Control") }}</legend>
        <div class="control-layout">
          <div class="status-grid">
            <div class="status-card">
              <span class="status-card-label">{{ t("状態", "State") }}</span>
              <strong>{{ status.state }}</strong>
            </div>
            <div class="status-card">
              <span class="status-card-label">PID</span>
              <strong>{{ status.pid ?? "-" }}</strong>
            </div>
            <div class="status-card time-card">
              <span class="status-card-label">{{ t("開始時刻", "Started At") }}</span>
              <strong>{{ formatDate(status.startedAt) }}</strong>
            </div>
            <div class="status-card time-card">
              <span class="status-card-label">{{ t("停止時刻", "Stopped At") }}</span>
              <strong>{{ formatDate(status.stoppedAt) }}</strong>
            </div>
          </div>
          <div class="row control-actions">
            <button :disabled="isRunning" @click="startServer">{{ t("起動", "Start") }}</button>
            <button :disabled="!isRunning" @click="stopServer">{{ t("停止", "Stop") }}</button>
            <button :disabled="!isRunning" @click="restartServer">
              {{ t("再起動", "Restart") }}
            </button>
            <button :disabled="!isRunning" @click="sendSaveAll">save-all</button>
            <button class="danger" :disabled="!isRunning" @click="forceStopServer">
              {{ t("強制停止", "Force Stop") }}
            </button>
          </div>
        </div>
      </fieldset>

      <fieldset class="panel metrics-panel framed-panel">
        <legend>{{ t("メトリクス", "Metrics") }}</legend>
        <div class="metrics-grid">
          <fieldset class="status-card metric-card">
            <legend>Ave. tick</legend>
            <strong>{{ formatAverageTickMs(latestMetric?.tickRate) }}</strong>
            <svg
              class="chart metric-usage-chart"
              viewBox="0 0 560 120"
              preserveAspectRatio="none"
              role="img"
              aria-label="Average tick chart"
            >
              <polyline v-if="tickChartPoints" :points="tickChartPoints" />
            </svg>
          </fieldset>
          <fieldset class="status-card metric-card ram-metric-card">
            <legend>RAM</legend>
            <strong>{{ ramUsageLabel }}</strong>
            <svg
              class="chart metric-usage-chart"
              viewBox="0 0 560 120"
              preserveAspectRatio="none"
              role="img"
              aria-label="RAM usage chart"
            >
              <polyline v-if="ramChartPoints" :points="ramChartPoints" />
            </svg>
          </fieldset>
        </div>
      </fieldset>

      <fieldset class="panel player-panel framed-panel">
        <legend>{{ t("プレイヤーリスト", "Player List") }} ({{ playerCountLabel }})</legend>
        <div class="player-list-scroller">
          <p v-if="players.length === 0">{{ t("接続中プレイヤーなし", "No online players") }}</p>
          <ul v-else class="plain-list">
            <li v-for="player in players" :key="player">{{ player }}</li>
          </ul>
        </div>
      </fieldset>

      <fieldset class="panel span-all framed-panel console-panel">
        <legend>{{ t("コンソールログ", "Console Log") }}</legend>
        <label class="switch-row framed-switch-row">
          <span>{{ t("自動スクロール", "Auto Scroll") }}</span>
          <span class="switch">
            <input type="checkbox" v-model="appSettings.ui.autoScrollConsole" />
            <span class="slider"></span>
          </span>
        </label>
        <div class="row">
          <input v-model="logFilter" :placeholder="t('ログ内検索', 'Search logs')" />
        </div>
        <div class="console-shell">
          <div ref="logPanel" class="log-panel">
            <p
              v-for="(entry, index) in filteredLogs"
              :key="`${entry.timestamp}-${index}`"
              class="log-line"
              :class="entry.stream === 'stderr' ? 'stderr' : 'stdout'"
            >
              [{{ formatDate(entry.timestamp) }}] [{{ entry.stream }}] {{ entry.line }}
            </p>
          </div>
          <div class="console-command-row">
            <input
              v-model="command"
              :disabled="!isRunning"
              :placeholder="t('例: list', 'Example: list')"
              @keydown.enter="sendCommand"
            />
            <button :disabled="!isRunning" @click="sendCommand">{{ t("送信", "Send") }}</button>
          </div>
        </div>
      </fieldset>
    </section>

    <section v-if="activeTab === 'backup'" class="panel-grid">
      <fieldset class="panel span-all framed-panel backup-actions-panel">
        <legend class="legend-with-action">
          <span>{{ t("バックアップ操作", "Backup Actions") }}</span>
          <button
            type="button"
            class="legend-action-button"
            :disabled="utilityBusy"
            @click="openBackupDirectory"
          >
            {{ t("保存先を開く", "Open Destination") }}
          </button>
        </legend>
        <p>{{ t("保存先", "Destination") }}: <code>{{ serverConfig.backup.directory }}</code></p>
        <p>{{ t("世代数", "Generations") }}: {{ serverConfig.backup.maxGenerations }}</p>
        <button class="full-width-button" :disabled="backupBusy" @click="runBackup">
          {{ t("手動バックアップ実行", "Run Manual Backup") }}
        </button>
      </fieldset>

      <fieldset class="panel span-all framed-panel">
        <legend>{{ t("バックアップ履歴", "Backup History") }}</legend>
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th>{{ t("時刻", "Time") }}</th>
                <th>{{ t("理由", "Reason") }}</th>
                <th>{{ t("サイズ", "Size") }}</th>
                <th>{{ t("結果", "Result") }}</th>
                <th>{{ t("パス", "Path") }}</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="item in backups" :key="item.id">
                <td>{{ formatDate(item.timestamp) }}</td>
                <td>{{ item.reason }}</td>
                <td>{{ item.sizeMb }} MB</td>
                <td>{{ item.success ? t("成功", "Success") : t("失敗", "Failed") }}</td>
                <td class="path">{{ item.path || item.message }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </fieldset>
    </section>

    <section v-if="activeTab === 'settings'" class="panel-grid settings-grid">
      <fieldset class="panel app-settings-panel framed-panel">
        <legend>{{ t("アプリ設定", "App Settings") }}</legend>
        <label>
          {{ t("言語", "Language") }}
          <select v-model="appSettings.language">
            <option value="ja">{{ t("日本語", "Japanese") }}</option>
            <option value="en">English</option>
          </select>
        </label>
        <label>
          {{ t("テーマ", "Theme") }}
          <select v-model="appSettings.theme">
            <option value="system">{{ t("システム", "System") }}</option>
            <option value="light">{{ t("ライト", "Light") }}</option>
            <option value="dark">{{ t("ダーク", "Dark") }}</option>
          </select>
        </label>
        <label>
          {{ t("メトリクス保持日数", "Metric Retention Days") }}
          <input type="number" min="1" v-model.number="appSettings.metricsRetentionDays" />
        </label>
        <label>
          {{ t("コンソール最大行", "Console Max Lines") }}
          <input type="number" min="100" v-model.number="appSettings.ui.consoleMaxLines" />
        </label>
        <label class="switch-row">
          <span>{{ t("Slack通知有効", "Enable Slack Notifications") }}</span>
          <span class="switch">
            <input type="checkbox" v-model="appSettings.notifications.enableSlackNotification" />
            <span class="slider"></span>
          </span>
        </label>
        <button :disabled="settingsBusy" @click="saveAppSettings">
          {{ t("アプリ設定を保存", "Save App Settings") }}
        </button>
      </fieldset>

      <fieldset class="panel server-settings-panel framed-panel">
        <legend class="legend-with-action">
          <span>{{ t("サーバー設定", "Server Settings") }}</span>
          <button
            type="button"
            class="legend-action-button"
            :disabled="utilityBusy"
            @click="openServerProperty"
          >
            {{ t("server.properties を開く", "Open server.properties") }}
          </button>
        </legend>
        <label>
          {{ t("サーバー名", "Server Name") }}
          <input v-model="serverConfig.serverName" />
        </label>
        <label>
          {{ t("Javaパス", "Java Path") }}
          <input v-model="serverConfig.javaPath" />
        </label>
        <label>
          server.jar
          <input v-model="serverConfig.serverJarPath" />
        </label>
        <label>
          {{ t("作業ディレクトリ", "Working Directory") }}
          <input v-model="serverConfig.workingDirectory" />
        </label>
        <label>
          {{ t("JVM引数（スペース区切り）", "JVM Args (space-separated)") }}
          <input v-model="jvmArgsInput" />
        </label>
        <label>
          {{ t("Server引数（スペース区切り）", "Server Args (space-separated)") }}
          <input v-model="serverArgsInput" />
        </label>
        <label class="switch-row">
          <span>{{ t("自動セーブ有効", "Enable Auto Save") }}</span>
          <span class="switch">
            <input type="checkbox" v-model="serverConfig.autoSave.enabled" />
            <span class="slider"></span>
          </span>
        </label>
        <label>
          {{ t("自動セーブ間隔(分)", "Auto Save Interval (min)") }}
          <input type="number" min="1" v-model.number="serverConfig.autoSave.intervalMinutes" />
        </label>
        <button class="full-width-button" :disabled="settingsBusy" @click="saveServerConfig">
          {{ t("サーバー設定を保存", "Save Server Settings") }}
        </button>
      </fieldset>

      <fieldset class="panel span-all framed-panel notification-settings-panel">
        <legend>{{ t("通知・バックアップ設定", "Notification and Backup Settings") }}</legend>
        <label class="switch-row">
          <span>{{ t("自動バックアップ有効", "Enable Auto Backup") }}</span>
          <span class="switch">
            <input type="checkbox" v-model="serverConfig.backup.enabled" />
            <span class="slider"></span>
          </span>
        </label>
        <label>
          {{ t("バックアップ先", "Backup Destination") }}
          <input v-model="serverConfig.backup.directory" />
        </label>
        <label>
          {{ t("バックアップ間隔(分)", "Backup Interval (min)") }}
          <input type="number" min="1" v-model.number="serverConfig.backup.intervalMinutes" />
        </label>
        <label>
          {{ t("世代数", "Generations") }}
          <input type="number" min="1" v-model.number="serverConfig.backup.maxGenerations" />
        </label>
        <label>
          {{ t("バックアップ除外ルール(1行1件)", "Backup Exclude Rules (one per line)") }}
          <textarea v-model="backupExcludePatternsInput" rows="5"></textarea>
        </label>
        <label class="switch-row">
          <span>{{ t("停止前通知有効", "Enable Pre-shutdown Notice") }}</span>
          <span class="switch">
            <input type="checkbox" v-model="serverConfig.shutdownNotice.enabled" />
            <span class="slider"></span>
          </span>
        </label>
        <label>
          {{ t("停止通知ステップ(JSON)", "Shutdown Notice Steps (JSON)") }}
          <textarea v-model="shutdownStepsInput" rows="8"></textarea>
        </label>

        <label class="switch-row">
          <span>{{ t("Slack通知有効", "Enable Slack Notifications") }}</span>
          <span class="switch">
            <input type="checkbox" v-model="serverConfig.slack.enabled" />
            <span class="slider"></span>
          </span>
        </label>
        <label>
          Webhook URL
          <div class="inline-action-field">
            <input v-model="serverConfig.slack.webhookUrl" />
            <button type="button" @click="testSlack">
              {{ t("テスト送信", "Send Test") }}
            </button>
          </div>
        </label>
        <button class="full-width-button" :disabled="settingsBusy" @click="saveServerConfig">
          {{ t("通知・バックアップ設定を保存", "Save Notification & Backup Settings") }}
        </button>
      </fieldset>
    </section>

    <aside
      v-if="contextMenu.visible"
      ref="contextMenuElement"
      class="context-menu"
      :style="{ left: `${contextMenu.x}px`, top: `${contextMenu.y}px` }"
      @contextmenu.prevent
    >
      <button
        v-for="action in contextMenuActions"
        :key="action"
        type="button"
        :disabled="isContextActionDisabled(action)"
        @click="executeContextMenuAction(action)"
      >
        {{ contextMenuLabel(action) }}
      </button>
    </aside>

    <section v-if="exitDialogVisible" class="modal-backdrop" role="presentation">
      <div
        class="modal-panel"
        role="dialog"
        aria-modal="true"
        aria-labelledby="exit-dialog-title"
      >
        <h2 id="exit-dialog-title">{{ t("アプリを終了しますか？", "Quit the app?") }}</h2>
        <p>
          {{
            t(
              "サーバー起動中の場合は、サーバープロセスも終了する可能性があります。",
              "If a server is running, the server process may also be terminated."
            )
          }}
        </p>
        <div class="modal-actions">
          <button type="button" class="secondary" @click="resolveAppExitConfirmation(false)">
            {{ t("キャンセル", "Cancel") }}
          </button>
          <button type="button" class="danger" @click="resolveAppExitConfirmation(true)">
            {{ t("終了", "Quit") }}
          </button>
        </div>
      </div>
    </section>
  </main>
</template>
