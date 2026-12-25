import { useAnswer } from "@/features/co-admin/hooks/use-answer";
import {
  coAdminApi,
  keyOf,
  problemOf,
  type ScriptAnswers,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import { withAnswer } from "@/features/co-admin/lib/found-scripts";
import type {
  AddedScript,
  WorkedOutScript,
} from "@/features/co-admin/lib/script-draft";
import type {
  AdminFoundScript,
  AdminFoundScripts,
  AdminProblem,
} from "@/types";
import { useCallback, useRef, useState } from "react";

type Search = { commit: string; found: AdminFoundScripts };

const MOST_SEARCHES = 10;

/**
 * What was searched lately. A search takes the host seconds, and goes on when the co-admin
 * leaves. Nothing about a version changes after it was made.
 */
const searches = new Map<string, Promise<Search>>();

function search(place: ServerPlace, source: string, fetchedAt: string | null) {
  const key = `${keyOf(place)} ${source} ${fetchedAt}`;
  const before = searches.get(key);
  if (before) return before;
  const under = (async () => {
    const [newest] = await coAdminApi.scriptVersions(place, source, "");
    if (!newest) throw "The host has found nothing there.";
    const { commit } = newest;
    const asked = { source, commit };
    return { commit, found: await coAdminApi.findScripts(place, asked) };
  })();
  searches.set(key, under);
  under.catch(() => searches.delete(key));
  if (searches.size > MOST_SEARCHES) {
    searches.delete([...searches.keys()][0]);
  }
  return under;
}

/** The scripts that the host finds in a source, with what the co-admin says about them. */
export function useFoundScripts(
  { hostId, address }: ServerPlace,
  source: string,
  /** When the host last looked there. */
  fetchedAt: string | null,
) {
  const { answer, problem, again } = useAnswer(
    useCallback(
      () => search({ hostId, address }, source, fetchedAt),
      [hostId, address, source, fetchedAt],
    ),
  );

  const commit = answer?.commit ?? "";
  const [told, setTold] = useState<
    { commit: string; scripts: AdminFoundScript[]; isAnswer: boolean }[]
  >([]);
  const answers = useRef(new Map<string, ScriptAnswers>());
  const [telling, setTelling] = useState(false);
  const [refused, setRefused] = useState<AdminProblem | null>(null);
  // Only the last one that was asked for is on the screen.
  const last = useRef(0);

  /** Tells the host about one file. What it makes of that takes the place of the script. */
  const tell = async (file: string, said: ScriptAnswers) => {
    if (!answer) return;
    const number = ++last.current;
    const key = `${commit} ${file}`;
    const all = { ...answers.current.get(key), ...said };
    setTelling(true);
    setRefused(null);
    try {
      const { scripts } = await coAdminApi.findScripts(
        { hostId, address },
        { source, commit, file, ...all },
      );
      answers.current.set(key, all);
      const isAnswer = Object.keys(all).length > 0;
      setTold((before) => [...before, { commit, scripts, isAnswer }]);
    } catch (error) {
      if (number === last.current) setRefused(problemOf(error));
    } finally {
      if (number === last.current) setTelling(false);
    }
  };

  /** Goes on without waiting for the host, or without its last refusal. */
  const leave = () => {
    last.current += 1;
    setTelling(false);
    setRefused(null);
  };

  const forget = () => {
    leave();
    answers.current.clear();
    setTold([]);
  };

  // The host may have fetched a newer version since.
  const ofThis = told.filter((one) => one.commit === commit);
  return {
    found: answer?.found ?? null,
    commit,
    scripts: ofThis.reduce(
      (all, { scripts }) => withAnswer(all, scripts),
      answer?.found.scripts ?? [],
    ),
    problem,
    again,
    tell,
    telling,
    refused,
    leave,
    forget,
    /** Whether something was said here that can be taken back. */
    hasAnswers: ofThis.some(({ isAnswer }) => isAnswer),
  };
}

/** A script that the host has found as one to be added, each in its newest version. */
export async function asAdded(
  place: ServerPlace,
  script: AdminFoundScript,
  along: AdminFoundScript[],
  brings: string[],
): Promise<AddedScript> {
  const chosen: WorkedOutScript[] = [];
  // One after the other, as the host answers few such questions at a time.
  for (const { name, recipe } of [script, ...along]) {
    if (!recipe) throw `The host does not know yet how ${name} is loaded.`;
    const { source, path } = recipe;
    const [version] = await coAdminApi.scriptVersions(place, source, path);
    if (!version) throw `The host knows of no version of ${name}.`;
    chosen.push({ name, source, version, recipe });
  }
  const [{ name, source, version, recipe }, ...others] = chosen;
  const { path, about } = recipe;
  return {
    name,
    source,
    path,
    about,
    version,
    recipe,
    brings,
    along: others,
  };
}
