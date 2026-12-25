import {
  coAdminApi,
  keyOf,
  problemOf,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import {
  choicesOf,
  differences,
  hasTaken,
  isEmpty,
  NO_CHANGES,
  onTopOf,
  withAdded,
  withRemoved,
  type AddedScript,
  type ScriptDraft,
} from "@/features/co-admin/lib/script-draft";
import type {
  AdminProblem,
  AdminScriptChoice,
  AdminServerScripts,
} from "@/types";
import { useCallback, useEffect, useMemo, useSyncExternalStore } from "react";
import { toast } from "sonner";

const READABLE_FOR_MS = 12_000;

export type ScriptAction = "try" | "back" | "turnOff" | "dismiss";

/** What somebody else has done to the scripts while this co-admin was choosing. */
export type Meanwhile = ReturnType<typeof differences> & {
  /** Who was the last to do so. `null` from a host that does not say. */
  by: string | null;
  at: string | null;
  /** What of the own changes means nothing any more, in sentences. */
  lost: string[];
};

type Known = {
  /** `undefined` until it is read, and `null` for a host that is older than scripts. */
  scripts: AdminServerScripts | null | undefined;
  unread: AdminProblem | null;
  draft: ScriptDraft;
  meanwhile: Meanwhile | null;
  action: ScriptAction | null;
  /** Why the host did not take the draft. */
  refused: AdminProblem | null;
};

const NOTHING: Known = {
  scripts: undefined,
  unread: null,
  draft: NO_CHANGES,
  meanwhile: null,
  action: null,
  refused: null,
};

/**
 * What is known of each server's scripts and what was changed here and is not sent yet. It
 * outlives the page, so that nobody loses their choice by looking at something else, and
 * a trial start goes on meanwhile.
 */
const known = new Map<string, Known>();
const listeners = new Set<() => void>();
/** Counts the changes made from here, so that an older answer is not taken for news. */
const changesMade = new Map<string, number>();

const knownOf = (key: string) => known.get(key) ?? NOTHING;

function update(key: string, change: Partial<Known>) {
  known.set(key, { ...knownOf(key), ...change });
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Takes in what the server has now, with the draft on top of it. */
function learn(key: string, next: AdminServerScripts | null, own: boolean) {
  const { scripts: before, draft, meanwhile } = knownOf(key);
  const change: Partial<Known> = { scripts: next, unread: null };
  if (next && before && before.set !== next.set && !isEmpty(draft)) {
    const rebased = onTopOf(next.scripts, draft);
    change.draft = rebased.draft;
    change.refused = null;
    if (!own) {
      change.meanwhile = {
        ...differences(before.scripts, next.scripts),
        by: next.by ?? null,
        at: next.at ?? null,
        lost: [...(meanwhile?.lost ?? []), ...rebased.lost],
      };
    }
  }
  update(key, change);
}

/** The scripts of a server. `asOf` changes when they are to be read again. */
export function useServerScripts(
  { hostId, address }: ServerPlace,
  asOf: unknown,
) {
  const place = useMemo(() => ({ hostId, address }), [hostId, address]);
  const key = keyOf(place);
  const state = useSyncExternalStore(subscribe, () => knownOf(key));

  const read = useCallback(async () => {
    const before = changesMade.get(key);
    try {
      const next = await coAdminApi.scripts(place);
      if (changesMade.get(key) === before) learn(key, next, false);
    } catch (error) {
      update(key, { unread: problemOf(error) });
    }
  }, [key, place]);

  useEffect(() => {
    // The answer to what is under way has the news.
    if (!knownOf(key).action) void read();
  }, [key, read, asOf]);

  /** Does one thing to the scripts, and nothing else until it is over. */
  const act = useCallback(
    async (
      action: ScriptAction,
      request: (set: number) => Promise<AdminServerScripts>,
      onProblem: (problem: AdminProblem) => Promise<boolean>,
    ) => {
      const { scripts, action: underWay } = knownOf(key);
      if (!scripts || underWay) return false;
      update(key, { action });
      try {
        const next = await request(scripts.set);
        changesMade.set(key, (changesMade.get(key) ?? 0) + 1);
        learn(key, next, true);
        return true;
      } catch (error) {
        return await onProblem(problemOf(error));
      } finally {
        update(key, { action: null });
      }
    },
    [key],
  );

  /** Tells what went wrong, and shows how it is now. */
  const failed = useCallback(
    async (problem: AdminProblem) => {
      toast.error(problem.message, { duration: READABLE_FOR_MS });
      await read();
      return false;
    },
    [read],
  );

  const setDraft = useCallback(
    (draft: ScriptDraft) => update(key, { draft, refused: null }),
    [key],
  );

  const forget = useCallback(
    () => update(key, { draft: NO_CHANGES, refused: null, meanwhile: null }),
    [key],
  );

  /** What others did needs no more telling. */
  const seen = useCallback(() => update(key, { meanwhile: null }), [key]);

  /** Puts a script on top of the draft as it is by then. */
  const add = useCallback(
    (script: AddedScript) => {
      const { scripts, draft } = knownOf(key);
      if (scripts) setDraft(withAdded(scripts.scripts, draft, script));
    },
    [key, setDraft],
  );

  /** Has the host try the draft and use it. Resolves to whether it does. */
  const send = useCallback(async () => {
    const { scripts, draft } = knownOf(key);
    if (!scripts) return false;
    const choices = choicesOf(scripts.scripts, draft);
    update(key, { refused: null, meanwhile: null });
    const taken = await act(
      "try",
      (set) => coAdminApi.changeScripts(place, { set, scripts: choices }),
      async (problem) => {
        if (problem.kind !== "changed" && problem.kind !== "noAnswer") {
          update(key, { refused: problem });
          return false;
        }
        await read();
        const now = knownOf(key).scripts;
        if (now && now.set !== scripts.set && hasTaken(now.scripts, choices)) {
          return true;
        }
        if (problem.kind === "noAnswer") update(key, { refused: problem });
        return false;
      },
    );
    if (taken) {
      forget();
      toast.success("The scripts work. They count from the next restart.");
    }
    return taken;
  }, [key, place, act, read, forget]);

  const sendOther = useCallback(
    (action: ScriptAction, choices: AdminScriptChoice[]) =>
      act(
        action,
        (set) => coAdminApi.changeScripts(place, { set, scripts: choices }),
        failed,
      ),
    [act, place, failed],
  );

  /** Takes one script out, with those that need it, and leaves the draft as it is. */
  const turnOff = useCallback(
    async (name: string) => {
      const scripts = knownOf(key).scripts?.scripts ?? [];
      const without = withRemoved(NO_CHANGES, name);
      return sendOther("turnOff", choicesOf(scripts, without));
    },
    [key, sendOther],
  );

  const turnAllOff = useCallback(() => sendOther("turnOff", []), [sendOther]);

  /** Has the scripts of an earlier set count again. The draft is forgotten. */
  const back = useCallback(
    async (to: number) => {
      const done = await act(
        "back",
        (set) => coAdminApi.takeBackScripts(place, { set, to }),
        failed,
      );
      if (done) forget();
      return done;
    },
    [act, place, failed, forget],
  );

  const dismiss = useCallback(
    () => act("dismiss", () => coAdminApi.dismissScriptProblem(place), failed),
    [act, place, failed],
  );

  return {
    ...state,
    read,
    setDraft,
    add,
    forget,
    seen,
    send,
    turnOff,
    turnAllOff,
    back,
    dismiss,
  };
}

export type ServerScripts = ReturnType<typeof useServerScripts>;
