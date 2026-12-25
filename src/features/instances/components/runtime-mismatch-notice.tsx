import { Button } from "@/components/ui/button";
import { OpenDownloadPageButton } from "@/features/instances/components/download-page-link";
import { useBackgroundOperation } from "@/features/instances/context/background-operation-context";
import type { RuntimeMismatch } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, Download, Loader2 } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";

/**
 * The host needs another TES3MP than the one this instance has.
 *
 * The version is the host's to name; where the build comes from is not — the
 * update fetches the required tag from the repository this instance was
 * installed from, and `mismatch.message` says so when the host suggested a
 * repository the player has not trusted. Where core has no update to offer (the
 * runtime came from the player's own folder or archive, or the host's build
 * differs under the same version) there is no button, and the message sends the
 * player to `ChooseRuntimeSection` instead. It also names the page the host links to, if any, and
 * the last button opens that.
 */
export function RuntimeMismatchNotice({
  instanceId,
  instanceName,
  mismatch,
  disabled,
  beforeFirstSync,
  onUpdated,
}: {
  instanceId: string;
  instanceName: string;
  mismatch: RuntimeMismatch;
  disabled?: boolean;
  /** Nothing of the server's mods is here yet, and it need not wait for this. */
  beforeFirstSync?: boolean;
  /** Called with what still stands between this instance and the host. */
  onUpdated: (remaining: RuntimeMismatch | null) => void;
}) {
  const { runOperation } = useBackgroundOperation();
  const [updating, setUpdating] = useState(false);

  const updateRuntime = async () => {
    setUpdating(true);
    try {
      const remaining = await runOperation({
        instanceId,
        instanceName,
        kind: "updateRuntime",
        detail: `Installing TES3MP ${mismatch.requiredTag}`,
        task: (operationId) =>
          invoke<RuntimeMismatch | null>("update_instance_runtime", {
            instanceId,
            requiredTag: mismatch.requiredTag,
            operationId,
          }),
      });
      if (remaining) {
        toast.warning(remaining.message);
      } else {
        toast.success(`TES3MP ${mismatch.requiredTag} installed`);
      }
      onUpdated(remaining);
    } catch (error) {
      toast.error(`Runtime update failed: ${error}`);
    } finally {
      setUpdating(false);
    }
  };

  return (
    <div className="flex flex-col gap-3 rounded-lg border border-destructive/40 bg-destructive/10 p-4">
      <p className="flex items-start gap-2 font-serif text-sm leading-relaxed text-destructive">
        <AlertTriangle className="mt-0.5 size-4 shrink-0" />
        <span className="min-w-0 wrap-anywhere">{mismatch.message}</span>
      </p>
      {mismatch.offersUpdate ? (
        <Button
          variant="outline"
          className="h-10 w-full font-display text-base tracking-[0.15em] uppercase"
          disabled={disabled || updating}
          onClick={() => void updateRuntime()}
        >
          {updating ? (
            <Loader2 className="animate-spin" data-icon="inline-start" />
          ) : (
            <Download data-icon="inline-start" />
          )}
          Update runtime
        </Button>
      ) : null}
      {mismatch.downloadPage ? (
        <OpenDownloadPageButton page={mismatch.downloadPage} />
      ) : null}
      {beforeFirstSync ? (
        <p className="font-serif text-sm leading-relaxed text-foreground/75">
          The server&apos;s mods are not downloaded yet. You can get the right
          TES3MP first, or download them now with “Sync from host” below.
        </p>
      ) : null}
    </div>
  );
}
