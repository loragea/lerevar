import {
  coAdminApi,
  problemOf,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import type { AdminProblem, AdminScriptSources } from "@/types";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";

const READABLE_FOR_MS = 12_000;
const LOOK_AGAIN_AFTER_MS = 4_000;
/** The host gives up on a source after two minutes, and takes one after the other. */
const LOOK_AGAIN_TIMES = 150;

/**
 * The places that the owner of a host allows scripts from. The host is asked again only
 * while it fetches from one of them. `onNews` is called when that is over.
 */
export function useScriptSources(
  { hostId, address }: ServerPlace,
  asOf: unknown,
  onNews: () => void,
) {
  const [sources, setSources] = useState<AdminScriptSources | null>(null);
  const [problem, setProblem] = useState<AdminProblem | null>(null);
  const [asking, setAsking] = useState(false);
  const [looks, setLooks] = useState(0);

  const read = useCallback(async () => {
    try {
      setSources(await coAdminApi.scriptSources({ hostId, address }));
      setProblem(null);
    } catch (error) {
      setProblem(problemOf(error));
    }
  }, [hostId, address]);

  useEffect(() => {
    void read();
  }, [read, asOf]);

  const fetching =
    sources?.sources.some(({ state }) => state === "fetching") ?? false;

  useEffect(() => {
    if (!fetching || looks >= LOOK_AGAIN_TIMES) return;
    const timer = window.setTimeout(() => {
      void read().finally(() => setLooks((count) => count + 1));
    }, LOOK_AGAIN_AFTER_MS);
    return () => window.clearTimeout(timer);
  }, [fetching, looks, read]);

  useEffect(() => {
    if (!fetching) return;
    return onNews;
  }, [fetching, onNews]);

  /** Has the host look for newer versions. */
  const lookForNews = useCallback(async () => {
    setAsking(true);
    setLooks(0);
    try {
      const next = await coAdminApi.fetchScriptSources({ hostId, address });
      setSources(next);
      if (!next.sources.some(({ state }) => state === "fetching")) {
        onNews();
        toast.info(
          "The host has looked there within the last ten minutes. It does not look more often.",
          { duration: READABLE_FOR_MS },
        );
      }
    } catch (error) {
      toast.error(problemOf(error).message, { duration: READABLE_FOR_MS });
    } finally {
      setAsking(false);
    }
  }, [hostId, address, onNews]);

  return {
    sources: sources?.sources ?? null,
    problem,
    fetching: asking || (fetching && looks < LOOK_AGAIN_TIMES),
    read,
    lookForNews,
  };
}

export type ScriptSources = ReturnType<typeof useScriptSources>;
