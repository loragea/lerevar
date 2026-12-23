import {
  coAdminApi,
  problemOf,
  type Made,
} from "@/features/co-admin/lib/co-admin-api";
import type { AdminProblem, LoadOrderEdit, ManagedServer } from "@/types";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";

const READABLE_FOR_MS = 12_000;
const REFRESH_ON_FOCUS_AFTER_MS = 5_000;

export type ServerAction =
  | "remove"
  | "apply"
  | "discard"
  | "restart"
  | "downloadPage";

/**
 * What is being done to each host, from the click on. It outlives the page,
 * since an apply goes on while the co-admin looks at something else.
 */
const underWay = new Map<
  string,
  { name: ServerAction; over: Promise<unknown> }
>();

/**
 * The server of a saved host, and what can be done to it. The host is asked
 * when the page opens, when the window is looked at again and after each
 * change. It is not polled, since it writes every request into its log.
 */
export function useManagedServer(hostId: string) {
  const [server, setServer] = useState<ManagedServer | null>(null);
  const [problem, setProblem] = useState<AdminProblem | null>(null);
  const [action, setAction] = useState<ServerAction | null>(
    () => underWay.get(hostId)?.name ?? null,
  );
  const [refreshing, setRefreshing] = useState(false);
  const [editing, setEditing] = useState(0);

  // The last state that was on the screen or that this page's own edits led
  // to. The next edit is based on it.
  const known = useRef<ManagedServer | null>(null);
  // Requests go out one after the other, so that each knows the last answer.
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const waiting = useRef(0);
  const readAt = useRef(0);

  const inTurn = useCallback(<T>(task: () => Promise<T>): Promise<T> => {
    waiting.current += 1;
    const turn = queue.current.then(task).finally(() => {
      waiting.current -= 1;
    });
    queue.current = turn.catch(() => undefined);
    return turn;
  }, []);

  /** Puts `known` on the screen, in the place of what an edit promised. */
  const show = useCallback(() => {
    // An older answer would take back what is still on its way.
    const last = waiting.current <= 1;
    setServer((current) => (last || !current ? known.current : current));
  }, []);

  const learn = useCallback(
    (next: ManagedServer) => {
      known.current = next;
      readAt.current = Date.now();
      setProblem(null);
      show();
    },
    [show],
  );

  const unread = useCallback(
    (error: unknown) => {
      setProblem(problemOf(error));
      show();
    },
    [show],
  );

  const read = useCallback(async () => {
    try {
      const next = await coAdminApi.server(hostId);
      // With an edit behind it this would never be on the screen, and what
      // somebody else has changed would go by unsaid.
      if (waiting.current <= 1 || !known.current) learn(next);
    } catch (error) {
      unread(error);
    }
  }, [hostId, learn, unread]);

  /** Tells what went wrong, and shows how the server is now. */
  const failed = useCallback(
    async (error: unknown) => {
      toast.error(problemOf(error).message, { duration: READABLE_FOR_MS });
      await read();
    },
    [read],
  );

  /**
   * Does one thing to the server, and nothing else until it is over. What
   * `request` is about has to be what was on the screen at the click: by the
   * time its turn comes, the page may know a newer state.
   */
  const run = useCallback(
    (name: ServerAction, request: () => Promise<Made>, done?: string) => {
      if (underWay.has(hostId)) return;
      setAction(name);
      const over = inTurn(async () => {
        try {
          const made = await request();
          if (done) toast.success(done);
          if ("Ok" in made) learn(made.Ok);
          else unread(made.Err);
        } catch (error) {
          await failed(error);
        }
      }).finally(() => {
        underWay.delete(hostId);
        setAction(null);
      });
      underWay.set(hostId, { name, over });
    },
    [hostId, inTurn, learn, unread, failed],
  );

  const refresh = useCallback(
    () =>
      inTurn(async () => {
        setRefreshing(true);
        await read();
        setRefreshing(false);
      }),
    [inTurn, read],
  );

  /**
   * Sends an edit of the load order. `preview` is how it will look, shown
   * until the host has answered.
   */
  const edit = useCallback(
    (
      change: LoadOrderEdit,
      preview: (server: ManagedServer) => ManagedServer,
    ) => {
      if (underWay.has(hostId)) return;
      setServer((current) => (current ? preview(current) : current));
      setEditing((count) => count + 1);
      void inTurn(async () => {
        try {
          const { server: next, changedByOthers } = await coAdminApi.edit(
            hostId,
            known.current?.seen ?? "",
            change,
          );
          learn(next);
          if (changedByOthers) {
            toast.info(
              "Somebody else has changed something too. The page now shows their changes and yours.",
              { duration: READABLE_FOR_MS },
            );
          }
        } catch (error) {
          await failed(error);
        } finally {
          setEditing((count) => count - 1);
        }
      });
    },
    [hostId, inTurn, learn, failed],
  );

  useEffect(() => {
    void refresh();
    // Begun before this page was opened.
    const before = underWay.get(hostId);
    if (before) {
      void inTurn(async () => {
        await before.over;
        await read();
        setAction(null);
      });
    }
    const onFocus = () => {
      const old = Date.now() - readAt.current > REFRESH_ON_FOCUS_AFTER_MS;
      if (old && waiting.current === 0) void refresh();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [hostId, inTurn, read, refresh]);

  return {
    server,
    problem,
    action,
    refreshing,
    editing: editing > 0,
    run,
    refresh,
    edit,
  };
}
