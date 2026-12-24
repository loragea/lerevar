import {
  coAdminApi,
  problemOf,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import type { AdminServerSettings, AdminServerSettingsChange } from "@/types";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";

const READABLE_FOR_MS = 12_000;

/**
 * The settings of a server, or `null` until they are read and on a host that is
 * older than they are. `asOf` changes when they are to be read again.
 */
export function useServerSettings(place: ServerPlace, asOf: unknown) {
  const { hostId, address } = place;
  const [settings, setSettings] = useState<AdminServerSettings | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let gone = false;
    coAdminApi
      .settings({ hostId, address })
      .then((next) => {
        if (!gone) setSettings(next);
      })
      // What stands in the way is on the page already, for the server itself.
      .catch(() => undefined);
    return () => {
      gone = true;
    };
  }, [hostId, address, asOf]);

  /** Whether it was done. */
  const save = useCallback(
    async (change: AdminServerSettingsChange) => {
      setSaving(true);
      try {
        const next = await coAdminApi.changeSettings(
          { hostId, address },
          change,
        );
        setSettings(next);
        toast.success("Settings saved");
        return true;
      } catch (error) {
        toast.error(problemOf(error).message, { duration: READABLE_FOR_MS });
        return false;
      } finally {
        setSaving(false);
      }
    },
    [hostId, address],
  );

  return { settings, saving, save };
}
