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
import { useProcessStatus } from "@/features/instances/context/process-status-context";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Loader2 } from "lucide-react";
import { useEffect, useState } from "react";
import { toast } from "sonner";

/** Asks before something ends the game server that runs, and everybody's game with it. */
export function StopServerDialog({
  open,
  title,
  consequence,
  confirmLabel,
  stopping = false,
  onStay,
  onConfirm,
}: {
  open: boolean;
  title: string;
  /** Follows "Everybody who plays on it is thrown out." */
  consequence: string;
  confirmLabel: string;
  stopping?: boolean;
  onStay: () => void;
  onConfirm: () => void;
}) {
  const { server, resolveInstanceName } = useProcessStatus();
  const name = resolveInstanceName(server.instanceId) ?? "Your server";

  return (
    <AlertDialog
      open={open}
      onOpenChange={(next) => {
        if (!next && !stopping) onStay();
      }}
    >
      <AlertDialogContent className="data-[size=default]:max-w-md data-[size=default]:sm:max-w-lg">
        <AlertDialogHeader className="text-left">
          <AlertDialogTitle className="font-display text-xl tracking-[0.06em]">
            {title}
          </AlertDialogTitle>
          <AlertDialogDescription className="text-left text-sm leading-relaxed">
            {stopping ? (
              "The server saves its world and stops. This can take up to 20 seconds, and Lerevar closes after it."
            ) : (
              <>
                <strong className="font-medium text-foreground">{name}</strong>{" "}
                is running on this computer. Everybody who plays on it is thrown
                out. {consequence}
              </>
            )}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel disabled={stopping}>Stay</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={stopping}
            onClick={(event) => {
              event.preventDefault();
              onConfirm();
            }}
          >
            {stopping ? (
              <>
                <Loader2 className="animate-spin" data-icon="inline-start" />
                Stopping the server…
              </>
            ) : (
              confirmLabel
            )}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** What the window shows when somebody closes it while a server runs. */
export function CloseQuestion() {
  const [open, setOpen] = useState(false);
  const [stopping, setStopping] = useState(false);

  useEffect(() => {
    const unlisten = listen("close-asks", () => setOpen(true));
    return () => void unlisten.then((fn) => fn());
  }, []);

  const close = async () => {
    setStopping(true);
    try {
      await invoke("close_and_stop_server");
    } catch (error) {
      toast.error(String(error));
      setStopping(false);
      setOpen(false);
    }
  };

  return (
    <StopServerDialog
      open={open}
      title="Close Lerevar and stop the server?"
      consequence="Nobody can play on it or fetch its mods until you open Lerevar and launch it again."
      confirmLabel="Close and stop the server"
      stopping={stopping}
      onStay={() => setOpen(false)}
      onConfirm={() => void close()}
    />
  );
}
