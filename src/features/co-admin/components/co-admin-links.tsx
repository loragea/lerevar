import { Card, CardContent } from "@/components/ui/card";
import { useSavedHosts } from "@/features/co-admin/hooks/use-saved-hosts";
import { hostHref, joinedHref } from "@/features/co-admin/lib/co-admin-hrefs";
import { ShieldCheck } from "lucide-react";
import { Link } from "wouter";

const QUIET_LINE =
  "text-center font-serif text-sm leading-relaxed text-foreground/60";
const QUIET_LINK =
  "text-foreground/80 underline underline-offset-4 hover:text-accent";

/** The way from a joined server to its co-admin page. */
export function InstanceCoAdminLink({ instanceId }: { instanceId: string }) {
  const { hosts } = useSavedHosts();
  const saved = hosts?.find(({ joined }) =>
    joined.some((server) => server.instanceId === instanceId),
  );
  return (
    <p className={QUIET_LINE}>
      Did the server&apos;s owner give you a co-admin token?{" "}
      <Link
        className={QUIET_LINK}
        href={
          saved
            ? joinedHref(saved.id, instanceId)
            : `/co-admin/add?instance=${encodeURIComponent(instanceId)}`
        }
      >
        Change the server&apos;s mods
      </Link>
    </p>
  );
}

/** The way to the co-admin page for somebody who has not joined the server. */
export function CoAdminHostsLink() {
  return (
    <p className={QUIET_LINE}>
      Co-admin of a server?{" "}
      <Link className={QUIET_LINK} href="/co-admin">
        Change its mods from here
      </Link>
    </p>
  );
}

/** On the home screen, for somebody who has saved a host. */
export function DashboardCoAdminCard() {
  const { hosts } = useSavedHosts();
  if (!hosts || hosts.length === 0) return null;

  const only = hosts.length === 1 ? hosts[0] : null;
  return (
    <Link href={only ? hostHref(only.id) : "/co-admin"} className="block">
      <Card className="border-border/80 bg-card/70 py-0 ring-1 ring-accent/20 hover:ring-accent/40">
        <CardContent className="flex items-center gap-4 py-4 text-left">
          <ShieldCheck className="size-6 shrink-0 text-accent" />
          <span className="min-w-0 truncate font-display text-base tracking-[0.12em] uppercase">
            Co-admin:{" "}
            {only ? (only.serverName ?? only.address) : `${hosts.length} hosts`}
          </span>
        </CardContent>
      </Card>
    </Link>
  );
}
