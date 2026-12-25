/** Opens a host at its servers, or at its server if it has only one. */
export const hostHref = (hostId: string) =>
  `/co-admin/hosts/${encodeURIComponent(hostId)}`;

/** Opens a host at the server that this player has joined as `instanceId`. */
export const joinedHref = (hostId: string, instanceId: string) =>
  `${hostHref(hostId)}?instance=${encodeURIComponent(instanceId)}`;

export const serversHref = (hostId: string) => `${hostHref(hostId)}/servers`;

export const newServerHref = (hostId: string) =>
  `${hostHref(hostId)}/new-server`;

/** `server` is its name in the host's address, which is empty for the first. */
export const serverHref = (hostId: string, server: string) =>
  server
    ? `${serversHref(hostId)}/${encodeURIComponent(server)}`
    : `${hostHref(hostId)}/first`;

/** Whether `path` is one of the co-admin's pages. */
export const isCoAdminPage = (path: string) =>
  path === "/co-admin" || path.startsWith("/co-admin/");
