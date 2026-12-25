import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { CO_ADMIN_TEXT_CLASS } from "@/features/co-admin/components/co-admin-ui";
import {
  Fold,
  NotRead,
  QUIET_TEXT_CLASS,
  ScriptDialog,
  Waiting,
  WebAddress,
} from "@/features/co-admin/components/script-ui";
import { useAnswer } from "@/features/co-admin/hooks/use-answer";
import {
  coAdminApi,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import type { ChosenVersion } from "@/features/co-admin/lib/script-draft";
import { versionName } from "@/features/co-admin/lib/script-words";
import type { AdminScriptChanges, AdminScriptVersion } from "@/types";
import { cn } from "@/lib/utils";
import { useCallback, useState } from "react";

/** The versions of one script, and what is different in the one that is picked. */
export function ScriptVersionDialog({
  place,
  script: { name, source, path },
  inUse,
  chosen,
  onChoose,
  onClose,
}: {
  place: ServerPlace;
  script: { name: string; source: string; path: string };
  /** The version that the server has, unless the script is new. */
  inUse: string | null;
  /** The version that the server is to get. */
  chosen: string;
  onChoose: (version: ChosenVersion) => void;
  onClose: () => void;
}) {
  const { hostId, address } = place;
  const {
    answer: versions,
    problem,
    again,
  } = useAnswer(
    useCallback(
      () => coAdminApi.scriptVersions({ hostId, address }, source, path),
      [hostId, address, source, path],
    ),
  );
  const [picked, setPicked] = useState(chosen);
  const at = (commit: string | null) =>
    versions?.findIndex((version) => version.commit === commit) ?? -1;
  const version = versions?.[at(picked)];
  // The list has the newest first. One that is not on it any more is older.
  const isOlder = at(inUse) >= 0 && at(picked) > at(inUse);

  return (
    <ScriptDialog
      title={`Versions of ${name}`}
      description="Newer is not always better: a new version can work in another way than the one your players know. The host tries it before the server gets it."
      onClose={onClose}
      foot={
        <>
          <Button variant="outline" className="h-9" onClick={onClose}>
            Cancel
          </Button>
          <Button
            className="h-9"
            disabled={!version || picked === chosen}
            onClick={() => {
              if (!version) return;
              onChoose(version);
              onClose();
            }}
          >
            Choose this version
          </Button>
        </>
      }
    >
      {problem ? (
        <NotRead message={problem.message} onRetry={again} />
      ) : !versions ? (
        <Waiting>Asking the host for the versions…</Waiting>
      ) : versions.length === 0 ? (
        <p className={CO_ADMIN_TEXT_CLASS}>The host knows of no versions.</p>
      ) : (
        <>
          <div
            role="radiogroup"
            aria-label="Version"
            className="flex max-h-72 min-h-32 shrink-0 flex-col overflow-y-auto rounded-lg border border-border/50"
          >
            {versions.map((item, place) => (
              <VersionRow
                key={item.commit}
                version={item}
                newest={place === 0}
                inUse={item.commit === inUse}
                picked={item.commit === picked}
                onPick={() => setPicked(item.commit)}
              />
            ))}
          </div>
          {versions.length >= 100 ? (
            <p className={QUIET_TEXT_CLASS}>Older ones are not listed.</p>
          ) : null}
          {inUse && version && picked !== inUse ? (
            <WhatIsDifferent
              place={place}
              source={source}
              path={path}
              from={isOlder ? picked : inUse}
              to={isOlder ? inUse : picked}
              isOlder={isOlder}
            />
          ) : null}
        </>
      )}
      <p className={QUIET_TEXT_CLASS}>
        From <WebAddress address={source} />
      </p>
    </ScriptDialog>
  );
}

function VersionRow({
  version,
  newest,
  inUse,
  picked,
  onPick,
}: {
  version: AdminScriptVersion;
  newest: boolean;
  inUse: boolean;
  picked: boolean;
  onPick: () => void;
}) {
  return (
    <label
      className={cn(
        "flex cursor-pointer items-start gap-3 border-b border-border/30 px-3 py-2 last:border-b-0 hover:bg-accent/5 has-focus-visible:bg-accent/10",
        picked && "bg-accent/10",
      )}
    >
      <input
        type="radio"
        name="version"
        className="mt-1.5 shrink-0 accent-[hsl(var(--accent))]"
        checked={picked}
        onChange={onPick}
      />
      <span className="min-w-0 flex-1">
        <span className="flex flex-wrap items-center gap-x-2 gap-y-1 font-serif text-base break-words">
          {versionName(version)}
          {inUse ? <Badge>In use</Badge> : null}
          {newest ? <Badge variant="outline">Newest</Badge> : null}
          {version.tried ? (
            <Badge variant="outline">Tried by Lerevar</Badge>
          ) : null}
        </span>
        <span className={`block break-words ${QUIET_TEXT_CLASS}`}>
          {version.message}
        </span>
      </span>
    </label>
  );
}

function WhatIsDifferent({
  place: { hostId, address },
  source,
  path,
  from,
  to,
  isOlder,
}: {
  place: ServerPlace;
  source: string;
  path: string;
  from: string;
  to: string;
  isOlder: boolean;
}) {
  const { answer, problem, again } = useAnswer(
    useCallback(
      () =>
        coAdminApi.scriptChanges(
          { hostId, address },
          { source, path, from, to },
        ),
      [hostId, address, source, path, from, to],
    ),
  );
  if (problem) return <NotRead message={problem.message} onRetry={again} />;
  if (!answer) return <Waiting>Asking the host what is different…</Waiting>;
  return (
    <div className="flex flex-col gap-3">
      <h3 className="font-display text-sm tracking-[0.15em] text-accent uppercase">
        {isOlder ? "What the server would lose" : "What is new"}
      </h3>
      {answer.versions.length > 0 ? (
        <ul className="flex list-disc flex-col gap-1 pl-5 font-serif text-base text-foreground/80">
          {answer.versions.map((version) => (
            <li key={version.commit} className="break-words">
              {version.message || "(the author wrote nothing)"}
            </li>
          ))}
        </ul>
      ) : (
        <p className={CO_ADMIN_TEXT_CLASS}>
          The author has written nothing about it.
        </p>
      )}
      <Fold title="Show what is different in the program itself">
        <Difference {...answer} isOlder={isOlder} />
      </Fold>
    </div>
  );
}

function Difference({
  difference,
  cut,
  isOlder,
}: AdminScriptChanges & { isOlder: boolean }) {
  return (
    <>
      <p className={QUIET_TEXT_CLASS}>
        Lines with a + are {isOlder ? "gone in the older version" : "new"},
        lines with a - are{" "}
        {isOlder ? "back in it" : "gone in the newer version"}.
      </p>
      <pre className="max-h-96 overflow-auto rounded-lg border border-border/50 bg-background/40 p-3 text-left font-mono text-xs leading-relaxed text-foreground/75">
        {difference.split("\n").map((line, number) => (
          <div
            key={number}
            className={cn(
              "min-h-4 w-max min-w-full",
              line.startsWith("+") && "bg-emerald-500/15 text-foreground",
              line.startsWith("-") && "bg-red-500/15 text-foreground",
            )}
          >
            {line}
          </div>
        ))}
      </pre>
      {cut ? (
        <p className={QUIET_TEXT_CLASS}>
          There is more. The host sends only the beginning.
        </p>
      ) : null}
    </>
  );
}
