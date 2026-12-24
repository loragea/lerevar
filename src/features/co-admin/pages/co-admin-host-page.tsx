import {
  AskingTheHost,
  SavedHostPage,
} from "@/features/co-admin/components/saved-host-page";
import { useHostServers } from "@/features/co-admin/hooks/use-host-servers";
import {
  serverHref,
  serversHref,
} from "@/features/co-admin/lib/co-admin-hrefs";
import { coAdminApi } from "@/features/co-admin/lib/co-admin-api";
import { useEffect } from "react";
import { useSearchParams } from "wouter";
import { navigate } from "wouter/use-browser-location";

/**
 * Finds the page to open for a host: its servers if it has several, and
 * otherwise that of its only one. With `?instance=` it is that of a joined
 * server.
 */
export function CoAdminHostPage() {
  return <SavedHostPage>{({ id }) => <Finding hostId={id} />}</SavedHostPage>;
}

function Finding({ hostId }: { hostId: string }) {
  const [search] = useSearchParams();
  const instanceId = search.get("instance");
  const { refresh } = useHostServers(hostId);

  useEffect(() => {
    let gone = false;
    const find = async () => {
      // Without a list it is an older host, which has one server, or one that
      // cannot be asked now. The page of the first server says which.
      const { list, problem } = await refresh();
      // Read after the list, which may have shown that the saved address is
      // that of one server of the host.
      const hosts = instanceId ? await coAdminApi.hosts().catch(() => []) : [];
      const joined = hosts
        .find(({ id }) => id === hostId)
        ?.joined.find((joined) => joined.instanceId === instanceId);
      if (!instanceId || !joined) {
        return list && list.servers.length > 1
          ? serversHref(hostId)
          : serverHref(hostId, "");
      }
      const { server } = joined;
      const listed = list?.servers.some(({ name }) => name === server);
      if (server && !listed && (!problem || problem.kind === "unsupported")) {
        // Something else at an address below the host's, with its own tokens.
        return `/co-admin/add?instance=${encodeURIComponent(instanceId)}`;
      }
      return serverHref(hostId, server);
    };
    void find().then((href) => {
      if (!gone) navigate(href, { replace: true });
    });
    return () => {
      gone = true;
    };
  }, [hostId, instanceId, refresh]);

  return <AskingTheHost />;
}
