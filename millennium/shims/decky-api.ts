const PLUGIN_NAME = "spatial-pods";

interface DaemonInfo {
  ok: boolean;
  url?: string;
  token?: string;
  error?: string;
}

function getMillenniumApi(): any {
  return (window as any).MILLENNIUM_API ?? {};
}

function parseJsonMaybe(raw: unknown): any {
  if (typeof raw === "string") {
    return JSON.parse(raw);
  }
  return raw;
}

let cachedDaemon: DaemonInfo | null = null;
let directFetchRetryAt = 0;

async function callLua(method: string, args: unknown[] = []): Promise<any> {
  const api = getMillenniumApi().Millennium;
  if (!api?.callServerMethod) {
    throw new Error("Millennium IPC is not available");
  }
  const raw = await api.callServerMethod(PLUGIN_NAME, method, args);
  return parseJsonMaybe(raw);
}

async function resolveDaemonInfo(forceRefresh = false): Promise<DaemonInfo | null> {
  if (cachedDaemon?.ok && !forceRefresh) {
    return cachedDaemon;
  }
  try {
    const info = (await callLua("get_daemon_info", [])) as DaemonInfo;
    cachedDaemon = info?.ok ? info : null;
    return cachedDaemon;
  } catch {
    cachedDaemon = null;
    return null;
  }
}

export async function call<Args extends any[] = [], Return = void>(
  route: string,
  ...args: Args
): Promise<Return> {
  const payload = { method: route, args };
  const serialized = JSON.stringify(payload);

  if (Date.now() >= directFetchRetryAt) {
    const info = await resolveDaemonInfo(false);
    if (info?.url && info.token) {
      try {
        const res = await fetch(`${info.url}/rpc`, {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-SpatialPods-Token": info.token,
          },
          body: serialized,
        });
        if (res.status === 401) {
          cachedDaemon = null;
          const refreshed = await resolveDaemonInfo(true);
          if (refreshed?.url && refreshed.token) {
            const retry = await fetch(`${refreshed.url}/rpc`, {
              method: "POST",
              headers: {
                "Content-Type": "application/json",
                "X-SpatialPods-Token": refreshed.token,
              },
              body: serialized,
            });
            if (retry.ok) {
              return (await retry.json()) as Return;
            }
          }
        } else if (res.ok) {
          return (await res.json()) as Return;
        }
      } catch {
        cachedDaemon = null;
        directFetchRetryAt = Date.now() + 15000;
      }
    }
  }

  return (await callLua("rpc_call", [serialized])) as Return;
}

export function callable<Args extends any[] = [], Return = void>(
  route: string
): (...args: Args) => Promise<Return> {
  return (...args: Args) => call<Args, Return>(route, ...args);
}

type EventCallback = (...args: any[]) => any;
const eventListeners = new Map<string, Set<EventCallback>>();
let eventSeq = 0;
let eventTimer: number | null = null;

function ensureEventPoller() {
  if (eventTimer !== null || eventListeners.size === 0) return;
  eventTimer = window.setInterval(() => {
    if (eventListeners.size === 0) {
      if (eventTimer !== null) {
        window.clearInterval(eventTimer);
        eventTimer = null;
      }
      return;
    }
    void call<[number], { ok: boolean; seq?: number; events?: Array<{ event: string; args: any[] }> }>(
      "__poll_events__",
      eventSeq
    )
      .then((res) => {
        if (!res?.ok) return;
        if (typeof res.seq === "number" && res.seq > eventSeq) {
          eventSeq = res.seq;
        }
        for (const item of res.events ?? []) {
          const set = eventListeners.get(item.event);
          if (!set) continue;
          for (const cb of set) {
            try {
              cb(...(item.args ?? []));
            } catch {
              // Ignore listener errors.
            }
          }
        }
      })
      .catch(() => {});
  }, 1200);
}

export function addEventListener<Args extends any[] = []>(
  event: string,
  listener: (...args: Args) => any
): (...args: Args) => any {
  let set = eventListeners.get(event);
  if (!set) {
    set = new Set();
    eventListeners.set(event, set);
  }
  set.add(listener as EventCallback);
  ensureEventPoller();
  return listener;
}

export function removeEventListener<Args extends any[] = []>(
  event: string,
  listener: (...args: Args) => any
): void {
  const set = eventListeners.get(event);
  if (!set) return;
  set.delete(listener as EventCallback);
  if (set.size === 0) {
    eventListeners.delete(event);
  }
}

export const toaster = {
  toast(data: { title?: any; body?: any; duration?: number }) {
    const native = getMillenniumApi().toaster;
    if (native?.toast) {
      return native.toast(data);
    }
    try {
      console.log(`[SpatialPods] ${String(data.title ?? "")}: ${String(data.body ?? "")}`);
    } catch {
      // ignore
    }
    return { data, dismiss() {} };
  },
};

export async function openFilePicker(
  _selectionType: any,
  startPath: string
): Promise<{ path: string; realpath: string }> {
  const res = await call<[string], { ok: boolean; path?: string; error?: string }>(
    "__pick_sofa_file__",
    startPath
  );
  if (res?.ok && res.path) {
    return { path: res.path, realpath: res.path };
  }
  throw new Error(res?.error || "File picker cancelled");
}

export function definePlugin(fn: () => any) {
  return fn;
}
