import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  CO_ADMIN_TEXT_CLASS,
  ConfirmButton,
  Notice,
  Section,
} from "@/features/co-admin/components/co-admin-ui";
import type { AdminStatus } from "@/types";
import { Loader2, RotateCcw } from "lucide-react";

/** Restarts the game, once it is confirmed that everybody is thrown out. */
export function RestartButton({
  restarting,
  disabled,
  onRestart,
}: {
  restarting: boolean;
  disabled: boolean;
  onRestart: () => void;
}) {
  return (
    <ConfirmButton
      title="Restart the game server?"
      description="This throws out everybody who is playing. They can connect again as soon as the server is back, which takes a moment. Tell them first."
      confirm="Restart now"
      onConfirm={onRestart}
      trigger={
        <Button
          variant="outline"
          className="h-10 w-fit text-base"
          disabled={disabled}
        >
          {restarting ? (
            <Loader2 className="animate-spin" data-icon="inline-start" />
          ) : (
            <RotateCcw data-icon="inline-start" />
          )}
          {restarting ? "Restarting…" : "Restart the game server"}
        </Button>
      }
    />
  );
}

export function GameServerSection({
  status,
  restarting,
  disabled,
  onRestart,
}: {
  status: AdminStatus;
  restarting: boolean;
  disabled: boolean;
  onRestart: () => void;
}) {
  const running = status.tes3mpServerRunning;
  const startedAt = status.tes3mpServerStartedAt;
  const down = status.tes3mpServerDown;

  const restart = (
    <RestartButton
      restarting={restarting}
      disabled={disabled}
      onRestart={onRestart}
    />
  );

  return (
    <Section title="Game server">
      <div className="flex flex-wrap items-center gap-3">
        {running === null ? (
          <Badge variant="outline">Not run by this host</Badge>
        ) : running ? (
          <Badge className="border-emerald-500/40 bg-emerald-500/15 text-foreground">
            Running
          </Badge>
        ) : (
          <Badge variant="destructive">Not running</Badge>
        )}
        {running && startedAt ? (
          <span className={CO_ADMIN_TEXT_CLASS}>
            since {new Date(startedAt).toLocaleString()}
          </span>
        ) : null}
      </div>

      {down ? (
        <Notice>
          <p>
            The game server has been down since{" "}
            {new Date(down.since).toLocaleString()}, and the host keeps trying
            to start it. Players can still sync mods.
          </p>
          {down.lastStartError ? (
            <p className="break-words">
              The last start failed: {down.lastStartError}
            </p>
          ) : null}
        </Notice>
      ) : null}

      {!status.hosting ? (
        <Notice>
          <p>
            The host does not hand out mods at the moment, so players cannot
            sync. Its owner has to look at it.
          </p>
        </Notice>
      ) : null}

      {status.tes3mpPluginListStale ? (
        <Notice>
          <p>
            The game server still runs with the mod list from before the last
            apply. Players who have the new mods may not get in until it is
            restarted.
          </p>
          {restart}
        </Notice>
      ) : running === null ? null : (
        restart
      )}
    </Section>
  );
}
