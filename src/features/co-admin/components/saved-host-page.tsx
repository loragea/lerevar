import { Button } from "@/components/ui/button";
import { CO_ADMIN_TEXT_CLASS } from "@/features/co-admin/components/co-admin-ui";
import { useSavedHosts } from "@/features/co-admin/hooks/use-saved-hosts";
import type { SavedHost } from "@/types";
import { Loader2 } from "lucide-react";
import { Fragment, type ReactNode } from "react";
import { Link, useParams } from "wouter";

/** A page about the saved host that the address of the page names. */
export function SavedHostPage({
  children,
}: {
  children: (host: SavedHost) => ReactNode;
}) {
  const { hostId = "" } = useParams<{ hostId: string }>();
  const { hosts } = useSavedHosts();
  if (!hosts) return null;

  const host = hosts.find(({ id }) => id === hostId);
  if (!host) {
    return (
      <div className="mx-auto flex max-w-lg flex-col items-center gap-4 py-12 text-center">
        <p className={CO_ADMIN_TEXT_CLASS}>This server is not saved here.</p>
        <Button variant="outline" asChild>
          <Link href="/co-admin">Co-admin</Link>
        </Button>
      </div>
    );
  }
  return <Fragment key={host.id}>{children(host)}</Fragment>;
}

export function AskingTheHost() {
  return (
    <p className={`flex items-center gap-2 text-left ${CO_ADMIN_TEXT_CLASS}`}>
      <Loader2 className="size-4 animate-spin" />
      Asking the host…
    </p>
  );
}
