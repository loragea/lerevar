import { Button } from "@/components/ui/button";
import { RuntimeSourceField } from "@/features/instances/components/runtime-source-field";
import { useBackgroundOperation } from "@/features/instances/context/background-operation-context";
import {
  emptySourceOfKind,
  runtimeSourceSchema,
} from "@/features/instances/schemas/runtime-source-schema";
import type { InstanceConfig, RuntimeMismatch, RuntimeSource } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { Check, Loader2, Replace, X } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";

function describeSource(source: RuntimeSource): string {
  return source.kind === "githubRelease"
    ? `${source.tag || "A release"} from ${source.repo}`
    : source.path;
}

/**
 * Gives a joined server another TES3MP and leaves its mods where they are.
 *
 * It stands open when the server runs a build that Lerevar cannot fetch by
 * itself, because choosing one is then what the player has to do, and starts
 * at "Archive file" when the server links to a page with a file to download.
 */
export function ChooseRuntimeSection({
  instance,
  mismatch,
  disabled,
  onChosen,
}: {
  instance: InstanceConfig;
  mismatch: RuntimeMismatch | null;
  disabled: boolean;
  /** Called with what still stands between this instance and the host. */
  onChosen: (remaining: RuntimeMismatch | null) => void;
}) {
  const { runOperation } = useBackgroundOperation();
  const [opened, setOpened] = useState(false);
  const [picked, setPicked] = useState<RuntimeSource | null>(null);
  const [blocked, setBlocked] = useState(false);
  const [installing, setInstalling] = useState(false);

  const needed = mismatch !== null && !mismatch.offersUpdate;
  const runtime =
    picked ??
    emptySourceOfKind(mismatch?.downloadPage ? "archive" : "githubRelease");
  const usable = !blocked && runtimeSourceSchema.safeParse(runtime).success;

  const close = () => {
    setOpened(false);
    setPicked(null);
  };

  const install = async () => {
    setInstalling(true);
    try {
      const remaining = await runOperation({
        instanceId: instance.id,
        instanceName: instance.name,
        kind: "updateRuntime",
        detail: "Installing the TES3MP you chose",
        task: (operationId) =>
          invoke<RuntimeMismatch | null>("choose_instance_runtime", {
            instanceId: instance.id,
            runtime,
            operationId,
          }),
      });
      if (remaining) {
        toast.warning(remaining.message);
      } else {
        toast.success("TES3MP installed. The server's mods are kept.");
      }
      close();
      onChosen(remaining);
    } catch (error) {
      toast.error(String(error));
    } finally {
      setInstalling(false);
    }
  };

  return (
    <div className="flex flex-col gap-3">
      {instance.runtime ? (
        <p className="font-mono text-xs break-all text-foreground/70">
          Installed: {describeSource(instance.runtime)}
        </p>
      ) : null}
      {opened || needed ? (
        <>
          <RuntimeSourceField
            value={runtime}
            onValueChange={setPicked}
            disabled={installing}
            onBlockingChange={setBlocked}
          />
          <div className="flex flex-wrap gap-2">
            <Button
              variant="outline"
              className="h-10 flex-1 text-base"
              disabled={disabled || installing || !usable}
              onClick={() => void install()}
            >
              {installing ? (
                <Loader2 className="animate-spin" data-icon="inline-start" />
              ) : (
                <Check data-icon="inline-start" />
              )}
              Use this TES3MP
            </Button>
            {needed ? null : (
              <Button
                variant="secondary"
                className="h-10 text-base"
                disabled={installing}
                onClick={close}
              >
                <X data-icon="inline-start" />
                Cancel
              </Button>
            )}
          </div>
        </>
      ) : (
        <Button
          variant="outline"
          className="h-10 w-full text-base"
          disabled={disabled}
          onClick={() => setOpened(true)}
        >
          <Replace data-icon="inline-start" />
          Choose another TES3MP
        </Button>
      )}
    </div>
  );
}
