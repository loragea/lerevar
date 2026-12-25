import type {
  AdminScriptChoice,
  AdminScriptVersion,
  AdminServerScript,
  Recipe,
} from "@/types";

export type ChosenVersion = Pick<AdminScriptVersion, "commit" | "date" | "tag">;

/** A script that is on no list, with the recipe that the host has worked out for it. */
export type WorkedOutScript = {
  name: string;
  source: string;
  version: ChosenVersion;
  recipe: Recipe;
};

/** A script that the server is to get. */
export type AddedScript = {
  name: string;
  source: string;
  path: string;
  about: string;
  version: ChosenVersion;
  /** `null` for one that Lerevar knows. The host has its recipe then. */
  recipe: Recipe | null;
  /** The names of all that it needs. */
  brings: string[];
  /** Those of them that Lerevar does not know. The host adds the others by itself. */
  along: WorkedOutScript[];
};

/**
 * What a co-admin has changed on the page and not sent yet. It has only the changes, so
 * that it can go on top of what somebody else has chosen meanwhile. The names in it are a
 * host's: they are keys of maps, never of objects.
 */
export type ScriptDraft = {
  added: ReadonlyMap<string, AddedScript>;
  removed: ReadonlySet<string>;
  versions: ReadonlyMap<string, ChosenVersion>;
  /** By script and key. `null` is the value that the script comes with. */
  settings: ReadonlyMap<string, ReadonlyMap<string, unknown>>;
};

export const NO_CHANGES: ScriptDraft = {
  added: new Map(),
  removed: new Set(),
  versions: new Map(),
  settings: new Map(),
};

export const isEmpty = ({ added, removed, versions, settings }: ScriptDraft) =>
  added.size + removed.size + versions.size + settings.size === 0;

function withEntry<V>(
  map: ReadonlyMap<string, V>,
  key: string,
  value: V | null,
) {
  const next = new Map(map);
  if (value === null) next.delete(key);
  else next.set(key, value);
  return next;
}

/**
 * What is gone if `removed` are taken out: them, every script that does not work without
 * one of them, and what was there only for those. `kept` stays unless something it needs goes.
 */
export function leavingWith(
  scripts: AdminServerScript[],
  removed: Iterable<string>,
  kept: ReadonlySet<string> = new Set(),
): Set<string> {
  const asked = new Set(removed);
  const leaving = new Set(
    scripts.filter(({ name }) => asked.has(name)).map(({ name }) => name),
  );
  for (let before = -1; before !== leaving.size; ) {
    before = leaving.size;
    for (const { name, neededBy, addedUnasked } of scripts) {
      if (leaving.has(name)) {
        neededBy.forEach((other) => leaving.add(other));
      } else if (
        addedUnasked &&
        !kept.has(name) &&
        neededBy.length > 0 &&
        neededBy.every((other) => leaving.has(other))
      ) {
        leaving.add(name);
      }
    }
  }
  return leaving;
}

const broughtBy = (draft: ScriptDraft) =>
  new Set([...draft.added.values()].flatMap(({ brings }) => brings));

export const leaving = (scripts: AdminServerScript[], draft: ScriptDraft) =>
  leavingWith(scripts, draft.removed, broughtBy(draft));

/** The scripts of the draft that do not work without `name`. */
export const addedThatNeed = (draft: ScriptDraft, name: string) =>
  [...draft.added.values()]
    .filter(({ brings }) => brings.includes(name))
    .map((added) => added.name);

/**
 * What there is of a script that could be added: nothing, this very one, or another one of
 * its name. `path` may be a file in the folder that a recipe names.
 */
export function presenceOf(
  scripts: AdminServerScript[],
  draft: ScriptDraft,
  { name, source, path }: { name: string; source: string; path: string },
): "none" | "chosen" | "there" | "leaving" | "another" {
  const isThis = (other: { source: string; path: string }) =>
    other.source === source &&
    (other.path === path ||
      other.path === "" ||
      path.startsWith(`${other.path}/`));
  const added = draft.added.get(name);
  const has = scripts.find((script) => script.name === name);
  if (added) return isThis(added) ? "chosen" : "another";
  if (!has) return "none";
  if (!isThis(has)) return "another";
  return leaving(scripts, draft).has(name) ? "leaving" : "there";
}

/** Adds a script. What it needs is not taken out any more. */
export function withAdded(
  scripts: AdminServerScript[],
  draft: ScriptDraft,
  script: AddedScript,
): ScriptDraft {
  // One that goes takes along what needs it, so a need may stay only if that stays too.
  const removed = [...draft.removed].filter((name) => {
    const gone = leavingWith(scripts, [name]);
    return !script.brings.some((needed) => gone.has(needed));
  });
  return {
    ...draft,
    added: withEntry(draft.added, script.name, script),
    removed: new Set(removed),
  };
}

export const withoutAdded = (
  draft: ScriptDraft,
  name: string,
): ScriptDraft => ({
  ...draft,
  added: withEntry(draft.added, name, null),
});

/** Takes a script out, and forgets what else was to change about it. */
export const withRemoved = (draft: ScriptDraft, name: string): ScriptDraft => ({
  ...draft,
  removed: new Set([...draft.removed, name]),
  versions: withEntry(draft.versions, name, null),
  settings: withEntry(draft.settings, name, null),
});

/** Keeps `name` after all, and with it what it takes for that. */
export function withKept(
  scripts: AdminServerScript[],
  draft: ScriptDraft,
  name: string,
): ScriptDraft {
  const removed = [...draft.removed].filter(
    (other) => !leavingWith(scripts, [other]).has(name),
  );
  return { ...draft, removed: new Set(removed) };
}

/** Another version of a script that the server has or is to get. */
export function withVersion(
  scripts: AdminServerScript[],
  draft: ScriptDraft,
  name: string,
  version: ChosenVersion,
): ScriptDraft {
  const added = draft.added.get(name);
  if (added) {
    const changed = { ...added, version };
    return { ...draft, added: withEntry(draft.added, name, changed) };
  }
  const has = scripts.find((script) => script.name === name)?.commit;
  const versions = withEntry(
    draft.versions,
    name,
    has === version.commit ? null : version,
  );
  return { ...draft, versions };
}

export const withSettings = (
  draft: ScriptDraft,
  name: string,
  settings: ReadonlyMap<string, unknown>,
): ScriptDraft => ({
  ...draft,
  settings: withEntry(
    draft.settings,
    name,
    settings.size > 0 ? settings : null,
  ),
});

/** All the scripts that the server is to have, for the host. */
export function choicesOf(
  scripts: AdminServerScript[],
  draft: ScriptDraft,
): AdminScriptChoice[] {
  const gone = leaving(scripts, draft);
  const stays = scripts
    .filter(({ name }) => !gone.has(name))
    .map(({ name, source, commit }) => ({
      name,
      source,
      commit: draft.versions.get(name)?.commit ?? commit,
      settings: Object.fromEntries(draft.settings.get(name) ?? []),
    }));
  const added = [...draft.added.values()];
  // Two may need the same one, and it may be there or be asked for by now.
  const names = new Set([
    ...stays.map(({ name }) => name),
    ...draft.added.keys(),
  ]);
  const along = added
    .flatMap((script) => script.along)
    .filter(({ name }) => !names.has(name) && names.add(name));
  const chosen = [...added, ...along].map(
    ({ name, source, version, recipe }) => ({
      name,
      source,
      commit: version.commit,
      ...(recipe ? { recipe } : {}),
      settings: {},
    }),
  );
  return [...stays, ...chosen];
}

/**
 * Whether the server has what it was sent, when its answer was lost on the way. With new
 * settings nobody can tell, since the host does not list them: they are to be sent again.
 */
export function hasTaken(
  scripts: AdminServerScript[],
  sent: AdminScriptChoice[],
) {
  const isIn = ({ name, source, commit }: AdminScriptChoice) =>
    scripts.some(
      (script) =>
        script.name === name &&
        script.source === source &&
        script.commit === commit,
    );
  const names = new Set(sent.map(({ name }) => name));
  return (
    sent.every(({ settings }) => Object.keys(settings ?? {}).length === 0) &&
    sent.every(isIn) &&
    scripts.every(({ name, addedUnasked }) => addedUnasked || names.has(name))
  );
}

/** The draft on top of what the server has by now, and what of it means nothing any more. */
export function onTopOf(
  scripts: AdminServerScript[],
  draft: ScriptDraft,
): { draft: ScriptDraft; lost: string[] } {
  const lost: string[] = [];
  const has = new Map(scripts.map((script) => [script.name, script]));
  const kept = <V>(
    map: ReadonlyMap<string, V>,
    why: (name: string, value: V) => string | null,
  ) =>
    new Map(
      [...map].filter(([name, value]) => {
        const reason = why(name, value);
        if (reason) lost.push(reason);
        return !reason;
      }),
    );

  const added = kept(draft.added, (name, { source }) => {
    const other = has.get(name);
    if (!other) return null;
    return other.source === source
      ? `${name} is there already.`
      : `Somebody has added another script with the name ${name}.`;
  });
  const removed = kept(
    new Map([...draft.removed].map((name) => [name, null])),
    (name) => (has.has(name) ? null : `${name} is gone already.`),
  );
  const versions = kept(draft.versions, (name, { commit }) => {
    const script = has.get(name);
    if (!script) return `${name} is gone, so it cannot get another version.`;
    return script.commit === commit
      ? `${name} has the version that you chose.`
      : null;
  });
  const settings = kept(draft.settings, (name) =>
    has.has(name) ? null : `${name} is gone, and your settings for it with it.`,
  );
  return {
    draft: { added, removed: new Set(removed.keys()), versions, settings },
    lost,
  };
}

/** What is different between two choices of scripts, by name. */
export function differences(
  before: AdminServerScript[],
  now: AdminServerScript[],
) {
  const old = new Map(before.map((script) => [script.name, script]));
  const names = new Set(now.map(({ name }) => name));
  return {
    added: now.filter(({ name }) => !old.has(name)).map(({ name }) => name),
    removed: before
      .filter(({ name }) => !names.has(name))
      .map(({ name }) => name),
    otherVersion: now
      .filter(
        ({ name, commit }) => (old.get(name)?.commit ?? commit) !== commit,
      )
      .map(({ name }) => name),
  };
}
