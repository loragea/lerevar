import { Button } from "@/components/ui/button";
import {
  CO_ADMIN_TEXT_CLASS,
  Section,
} from "@/features/co-admin/components/co-admin-ui";
import type { ServersAction } from "@/features/co-admin/hooks/use-host-servers";
import { newServerHref } from "@/features/co-admin/lib/co-admin-hrefs";
import type { HostServers } from "@/types";
import { Plus } from "lucide-react";
import { Link } from "wouter";

/** The way to another server, or why there can be none. */
export function NewServerSection({
  hostId,
  list,
  action,
}: {
  hostId: string;
  list: HostServers;
  action: ServersAction | null;
}) {
  const making =
    action?.kind === "make" ||
    list.servers.some(({ state }) => state === "making");
  return (
    <Section
      title="Another server"
      description={
        list.canMake
          ? `It gets its own address, password, mods and world. This host has room for ${list.freePorts} more.`
          : undefined
      }
    >
      {!list.canMake ? (
        <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>
          {list.cannotMakeBecause ?? "This host cannot have another server."}
        </p>
      ) : making ? (
        <p className={CO_ADMIN_TEXT_CLASS}>
          One is being made. The next one can be made after that.
        </p>
      ) : (
        <Button variant="outline" className="h-10 text-base" asChild>
          <Link href={newServerHref(hostId)}>
            <Plus data-icon="inline-start" />
            New server
          </Link>
        </Button>
      )}
    </Section>
  );
}
