import { coAdminApi, problemOf } from "@/features/co-admin/lib/co-admin-api";
import type { AdminProblem, LoadOrderEdit, ManagedServer } from "@/types";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";

const READABLE_FOR_MS = 12_000;
const REFRESH_ON_FOCUS_AFTER_MS = 5_000;

export type ServerAction =
  | "refresh"
  | "remove"
  | "apply"
  | "discard"
  | "restart"
  | "downloadPage";

/**
 * The server of a saved host, and what can be done to it. The host is asked
 * when the page opens, when the window is looked at again and after each
 * change. It is not polled, since it writes every request into its log.
 */
export function useManagedServer(hostId: string) {
  const [server, setServer] = useState<ManagedServer | null>(null);
  const [problem, setProblem] = useState<AdminProblem | null>(null);
  const [action, setAction] = useState<ServerAction | null>(null);
  const [editing, setEditing] = useState(0);

  // The state that the next change is based on.
  const seen = useRef("");
  // Requests go out one after the other, so that each knows the last answer.
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const waiting = useRef(0);
  const readAt = useRef(0);

  const show = useCallback((next: ManagedServer) => {
    seen.current = next.seen;
    readAt.current = Date.now();
    setProblem(null);
    // An older answer would take back on the screen what is still on its way.
    if (waiting.current <= 1) setServer(next);
  }, []);

  const inTurn = useCallback(<T>(task: () => Promise<T>): Promise<T> => {
    waiting.current += 1;
    const turn = queue.current.then(task).finally(() => {
      waiting.current -= 1;
    });
    queue.current = turn.catch(() => undefined);
    return turn;
  }, []);

  const read = useCallback(async () => {
    try {
      show(await coAdminApi.server(hostId));
    } catch (error) {
      setProblem(problemOf(error));
    }
  }, [hostId, show]);

  /** Tells what went wrong, and shows how the server is now. */
  const failed = useCallback(
    async (error: unknown) => {
      toast.error(problemOf(error).message, { duration: READABLE_FOR_MS });
      await read();
    },
    [read],
  );

  const run = useCallback(
    (
      name: ServerAction,
      request: (seen: string) => Promise<ManagedServer>,
      done?: string,
    ) =>
      inTurn(async () => {
        setAction(name);
        try {
          show(await request(seen.current));
          if (done) toast.success(done);
        } catch (error) {
          await failed(error);
        } finally {
          setAction(null);
        }
      }),
    [inTurn, show, failed],
  );

  const refresh = useCallback(
    () =>
      inTurn(async () => {
        setAction("refresh");
        await read();
        setAction(null);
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
      setServer((current) => (current ? preview(current) : current));
      setEditing((count) => count + 1);
      return inTurn(async () => {
        try {
          const { server: next, changedByOthers } = await coAdminApi.edit(
            hostId,
            seen.current,
            change,
          );
          show(next);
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
    [hostId, inTurn, show, failed],
  );

  useEffect(() => {
    void refresh();
    const onFocus = () => {
      const old = Date.now() - readAt.current > REFRESH_ON_FOCUS_AFTER_MS;
      if (old && waiting.current === 0) void refresh();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [refresh]);

  return { server, problem, action, editing: editing > 0, run, refresh, edit };
}
