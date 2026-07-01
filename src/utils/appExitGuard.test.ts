import { describe, expect, it, vi } from "vitest";
import { createAppExitGuard } from "./appExitGuard";

function createDeferred<T>() {
  let resolve: (value: T) => void = () => {};
  const promise = new Promise<T>((innerResolve) => {
    resolve = innerResolve;
  });
  return { promise, resolve };
}

describe("createAppExitGuard", () => {
  it("does not exit when confirmation is declined", async () => {
    const confirm = vi.fn(() => false);
    const performExit = vi.fn(async () => {});
    const onError = vi.fn();
    const guard = createAppExitGuard({ confirm, performExit, onError });

    await guard.requestExit();

    expect(confirm).toHaveBeenCalledTimes(1);
    expect(performExit).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
    expect(guard.isExitAllowed()).toBe(false);
  });

  it("performs exit once when confirmation is accepted", async () => {
    const confirm = vi.fn(() => true);
    const performExit = vi.fn(async () => {});
    const onError = vi.fn();
    const guard = createAppExitGuard({ confirm, performExit, onError });

    await guard.requestExit();

    expect(confirm).toHaveBeenCalledTimes(1);
    expect(performExit).toHaveBeenCalledTimes(1);
    expect(onError).not.toHaveBeenCalled();
    expect(guard.isExitAllowed()).toBe(true);
  });

  it("coalesces concurrent exit requests into a single prompt", async () => {
    const confirmation = createDeferred<boolean>();
    const confirm = vi.fn(() => confirmation.promise);
    const performExit = vi.fn(async () => {});
    const onError = vi.fn();
    const guard = createAppExitGuard({ confirm, performExit, onError });

    const first = guard.requestExit();
    const second = guard.requestExit();
    confirmation.resolve(true);
    await Promise.all([first, second]);

    expect(confirm).toHaveBeenCalledTimes(1);
    expect(performExit).toHaveBeenCalledTimes(1);
    expect(onError).not.toHaveBeenCalled();
    expect(guard.isExitAllowed()).toBe(true);
  });

  it("resets the allow flag after a failed exit attempt", async () => {
    const error = new Error("exit failed");
    const confirm = vi.fn(() => true);
    const performExit = vi.fn(async () => {
      throw error;
    });
    const onError = vi.fn();
    const guard = createAppExitGuard({ confirm, performExit, onError });

    await guard.requestExit();

    expect(confirm).toHaveBeenCalledTimes(1);
    expect(performExit).toHaveBeenCalledTimes(1);
    expect(onError).toHaveBeenCalledWith(error);
    expect(guard.isExitAllowed()).toBe(false);

    guard.reset();
    await guard.requestExit();
    expect(confirm).toHaveBeenCalledTimes(2);
  });
});
