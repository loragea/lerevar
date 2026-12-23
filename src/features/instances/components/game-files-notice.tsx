import { Button } from "@/components/ui/button";
import { chooseMorrowindCopy } from "@/features/instances/lib/morrowind-picker";
import type { GameFilesProblem } from "@/types";
import { AlertTriangle, FolderOpen, Loader2 } from "lucide-react";
import { useState } from "react";

/** Whether the problem is with the player's files and not with the server. */
export function anotherCopyMayHelp(problem: GameFilesProblem): boolean {
  return problem.files.some((issue) => issue.fault !== "notSent");
}

/**
 * The player's own Morrowind files are not the ones this server needs.
 *
 * `problem.message` is core's: it names the files, the folder that was looked
 * in and what the player can do. The one of those things Lerevar can do for
 * them is the button. It is left out when only the server's owner can put the
 * problem right.
 */
export function GameFilesNotice({
  problem,
  disabled,
  onChosen,
}: {
  problem: GameFilesProblem;
  disabled?: boolean;
  /** Another copy of the game is in place: time to check again. */
  onChosen: () => void;
}) {
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const showChooser = anotherCopyMayHelp(problem);

  const chooseAnotherCopy = async () => {
    setError(null);
    setSaving(true);
    const failure = await chooseMorrowindCopy();
    setSaving(false);
    setError(failure);
    if (failure === null) onChosen();
  };

  return (
    <div className="flex flex-col gap-3 rounded-lg border border-destructive/40 bg-destructive/10 p-4">
      <div className="flex items-start gap-2 font-serif text-sm leading-relaxed text-destructive">
        <AlertTriangle className="mt-0.5 size-4 shrink-0" />
        <p className="min-w-0 break-words whitespace-pre-line">
          {problem.message}
        </p>
      </div>
      {showChooser ? (
        <>
          <Button
            type="button"
            variant="outline"
            className="h-10 w-full"
            disabled={disabled || saving}
            onClick={() => void chooseAnotherCopy()}
          >
            {saving ? (
              <Loader2 className="animate-spin" data-icon="inline-start" />
            ) : (
              <FolderOpen data-icon="inline-start" />
            )}
            Choose your copy of Morrowind
          </Button>
          <p className="font-serif text-sm text-foreground/60">
            Pick the file named Morrowind.esm, in the game's Data Files folder.
          </p>
        </>
      ) : null}
      {error ? (
        <p className="font-serif text-sm text-destructive">{error}</p>
      ) : null}
    </div>
  );
}
