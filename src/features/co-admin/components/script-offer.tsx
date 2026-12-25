import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { QUIET_TEXT_CLASS } from "@/features/co-admin/components/script-ui";
import {
  presenceOf,
  withKept,
  withoutAdded,
  type ScriptDraft,
} from "@/features/co-admin/lib/script-draft";
import type { AdminServerScript } from "@/types";
import { Loader2, Plus } from "lucide-react";
import type { ReactNode } from "react";

/** One script that can be added, with what there is of it and the way to change that. */
export function ScriptOffer({
  script,
  scripts,
  draft,
  whyNot,
  adding = false,
  disabled = false,
  onAdd,
  onDraft,
  children,
}: {
  script: { name: string; source: string; path: string };
  scripts: AdminServerScript[];
  draft: ScriptDraft;
  /** Why it cannot be added, in a few words. */
  whyNot: string | null;
  adding?: boolean;
  disabled?: boolean;
  onAdd: () => void;
  onDraft: (draft: ScriptDraft) => void;
  children: ReactNode;
}) {
  const { name } = script;
  const presence = presenceOf(scripts, draft, script);
  const says = {
    chosen: null,
    leaving: null,
    there: "The server has it",
    another: "Another script of this name is there",
    none: whyNot,
  }[presence];
  const isChosen = presence === "chosen";
  const [label, act] = isChosen
    ? ["Take it off", () => onDraft(withoutAdded(draft, name))]
    : presence === "leaving"
      ? ["Keep it", () => onDraft(withKept(scripts, draft, name))]
      : [adding ? "Adding…" : "Add", onAdd];

  return (
    <li
      className={`flex flex-col gap-1 rounded-lg border px-3 py-3 ${
        isChosen
          ? "border-accent/60 bg-accent/5"
          : "border-border/50 bg-background/30"
      }`}
    >
      <div className="flex flex-wrap items-start gap-x-3 gap-y-2">
        <h3 className="min-w-0 flex-1 basis-40 font-serif text-lg leading-tight break-words">
          {name}
          {isChosen ? (
            <Badge className="ml-2 align-middle">Chosen</Badge>
          ) : null}
        </h3>
        {says ? (
          <span className={`py-1 ${QUIET_TEXT_CLASS}`}>{says}</span>
        ) : (
          <Button
            size="sm"
            variant={presence === "none" ? "default" : "outline"}
            disabled={disabled}
            aria-label={`${label}: ${name}`}
            onClick={act}
          >
            {adding ? (
              <Loader2 className="animate-spin" data-icon="inline-start" />
            ) : presence === "none" ? (
              <Plus data-icon="inline-start" />
            ) : null}
            {label}
          </Button>
        )}
      </div>
      {children}
    </li>
  );
}
