import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { CO_ADMIN_TEXT_CLASS } from "@/features/co-admin/components/co-admin-ui";
import { FoundScriptsDialog } from "@/features/co-admin/components/found-scripts-dialog";
import { ScriptOffer } from "@/features/co-admin/components/script-offer";
import {
  Fold,
  LineForTheOwner,
  NotRead,
  QUIET_TEXT_CLASS,
  ScriptDialog,
  Waiting,
  WebAddress,
} from "@/features/co-admin/components/script-ui";
import type { ScriptSources } from "@/features/co-admin/hooks/use-script-sources";
import type { ServerPlace } from "@/features/co-admin/lib/co-admin-api";
import {
  withAdded,
  type AddedScript,
  type ScriptDraft,
} from "@/features/co-admin/lib/script-draft";
import {
  APPROVE_SUGGESTED,
  approveLine,
  dayOf,
  listed,
  versionName,
} from "@/features/co-admin/lib/script-words";
import type {
  AdminOfferedScript,
  AdminScriptSource,
  AdminServerScript,
} from "@/types";
import { RefreshCw, Search } from "lucide-react";
import { useState } from "react";

/** The scripts that the owner of the host allows, to pick from. */
export function AddScriptDialog({
  place,
  scripts,
  draft,
  sources,
  onDraft,
  onAdd,
  onClose,
}: {
  place: ServerPlace;
  scripts: AdminServerScript[];
  draft: ScriptDraft;
  sources: ScriptSources;
  onDraft: (draft: ScriptDraft) => void;
  /** Adds one to the draft as it is by then. */
  onAdd: (script: AddedScript) => void;
  onClose: () => void;
}) {
  const [sought, setSought] = useState("");
  /** The address of the source whose other scripts are shown. */
  const [looking, setLooking] = useState<string | null>(null);
  const all = (sources.sources ?? []).flatMap((source) =>
    source.scripts.map((offer) => ({ source, offer })),
  );
  const words = sought.toLowerCase().split(/\s+/).filter(Boolean);
  const found = all.filter(({ source, offer: { recipe } }) => {
    const text =
      `${recipe.name} ${recipe.about} ${source.address}`.toLowerCase();
    return words.every((word) => text.includes(word));
  });
  const twice = new Set(
    all
      .map(({ offer }) => offer.recipe.name)
      .filter((name, place, names) => names.indexOf(name) !== place),
  );
  const chosen = draft.added.size;
  const lookedAt = sources.sources?.find(({ address }) => address === looking);

  if (lookedAt) {
    return (
      <FoundScriptsDialog
        key={lookedAt.address}
        place={place}
        source={lookedAt}
        known={all.map(({ offer }) => offer)}
        scripts={scripts}
        draft={draft}
        onDraft={onDraft}
        onAdd={onAdd}
        onBack={() => setLooking(null)}
        onClose={onClose}
      />
    );
  }

  return (
    <ScriptDialog
      title="Add a script"
      description="These come from places that the owner of this host allows. Pick as many as you like."
      onClose={onClose}
      foot={
        <>
          <p className={`flex-1 ${QUIET_TEXT_CLASS}`}>
            {chosen > 0
              ? `${chosen} chosen. Nothing changes on the server yet.`
              : null}
          </p>
          <Button className="h-9 px-5" onClick={onClose}>
            Done
          </Button>
        </>
      }
    >
      {sources.problem ? (
        <NotRead
          message={sources.problem.message}
          onRetry={() => void sources.read()}
        />
      ) : null}
      {sources.sources ? (
        <>
          <label className="relative block">
            <span className="sr-only">Search</span>
            <Search className="absolute top-1/2 left-3 size-4 -translate-y-1/2 text-foreground/50" />
            <Input
              autoFocus
              value={sought}
              placeholder="Search, for example: bank"
              className="h-10 pl-9 text-base"
              onChange={(event) => setSought(event.target.value)}
            />
          </label>
          {found.length > 0 ? (
            <ul className="flex flex-col gap-2">
              {found.map(({ source, offer }) => (
                <Offer
                  key={`${source.address} ${offer.recipe.path} ${offer.recipe.name}`}
                  source={source}
                  offer={offer}
                  showPath={twice.has(offer.recipe.name)}
                  scripts={scripts}
                  draft={draft}
                  onDraft={onDraft}
                />
              ))}
            </ul>
          ) : (
            <p className={CO_ADMIN_TEXT_CLASS}>
              {all.length === 0
                ? "The host has found no scripts there yet."
                : "None of them has these words."}
            </p>
          )}
          <OtherScripts sources={sources.sources} onLook={setLooking} />
          <SourceList sources={sources.sources} look={sources} />
          <AskTheOwner />
        </>
      ) : sources.problem ? null : (
        <Waiting>Asking the host which scripts there are…</Waiting>
      )}
    </ScriptDialog>
  );
}

function Offer({
  source,
  offer,
  showPath,
  scripts,
  draft,
  onDraft,
}: {
  source: AdminScriptSource;
  offer: AdminOfferedScript;
  /** For two that have the same name. */
  showPath: boolean;
  scripts: AdminServerScript[];
  draft: ScriptDraft;
  onDraft: (draft: ScriptDraft) => void;
}) {
  const { recipe, version, brings, lacks } = offer;
  const { name, path, about } = recipe;
  const script = { name, source: source.address, path };
  const fetching = source.state === "fetching";
  // What is on the server already does not come along.
  const comes = brings.filter(
    (other) => !scripts.some((script) => script.name === other),
  );

  return (
    <ScriptOffer
      script={script}
      scripts={scripts}
      draft={draft}
      whyNot={
        lacks.length > 0
          ? "Not allowed yet"
          : version
            ? null
            : fetching
              ? "Being fetched"
              : "Not fetched yet"
      }
      onAdd={() => {
        if (!version) return;
        onDraft(
          withAdded(scripts, draft, {
            ...script,
            about,
            version,
            recipe: null,
            brings,
            along: [],
          }),
        );
      }}
      onDraft={onDraft}
    >
      {about ? (
        <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>{about}</p>
      ) : null}
      {comes.length > 0 && lacks.length === 0 ? (
        <p className={`break-words ${QUIET_TEXT_CLASS}`}>
          Also adds {listed(comes)}, which it needs.
        </p>
      ) : null}
      {lacks.length > 0 ? (
        <div className="flex flex-col gap-2 py-1">
          <p className={`break-words ${QUIET_TEXT_CLASS}`}>
            It needs {listed(lacks)}, which the owner of the host has not
            allowed yet. This line, run by them, allows all that Lerevar knows:
          </p>
          <LineForTheOwner line={APPROVE_SUGGESTED} />
        </div>
      ) : null}
      {showPath && path ? (
        <p className={`break-all ${QUIET_TEXT_CLASS}`}>Found at {path}</p>
      ) : null}
      {version ? (
        <p className={QUIET_TEXT_CLASS}>
          {versionName(version)}
          {version.tried ? ", tried by Lerevar" : ""}
        </p>
      ) : null}
      <p>
        <WebAddress address={source.address} />
      </p>
    </ScriptOffer>
  );
}

/** The way to what else is in the places that the owner allows. */
function OtherScripts({
  sources,
  onLook,
}: {
  sources: AdminScriptSource[];
  onLook: (address: string) => void;
}) {
  if (sources.length === 0) return null;
  return (
    <section className="flex flex-col gap-3">
      <div>
        <h3 className="font-display text-sm tracking-[0.15em] text-accent uppercase">
          Other scripts from the same places
        </h3>
        <p className={CO_ADMIN_TEXT_CLASS}>
          The list above has those that Lerevar knows. The host can look for
          more of them in each place.
        </p>
      </div>
      <ul className="flex flex-col gap-2">
        {sources.map(({ address, state, fetchedAt }) => (
          <li
            key={address}
            className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-lg border border-border/50 bg-background/30 px-3 py-2"
          >
            <span className="min-w-0 flex-1 basis-52">
              <WebAddress address={address} />
            </span>
            {fetchedAt ? (
              <Button
                size="sm"
                variant="outline"
                aria-label={`Look for others in ${address}`}
                onClick={() => onLook(address)}
              >
                <Search data-icon="inline-start" />
                Look for others
              </Button>
            ) : (
              <span className={`py-1 ${QUIET_TEXT_CLASS}`}>
                {state === "fetching" ? "Being fetched" : "Not fetched yet"}
              </span>
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}

function sourceState({ state, fetchedAt, error }: AdminScriptSource) {
  const last = fetchedAt ? `Last looked at on ${dayOf(fetchedAt)}.` : "";
  switch (state) {
    case "ready":
      return last;
    case "fetching":
      return "The host is looking there right now.";
    case "failed":
      return `The host could not look there${error ? `: ${error}` : "."} ${
        fetchedAt
          ? `It goes on with what it fetched on ${dayOf(fetchedAt)}.`
          : "Scripts from there cannot be added yet."
      }`;
    case "rewritten":
      return "What is there now does not follow on what the owner allowed. The host keeps the versions from before and takes nothing new, until its owner has looked at it.";
  }
}

/** Has the host look for what is new in all the places. */
export function LookForNews({
  sources,
  disabled,
}: {
  sources: ScriptSources;
  disabled: boolean;
}) {
  return (
    <Button
      variant="outline"
      className="h-10 text-base"
      disabled={disabled || sources.fetching}
      onClick={() => void sources.lookForNews()}
    >
      <RefreshCw
        className={sources.fetching ? "animate-spin" : undefined}
        data-icon="inline-start"
      />
      {sources.fetching ? "Looking…" : "Look for new versions"}
    </Button>
  );
}

function SourceList({
  sources,
  look,
}: {
  sources: AdminScriptSource[];
  look: ScriptSources;
}) {
  const isWell = ({ state }: AdminScriptSource) => state === "ready";
  return (
    <Fold
      title={`Where they come from (${sources.length})`}
      defaultOpen={!sources.every(isWell)}
    >
      <ul className="flex flex-col gap-3">
        {sources.map((source) => (
          <li key={source.address}>
            <WebAddress address={source.address} />
            <p className={`break-words ${QUIET_TEXT_CLASS}`}>
              {sourceState(source)}
            </p>
          </li>
        ))}
      </ul>
      <div>
        <LookForNews sources={look} disabled={false} />
      </div>
    </Fold>
  );
}

/** The way to scripts from somewhere else, which only the owner can allow. */
export function AskTheOwner() {
  const [typed, setTyped] = useState("");
  const line = approveLine(typed);
  return (
    <Fold title="Do you want another one? Ask the owner">
      <p className={CO_ADMIN_TEXT_CLASS}>
        Scripts are programs, so the owner of the host decides whose may run on
        it. Enter the address of the page that has the script, on GitHub for
        example, and send them the line below.
      </p>
      <Input
        value={typed}
        aria-label="Address of the page that has the script"
        placeholder="https://github.com/…"
        spellCheck={false}
        autoCapitalize="none"
        className="h-10 font-mono"
        onChange={(event) => setTyped(event.target.value)}
      />
      {line ? (
        <LineForTheOwner line={line} />
      ) : typed.trim() ? (
        <p className={QUIET_TEXT_CLASS}>
          This is not the address of a collection of scripts. On GitHub it looks
          like https://github.com/somebody/something.
        </p>
      ) : null}
    </Fold>
  );
}
