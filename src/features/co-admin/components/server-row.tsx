import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ConfirmButton } from "@/features/co-admin/components/co-admin-ui";
import { CopyAddressButton } from "@/features/co-admin/components/copy-address";
import type { ServersAction } from "@/features/co-admin/hooks/use-host-servers";
import type { AdminServerState, HostServer } from "@/types";
import { ChevronRight, Loader2, RotateCcw, Trash2 } from "lucide-react";
import type { ReactNode } from "react";
import { Link } from "wouter";

const NOTE = "font-serif text-sm leading-relaxed text-foreground/75";

/** What an error is about. In another state nobody has tried anything. */
const FAILED: Partial<Record<AdminServerState, string>> = {
  running: "The game's last start failed",
  failed: "The host could not start it",
};

/** What is going on, or what the co-admin can do about it. */
const STATE_NOTES: Partial<Record<AdminServerState, string>> = {
  making:
    "The host copies the mods and reads through them. With large mods this takes minutes. It goes on if you close Lerevar.",
  starting: "The host reads through its mods. Players can join in a while.",
  notStarted: "The server's owner has added it, and it has not been started.",
};

export type ServerDeed = "remove" | "restore" | "purge";

/** One server in the list, with what can be done to it from there. */
export function ServerRow({
  server,
  href,
  action,
  onDo,
}: {
  server: HostServer;
  /** The page to change it on. */
  href: string;
  /** What is being done to some server of the host. */
  action: ServersAction | null;
  onDo: (deed: ServerDeed, server: HostServer) => void;
}) {
  const { displayName, address, state, error } = server;
  const deed = action?.name === server.name ? action.kind : null;
  const head = (
    <>
      <p className="min-w-0 flex-1 font-display text-lg break-words text-foreground">
        {displayName}
      </p>
      <StateBadge server={server} />
    </>
  );

  return (
    <li className="relative flex flex-col gap-2 rounded-lg border border-border/50 bg-background/30 px-4 py-3 text-left">
      {state === "running" && address ? (
        <Link
          href={href}
          // The whole box opens the server; the button in it lies on top.
          className="group flex items-center gap-3 after:absolute after:inset-0 after:rounded-lg hover:after:bg-accent/5"
        >
          {head}
          <ChevronRight className="size-5 shrink-0 text-accent/70 group-hover:text-accent" />
        </Link>
      ) : (
        <div className="flex items-center gap-3">{head}</div>
      )}

      {address ? (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
          <p className="min-w-0 flex-1 basis-60 font-mono text-sm break-all text-foreground/65">
            {address}
          </p>
          {state === "removed" ? null : (
            <div className="relative z-10">
              <CopyAddressButton address={address} />
            </div>
          )}
        </div>
      ) : null}

      {STATE_NOTES[state] ? <p className={NOTE}>{STATE_NOTES[state]}</p> : null}
      {error || state === "failed" ? (
        <p className={`${NOTE} break-words`}>
          {FAILED[state]
            ? `${FAILED[state]}${error ? `: ${error}` : "."}`
            : error}
        </p>
      ) : null}
      {state === "removed" ? <Removed server={server} /> : null}

      {address && !server.first ? (
        <Deeds
          server={server}
          deed={deed}
          disabled={action !== null}
          onDo={onDo}
        />
      ) : null}
    </li>
  );
}

function StateBadge({
  server: { state, gameServerRunning },
}: {
  server: HostServer;
}) {
  switch (state) {
    case "running":
      if (gameServerRunning === false) {
        return <Badge variant="destructive">Game not running</Badge>;
      }
      return (
        <Badge className="border-emerald-500/40 bg-emerald-500/15 text-foreground">
          Running
        </Badge>
      );
    case "making":
    case "starting":
      return (
        <Badge variant="outline">
          <Loader2 className="animate-spin" data-icon="inline-start" />
          {state === "making" ? "Being made" : "Starting"}
        </Badge>
      );
    case "failed":
      return <Badge variant="destructive">Failed</Badge>;
    case "notStarted":
      return <Badge variant="outline">Not started</Badge>;
    case "removed":
      return <Badge variant="outline">Removed</Badge>;
  }
}

const day = (time: string) => new Date(time).toLocaleDateString();

function Removed({
  server: { removedAt, removedBy, deletable, deletableFrom },
}: {
  server: HostServer;
}) {
  return (
    <p className={`${NOTE} break-words`}>
      Removed{removedBy ? ` by ${removedBy}` : null}
      {removedAt ? ` on ${day(removedAt)}` : null}.
      {!deletable && deletableFrom
        ? ` It can be deleted for good from ${new Date(deletableFrom).toLocaleString()} on.`
        : null}
    </p>
  );
}

/** Restore, remove and delete, as far as the state of the server allows it. */
function Deeds({
  server,
  deed,
  disabled,
  onDo,
}: {
  server: HostServer;
  /** What is being done to this one. */
  deed: ServersAction["kind"] | null;
  disabled: boolean;
  onDo: (deed: ServerDeed, server: HostServer) => void;
}) {
  const { state, deletable } = server;
  const buttons: ReactNode[] = [];
  if (state === "removed" || state === "failed" || state === "notStarted") {
    buttons.push(
      <Button
        key="restore"
        variant="outline"
        size="sm"
        disabled={disabled}
        onClick={() => onDo("restore", server)}
      >
        {deed === "restore" ? (
          <Loader2 className="animate-spin" data-icon="inline-start" />
        ) : (
          <RotateCcw data-icon="inline-start" />
        )}
        {deed === "restore"
          ? "Starting…"
          : state === "removed"
            ? "Restore"
            : state === "failed"
              ? "Try again"
              : "Start"}
      </Button>,
    );
  }
  if (state === "failed" || state === "notStarted") {
    buttons.push(
      <RemoveServerButton
        key="remove"
        server={server}
        size="sm"
        removing={deed === "remove"}
        disabled={disabled}
        onRemove={() => onDo("remove", server)}
      />,
    );
  }
  if (deletable) {
    buttons.push(
      <ConfirmButton
        key="purge"
        title={`Delete “${server.displayName}” for good?`}
        description="Its world, its characters and its mods are deleted from the host. Nobody can bring them back."
        confirm="Delete for good"
        typed={server.name}
        onConfirm={() => onDo("purge", server)}
        trigger={
          <Button variant="destructive" size="sm" disabled={disabled}>
            {deed === "purge" ? (
              <Loader2 className="animate-spin" data-icon="inline-start" />
            ) : (
              <Trash2 data-icon="inline-start" />
            )}
            {deed === "purge" ? "Deleting…" : "Delete for good"}
          </Button>
        }
      />,
    );
  }
  if (buttons.length === 0) return null;
  return <div className="flex flex-wrap gap-2">{buttons}</div>;
}

/** Removes a server, once it is confirmed with its name. */
export function RemoveServerButton({
  server,
  size,
  removing,
  disabled,
  onRemove,
}: {
  server: HostServer;
  size?: "sm";
  removing: boolean;
  disabled: boolean;
  onRemove: () => void;
}) {
  return (
    <ConfirmButton
      title={`Remove “${server.displayName}”?`}
      description="The game stops and throws out everybody who is playing, and nobody can join any more. Nothing is deleted: you can restore the server with its world as it was."
      confirm="Remove"
      typed={server.name}
      onConfirm={onRemove}
      trigger={
        <Button
          variant="outline"
          size={size}
          className={size ? undefined : "h-10 w-fit text-base"}
          disabled={disabled}
        >
          {removing ? (
            <Loader2 className="animate-spin" data-icon="inline-start" />
          ) : (
            <Trash2 data-icon="inline-start" />
          )}
          {removing ? "Removing…" : "Remove the server"}
        </Button>
      }
    />
  );
}
