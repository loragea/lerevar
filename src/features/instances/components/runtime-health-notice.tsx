import { Button } from "@/components/ui/button";
import { useBackgroundOperation } from "@/features/instances/context/background-operation-context";
import {
  packagesByFamily,
  withoutPackage,
} from "@/features/instances/lib/missing-packages";
import type { RuntimeHealth } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, Loader2, RefreshCw, X } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";

const putAwayKey = (instanceId: string) =>
  `lerevar-runtime-notice-${instanceId}`;

/** Tells one trouble from another, so that a new one is shown again. */
const troubleOf = (health: RuntimeHealth) =>
  [
    ...health.missingLibraries.map(({ soname }) => soname),
    ...health.glibcRequirements,
    health.missingLibraries.length > 0 ? "" : (health.reason ?? ""),
  ].join(" ");

/**
 * Says that the installed TES3MP cannot start on this computer, and what to do.
 *
 * It asks each time the page opens and after another TES3MP was installed, so it
 * stays until the trouble is gone or the player puts it away.
 */
export function RuntimeHealthNotice({ instanceId }: { instanceId: string }) {
  const replacing = useBackgroundOperation().isRunning("updateRuntime");
  const [trouble, setTrouble] = useState<RuntimeHealth | null>(null);
  const [checking, setChecking] = useState(false);

  const check = useCallback(async () => {
    const health = await invoke<RuntimeHealth>("check_instance_runtime", {
      instanceId,
    });
    return health.status === "failed" ? health : null;
  }, [instanceId]);

  useEffect(() => {
    if (replacing) return;
    let gone = false;
    check()
      .then((found) => {
        if (gone) return;
        const putAway = localStorage.getItem(putAwayKey(instanceId));
        setTrouble(found && troubleOf(found) !== putAway ? found : null);
      })
      .catch(() => undefined);
    return () => {
      gone = true;
    };
  }, [check, instanceId, replacing]);

  if (!trouble) return null;

  const checkAgain = async () => {
    setChecking(true);
    try {
      const found = await check();
      setTrouble(found);
      if (found) toast.warning("TES3MP still cannot start.");
      else toast.success("TES3MP can start now.");
    } catch (error) {
      toast.error(String(error));
    } finally {
      setChecking(false);
    }
  };

  const putAway = () => {
    localStorage.setItem(putAwayKey(instanceId), troubleOf(trouble));
    setTrouble(null);
  };

  return (
    <div className="flex flex-col gap-3 rounded-lg border border-destructive/40 bg-destructive/10 p-4">
      <div className="flex items-start gap-2 font-serif text-sm leading-relaxed text-destructive">
        <AlertTriangle className="mt-0.5 size-4 shrink-0" />
        <div className="flex min-w-0 flex-col gap-2 wrap-anywhere">
          <WhatIsWrong health={trouble} />
        </div>
      </div>
      <div className="flex flex-wrap gap-2">
        <Button
          variant="outline"
          className="h-10 flex-1 text-base"
          disabled={checking || replacing}
          onClick={() => void checkAgain()}
        >
          {checking ? (
            <Loader2 className="animate-spin" data-icon="inline-start" />
          ) : (
            <RefreshCw data-icon="inline-start" />
          )}
          Check again
        </Button>
        <Button
          variant="secondary"
          className="h-10 text-base"
          disabled={checking}
          onClick={putAway}
        >
          <X data-icon="inline-start" />
          Put away
        </Button>
      </div>
    </div>
  );
}

function WhatIsWrong({ health }: { health: RuntimeHealth }) {
  const { missingLibraries, glibcRequirements, reason } = health;
  const unknown = withoutPackage(missingLibraries);

  return (
    <>
      {missingLibraries.length > 0 ? (
        <>
          <p>
            TES3MP cannot start yet: this computer lacks something it needs.
            Install these packages with your system&apos;s package manager, then
            press Check again.
          </p>
          <dl className="flex flex-col gap-1">
            {packagesByFamily(missingLibraries).map(({ name, packages }) => (
              <div key={name}>
                <dt className="inline">{name}: </dt>
                <dd className="inline font-mono text-xs select-text">
                  {packages.join(" ")}
                </dd>
              </div>
            ))}
          </dl>
          {unknown.length > 0 ? (
            <p>
              Lerevar does not know the package for{" "}
              <span className="font-mono text-xs select-text">
                {unknown.join(" ")}
              </span>
              . Search your distribution for it.
            </p>
          ) : null}
        </>
      ) : null}
      {glibcRequirements.length > 0 ? (
        <p>
          This TES3MP needs a newer system than this one (
          {glibcRequirements.join(", ")}). No package helps: choose a TES3MP
          made for your distribution below, or upgrade the system.
        </p>
      ) : null}
      {missingLibraries.length === 0 && glibcRequirements.length === 0 ? (
        <p>
          TES3MP cannot start on this computer: {reason ?? "no reason given"}.
        </p>
      ) : null}
    </>
  );
}
