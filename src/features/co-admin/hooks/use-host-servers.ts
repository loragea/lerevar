import { coAdminApi, problemOf } from "@/features/co-admin/lib/co-admin-api";
import type {
  AdminNewServer,
  AdminProblem,
  HostServer,
  HostServers,
} from "@/types";
import { useCallback, useEffect, useSyncExternalStore } from "react";
import { toast } from "sonner";

const READABLE_FOR_MS = 12_000;
const REFRESH_ON_FOCUS_AFTER_MS = 5_000;
const LOOK_AGAIN_MS = 10_000;

export type ServersAction = {
  kind: "make" | "remove" | "restore" | "purge";
  /** The server it is done to. */
  name: string;
  displayName: string;
};

type HostState = {
  list: HostServers | null;
  /** Why the list could not be read the last time. */
  problem: AdminProblem | null;
  reading: boolean;
  /** Being done, and nothing else until it is over. */
  action: ServersAction | null;
};

/** Whether the host is busy with a server, so that its state will change. */
const inTheMaking = ({ state }: HostServer) =>
  state === "making" || state === "starting";

/** Whether the host answers for the server and its game does not run. */
export const gameIsDown = ({ state, gameServerRunning }: HostServer) =>
  state === "running" && gameServerRunning === false;

/** What became of a server that was started: `done`, and whether one can play. */
export function tellStarted(server: HostServer, done: string) {
  const { displayName, error } = server;
  if (!gameIsDown(server)) {
    toast.success(`“${displayName}” is ${done}. Players can join it.`);
    return;
  }
  toast.warning(
    `“${displayName}” is ${done}, but its game did not start${error ? `: ${error}` : "."} The host keeps trying.`,
    { duration: READABLE_FOR_MS },
  );
}

/**
 * The servers of one host. It outlives the pages, since making a server takes
 * minutes, in which the co-admin may look at something else.
 */
class HostServersStore {
  private state: HostState = {
    list: null,
    problem: null,
    reading: false,
    action: null,
  };
  private listeners = new Set<() => void>();
  private read: Promise<HostState> | null = null;
  private onList = new Set<(list: HostServers) => void>();
  readAt = 0;

  constructor(private hostId: string) {}

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  current = () => this.state;

  private change(change: Partial<HostState>) {
    this.state = { ...this.state, ...change };
    this.listeners.forEach((listener) => listener());
  }

  /** Reads the list. Whoever asks while it is being read gets the same answer. */
  refresh = () => {
    this.read ??= this.readList().finally(() => {
      this.read = null;
      this.change({ reading: false });
    });
    return this.read;
  };

  private async readList() {
    this.change({ reading: true });
    try {
      const list = await coAdminApi.servers(this.hostId);
      this.readAt = Date.now();
      this.tellWhatIsGone(list);
      this.change({ list, problem: null });
      this.onList.forEach((listener) => listener(list));
    } catch (error) {
      this.change({ problem: problemOf(error) });
    }
    return this.state;
  }

  /** A server that could not be made is off the list, and only there. */
  private tellWhatIsGone(next: HostServers) {
    for (const { name, displayName, state } of this.state.list?.servers ?? []) {
      const own = this.state.action?.name === name;
      const there = next.servers.some((server) => server.name === name);
      if (state === "making" && !there && !own) {
        toast.error(
          `“${displayName}” could not be made. The host's log says why.`,
          { duration: READABLE_FOR_MS },
        );
      }
    }
  }

  /** Does one thing to the servers, and then shows how they are. */
  private async run<T>(action: ServersAction, request: () => Promise<T>) {
    if (this.state.action) {
      throw problemOf("Something else is still being done. Wait for that.");
    }
    this.change({ action });
    try {
      return await request();
    } finally {
      // One that is being read may be from before the change.
      await this.read;
      await this.refresh();
      this.change({ action: null });
    }
  }

  /**
   * Makes `server` on the host at `address`. Resolves when it is up. That is so
   * as well when the list has it being made and then running: the answer to the
   * request is lost if the connection dies in silence.
   */
  make = async (address: string, server: AdminNewServer) => {
    const { name, displayName } = server;
    let look: (list: HostServers) => void = () => undefined;
    const up = new Promise<HostServer>((resolve) => {
      let begun = false;
      look = ({ servers }) => {
        const listed = servers.find((server) => server.name === name);
        // Without an error the game is still at its first start.
        const settled =
          listed?.state === "running" &&
          (!gameIsDown(listed) || listed.error !== null);
        if (begun && settled) resolve(listed);
        begun ||= listed?.state === "making";
      };
    });
    this.onList.add(look);
    try {
      return await this.run({ kind: "make", name, displayName }, () =>
        Promise.race([
          coAdminApi.makeServer({ hostId: this.hostId, address }, server),
          up,
        ]),
      );
    } finally {
      this.onList.delete(look);
    }
  };

  /** Does `kind` to a server that there is. Says how it went. */
  do = async (
    kind: "remove" | "restore" | "purge",
    { name, displayName, address }: HostServer,
  ) => {
    // It has a name that no server can have.
    if (!address) return false;
    const place = { hostId: this.hostId, address };
    try {
      const action = { kind, name, displayName };
      if (kind === "restore") {
        const restore = () => coAdminApi.restoreServer(place);
        tellStarted(await this.run(action, restore), "back");
      } else if (kind === "remove") {
        await this.run(action, () => coAdminApi.removeServer(place));
        toast.success(`“${displayName}” is removed. Nothing of it is deleted.`);
      } else {
        const left = await this.run(action, () =>
          coAdminApi.purgeServer(place),
        );
        const done = `“${displayName}” is deleted.`;
        if (left) toast.info(`${done} ${left}`, { duration: READABLE_FOR_MS });
        else toast.success(done);
      }
      return true;
    } catch (error) {
      toast.error(problemOf(error).message, { duration: READABLE_FOR_MS });
      return false;
    }
  };
}

const stores = new Map<string, HostServersStore>();

function storeOf(hostId: string) {
  const store = stores.get(hostId) ?? new HostServersStore(hostId);
  stores.set(hostId, store);
  return store;
}

/**
 * The servers of a saved host. The host is asked when the page opens, after
 * each change and, with `followed`, when the window is looked at again. It
 * writes every request into its log, so it is asked again and again only while
 * it is busy with a server.
 */
export function useHostServers(
  hostId: string,
  { followed = false }: { followed?: boolean } = {},
) {
  const store = storeOf(hostId);
  const state = useSyncExternalStore(store.subscribe, store.current);

  useEffect(() => {
    void store.refresh();
    if (!followed) return;
    const onFocus = () => {
      const old = Date.now() - store.readAt > REFRESH_ON_FOCUS_AFTER_MS;
      if (old) void store.refresh();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [store, followed]);

  const busy =
    state.action?.kind === "make" || !!state.list?.servers.some(inTheMaking);
  useEffect(() => {
    if (!busy) return;
    const timer = window.setInterval(() => void store.refresh(), LOOK_AGAIN_MS);
    return () => window.clearInterval(timer);
  }, [store, busy]);

  const find = useCallback(
    (address: string) =>
      state.list?.servers.find((server) => server.address === address),
    [state.list],
  );

  return {
    ...state,
    /** Whether there is more to see than the first server. */
    several: (state.list?.servers.length ?? 0) > 1,
    /** The server at an address. */
    find,
    refresh: store.refresh,
    make: store.make,
    act: store.do,
  };
}

/** Forgets what was read of a host, whose token is forgotten too. */
export const forgetHostServers = (hostId: string) => void stores.delete(hostId);
