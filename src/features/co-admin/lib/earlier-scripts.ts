import type { AdminScriptSet } from "@/types";

/**
 * What "back" means when nobody says how far: the newest choice with which no script has
 * stopped the game, and which the host still takes.
 */
export const toGoBackTo = (
  earlier: AdminScriptSet[],
): AdminScriptSet | undefined =>
  earlier.find(
    ({ stoppedTheGame, cannotGoBackBecause }) =>
      !stoppedTheGame && !cannotGoBackBecause,
  );
