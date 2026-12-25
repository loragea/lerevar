import {
  useBackgroundOperation,
  type BackgroundOperationKind,
} from "@/features/instances/context/background-operation-context";
import type { InstanceConfig, LoadOrderEdit, OwnMods } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";

/**
 * The mod list of an instance that this computer hosts. Each change to it is
 * sent as it is made and is then on disk. Players get none of them before the
 * list is published.
 */
export function useOwnMods(instance: InstanceConfig, instanceId: string) {
  const { runOperation } = useBackgroundOperation();
  const [mods, setMods] = useState<OwnMods | null>(null);
  const [loading, setLoading] = useState(true);
  // Requests go out one after the other. An answer that has others behind it
  // is not shown, since it would take back what is still on its way.
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const waiting = useRef(0);

  const inTurn = useCallback(<T>(task: () => Promise<T>): Promise<T> => {
    waiting.current += 1;
    const turn = queue.current.then(task).finally(() => {
      waiting.current -= 1;
    });
    queue.current = turn.catch(() => undefined);
    return turn;
  }, []);

  const show = useCallback((next: OwnMods) => {
    if (waiting.current <= 1) setMods(next);
  }, []);

  /** Shows the list as it is on disk. */
  const read = useCallback(async () => {
    show(await invoke<OwnMods>("get_instance_mods", { instanceId }));
  }, [instanceId, show]);

  /** Makes a change. `preview` is how the list will look, until the answer. */
  const edit = useCallback(
    (change: LoadOrderEdit, preview?: (mods: OwnMods) => OwnMods) => {
      if (preview) {
        setMods((current) => (current ? preview(current) : current));
      }
      void inTurn(async () => {
        try {
          show(
            await invoke<OwnMods>("edit_instance_mods", {
              instanceId,
              edit: change,
            }),
          );
        } catch (error) {
          toast.error(`This change was not saved: ${error}`);
          await read().catch(() => undefined);
        }
      });
    },
    [instanceId, inTurn, read, show],
  );

  /** Does something longer, when all changes before it are on disk. */
  const operate = useCallback(
    <T>(
      kind: BackgroundOperationKind,
      task: (operationId: string) => Promise<T>,
      detail?: string,
    ) =>
      inTurn(() =>
        runOperation({
          instanceId,
          instanceName: instance.name,
          kind,
          detail,
          task,
        }),
      ),
    [instance.name, instanceId, inTurn, runOperation],
  );

  const scan = useCallback(async () => {
    try {
      const next = await operate("scanInstanceData", (operationId) =>
        invoke<OwnMods>("scan_instance_data", { instanceId, operationId }),
      );
      setMods(next);
    } catch (error) {
      toast.error(`Failed to scan data directory: ${error}`);
    } finally {
      setLoading(false);
    }
  }, [instanceId, operate]);

  /** Deletes a mod folder. */
  const remove = useCallback(
    async (entryId: string) => {
      const next = await inTurn(() =>
        invoke<OwnMods>("delete_instance_package", { instanceId, entryId }),
      );
      setMods(next);
    },
    [instanceId, inTurn],
  );

  useEffect(() => {
    void scan();
  }, [scan]);

  return {
    mods,
    loading,
    edit,
    operate,
    scan,
    remove,
    reread: useCallback(
      () => inTurn(read).catch(() => undefined),
      [inTurn, read],
    ),
  };
}
