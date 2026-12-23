import { coAdminApi, problemOf } from "@/features/co-admin/lib/co-admin-api";
import type { SavedHost } from "@/types";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";

/** The hosts this player is a co-admin of, or `null` until they are read. */
export function useSavedHosts() {
  const [hosts, setHosts] = useState<SavedHost[] | null>(null);

  const reload = useCallback(async () => {
    try {
      setHosts(await coAdminApi.hosts());
    } catch (error) {
      setHosts([]);
      toast.error(problemOf(error).message);
    }
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  return { hosts, reload };
}
