import { useConfig } from "@/features/config/context/config-context-provider";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { isTauri } from "@tauri-apps/api/core";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { PortConflict } from "@/types";
import { Loader2, RefreshCw, Skull } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { toast } from "sonner";

function conflictKey(conflict: PortConflict) {
  return `${conflict.port}:${conflict.pid}:${conflict.role}`;
}

function mergeConflicts(
  current: PortConflict[],
  incoming: PortConflict[],
): PortConflict[] {
  const map = new Map<string, PortConflict>();
  for (const conflict of [...current, ...incoming]) {
    map.set(conflictKey(conflict), conflict);
  }
  return [...map.values()];
}

function roleLabel(conflict: PortConflict) {
  if (conflict.role === "lerevarSync") {
    return "Lerevar sync server";
  }
  if (conflict.instanceName) {
    return `TES3MP server (${conflict.instanceName})`;
  }
  return "TES3MP server";
}

/** What gets the port back. The app ends only what an earlier Lerevar left behind. */
function whatToDo(conflict: PortConflict) {
  if (conflict.leftByLerevar) {
    return "This is a game server that an earlier Lerevar left running. End it to host here again. Whoever still plays on it is disconnected.";
  }
  const close =
    conflict.pid > 0
      ? "Lerevar did not start this program and does not end it. Close it yourself"
      : "Lerevar cannot tell which program it is. Find and close it yourself";
  return conflict.role === "lerevarSync"
    ? `${close}, or choose another sync port in Lerevar's settings and tell your players the new one.`
    : `${close}, or give this instance another game port in its settings.`;
}

export function PortConflictProvider({
  children,
}: {
  children: React.ReactNode;
}) {
  const config = useConfig();
  const onboardingComplete = config?.onboardingComplete ?? false;
  const [conflicts, setConflicts] = useState<PortConflict[]>([]);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);

  const refreshConflicts = useCallback(async () => {
    if (!isTauri() || !onboardingComplete) {
      return;
    }
    try {
      const detected = await invoke<PortConflict[]>("check_port_conflicts");
      setConflicts((current) => mergeConflicts(current, detected));
      setOpen(detected.length > 0);
    } catch (error) {
      console.error(error);
    }
  }, [onboardingComplete]);

  useEffect(() => {
    if (!isTauri() || !onboardingComplete) {
      setConflicts([]);
      setOpen(false);
      return;
    }

    void refreshConflicts();

    const unlisten = listen<PortConflict[]>(
      "port-conflicts-detected",
      (event) => {
        const detected = event.payload ?? [];
        if (detected.length === 0) {
          return;
        }
        setConflicts((current) => mergeConflicts(current, detected));
        setOpen(true);
      },
    );

    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [refreshConflicts, onboardingComplete]);

  const activeConflict = conflicts[0] ?? null;

  const description = useMemo(() => {
    if (!activeConflict) {
      return null;
    }

    return (
      <div className="space-y-3 text-left text-sm leading-relaxed text-muted-foreground">
        <p>
          Another program uses port {activeConflict.port}, which Lerevar needs
          for this:
        </p>
        <div className="rounded-md border border-destructive/30 bg-destructive/5 px-3 py-2 space-y-1">
          <p className="font-display text-base text-foreground">
            {roleLabel(activeConflict)} · port {activeConflict.port}
          </p>
          <p className="font-mono text-xs text-foreground/75">
            {activeConflict.processName}
            {activeConflict.pid > 0 ? ` (PID ${activeConflict.pid})` : ""}
          </p>
          {activeConflict.executablePath ? (
            <p className="font-mono text-[0.65rem] text-foreground/60 break-all">
              {activeConflict.executablePath}
            </p>
          ) : null}
        </div>
        {conflicts.length > 1 ? (
          <p>
            {conflicts.length - 1} additional blocked port
            {conflicts.length - 1 === 1 ? "" : "s"} will be shown after this one
            is resolved.
          </p>
        ) : null}
        <p>{whatToDo(activeConflict)}</p>
      </div>
    );
  }, [activeConflict, conflicts.length]);

  /** Looks again, after ending the program where that is ours to do. */
  const handleRetry = async () => {
    if (!activeConflict) return;

    setBusy(true);
    try {
      const look = () => invoke<PortConflict[]>("check_port_conflicts");
      const leftover = (conflict: PortConflict) =>
        conflict.leftByLerevar && conflict.pid === activeConflict.pid;
      let remaining = await look();
      if (activeConflict.leftByLerevar && remaining.some(leftover)) {
        await invoke("kill_port_process", { pid: activeConflict.pid });
        // The system takes a moment to end it.
        for (let tries = 0; tries < 10 && remaining.some(leftover); tries++) {
          await new Promise((resolve) => setTimeout(resolve, 300));
          remaining = await look();
        }
      }

      const isSync = (conflict: PortConflict) =>
        conflict.role === "lerevarSync";
      if (conflicts.some(isSync) && !remaining.some(isSync)) {
        await invoke("retry_sync_server");
      }
      setConflicts(remaining);

      const samePort = remaining.some(
        (conflict) =>
          conflict.port === activeConflict.port &&
          conflict.role === activeConflict.role,
      );
      if (samePort) {
        toast.error(`Port ${activeConflict.port} is still in use`);
      } else {
        toast.success(`Port ${activeConflict.port} is free now`);
      }
      setOpen(remaining.length > 0);
    } catch (error) {
      toast.error(String(error));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {children}
      {activeConflict && description ? (
        <AlertDialog
          open={open}
          onOpenChange={(nextOpen) => {
            if (!busy) {
              setOpen(nextOpen);
            }
          }}
        >
          <AlertDialogContent className="data-[size=default]:max-w-md data-[size=default]:sm:max-w-lg">
            <AlertDialogHeader className="text-left">
              <AlertDialogTitle className="font-display text-xl tracking-[0.06em]">
                Port already in use
              </AlertDialogTitle>
              <AlertDialogDescription asChild>
                {description}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter className="flex-col gap-2 sm:flex-row sm:justify-end">
              <AlertDialogCancel disabled={busy}>Not now</AlertDialogCancel>
              <AlertDialogAction
                variant={
                  activeConflict.leftByLerevar ? "destructive" : "default"
                }
                disabled={busy}
                onClick={(event) => {
                  event.preventDefault();
                  void handleRetry();
                }}
              >
                {busy ? (
                  <Loader2 className="animate-spin" data-icon="inline-start" />
                ) : activeConflict.leftByLerevar ? (
                  <Skull data-icon="inline-start" />
                ) : (
                  <RefreshCw data-icon="inline-start" />
                )}
                {activeConflict.leftByLerevar
                  ? "End process and retry"
                  : "Look again"}
              </AlertDialogAction>
            </AlertDialogFooter>
            {conflicts.length > 1 ? (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="mx-6 mb-2 w-fit text-xs"
                disabled={busy}
                onClick={() => {
                  setConflicts((current) => current.slice(1));
                }}
              >
                Skip this port for now
              </Button>
            ) : null}
          </AlertDialogContent>
        </AlertDialog>
      ) : null}
    </>
  );
}
