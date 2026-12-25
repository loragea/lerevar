import type { AdminScriptSet } from "@/types";

/** An earlier choice of scripts, with what newer hosts say of it. */
export type EarlierScripts = AdminScriptSet & {
  /** A sentence. The owner no longer allows where one of its scripts is from, for one. */
  cannotGoBackBecause?: string | null;
};

/**
 * What "back" means when nobody says how far: the newest choice with which no script has
 * stopped the game, and which the host still takes.
 */
export const toGoBackTo = (
  earlier: EarlierScripts[],
): EarlierScripts | undefined =>
  earlier.find(
    ({ stoppedTheGame, cannotGoBackBecause }) =>
      !stoppedTheGame && !cannotGoBackBecause,
  );
