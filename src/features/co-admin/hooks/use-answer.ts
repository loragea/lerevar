import { problemOf } from "@/features/co-admin/lib/co-admin-api";
import type { AdminProblem } from "@/types";
import { useCallback, useEffect, useState } from "react";

/** Asks once, and again when `ask` changes or `again` is called. */
export function useAnswer<T>(ask: () => Promise<T>) {
  const [answer, setAnswer] = useState<T | null>(null);
  const [problem, setProblem] = useState<AdminProblem | null>(null);
  const [tries, setTries] = useState(0);
  useEffect(() => {
    let gone = false;
    setAnswer(null);
    setProblem(null);
    ask().then(
      (next) => {
        if (!gone) setAnswer(next);
      },
      (error) => {
        if (!gone) setProblem(problemOf(error));
      },
    );
    return () => {
      gone = true;
    };
  }, [ask, tries]);
  const again = useCallback(() => setTries((count) => count + 1), []);
  return { answer, problem, again };
}
