/** アプリ終了確認の依存処理。 */
export interface AppExitGuardOptions {
  confirm: () => boolean | Promise<boolean>;
  performExit: () => Promise<void>;
  onError: (error: unknown) => void;
}

/** 二重確認や二重実行を防ぎつつ終了処理を管理するガード。 */
export interface AppExitGuard {
  isExitAllowed: () => boolean;
  requestExit: () => Promise<void>;
  reset: () => void;
}

/** 終了確認フローを状態付きで生成する。 */
export function createAppExitGuard(options: AppExitGuardOptions): AppExitGuard {
  let exitAllowed = false;
  let promptOpen = false;

  return {
    isExitAllowed: () => exitAllowed,
    reset: () => {
      exitAllowed = false;
    },
    async requestExit(): Promise<void> {
      // すでに終了許可済み、または確認ダイアログ表示中なら再入しない。
      if (exitAllowed || promptOpen) {
        return;
      }

      promptOpen = true;
      try {
        if (!(await options.confirm())) {
          return;
        }
        exitAllowed = true;
        await options.performExit();
      } catch (error) {
        exitAllowed = false;
        options.onError(error);
      } finally {
        promptOpen = false;
      }
    }
  };
}
