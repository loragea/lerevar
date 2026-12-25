import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  AddScriptDialog,
  AskTheOwner,
  LookForNews,
} from "@/features/co-admin/components/add-script-dialog";
import {
  CO_ADMIN_TEXT_CLASS,
  ConfirmButton,
  Notice,
  Section,
} from "@/features/co-admin/components/co-admin-ui";
import { RestartButton } from "@/features/co-admin/components/game-server-section";
import { ScriptSettingsDialog } from "@/features/co-admin/components/script-settings-dialog";
import {
  Fold,
  LineForTheOwner,
  NotRead,
  ProgramText,
  QUIET_TEXT_CLASS,
  Waiting,
} from "@/features/co-admin/components/script-ui";
import { ScriptVersionDialog } from "@/features/co-admin/components/script-version-dialog";
import { Change } from "@/features/co-admin/components/staged-changes-section";
import { useScriptSources } from "@/features/co-admin/hooks/use-script-sources";
import type {
  Meanwhile,
  ServerScripts,
} from "@/features/co-admin/hooks/use-server-scripts";
import { keyOf, type ServerPlace } from "@/features/co-admin/lib/co-admin-api";
import type { EarlierScripts as EarlierSet } from "@/features/co-admin/lib/earlier-scripts";
import {
  addedThatNeed,
  isEmpty,
  leaving,
  withKept,
  withoutAdded,
  withRemoved,
  withSettings,
  withVersion,
  type AddedScript,
  type ScriptDraft,
} from "@/features/co-admin/lib/script-draft";
import {
  APPROVE_SUGGESTED,
  listed,
  timeOf,
  versionName,
} from "@/features/co-admin/lib/script-words";
import type { AdminServerScript, AdminServerScripts } from "@/types";
import { FlaskConical, Loader2, Plus, Undo2 } from "lucide-react";
import { useEffect, useState } from "react";

const DESCRIPTION =
  "Scripts add things to the game for everybody on the server: a bank, houses to buy, loot that comes back. Players have nothing to install for them, unless a script says so.";

/** The dialog that is open, if any. */
type Open =
  | { kind: "add" }
  | { kind: "settings"; name: string }
  | { kind: "version"; name: string }
  | null;

/** What somebody has asked for comes before what is only there for it. */
const inOrder = (scripts: AdminServerScript[]) => [
  ...scripts.filter(({ addedUnasked }) => !addedUnasked),
  ...scripts.filter(({ addedUnasked }) => addedUnasked),
];

/** What the server has in scripts, and the way to change that. */
export function ScriptsSection({
  place,
  scripts,
  asOf,
  restarting,
  disabled,
  onRestart,
}: {
  place: ServerPlace;
  scripts: ServerScripts;
  /** Changes when the sources are to be read again. */
  asOf: unknown;
  restarting: boolean;
  disabled: boolean;
  onRestart: () => void;
}) {
  const { scripts: now, unread, read } = scripts;
  if (now) {
    return (
      <Section title="Scripts" description={DESCRIPTION}>
        {unread ? (
          <Notice>
            <p className="break-words">
              The list may be out of date. {unread.message}
            </p>
          </Notice>
        ) : null}
        <Scripts
          key={keyOf(place)}
          place={place}
          scripts={scripts}
          now={now}
          asOf={asOf}
          restarting={restarting}
          disabled={disabled}
          onRestart={onRestart}
        />
      </Section>
    );
  }
  return (
    <Section title="Scripts" description={DESCRIPTION}>
      {unread ? (
        <NotRead message={unread.message} onRetry={() => void read()} />
      ) : now === null ? (
        <p className={CO_ADMIN_TEXT_CLASS}>
          This host runs a version of Lerevar from before there were scripts.
          Its owner can update it.
        </p>
      ) : (
        <Waiting>Asking the host for the scripts…</Waiting>
      )}
    </Section>
  );
}

function Scripts({
  place,
  scripts,
  now,
  asOf,
  restarting,
  disabled,
  onRestart,
}: {
  place: ServerPlace;
  scripts: ServerScripts;
  now: AdminServerScripts;
  asOf: unknown;
  restarting: boolean;
  disabled: boolean;
  onRestart: () => void;
}) {
  const { draft, setDraft, meanwhile, action, read } = scripts;
  const sources = useScriptSources(place, asOf, read);
  const [open, setOpen] = useState<Open>(null);
  const close = () => setOpen(null);
  const blocked = disabled || action !== null;

  // The host gives this as its reason too where there are no scripts, and there is a better
  // answer than its sentence. A server that has some is kept from changing by something else.
  const noSources =
    sources.sources?.length === 0 &&
    (now.canChange || now.scripts.length === 0);
  const mayAdd = now.canChange && !noSources;
  const added = [...draft.added.values()];
  const opened = open && "name" in open ? open.name : null;
  const openedScript = now.scripts.find(({ name }) => name === opened);
  const openedVersion = openedScript ?? draft.added.get(opened ?? "");

  return (
    <>
      {noSources ? (
        <NoSources hasScripts={now.scripts.length > 0} />
      ) : now.canChange ? null : (
        <CannotChange scripts={scripts} now={now} disabled={blocked} />
      )}

      {now.scripts.length + added.length > 0 ? (
        <ul className="flex flex-col gap-2">
          {inOrder(now.scripts).map((script) => (
            <ScriptRow
              key={script.name}
              script={script}
              scripts={now.scripts}
              draft={draft}
              disabled={blocked}
              canChange={now.canChange}
              onDraft={setDraft}
              onOpen={setOpen}
            />
          ))}
          {added.map((script) => (
            <AddedRow
              key={script.name}
              script={script}
              disabled={blocked}
              onTakeOff={() => setDraft(withoutAdded(draft, script.name))}
              onVersions={() => setOpen({ kind: "version", name: script.name })}
            />
          ))}
        </ul>
      ) : mayAdd ? (
        <p className={CO_ADMIN_TEXT_CLASS}>This server has no scripts yet.</p>
      ) : null}

      {now.ownFiles > 0 ? (
        <p className={QUIET_TEXT_CLASS}>
          {now.ownFiles === 1
            ? "The owner has put one more file of scripts on the server by hand. It is"
            : `The owner has put ${now.ownFiles} more files of scripts on the server by hand. They are`}{" "}
          not in this list, and only the owner can change that.
        </p>
      ) : null}

      {mayAdd ? (
        <div className="flex flex-wrap gap-2">
          <Button
            className="h-10 text-base"
            disabled={blocked}
            onClick={() => setOpen({ kind: "add" })}
          >
            <Plus data-icon="inline-start" />
            Add a script
          </Button>
          {now.scripts.length > 0 ? (
            <LookForNews sources={sources} disabled={blocked} />
          ) : null}
        </div>
      ) : null}

      {meanwhile ? (
        <WhatOthersDid
          meanwhile={meanwhile}
          draft={draft}
          onSeen={scripts.seen}
        />
      ) : null}
      <DraftBox scripts={scripts} now={now} disabled={blocked} />
      {now.waitForRestart ? (
        <Notice>
          <p>
            The game server still runs with the scripts from before. The new
            ones count when it is restarted.
          </p>
          <RestartButton
            restarting={restarting}
            disabled={blocked}
            onRestart={onRestart}
          />
        </Notice>
      ) : null}

      <EarlierScripts scripts={scripts} now={now} disabled={blocked} />
      <WorldCopies now={now} />

      {open?.kind === "add" ? (
        <AddScriptDialog
          place={place}
          scripts={now.scripts}
          draft={draft}
          sources={sources}
          onDraft={setDraft}
          onAdd={scripts.add}
          onClose={close}
        />
      ) : null}
      {open?.kind === "version" && openedVersion ? (
        <ScriptVersionDialog
          place={place}
          script={openedVersion}
          inUse={openedScript?.commit ?? null}
          chosen={
            draft.added.get(openedVersion.name)?.version.commit ??
            draft.versions.get(openedVersion.name)?.commit ??
            openedScript?.commit ??
            ""
          }
          onChoose={(version) =>
            setDraft(
              withVersion(now.scripts, draft, openedVersion.name, version),
            )
          }
          onClose={close}
        />
      ) : null}
      {open?.kind === "settings" && openedScript ? (
        <ScriptSettingsDialog
          place={place}
          script={openedScript}
          changes={draft.settings.get(openedScript.name) ?? new Map()}
          onChange={(changes) =>
            setDraft(withSettings(draft, openedScript.name, changes))
          }
          onClose={close}
        />
      ) : null}
    </>
  );
}

function NoSources({ hasScripts }: { hasScripts: boolean }) {
  return (
    <div className="flex flex-col gap-3">
      <p className={CO_ADMIN_TEXT_CLASS}>
        {hasScripts
          ? "The owner of this host does not allow any scripts at the moment. Those that the server has go on working, and you can take them out."
          : "The owner of this host has not allowed any scripts yet. Send them this line. They run it once, on the computer that the host runs on, and it allows a list of well-known scripts:"}
      </p>
      <LineForTheOwner line={APPROVE_SUGGESTED} />
      <AskTheOwner />
    </div>
  );
}

function CannotChange({
  scripts,
  now,
  disabled,
}: {
  scripts: ServerScripts;
  now: AdminServerScripts;
  disabled: boolean;
}) {
  return (
    <Notice>
      <p className="break-words">
        Scripts cannot be changed on this server. {now.cannotChangeBecause}
      </p>
      {now.scripts.length > 0 ? (
        <ConfirmButton
          title="Take out all scripts?"
          description="From the next restart on, the server runs without any of them. What they did to the world stays. You can come back to them under “Scripts from before”."
          confirm="Take them all out"
          onConfirm={() => void scripts.turnAllOff()}
          trigger={
            <Button
              variant="outline"
              className="h-10 w-fit text-base"
              disabled={disabled}
            >
              {scripts.action === "turnOff" ? (
                <Loader2 className="animate-spin" data-icon="inline-start" />
              ) : null}
              Take out all scripts
            </Button>
          }
        />
      ) : null}
    </Notice>
  );
}

const ROW_CLASS =
  "flex flex-col gap-1 rounded-lg border px-3 py-3 border-border/50 bg-background/30";
const CHANGED_ROW_CLASS =
  "flex flex-col gap-1 rounded-lg border px-3 py-3 border-accent/60 bg-accent/5";

function ScriptRow({
  script,
  scripts,
  draft,
  disabled,
  canChange,
  onDraft,
  onOpen,
}: {
  script: AdminServerScript;
  scripts: AdminServerScript[];
  draft: ScriptDraft;
  disabled: boolean;
  canChange: boolean;
  onDraft: (draft: ScriptDraft) => void;
  onOpen: (open: Open) => void;
}) {
  const { name, about, neededBy, newer, sourceApproved } = script;
  const goes = leaving(scripts, draft).has(name);
  const other = draft.versions.get(name);
  const settings = draft.settings.get(name)?.size ?? 0;
  const forAdded = addedThatNeed(draft, name);
  const changed = goes || other || settings > 0;

  const states = [
    goes ? "Will be taken out" : null,
    other ? "Another version" : null,
    settings > 0 ? "New settings" : null,
  ].filter((state) => state !== null);

  return (
    <li className={changed ? CHANGED_ROW_CLASS : ROW_CLASS}>
      <div className="flex flex-wrap items-start gap-x-3 gap-y-2">
        <h3 className="flex min-w-0 flex-1 basis-52 flex-wrap items-center gap-x-2 gap-y-1 font-serif text-lg leading-tight">
          <span
            className={`min-w-0 break-words ${goes ? "text-foreground/60 line-through" : ""}`}
          >
            {name}
          </span>
          {states.map((state) => (
            <Badge key={state}>{state}</Badge>
          ))}
        </h3>
        <div className="flex flex-wrap gap-1.5">
          {goes ? (
            <Button
              size="sm"
              variant="outline"
              disabled={disabled}
              aria-label={`Keep ${name}`}
              onClick={() => onDraft(withKept(scripts, draft, name))}
            >
              <Undo2 data-icon="inline-start" />
              Keep it
            </Button>
          ) : (
            <>
              {canChange && sourceApproved ? (
                <>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={disabled}
                    aria-label={`Settings of ${name}`}
                    onClick={() => onOpen({ kind: "settings", name })}
                  >
                    Settings
                  </Button>
                  <Button
                    size="sm"
                    variant={newer > 0 && !other ? "default" : "outline"}
                    disabled={disabled}
                    aria-label={`Versions of ${name}`}
                    onClick={() => onOpen({ kind: "version", name })}
                  >
                    {newer > 0 && !other ? "Newer version" : "Versions"}
                  </Button>
                </>
              ) : null}
              {canChange && forAdded.length === 0 ? (
                <Button
                  size="sm"
                  variant="outline"
                  disabled={disabled}
                  aria-label={`Remove ${name}`}
                  onClick={() => onDraft(withRemoved(draft, name))}
                >
                  Remove
                </Button>
              ) : null}
            </>
          )}
        </div>
      </div>
      {about ? (
        <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>{about}</p>
      ) : null}
      <p className={`break-words ${QUIET_TEXT_CLASS}`}>
        {versionName(script)}
        {other ? `, to be replaced by: ${versionName(other)}` : null}
        {neededBy.length > 0
          ? `. ${listed(neededBy)} ${neededBy.length > 1 ? "need" : "needs"} it`
          : null}
        .
      </p>
      {sourceApproved ? null : (
        <p className={`break-words ${QUIET_TEXT_CLASS}`}>
          The owner of the host no longer allows scripts from where this one
          comes from. It goes on working, but you can only remove it.
        </p>
      )}
      {forAdded.length > 0 && !goes ? (
        <p className={`break-words ${QUIET_TEXT_CLASS}`}>
          {listed(forAdded)}, which you are adding, needs it.
        </p>
      ) : null}
    </li>
  );
}

function AddedRow({
  script: { name, about, version, brings },
  disabled,
  onTakeOff,
  onVersions,
}: {
  script: AddedScript;
  disabled: boolean;
  onTakeOff: () => void;
  onVersions: () => void;
}) {
  return (
    <li className={CHANGED_ROW_CLASS}>
      <div className="flex flex-wrap items-start gap-x-3 gap-y-2">
        <h3 className="flex min-w-0 flex-1 basis-52 flex-wrap items-center gap-x-2 gap-y-1 font-serif text-lg leading-tight">
          <span className="min-w-0 break-words">{name}</span>
          <Badge>New</Badge>
        </h3>
        <div className="flex flex-wrap gap-1.5">
          <Button
            size="sm"
            variant="outline"
            disabled={disabled}
            aria-label={`Versions of ${name}`}
            onClick={onVersions}
          >
            Versions
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={disabled}
            aria-label={`Take ${name} off the list`}
            onClick={onTakeOff}
          >
            <Undo2 data-icon="inline-start" />
            Take it off
          </Button>
        </div>
      </div>
      {about ? (
        <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>{about}</p>
      ) : null}
      <p className={`break-words ${QUIET_TEXT_CLASS}`}>
        {versionName(version)}.
        {brings.length > 0 ? ` It needs ${listed(brings)}.` : null} You can
        change its settings once the server has it.
      </p>
    </li>
  );
}

/** What is changed here and not sent yet, and the button that sends it. */
function DraftBox({
  scripts,
  now,
  disabled,
}: {
  scripts: ServerScripts;
  now: AdminServerScripts;
  disabled: boolean;
}) {
  const { draft, action, refused, send, forget } = scripts;
  if (isEmpty(draft)) return null;

  const trying = action === "try";
  const gone = [...leaving(now.scripts, draft)];
  const added = [...draft.added.values()];
  const names = new Set([
    ...now.scripts.map(({ name }) => name),
    ...added.map(({ name }) => name),
  ]);
  const alongside = new Set(
    added.flatMap(({ brings }) => brings).filter((name) => !names.has(name)),
  );

  return (
    <div className="flex flex-col gap-3 rounded-lg border border-accent/40 bg-background/30 px-4 py-4">
      <h3 className="font-display text-sm tracking-[0.15em] text-accent uppercase">
        Your changes to the scripts
      </h3>
      <ul className="flex flex-col gap-2">
        {added.length > 0 ? (
          <Change label="Added" items={added.map(({ name }) => name)} />
        ) : null}
        {alongside.size > 0 ? (
          <Change label="Needed for that" items={[...alongside]} />
        ) : null}
        {gone.length > 0 ? <Change label="Taken out" items={gone} /> : null}
        {draft.versions.size > 0 ? (
          <Change
            label="Other version"
            items={[...draft.versions].map(
              ([name, version]) => `${name} (${versionName(version)})`,
            )}
          />
        ) : null}
        {draft.settings.size > 0 ? (
          <Change
            label="New settings"
            items={[...draft.settings].map(
              ([name, settings]) => `${name} (${settings.size})`,
            )}
          />
        ) : null}
      </ul>
      {gone.length > 0 ? (
        <p className={QUIET_TEXT_CLASS}>
          What a script did to the world stays when it is taken out, and so does
          what it has written down for itself, such as who has what in the bank.
          If you add it again later, it finds that again.
        </p>
      ) : null}
      {refused ? (
        <Notice>
          <p>
            {refused.kind === "noAnswer"
              ? "The host's answer did not get here, and it may still be trying these scripts. Refresh the page in a few minutes. If the server has not got them by then, send them again."
              : "The host did not take these scripts. The server goes on as it was, and nobody who is playing has noticed. Your changes are still here."}
          </p>
          <ProgramText>{refused.message}</ProgramText>
        </Notice>
      ) : null}
      <div className="flex flex-wrap gap-2">
        <Button
          variant="launch"
          className="h-auto min-h-10 flex-1 basis-60 py-1.5 text-sm whitespace-normal"
          disabled={disabled}
          onClick={() => void send()}
        >
          {trying ? (
            <Loader2 className="animate-spin" data-icon="inline-start" />
          ) : (
            <FlaskConical data-icon="inline-start" />
          )}
          {trying ? "Trying them…" : "Try and use these scripts"}
        </Button>
        <Button
          variant="outline"
          className="h-10 text-base"
          disabled={disabled}
          onClick={forget}
        >
          <Undo2 data-icon="inline-start" />
          Forget my changes
        </Button>
      </div>
      <p className={CO_ADMIN_TEXT_CLASS} aria-live="polite">
        {trying
          ? "The host starts the scripts on a server of their own, where nobody plays. This takes seconds, a minute at most. The server that people play on is not affected. You can leave this page meanwhile."
          : "Only you see these changes so far. The host first tries the scripts apart from the server that people play on. If they do not work, it says why and nothing changes. If they do, they count from the next restart."}
      </p>
    </div>
  );
}

/** Somebody else was faster. The draft is on top of what they chose. */
function WhatOthersDid({
  meanwhile: { by, at, added, removed, otherVersion, lost },
  draft,
  onSeen,
}: {
  meanwhile: Meanwhile;
  draft: ScriptDraft;
  onSeen: () => void;
}) {
  return (
    <Notice>
      <p className="break-words">
        {by ?? "Somebody else"} changed the scripts of this server
        {at ? ` on ${timeOf(at)}` : ""}, while you were choosing yours. The list
        shows what the server has now
        {isEmpty(draft)
          ? "."
          : ", with your changes on top. They are not sent yet. Look at them again, and send them if they are still what you want."}
      </p>
      {added.length + removed.length + otherVersion.length > 0 ? (
        <ul className="flex flex-col gap-1">
          {added.length > 0 ? (
            <Change label="They added" items={added} />
          ) : null}
          {removed.length > 0 ? (
            <Change label="They took out" items={removed} />
          ) : null}
          {otherVersion.length > 0 ? (
            <Change label="Other version" items={otherVersion} />
          ) : null}
        </ul>
      ) : null}
      {lost.length > 0 ? (
        <div>
          <p>Of your changes, these are gone:</p>
          <ul className="list-disc pl-5">
            {lost.map((sentence, place) => (
              <li key={place} className="break-words">
                {sentence}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      <Button variant="outline" className="h-9 w-fit" onClick={onSeen}>
        All right
      </Button>
    </Notice>
  );
}

function EarlierScripts({
  scripts,
  now,
  disabled,
}: {
  scripts: ServerScripts;
  now: AdminServerScripts;
  disabled: boolean;
}) {
  const [asked, setAsked] = useState<number | null>(null);
  useEffect(() => {
    if (scripts.action !== "back") setAsked(null);
  }, [scripts.action]);
  if (now.earlier.length === 0) return null;

  const row = ({
    set,
    at,
    by,
    scripts: names,
    stoppedTheGame,
    cannotChooseBecause,
  }: EarlierSet) => (
    <li
      key={set}
      className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b border-border/30 pb-3 last:border-b-0"
    >
      <div className="min-w-0 flex-1 basis-60">
        <p className="font-serif text-base break-words">
          {listed(names) || "No scripts"}
        </p>
        <p className={`break-words ${QUIET_TEXT_CLASS}`}>
          Chosen by {by} on {timeOf(at)}
        </p>
        {stoppedTheGame ? (
          <p className="font-serif text-sm text-destructive">
            A script stopped the game with these.
          </p>
        ) : null}
        {cannotChooseBecause ? (
          <p className={`break-words ${QUIET_TEXT_CLASS}`}>
            {cannotChooseBecause}
          </p>
        ) : null}
      </div>
      {cannotChooseBecause ? null : (
        <ConfirmButton
          title="Use these scripts again?"
          description={`From the next restart on, the server has ${
            listed(names) || "no scripts"
          } again, in the versions and with the settings of that time.${
            stoppedTheGame
              ? " A script stopped the game with these before, and it can do so again."
              : ""
          } What was changed since then can be found in this list as well. The world stays as it is.${
            isEmpty(scripts.draft)
              ? ""
              : " Your changes that you have not sent are forgotten."
          }`}
          confirm="Use these again"
          onConfirm={() => {
            setAsked(set);
            void scripts.back(set);
          }}
          trigger={
            <Button size="sm" variant="outline" disabled={disabled}>
              {asked === set && scripts.action === "back" ? (
                <Loader2 className="animate-spin" data-icon="inline-start" />
              ) : (
                <Undo2 data-icon="inline-start" />
              )}
              Use these again
            </Button>
          }
        />
      )}
    </li>
  );

  return (
    <Fold title={`Scripts from before (${now.earlier.length})`}>
      <ul className="flex flex-col gap-3">{now.earlier.map(row)}</ul>
    </Fold>
  );
}

function WorldCopies({ now }: { now: AdminServerScripts }) {
  const { worldCopies: copies, worldCopyProblem: problem } = now;
  return (
    <>
      {problem ? (
        <Notice>
          <p className="break-words">{problem}</p>
        </Notice>
      ) : null}
      {copies.length > 0 ? (
        <p className={QUIET_TEXT_CLASS}>
          If a script spoils the world, the owner of the host can put a copy
          back. The host made the last one on {timeOf(copies[0])}, before it
          started with other scripts
          {copies.length > 1
            ? `, and has ${copies.length - 1} older ${copies.length > 2 ? "ones" : "one"}`
            : ""}
          . Going back to scripts from before does not bring the world back.
        </p>
      ) : null}
    </>
  );
}
