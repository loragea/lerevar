import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import type { UnreadableConfig } from "@/types";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

/** Says that the app started without the settings it had, and where they are. */
export function UnreadableConfigDialog() {
  const [unreadable, setUnreadable] = useState<UnreadableConfig | null>(null);

  useEffect(() => {
    if (!isTauri()) return;
    invoke<UnreadableConfig | null>("get_unreadable_config")
      .then(setUnreadable)
      .catch(console.error);
  }, []);

  if (!unreadable) return null;

  return (
    <AlertDialog open onOpenChange={(open) => !open && setUnreadable(null)}>
      <AlertDialogContent className="data-[size=default]:max-w-md data-[size=default]:sm:max-w-lg">
        <AlertDialogHeader className="text-left">
          <AlertDialogTitle className="font-display text-xl tracking-[0.06em]">
            Your settings could not be read
          </AlertDialogTitle>
          <AlertDialogDescription asChild>
            <div className="space-y-3 text-left text-sm leading-relaxed text-muted-foreground">
              <p>
                Lerevar starts as if it were new and does not list your
                instances. Their mods, saves and other files are untouched.
              </p>
              <p>Your old settings are kept in this file:</p>
              <p className="font-mono text-xs text-foreground/75 break-all">
                {unreadable.keptAt}
              </p>
              <p>What is wrong with it:</p>
              <p className="font-mono text-xs text-foreground/75 break-all">
                {unreadable.reason}
              </p>
              <p>
                To get them back, close Lerevar, repair the file or take one
                from a backup, and save it in the same folder as config.json.
                The file holds the passwords of your servers, so do not post it
                anywhere.
              </p>
            </div>
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogAction onClick={() => setUnreadable(null)}>
            Start without them
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
