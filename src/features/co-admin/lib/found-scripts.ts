import type {
  AdminFoundScript,
  AdminOfferedScript,
  AdminServerScript,
} from "@/types";
import type { ScriptDraft } from "@/features/co-admin/lib/script-draft";

/** A script that Lerevar knows, and where it comes from. */
export type KnownScript = Pick<
  AdminOfferedScript,
  "recipe" | "brings" | "lacks"
>;

/** What comes next before a script that the host has found can be added. */
export type NextStep =
  | {
      kind: "add";
      /** The names of all that it needs. */
      brings: string[];
      /** Those of them that Lerevar does not know, without what the server has. */
      along: AdminFoundScript[];
    }
  /** The question of this one, or of one that it needs, is open. */
  | { kind: "ask"; script: AdminFoundScript }
  | { kind: "never"; script: AdminFoundScript; why: string }
  /** It needs these, and they are in none of the places that the owner allows. */
  | { kind: "lacks"; names: string[] };

const isOffered = (script: AdminFoundScript, known: KnownScript[]) =>
  known.some(
    ({ recipe }) =>
      recipe.name === script.name &&
      recipe.source === script.recipe?.source &&
      recipe.path === script.recipe.path,
  );

/** What the host has found beside the scripts that Lerevar knows. */
export const othersIn = (found: AdminFoundScript[], known: KnownScript[]) =>
  found.filter((script) => !isOffered(script, known));

/** What the host found, with its answer about one file, which stands first in it. */
export function withAnswer(
  found: AdminFoundScript[],
  answer: AdminFoundScript[],
): AdminFoundScript[] {
  const [asked, ...others] = answer;
  if (!asked) return found;
  const files = new Set(found.map(({ file }) => file));
  return [
    ...found.map((script) => (script.file === asked.file ? asked : script)),
    ...(files.has(asked.file) ? [] : [asked]),
    // What was answered about those before counts.
    ...others.filter(({ file }) => !files.has(file)),
  ];
}

/** Follows what `script` needs until something is open or all of it is there. */
export function nextStep(
  script: AdminFoundScript,
  found: AdminFoundScript[],
  known: KnownScript[],
  scripts: AdminServerScript[],
  draft: ScriptDraft,
): NextStep {
  const brings = new Set<string>();
  const seen = new Set([script.file]);
  const steps: NextStep[] = [];
  const lacks = new Set<string>();
  const isChosen = (name: string) =>
    [...draft.added.values()].some(
      (added) =>
        added.name === name || added.along.some((other) => other.name === name),
    );

  const queue = [script];
  for (const one of queue) {
    if (one.question?.kind === "cannotBeLoaded") {
      steps.push({ kind: "never", script: one, why: one.question.why });
    } else if (!one.recipe) {
      steps.push({ kind: "ask", script: one });
    }
    for (const need of one.recipe?.needs ?? []) {
      brings.add(need);
      if (scripts.some(({ name }) => name === need)) continue;
      const near = found.filter(
        (other) => other.name === need && !isOffered(other, known),
      );
      const same = near.find(({ forVersion }) => forVersion === one.forVersion);
      const beside = same ?? near[0];
      if (beside && (beside.recipe || !isChosen(need))) {
        if (!seen.has(beside.file)) queue.push(beside);
        seen.add(beside.file);
        continue;
      }
      const offer = known.find(({ recipe }) => recipe.name === need);
      if (offer) {
        offer.brings.forEach((name) => brings.add(name));
        offer.lacks.forEach((name) => lacks.add(name));
      } else if (!isChosen(need)) {
        lacks.add(need);
      }
    }
  }

  if (lacks.size > 0) steps.push({ kind: "lacks", names: [...lacks] });
  // Nobody is asked about a script that cannot be added whatever they answer.
  return (
    steps.find(({ kind }) => kind !== "ask") ??
    steps[0] ?? {
      kind: "add",
      brings: [...brings].filter((name) => name !== script.name),
      along: queue.slice(1),
    }
  );
}
