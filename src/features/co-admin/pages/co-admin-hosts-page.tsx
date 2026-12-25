import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import {
  BackLink,
  CO_ADMIN_CARD_CLASS,
  CO_ADMIN_TEXT_CLASS,
} from "@/features/co-admin/components/co-admin-ui";
import { useSavedHosts } from "@/features/co-admin/hooks/use-saved-hosts";
import { hostHref } from "@/features/co-admin/lib/co-admin-hrefs";
import { useConfig } from "@/features/config/context/config-context-provider";
import { ChevronRight, Plus } from "lucide-react";
import { Link } from "wouter";

/** The hosts whose servers this player can change. */
export function CoAdminHostsPage() {
  const config = useConfig();
  const { hosts } = useSavedHosts();

  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col gap-5 px-1 pb-10">
      {config?.onboardingComplete ? (
        <BackLink href="/synced-instances" label="Synced instances" />
      ) : (
        <BackLink href="/" label="Setup" />
      )}
      <Card className={CO_ADMIN_CARD_CLASS} disableHover disableTap>
        <CardContent className="flex flex-col gap-5 py-6 text-left">
          <div>
            <h1 className="font-display text-3xl tracking-[0.08em] text-gradient-gold">
              Co-admin
            </h1>
            <p className={`mt-2 ${CO_ADMIN_TEXT_CLASS}`}>
              A co-admin changes the mods of a server that somebody else runs.
              For that you need a token from the server&apos;s owner.
            </p>
          </div>

          {hosts?.map((host) => (
            <Link
              key={host.id}
              href={hostHref(host.id)}
              className="flex items-center gap-3 rounded-lg border border-border/50 bg-background/30 px-4 py-3 hover:border-accent/50"
            >
              <div className="min-w-0 flex-1">
                <p className="truncate font-display text-lg text-foreground">
                  {host.serverName ?? "Server"}
                </p>
                <p className="font-mono text-sm break-all text-foreground/65">
                  {host.address}
                </p>
              </div>
              <ChevronRight className="size-5 shrink-0 text-accent/70" />
            </Link>
          ))}

          <Button variant="outline" className="h-10 text-base" asChild>
            <Link href="/co-admin/add">
              <Plus data-icon="inline-start" />
              Add a server
            </Link>
          </Button>
        </CardContent>
      </Card>
    </div>
  );
}
