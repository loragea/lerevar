import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Progress } from "@/components/ui/progress";
import { Section } from "@/features/co-admin/components/co-admin-ui";
import {
  useCoAdminUploads,
  type CoAdminUpload,
} from "@/features/co-admin/context/upload-context";
import type { ServerPlace } from "@/features/co-admin/lib/co-admin-api";
import { formatByteSize } from "@/lib/format";
import type { ManagedServer } from "@/types";
import { Loader2, Plus, RotateCcw, Upload, X } from "lucide-react";
import { useEffect, useMemo, useRef, type ReactNode } from "react";

const NOTE = "font-serif text-sm leading-relaxed";

const sameName = (a: string, b: string) =>
  a.trim().toLowerCase() === b.trim().toLowerCase();

export function UploadSection({
  place,
  server,
  onNews,
}: {
  place: ServerPlace;
  server: ManagedServer;
  /** The host has staged another upload, or may have. */
  onNews: () => void;
}) {
  const { uploads, choose, start, rename, retry, cancel, dismiss } =
    useCoAdminUploads(place);

  const arrived = uploads.filter(
    ({ state, endUnknown }) => state === "done" || endUnknown,
  ).length;
  const arrivedBefore = useRef(arrived);
  useEffect(() => {
    if (arrived > arrivedBefore.current) onNews();
    arrivedBefore.current = arrived;
  }, [arrived, onNews]);

  // What the host said about an upload is true until it is applied, thrown away
  // or replaced, which another co-admin may do.
  const stagedAt = useMemo(
    () =>
      new Set(
        server.status.pendingChanges?.staged.map(
          (staged) => `${staged.name}/${staged.stagedAt}`,
        ),
      ),
    [server],
  );
  const wasStaged = useRef(new Set<string>());
  useEffect(() => {
    for (const { id, staged } of uploads) {
      if (!staged) continue;
      if (stagedAt.has(`${staged.name}/${staged.stagedAt}`)) {
        wasStaged.current.add(id);
      } else if (wasStaged.current.has(id)) {
        dismiss(id);
      }
    }
  }, [uploads, stagedAt, dismiss]);

  const chosen = uploads.filter(
    ({ state, archive }) => state === "chosen" && !archive.problem,
  );
  const named = chosen.every(
    (upload) =>
      upload.packageName.trim() &&
      !chosen.some(
        (other) =>
          other !== upload && sameName(other.packageName, upload.packageName),
      ),
  );

  return (
    <Section
      title="Upload mods"
      description="Choose the archives as you downloaded them, as .zip, .7z, .rar or .tar.gz. Each becomes one package on the server. To update a mod, upload it under the name it has there."
    >
      {uploads.length > 0 ? (
        <ul className="flex flex-col gap-2">
          {uploads.map((upload) => (
            <UploadRow
              key={upload.id}
              upload={upload}
              replaces={server.packages.some(({ entry }) =>
                sameName(entry.relativeDir, upload.packageName),
              )}
              twice={chosen.some(
                (other) =>
                  other !== upload &&
                  upload.state === "chosen" &&
                  sameName(other.packageName, upload.packageName),
              )}
              onRename={(name) => rename(upload.id, name)}
              onRetry={() => retry(upload.id)}
              onCancel={() => cancel(upload.id)}
              onDismiss={() => dismiss(upload.id)}
            />
          ))}
        </ul>
      ) : null}
      <div className="flex flex-wrap gap-2">
        <Button
          variant="outline"
          className="h-10 flex-1 text-base"
          onClick={() => void choose(place)}
        >
          <Plus data-icon="inline-start" />
          {uploads.length > 0 ? "Choose more" : "Choose archives"}
        </Button>
        {chosen.length > 0 ? (
          <Button
            variant="launch"
            className="h-10 flex-1 text-base"
            disabled={!named}
            onClick={() => start(place)}
          >
            <Upload data-icon="inline-start" />
            {chosen.length === 1 ? "Upload" : `Upload all ${chosen.length}`}
          </Button>
        ) : null}
      </div>
    </Section>
  );
}

function UploadRow({
  upload,
  replaces,
  twice,
  onRename,
  onRetry,
  onCancel,
  onDismiss,
}: {
  upload: CoAdminUpload;
  replaces: boolean;
  twice: boolean;
  onRename: (name: string) => void;
  onRetry: () => void;
  onCancel: () => void;
  onDismiss: () => void;
}) {
  const { archive, state, packageName } = upload;
  const active = state === "sending" || state === "waiting";

  return (
    <li className="flex flex-col gap-2 rounded-lg border border-border/50 bg-background/30 px-3 py-3">
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <p className="font-mono text-sm break-all">{archive.fileName}</p>
          <p className="font-serif text-sm text-foreground/60">
            {formatByteSize(archive.sizeBytes)}
          </p>
        </div>
        {state === "failed" || state === "cancelled" ? (
          <Button size="sm" variant="outline" onClick={onRetry}>
            <RotateCcw data-icon="inline-start" />
            Try again
          </Button>
        ) : null}
        {active ? (
          upload.allSent ? null : (
            <Button size="sm" variant="outline" onClick={onCancel}>
              Cancel
            </Button>
          )
        ) : (
          <Button
            size="icon-sm"
            variant="outline"
            aria-label={`Take ${archive.fileName} off the list`}
            onClick={onDismiss}
          >
            <X />
          </Button>
        )}
      </div>

      {state === "chosen" && archive.problem ? (
        <p className={`${NOTE} text-destructive`}>{archive.problem}</p>
      ) : null}
      {state === "chosen" && !archive.problem ? (
        <label className="flex flex-col gap-1">
          <span className="font-serif text-sm text-foreground/65">
            Name on the server
          </span>
          <Input
            value={packageName}
            spellCheck={false}
            onChange={(event) => onRename(event.target.value)}
          />
          {twice ? (
            <span className={`${NOTE} text-destructive`}>
              Another archive in this list has the same name.
            </span>
          ) : replaces ? (
            <span className={`${NOTE} text-accent`}>
              This replaces the package with that name.
            </span>
          ) : null}
        </label>
      ) : null}
      {state === "waiting" ? (
        <p className={`${NOTE} text-foreground/65`}>Waiting for its turn.</p>
      ) : null}
      {state === "sending" ? <Sending upload={upload} /> : null}
      {state === "cancelled" ? (
        <p className={`${NOTE} text-foreground/65`}>
          Cancelled. The host has kept nothing of it.
        </p>
      ) : null}
      {state === "failed" ? (
        <p className={`${NOTE} break-words text-destructive`}>
          {upload.problem}
        </p>
      ) : null}
      {state === "done" ? <Staged upload={upload} /> : null}
    </li>
  );
}

function Sending({ upload }: { upload: CoAdminUpload }) {
  const total = upload.totalBytes || upload.archive.sizeBytes;
  const percent = total > 0 ? (upload.doneBytes / total) * 100 : 0;
  if (upload.allSent) {
    return (
      <p className={`${NOTE} flex items-center gap-2 text-foreground/75`}>
        <Loader2 className="size-4 animate-spin" />
        Sent. The host is unpacking it.
      </p>
    );
  }
  return (
    <div className="flex flex-col gap-1">
      <Progress value={percent} className="h-2" />
      <p className={`${NOTE} text-foreground/75`}>
        {upload.step === "repacking"
          ? "Making a .zip of it, which is what the host takes: "
          : null}
        {formatByteSize(upload.doneBytes)} of {formatByteSize(total)} (
        {Math.floor(percent)}%)
      </p>
    </div>
  );
}

/** What the host found in the archive. */
function Staged({ upload }: { upload: CoAdminUpload }) {
  const staged = upload.staged;
  if (!staged) return null;
  const plugins: ReactNode =
    staged.plugins.length > 0 ? (
      <>
        Its plugins:{" "}
        <span className="font-mono text-xs">{staged.plugins.join(", ")}</span>
      </>
    ) : (
      "It has no plugins, only files that take the place of the game's own."
    );
  return (
    <div className={`${NOTE} flex flex-col gap-1 text-foreground/80`}>
      <p className="flex flex-wrap items-center gap-2">
        <Badge variant="outline" className="uppercase">
          {staged.kind}
        </Badge>
        <span className="break-words">
          {staged.name} is on the host.{" "}
          {staged.replacesExisting
            ? "It replaces the package with that name once it is applied."
            : "It is new, and comes in once it is applied."}
        </span>
      </p>
      <p className="break-words">{plugins}</p>
    </div>
  );
}
