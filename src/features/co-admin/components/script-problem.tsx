import { Button } from "@/components/ui/button";
import {
  ConfirmButton,
  Notice,
} from "@/features/co-admin/components/co-admin-ui";
import { ProgramText } from "@/features/co-admin/components/script-ui";
import type { ServerScripts } from "@/features/co-admin/hooks/use-server-scripts";
import {
  NO_CHANGES,
  isEmpty,
  leaving,
  withRemoved,
} from "@/features/co-admin/lib/script-draft";
import { toGoBackTo } from "@/features/co-admin/lib/earlier-scripts";
import { listed, timeOf } from "@/features/co-admin/lib/script-words";
import { Loader2, PowerOff, Undo2 } from "lucide-react";

const THROWS_OUT =
  "Then the game server is restarted, which throws out anybody who is playing.";

/** On top of the page when a script has stopped the game, with the two ways out. */
export function ScriptProblem({
  scripts,
  running,
  restarting,
  disabled,
  onRestart,
}: {
  scripts: ServerScripts;
  /** Whether the game server runs again. */
  running: boolean;
  restarting: boolean;
  disabled: boolean;
  onRestart: () => void;
}) {
  const now = scripts.scripts;
  if (!now?.problem) return null;
  const { script, error, at } = now.problem;
  const { action } = scripts;
  const has = now.scripts.some(({ name }) => name === script);
  const others = [
    ...leaving(now.scripts, withRemoved(NO_CHANGES, script)),
  ].filter((name) => name !== script);
  const before = toGoBackTo(now.earlier);
  const blocked = disabled || action !== null;

  const then = async (done: Promise<boolean>) => {
    if (await done) onRestart();
  };

  return (
    <Notice>
      <p className="break-words">
        The game stopped at {timeOf(at)} because of the script{" "}
        <strong>{script}</strong>.{" "}
        {running
          ? "It runs again, but the same can happen at any time."
          : "The host keeps trying to start it."}
      </p>
      <ProgramText>{error}</ProgramText>
      <div className="flex flex-wrap gap-2">
        {has && now.canChange ? (
          <ConfirmButton
            title={`Turn ${script} off?`}
            description={`The server goes on without ${script}${
              others.length > 0
                ? `, and without ${listed(others)}, which came with it or need it`
                : ""
            }. ${THROWS_OUT}`}
            confirm="Turn it off and restart"
            onConfirm={() => void then(scripts.turnOff(script))}
            trigger={
              <Button
                variant="launch"
                className="h-10 text-sm"
                disabled={blocked}
              >
                {action === "turnOff" || restarting ? (
                  <Loader2 className="animate-spin" data-icon="inline-start" />
                ) : (
                  <PowerOff data-icon="inline-start" />
                )}
                Turn it off and restart
              </Button>
            }
          />
        ) : null}
        {before ? (
          <ConfirmButton
            title="Back to the scripts from before?"
            description={`The server gets back what was chosen on ${timeOf(before.at)}: ${
              listed(before.scripts) || "no scripts"
            }, with the settings of that time. ${
              before === now.earlier[0]
                ? ""
                : "What was chosen after that is passed over, because a script stopped the game with it or it cannot be chosen any more. "
            }${
              isEmpty(scripts.draft)
                ? ""
                : "Your changes that you have not sent are forgotten. "
            }${THROWS_OUT}`}
            confirm="Go back and restart"
            onConfirm={() => void then(scripts.back(before.set))}
            trigger={
              <Button
                variant="outline"
                className="h-10 text-base"
                disabled={blocked}
              >
                {action === "back" ? (
                  <Loader2 className="animate-spin" data-icon="inline-start" />
                ) : (
                  <Undo2 data-icon="inline-start" />
                )}
                Back to the scripts from before
              </Button>
            }
          />
        ) : null}
        <Button
          variant="ghost"
          className="h-10 text-base"
          disabled={blocked}
          onClick={() => void scripts.dismiss()}
        >
          Leave it as it is
        </Button>
      </div>
      {action === "turnOff" ? (
        <p>The host tries the scripts without it first. That takes seconds.</p>
      ) : null}
    </Notice>
  );
}
