import type {
  GameFilesProblem,
  GameFilesProblemEvent,
  InstanceSyncStatus,
  RuntimeMismatch,
  SyncOutcome,
  SyncProgressEvent,
} from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";

const TERMINAL_SYNC_PHASES = new Set<SyncProgressEvent["phase"]>([
  "complete",
  "cancelled",
  "failed",
]);

export function useInstanceSync(instanceId: string) {
  const [progress, setProgress] = useState<SyncProgressEvent | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [resumeStatus, setResumeStatus] = useState<InstanceSyncStatus | null>(
    null,
  );
  const [lastOutcome, setLastOutcome] = useState<SyncOutcome | null>(null);
  // How the host's TES3MP differs from the one installed. Set from core's
  // `runtime-mismatch` event so it is picked up whether the sync was started
  // from the Sync button or by a launch.
  const [runtimeMismatch, setRuntimeMismatch] =
    useState<RuntimeMismatch | null>(null);
  // Why the last sync stopped before it downloaded anything, when that was the
  // player's own Morrowind files. Also from core's event, for the same reason.
  const [gameFilesProblem, setGameFilesProblem] =
    useState<GameFilesProblem | null>(null);

  const refreshResumeStatus = useCallback(async () => {
    if (!instanceId) {
      setResumeStatus(null);
      return;
    }
    try {
      const status = await invoke<InstanceSyncStatus>(
        "get_instance_sync_status",
        { instanceId },
      );
      setResumeStatus(status);
    } catch {
      setResumeStatus(null);
    }
  }, [instanceId]);

  useEffect(() => {
    void refreshResumeStatus();
  }, [refreshResumeStatus]);

  useEffect(() => {
    const unlisten = listen<RuntimeMismatch>("runtime-mismatch", (event) => {
      if (event.payload.instanceId !== instanceId) return;
      setRuntimeMismatch(event.payload);
    });
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [instanceId]);

  // Before the first sync there is no event to wait for: whoever has just
  // joined reads it here, ahead of the download.
  useEffect(() => {
    if (!instanceId) return;
    let gone = false;
    invoke<RuntimeMismatch | null>("runtime_mismatch_before_first_sync", {
      instanceId,
    })
      .then((mismatch) => {
        if (!gone && mismatch) setRuntimeMismatch(mismatch);
      })
      .catch(() => undefined);
    return () => {
      gone = true;
    };
  }, [instanceId]);

  useEffect(() => {
    const unlisten = listen<GameFilesProblemEvent>(
      "game-files-problem",
      (event) => {
        if (event.payload.instanceId !== instanceId) return;
        setGameFilesProblem(event.payload.problem);
      },
    );
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [instanceId]);

  useEffect(() => {
    const unlisten = listen<SyncProgressEvent>("sync-progress", (event) => {
      if (event.payload.instanceId !== instanceId) return;
      setProgress(event.payload);
      // Every sync starts in this phase and checks the files again.
      if (event.payload.phase === "checkingUpdates") {
        setGameFilesProblem(null);
      }
      setSyncing(!TERMINAL_SYNC_PHASES.has(event.payload.phase));
      if (TERMINAL_SYNC_PHASES.has(event.payload.phase)) {
        void refreshResumeStatus();
      }
    });
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [instanceId, refreshResumeStatus]);

  const startSync = useCallback(
    async (overrideInstanceId?: string) => {
      const targetId = overrideInstanceId ?? instanceId;
      if (!targetId) {
        throw new Error("No instance id");
      }
      setSyncing(true);
      setLastOutcome(null);
      setRuntimeMismatch(null);
      setGameFilesProblem(null);
      setProgress(null);
      try {
        const outcome = await invoke<SyncOutcome>("sync_instance_from_remote", {
          instanceId: targetId,
        });
        setLastOutcome(outcome);
        setRuntimeMismatch(outcome.runtimeMismatch ?? null);
        setGameFilesProblem(outcome.gameFilesProblem ?? null);
        if (outcome.gameFilesProblem) {
          toast.error(
            "Nothing was downloaded: a game file is missing or does not match",
          );
        } else if (!outcome.validation.valid) {
          toast.error(
            `Sync finished with ${outcome.validation.issues.length} validation issue(s)`,
          );
        } else if (outcome.runtimeMismatch) {
          toast.warning(outcome.runtimeMismatch.message);
        } else {
          toast.success("Sync complete — files verified");
        }
        return outcome;
      } catch (error) {
        const message = String(error);
        if (!message.toLowerCase().includes("cancelled")) {
          toast.error(`Sync failed: ${error}`);
        } else {
          toast.info("Sync paused — run Sync again to resume");
        }
        setSyncing(false);
        void refreshResumeStatus();
        throw error;
      }
    },
    [instanceId, refreshResumeStatus],
  );

  const cancelSync = useCallback(async () => {
    try {
      await invoke<boolean>("cancel_instance_sync", { instanceId });
      toast.info("Stopping sync — progress will be saved");
    } catch (error) {
      toast.error(`Failed to cancel sync: ${error}`);
    }
  }, [instanceId]);

  return {
    progress,
    syncing,
    resumeStatus,
    lastOutcome,
    runtimeMismatch,
    gameFilesProblem,
    setRuntimeMismatch,
    refreshResumeStatus,
    startSync,
    cancelSync,
  };
}
