import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { Separator } from "@/components/ui/separator";
import {
  BackLink,
  CO_ADMIN_CARD_CLASS,
  Section,
} from "@/features/co-admin/components/co-admin-ui";
import { NewServerSection } from "@/features/co-admin/components/new-server-section";
import {
  AskingTheHost,
  SavedHostPage,
} from "@/features/co-admin/components/saved-host-page";
import { ServerRow } from "@/features/co-admin/components/server-row";
import {
  HostProblem,
  TokenSection,
} from "@/features/co-admin/components/token-section";
import { useHostServers } from "@/features/co-admin/hooks/use-host-servers";
import { serverHref } from "@/features/co-admin/lib/co-admin-hrefs";
import type { HostServer, SavedHost } from "@/types";
import { RefreshCw } from "lucide-react";

/** Every server of a host, those that were removed included. */
export function HostServersPage() {
  return <SavedHostPage>{(host) => <Servers host={host} />}</SavedHostPage>;
}

function Servers({ host }: { host: SavedHost }) {
  const { list, problem, action, reading, refresh, act } = useHostServers(
    host.id,
    { followed: true },
  );
  const removed = list?.servers.filter(({ state }) => state === "removed");
  const others = list?.servers.filter(({ state }) => state !== "removed");
  const rows = (servers: HostServer[]) => (
    <ul className="flex flex-col gap-3">
      {servers.map((server) => (
        <ServerRow
          key={server.name}
          server={server}
          href={serverHref(host.id, server.name)}
          action={action}
          onDo={(deed, server) => void act(deed, server)}
        />
      ))}
    </ul>
  );

  return (
    <div className="mx-auto flex w-full max-w-3xl flex-col gap-5 px-1 pb-10">
      <BackLink href="/co-admin" label="Co-admin" />
      <Card className={CO_ADMIN_CARD_CLASS} disableHover disableTap>
        <CardHeader className="flex flex-col gap-2 border-b border-border/50 pt-5 pb-4 text-left">
          <h1 className="font-display text-3xl tracking-[0.08em] text-gradient-gold">
            Servers
          </h1>
          <div className="flex w-full flex-wrap items-center gap-3">
            <p className="min-w-0 flex-1 font-mono text-sm break-all text-foreground/65">
              Co-admin at {list?.address ?? host.address}
            </p>
            <Button
              variant="outline"
              size="sm"
              disabled={reading || action !== null}
              onClick={() => void refresh()}
            >
              <RefreshCw
                className={reading ? "animate-spin" : undefined}
                data-icon="inline-start"
              />
              Refresh
            </Button>
          </div>
        </CardHeader>
        <CardContent className="flex flex-col gap-6 py-5">
          {problem ? (
            <HostProblem
              host={host}
              problem={problem}
              outdated={list !== null}
            />
          ) : null}
          {list && others && removed ? (
            <>
              <Section
                title="On this host"
                description="Open a server to change its mods and settings. Players enter its address in Lerevar, and its password."
              >
                {rows(others)}
              </Section>
              {removed.length > 0 ? (
                <Section
                  title="Removed"
                  description="Nobody can play on these. Their worlds and mods are still on the host."
                >
                  {rows(removed)}
                </Section>
              ) : null}
              <Separator className="bg-border/60" />
              <NewServerSection hostId={host.id} list={list} action={action} />
            </>
          ) : problem ? null : (
            <AskingTheHost />
          )}
          <Separator className="bg-border/60" />
          <TokenSection host={host} several />
        </CardContent>
      </Card>
    </div>
  );
}
