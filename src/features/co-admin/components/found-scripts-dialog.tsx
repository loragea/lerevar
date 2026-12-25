import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import {
  CO_ADMIN_TEXT_CLASS,
  Notice,
} from "@/features/co-admin/components/co-admin-ui";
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
import {
  asAdded,
  useFoundScripts,
} from "@/features/co-admin/hooks/use-found-scripts";
import {
  problemOf,
  type ScriptAnswers,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import {
  nextStep,
  othersIn,
  type KnownScript,
  type NextStep,
} from "@/features/co-admin/lib/found-scripts";
import type {
  AddedScript,
  ScriptDraft,
} from "@/features/co-admin/lib/script-draft";
import {
  APPROVE_SUGGESTED,
  codeAddress,
  fileName,
  listed,
} from "@/features/co-admin/lib/script-words";
import type {
  AdminFoundScript,
  AdminLeftOutFile,
  AdminScriptQuestion,
  AdminScriptSource,
  AdminServerScript,
} from "@/types";
import { ArrowLeft, Loader2, Plus } from "lucide-react";
import { useState, type FormEvent, type ReactNode } from "react";
import { toast } from "sonner";

const READABLE_FOR_MS = 12_000;
const EXAMPLE = 'kanaBank = require("custom.kanaBank")';

type ToAdd = Extract<NextStep, { kind: "add" }>;

/** The scripts in one source that are on no list, to pick from. */
export function FoundScriptsDialog({
  place,
  source: { address: source, fetchedAt },
  known,
  scripts,
  draft,
  onDraft,
  onAdd,
  onBack,
  onClose,
}: {
  place: ServerPlace;
  source: AdminScriptSource;
  /** The scripts that Lerevar knows, of all sources. */
  known: KnownScript[];
  scripts: AdminServerScript[];
  draft: ScriptDraft;
  onDraft: (draft: ScriptDraft) => void;
  onAdd: (script: AddedScript) => void;
  onBack: () => void;
  onClose: () => void;
}) {
  const search = useFoundScripts(place, source, fetchedAt);
  const { found, commit, problem } = search;
  /** The file of the script that is asked about. */
  const [open, setOpen] = useState<string | null>(null);
  const [adding, setAdding] = useState<string | null>(null);

  const stepOf = (script: AdminFoundScript) =>
    nextStep(script, search.scripts, known, scripts, draft);

  const add = async (script: AdminFoundScript, { along, brings }: ToAdd) => {
    setAdding(script.file);
    try {
      onAdd(await asAdded(place, script, along, brings));
      setOpen(null);
    } catch (error) {
      toast.error(problemOf(error).message, { duration: READABLE_FOR_MS });
    } finally {
      setAdding(null);
    }
  };

  const others = othersIn(search.scripts, known);
  const row = (script: AdminFoundScript) => (
    <FoundRow
      key={script.file}
      script={script}
      step={stepOf(script)}
      source={source}
      hasTwin={others.some(
        ({ name, file }) => name === script.name && file !== script.file,
      )}
      scripts={scripts}
      draft={draft}
      adding={adding === script.file}
      disabled={adding !== null}
      onAdd={(step) => void add(script, step)}
      onOpen={() => setOpen(script.file)}
      onDraft={onDraft}
    />
  );

  if (open !== null) {
    const script = search.scripts.find(({ file }) => file === open);
    const step = script ? stepOf(script) : null;
    return (
      <OneScript
        file={open}
        script={script ?? null}
        step={step}
        source={source}
        commit={commit}
        search={search}
        others={[
          ...scripts.map(({ name }) => name),
          ...draft.added.keys(),
          ...known.map(({ recipe }) => recipe.name),
          ...others.map(({ name }) => name),
        ]}
        adding={adding !== null}
        onAdd={() => {
          if (script && step?.kind === "add") void add(script, step);
        }}
        onBack={() => {
          search.leave();
          setOpen(null);
        }}
      />
    );
  }

  const chosen = draft.added.size;
  const byThemselves = others.filter(({ onlyForOthers }) => !onlyForOthers);
  const forOthers = others.filter(({ onlyForOthers }) => onlyForOthers);
  return (
    <ScriptDialog
      title="Other scripts"
      description="What the host has found there beside the scripts that Lerevar knows."
      onClose={onClose}
      foot={
        <>
          <Button variant="outline" className="h-9" onClick={onBack}>
            <ArrowLeft data-icon="inline-start" />
            Back
          </Button>
          <p className={`flex-1 ${QUIET_TEXT_CLASS}`}>
            {chosen > 0 ? `${chosen} chosen.` : null}
          </p>
          <Button className="h-9 px-5" onClick={onClose}>
            Done
          </Button>
        </>
      }
    >
      <p className={QUIET_TEXT_CLASS}>
        At <WebAddress address={source} />
      </p>
      {problem ? (
        <NotRead message={problem.message} onRetry={search.again} />
      ) : !found ? (
        <>
          <Waiting>The host is looking for scripts…</Waiting>
          <p className={CO_ADMIN_TEXT_CLASS}>
            It reads through everything that is there. That takes some seconds,
            and longer for a large collection. You can go back or close this
            meanwhile. The host goes on, and you find the scripts here later.
          </p>
        </>
      ) : (
        <>
          {others.length + found.leftOut.length > 0 ? (
            <Notice>
              <p>
                Nobody at Lerevar has tried these scripts. The host has only
                read them to find out how they are loaded. It tries what you
                choose apart from the server that people play on, before it
                counts.
              </p>
            </Notice>
          ) : null}
          {found.cut ? (
            <p className={CO_ADMIN_TEXT_CLASS}>
              There is more in this place than the host reads, so some scripts
              may be missing here.
            </p>
          ) : null}
          {byThemselves.length > 0 ? (
            <ul className="flex flex-col gap-2">{byThemselves.map(row)}</ul>
          ) : (
            <p className={CO_ADMIN_TEXT_CLASS}>
              The host has found no other scripts here.
            </p>
          )}
          {forOthers.length > 0 ? (
            <Fold title={`Parts that other scripts need (${forOthers.length})`}>
              <p className={CO_ADMIN_TEXT_CLASS}>
                These do nothing by themselves. They come along with a script
                that needs them.
              </p>
              <ul className="flex flex-col gap-2">{forOthers.map(row)}</ul>
            </Fold>
          ) : null}
          {found.leftOut.length > 0 ? (
            <LeftOut
              files={found.leftOut}
              disabled={adding !== null}
              onPick={(file) => {
                setOpen(file);
                void search.tell(file, {});
              }}
            />
          ) : null}
        </>
      )}
    </ScriptDialog>
  );
}

/** Why a script cannot be added, and what can be done about it. */
function WhyNot({ name, step }: { name: string; step: NextStep }) {
  if (step.kind === "never") {
    return (
      <p className={`break-words ${QUIET_TEXT_CLASS}`}>
        {step.script.name === name
          ? "It cannot be added."
          : `It needs ${step.script.name}, which cannot be added.`}{" "}
        {step.why}
      </p>
    );
  }
  if (step.kind === "lacks") {
    return (
      <div className="flex flex-col gap-2 py-1">
        <p className={`break-words ${QUIET_TEXT_CLASS}`}>
          It needs {listed(step.names)}, and the host does not know where to get{" "}
          {step.names.length > 1 ? "them" : "it"}. If you find{" "}
          {step.names.length > 1 ? "them" : "it"} in another of the places, add{" "}
          {step.names.length > 1 ? "those" : "that"} first. Or ask the owner of
          the host to run this line, which allows all the places that Lerevar
          knows:
        </p>
        <LineForTheOwner line={APPROVE_SUGGESTED} />
      </div>
    );
  }
  return null;
}

function Notes({ notes }: { notes: string[] }) {
  if (notes.length === 0) return null;
  return (
    <ul className={`list-disc pl-5 ${QUIET_TEXT_CLASS}`}>
      {notes.map((note, place) => (
        <li key={place} className="break-words">
          {note}
        </li>
      ))}
    </ul>
  );
}

function FoundRow({
  script,
  step,
  source,
  hasTwin,
  scripts,
  draft,
  adding,
  disabled,
  onAdd,
  onOpen,
  onDraft,
}: {
  script: AdminFoundScript;
  step: NextStep;
  source: string;
  /** Whether another one has the same name. */
  hasTwin: boolean;
  scripts: AdminServerScript[];
  draft: ScriptDraft;
  adding: boolean;
  disabled: boolean;
  onAdd: (step: ToAdd) => void;
  onOpen: () => void;
  onDraft: (draft: ScriptDraft) => void;
}) {
  const { name, file, forVersion, recipe, notes } = script;
  // What is on the server already does not come along.
  const comes =
    step.kind === "add"
      ? step.brings.filter(
          (other) => !scripts.some((has) => has.name === other),
        )
      : [];
  return (
    <ScriptOffer
      script={{ name, source, path: recipe?.path ?? file }}
      scripts={scripts}
      draft={draft}
      whyNot={
        step.kind === "never"
          ? "Cannot be added"
          : step.kind === "lacks"
            ? "Something is missing"
            : null
      }
      adding={adding}
      disabled={disabled}
      onAdd={() => (step.kind === "add" ? onAdd(step) : onOpen())}
      onDraft={onDraft}
    >
      {recipe?.about ? (
        <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>{recipe.about}</p>
      ) : null}
      {hasTwin && forVersion ? (
        <Badge variant="outline">For TES3MP {forVersion}</Badge>
      ) : null}
      {comes.length > 0 ? (
        <p className={`break-words ${QUIET_TEXT_CLASS}`}>
          Also adds {listed(comes)}, which it needs.
        </p>
      ) : null}
      {step.kind === "ask" ? (
        <p className={`break-words ${QUIET_TEXT_CLASS}`}>
          The host has a question about{" "}
          {step.script.file === file ? "it" : step.script.name} first.
        </p>
      ) : null}
      <WhyNot name={name} step={step} />
      <Notes notes={notes} />
      <p className={`break-all ${QUIET_TEXT_CLASS}`}>{fileName(file)}</p>
    </ScriptOffer>
  );
}

function LeftOut({
  files,
  disabled,
  onPick,
}: {
  files: AdminLeftOutFile[];
  disabled: boolean;
  onPick: (file: string) => void;
}) {
  return (
    <Fold title={`The script is another file (${files.length})`}>
      <p className={CO_ADMIN_TEXT_CLASS}>
        The host does not take these files for scripts. If you know that one of
        them is what you look for, choose it.
      </p>
      <ul className="flex max-h-96 flex-col overflow-y-auto rounded-lg border border-border/50">
        {files.map(({ file, why }) => (
          <li
            key={file}
            className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b border-border/30 px-3 py-2 last:border-b-0"
          >
            <div className="min-w-0 flex-1 basis-52">
              <p className="font-mono text-xs break-all">{fileName(file)}</p>
              <p className={`break-words ${QUIET_TEXT_CLASS}`}>{why}</p>
            </div>
            <Button
              size="sm"
              variant="outline"
              disabled={disabled}
              aria-label={`Choose ${fileName(file)}`}
              onClick={() => onPick(file)}
            >
              Choose
            </Button>
          </li>
        ))}
      </ul>
    </Fold>
  );
}

/** Asks what the host could not work out about one script, one question after the other. */
function OneScript({
  file,
  script,
  step,
  source,
  commit,
  search: { tell, telling, refused, hasAnswers, forget },
  others,
  adding,
  onAdd,
  onBack,
}: {
  file: string;
  /** `null` while the host reads a file that it had left out. */
  script: AdminFoundScript | null;
  step: NextStep | null;
  source: string;
  commit: string;
  search: ReturnType<typeof useFoundScripts>;
  /** The names of all the other scripts that there are. */
  others: string[];
  adding: boolean;
  onAdd: () => void;
  onBack: () => void;
}) {
  const asked = step?.kind === "ask" ? step.script : null;
  const page = codeAddress(source, commit, asked?.file ?? file);
  const comes = step?.kind === "add" ? step.brings : [];

  return (
    <ScriptDialog
      title={script?.name ?? "Another file"}
      description={
        asked
          ? "The host could not find out everything by itself."
          : "What the host knows about this script."
      }
      onClose={onBack}
      foot={
        <>
          <Button variant="outline" className="h-9" onClick={onBack}>
            <ArrowLeft data-icon="inline-start" />
            Back
          </Button>
          {hasAnswers && !asked ? (
            <Button
              variant="outline"
              className="h-9"
              disabled={adding || telling}
              onClick={() => {
                forget();
                onBack();
              }}
            >
              Forget my answers
            </Button>
          ) : null}
          <span className="flex-1" />
          {step?.kind === "add" ? (
            <Button className="h-9 px-5" disabled={adding} onClick={onAdd}>
              {adding ? (
                <Loader2 className="animate-spin" data-icon="inline-start" />
              ) : (
                <Plus data-icon="inline-start" />
              )}
              {adding ? "Adding…" : "Add"}
            </Button>
          ) : null}
        </>
      }
    >
      {script?.recipe?.about ? (
        <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>
          {script.recipe.about}
        </p>
      ) : null}
      <p className={QUIET_TEXT_CLASS}>
        To read it: <WebAddress address={page ?? source} />
      </p>
      {asked && script && asked.file !== script.file ? (
        <p className={CO_ADMIN_TEXT_CLASS}>
          {script.name} needs {asked.name}, and this is about {asked.name}.
        </p>
      ) : null}
      {asked?.question ? (
        <Question
          key={`${asked.file} ${asked.question.kind}`}
          name={asked.name}
          question={asked.question}
          others={others.filter((name) => name !== asked.name)}
          waiting={telling}
          refused={refused?.message ?? null}
          onAnswer={(answer) => void tell(asked.file, answer)}
        />
      ) : telling ? (
        <Waiting>The host is reading {fileName(file)}…</Waiting>
      ) : refused ? (
        <NotRead
          message={refused.message}
          onRetry={() => void tell(file, {})}
        />
      ) : null}
      {step?.kind === "add" ? (
        <p className={CO_ADMIN_TEXT_CLASS}>
          That is all the host needs to know.
          {comes.length > 0
            ? ` The script needs ${listed(comes)}, so the server gets ${comes.length > 1 ? "them" : "that"} too.`
            : ""}
        </p>
      ) : null}
      {script && step ? <WhyNot name={script.name} step={step} /> : null}
      {script ? <Notes notes={script.notes} /> : null}
    </ScriptDialog>
  );
}

function Question({
  name,
  question,
  others,
  waiting,
  refused,
  onAnswer,
}: {
  name: string;
  question: AdminScriptQuestion;
  others: string[];
  waiting: boolean;
  /** Why the host could not use the last answer. */
  refused: string | null;
  onAnswer: (answer: ScriptAnswers) => void;
}) {
  const props = { name, waiting, refused, onAnswer };
  switch (question.kind) {
    case "whichLine":
      return <WhichLine {...props} />;
    case "whatItNeeds":
      return <WhatItNeeds {...props} {...question} others={others} />;
    case "cannotBeLoaded":
      return null;
  }
}

type AnswerProps = {
  name: string;
  waiting: boolean;
  refused: string | null;
  onAnswer: (answer: ScriptAnswers) => void;
};

function QuestionForm({
  title,
  children,
  goOn,
  disabled,
  waiting,
  refused,
  onSubmit,
}: {
  title: string;
  children: ReactNode;
  goOn: string;
  disabled: boolean;
  waiting: boolean;
  refused: string | null;
  onSubmit: () => void;
}) {
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!disabled && !waiting) onSubmit();
  };
  return (
    <form className="flex flex-col gap-3" onSubmit={submit}>
      <h3 className="font-serif text-lg leading-tight break-words">{title}</h3>
      {children}
      {refused ? (
        <p
          role="alert"
          className="font-serif text-base break-words text-destructive"
        >
          {refused}
        </p>
      ) : null}
      <Button
        type="submit"
        className="h-10 w-fit text-base"
        disabled={disabled || waiting}
      >
        {waiting ? (
          <Loader2 className="animate-spin" data-icon="inline-start" />
        ) : null}
        {waiting ? "The host is reading…" : goOn}
      </Button>
    </form>
  );
}

function WhichLine({ name, waiting, refused, onAnswer }: AnswerProps) {
  const [line, setLine] = useState("");
  return (
    <QuestionForm
      title={`Which line loads ${name}?`}
      goOn="Go on"
      disabled={!line.trim()}
      waiting={waiting}
      refused={refused}
      onSubmit={() => onAnswer({ line: line.trim() })}
    >
      <p className={CO_ADMIN_TEXT_CLASS}>
        Whoever wrote the script tells others how to install it, on its page or
        at the top of the file. There is a line in it with the word
        &ldquo;require&rdquo;, such as:
      </p>
      <code className="font-mono text-sm wrap-anywhere text-foreground/85">
        {EXAMPLE}
      </code>
      <p className={CO_ADMIN_TEXT_CLASS}>
        Copy the line for this script and put it here.
      </p>
      <Input
        autoFocus
        value={line}
        aria-label="The line that loads the script"
        spellCheck={false}
        autoCapitalize="none"
        className="h-10 font-mono"
        disabled={waiting}
        onChange={(event) => setLine(event.target.value)}
      />
    </QuestionForm>
  );
}

function WhatItNeeds({
  name,
  maybe,
  lacks,
  others,
  waiting,
  refused,
  onAnswer,
}: AnswerProps & { maybe: string[]; lacks: string[]; others: string[] }) {
  const [ticked, setTicked] = useState<ReadonlySet<string>>(new Set());
  const [sought, setSought] = useState("");
  const more = [...new Set(others)]
    .filter((other) => !maybe.includes(other))
    .sort((a, b) => a.localeCompare(b));
  const shown = more.filter(
    (other) =>
      ticked.has(other) || other.toLowerCase().includes(sought.toLowerCase()),
  );
  const box = (other: string) => (
    <label
      key={other}
      className="flex cursor-pointer items-center gap-3 px-3 py-2 font-serif text-base hover:bg-accent/5"
    >
      <Checkbox
        disabled={waiting}
        checked={ticked.has(other)}
        onCheckedChange={(checked) => {
          const next = new Set(ticked);
          if (checked === true) next.add(other);
          else next.delete(other);
          setTicked(next);
        }}
      />
      <span className="min-w-0 break-words">{other}</span>
    </label>
  );
  const boxes = "flex flex-col rounded-lg border border-border/50";

  return (
    <QuestionForm
      title={`Which other scripts does ${name} need?`}
      goOn={ticked.size > 0 ? "Go on" : "It needs none"}
      disabled={false}
      waiting={waiting}
      refused={refused}
      onSubmit={() => onAnswer({ needs: [...ticked] })}
    >
      {maybe.length > 0 ? (
        <>
          <p className={CO_ADMIN_TEXT_CLASS}>
            It speaks of {maybe.length > 1 ? "these" : "this one"}, and it is
            not clear whether it works without. Its page may say so. Tick what
            it needs.
          </p>
          <div className={boxes}>{maybe.map(box)}</div>
        </>
      ) : null}
      {lacks.length > 0 ? (
        <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>
          Its program uses something by the name of {listed(lacks)}, and the
          host does not know where that comes from. The page of the script may
          say which other script has it.
        </p>
      ) : null}
      {more.length > 0 ? (
        <Fold title="It needs another one">
          {more.length > 8 ? (
            <Input
              value={sought}
              aria-label="Search the scripts"
              placeholder="Search"
              className="h-10 text-base"
              onChange={(event) => setSought(event.target.value)}
            />
          ) : null}
          <div className={`max-h-60 overflow-y-auto ${boxes}`}>
            {shown.map(box)}
          </div>
        </Fold>
      ) : null}
      <p className={QUIET_TEXT_CLASS}>
        If you do not know, go on. Should something be missing, the script fails
        when the host tries it, and nothing changes on your server.
      </p>
    </QuestionForm>
  );
}
