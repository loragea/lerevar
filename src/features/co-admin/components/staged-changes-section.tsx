import { Button } from "@/components/ui/button";
import {
  CO_ADMIN_TEXT_CLASS,
  ConfirmButton,
  Section,
} from "@/features/co-admin/components/co-admin-ui";
import type { ApplyChanges, ManagedServer, StagedPackage } from "@/types";
import { Check, Loader2, Undo2 } from "lucide-react";
import { useRef, type ReactNode } from "react";

/** What an apply would change, and the buttons to do it or to forget it. */
export function StagedChangesSection({
  server,
  applying,
  discarding,
  disabled,
  onApply,
  onDiscard,
}: {
  server: ManagedServer;
  applying: boolean;
  discarding: boolean;
  disabled: boolean;
  /** `seen` names the state that was on the screen ({@link ManagedServer}). */
  onApply: (seen: string) => void;
  onDiscard: (seen: string) => void;
}) {
  // What the co-admin was asked about. The page behind the question may change.
  const asked = useRef("");

  if (!server.status.pendingChanges) {
    return (
      <Section
        title="Changes"
        description="Nothing is waiting. What you change above is collected here first, and reaches the players only when you apply it."
      />
    );
  }

  return (
    <Section
      title="Changes"
      description="These changes wait on the host. Players do not get them before somebody applies them. Every co-admin of this server sees them, and adds to them."
    >
      <ul className="flex flex-col gap-2 rounded-lg border border-accent/30 bg-background/30 px-4 py-3">
        <ChangeList changes={server.changes} />
      </ul>
      <div className="flex flex-wrap gap-2">
        <Button
          variant="launch"
          className="h-10 flex-1 text-base"
          disabled={disabled}
          onClick={() => onApply(server.seen)}
        >
          {applying ? (
            <Loader2 className="animate-spin" data-icon="inline-start" />
          ) : (
            <Check data-icon="inline-start" />
          )}
          {applying ? "Applying…" : "Apply for all players"}
        </Button>
        <ConfirmButton
          title="Throw the changes away?"
          description="Everything in the list is forgotten, with the archives that were uploaded for it, and with what other co-admins have added. The server stays as it is."
          confirm="Throw away"
          onAsk={() => {
            asked.current = server.seen;
          }}
          onConfirm={() => onDiscard(asked.current)}
          trigger={
            <Button
              variant="outline"
              className="h-10 text-base"
              disabled={disabled}
            >
              {discarding ? (
                <Loader2 className="animate-spin" data-icon="inline-start" />
              ) : (
                <Undo2 data-icon="inline-start" />
              )}
              Throw away
            </Button>
          }
        />
      </div>
      {applying ? (
        <p className={CO_ADMIN_TEXT_CLASS}>
          The host puts the mods in place and reads through them. With large
          mods this takes minutes. It goes on if you leave this page.
        </p>
      ) : null}
    </Section>
  );
}

function ChangeList({ changes }: { changes: ApplyChanges }) {
  const rows: ReactNode[] = [];
  const names = (label: string, list: string[]) => {
    if (list.length > 0) {
      rows.push(<Change key={label} label={label} items={list} />);
    }
  };
  const uploads = (label: string, list: StagedPackage[]) =>
    names(
      label,
      list.map(({ name, stagedBy }) => `${name} (uploaded by ${stagedBy})`),
    );

  uploads("New", changes.added);
  uploads("Replaced", changes.replaced);
  names("Removed", changes.removed);
  names("Turned on", changes.enabled);
  names("Turned off", changes.disabled);
  names("Moved", changes.moved);
  names(
    "Plugins turned on",
    changes.pluginsEnabled.map(({ plugin }) => plugin),
  );
  names(
    "Plugins turned off",
    changes.pluginsDisabled.map(({ plugin }) => plugin),
  );
  if (changes.pluginsReordered) {
    rows.push(
      <Change
        key="order"
        label="Plugin order"
        items={["The game loads the plugins in another order"]}
      />,
    );
  }
  if (rows.length > 0) return rows;
  return (
    <li className={CO_ADMIN_TEXT_CLASS}>
      The waiting changes add up to nothing: the server would stay as it is.
    </li>
  );
}

export function Change({ label, items }: { label: string; items: string[] }) {
  return (
    <li className="grid gap-x-3 sm:grid-cols-[10rem_1fr]">
      <span className="font-display text-sm tracking-[0.1em] text-accent uppercase">
        {label}
      </span>
      <span className="font-serif text-base break-words text-foreground/85">
        {items.join(", ")}
      </span>
    </li>
  );
}
