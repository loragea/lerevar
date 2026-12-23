import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { Separator } from "@/components/ui/separator";
import {
  BackLink,
  CO_ADMIN_CARD_CLASS,
  CO_ADMIN_TEXT_CLASS,
  ConfirmButton,
  Notice,
  PlainHttpNotice,
  Section,
} from "@/features/co-admin/components/co-admin-ui";
import { GameServerSection } from "@/features/co-admin/components/game-server-section";
import { ModsSection } from "@/features/co-admin/components/mods-section";
import { StagedChangesSection } from "@/features/co-admin/components/staged-changes-section";
import { UploadSection } from "@/features/co-admin/components/upload-section";
import { useCoAdminUploads } from "@/features/co-admin/context/upload-context";
import { useManagedServer } from "@/features/co-admin/hooks/use-managed-server";
import { useSavedHosts } from "@/features/co-admin/hooks/use-saved-hosts";
import { coAdminApi, problemOf } from "@/features/co-admin/lib/co-admin-api";
import { DownloadPageForm } from "@/features/instances/components/download-page-form";
import { OpenDownloadPageButton } from "@/features/instances/components/download-page-link";
import type { AdminProblem, ManagedServer, SavedHost } from "@/types";
import { Loader2, RefreshCw } from "lucide-react";
import { useCallback, useRef } from "react";
import { toast } from "sonner";
import { Link, useParams } from "wouter";
import { navigate } from "wouter/use-browser-location";

export function CoAdminServerPage() {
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
  return <HostPage key={host.id} host={host} />;
}

/** A host, and under it the server it runs. */
function HostPage({ host }: { host: SavedHost }) {
  const managed = useManagedServer(host.id);
  const { server, problem, action } = managed;
  const instanceId = host.instanceIds[0];

  return (
    <div className="mx-auto flex w-full max-w-3xl flex-col gap-5 px-1 pb-10">
      <BackLink
        href={
          instanceId
            ? `/instances/${encodeURIComponent(instanceId)}`
            : "/co-admin"
        }
        label={instanceId ? "Server" : "Co-admin"}
      />
      <Card className={CO_ADMIN_CARD_CLASS} disableHover disableTap>
        <CardHeader className="flex flex-col gap-2 border-b border-border/50 pt-5 pb-4 text-left">
          <h1 className="font-display text-3xl tracking-[0.08em] break-words text-gradient-gold">
            {server?.status.instanceName ?? host.serverName ?? "Server"}
          </h1>
          <div className="flex w-full flex-wrap items-center gap-3">
            <p className="min-w-0 flex-1 font-mono text-sm break-all text-foreground/65">
              Co-admin at {host.address}
            </p>
            <Button
              variant="outline"
              size="sm"
              disabled={action !== null}
              onClick={() => void managed.refresh()}
            >
              <RefreshCw
                className={action === "refresh" ? "animate-spin" : undefined}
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
              outdated={server !== null}
            />
          ) : null}
          {server ? (
            <ServerPanel hostId={host.id} server={server} managed={managed} />
          ) : problem ? null : (
            <p
              className={`flex items-center gap-2 text-left ${CO_ADMIN_TEXT_CLASS}`}
            >
              <Loader2 className="size-4 animate-spin" />
              Asking the host…
            </p>
          )}
          <Separator className="bg-border/60" />
          <ThisComputerSection host={host} />
        </CardContent>
      </Card>
    </div>
  );
}

function HostProblem({
  host,
  problem,
  outdated,
}: {
  host: SavedHost;
  problem: AdminProblem;
  /** Whether the page still shows what it read before. */
  outdated: boolean;
}) {
  return (
    <Notice>
      <p className="break-words">{problem.message}</p>
      {outdated ? <p>What you see below is how it was before that.</p> : null}
      {problem.kind === "tokenRefused" ? (
        <Button variant="outline" className="h-10 w-fit text-base" asChild>
          <Link href={`/co-admin/add?host=${encodeURIComponent(host.id)}`}>
            Enter a new token
          </Link>
        </Button>
      ) : null}
    </Notice>
  );
}

function ServerPanel({
  hostId,
  server,
  managed,
}: {
  hostId: string;
  server: ManagedServer;
  managed: ReturnType<typeof useManagedServer>;
}) {
  const { action, editing, run, refresh, edit } = managed;
  const busy = action !== null && action !== "refresh";
  const page = server.status.tes3mpDownloadPage ?? "";

  const changesRef = useRef<HTMLDivElement>(null);

  const onNews = useCallback(() => void refresh(), [refresh]);

  return (
    <>
      {/* One line in either case: what is above the lists must not grow while
          somebody clicks through them. */}
      <p className={`text-left ${CO_ADMIN_TEXT_CLASS}`}>
        {server.status.pendingChanges ? (
          <>
            Changes are waiting to be applied.{" "}
            <button
              type="button"
              className="text-accent underline underline-offset-4"
              onClick={() =>
                changesRef.current?.scrollIntoView({ behavior: "smooth" })
              }
            >
              Show them
            </button>
          </>
        ) : (
          "No changes are waiting to be applied."
        )}
      </p>
      <GameServerSection
        status={server.status}
        restarting={action === "restart"}
        disabled={busy}
        onRestart={() =>
          void run(
            "restart",
            () => coAdminApi.restart(hostId),
            "The game server is back. Players can connect again.",
          )
        }
      />
      <Separator className="bg-border/60" />
      <UploadSection hostId={hostId} server={server} onNews={onNews} />
      <Separator className="bg-border/60" />
      <ModsSection
        server={server}
        removing={action === "remove"}
        disabled={busy}
        onEdit={(change, preview) => void edit(change, preview)}
        onRemove={(name) =>
          void run("remove", () => coAdminApi.removePackage(hostId, name))
        }
      />
      <Separator className="bg-border/60" />
      <div ref={changesRef}>
        <StagedChangesSection
          server={server}
          applying={action === "apply"}
          discarding={action === "discard"}
          // Not before the list shows what the last edit came to.
          disabled={busy || editing}
          onApply={() =>
            void run(
              "apply",
              (seen) => coAdminApi.apply(hostId, seen),
              "Applied. Players get the new mods at their next sync.",
            )
          }
          onDiscard={() =>
            void run(
              "discard",
              (seen) => coAdminApi.discard(hostId, seen),
              "The waiting changes are thrown away.",
            )
          }
        />
      </div>
      <Separator className="bg-border/60" />
      <Section
        title="Link to the server's TES3MP"
        description="Optional: the web page where the server's TES3MP can be downloaded. Players see it when they choose a TES3MP for this server. It changes at once, without an apply."
      >
        {page ? (
          <>
            <p className="font-mono text-sm break-all text-foreground/75">
              {page}
            </p>
            <p className="font-serif text-sm text-foreground/60">
              A co-admin has set this. Lerevar has not checked where it leads.
            </p>
            <OpenDownloadPageButton page={page} />
          </>
        ) : null}
        <DownloadPageForm
          stored={page}
          saving={action === "downloadPage"}
          disabled={busy}
          onWrite={(address) =>
            void run(
              "downloadPage",
              () => coAdminApi.setDownloadPage(hostId, address),
              address ? "Download page saved" : "Download page removed",
            )
          }
        />
      </Section>
    </>
  );
}

function ThisComputerSection({ host }: { host: SavedHost }) {
  const { abandon } = useCoAdminUploads(host.id);

  const forget = async () => {
    try {
      await coAdminApi.forgetHost(host.id);
      // No page is left to stop them from.
      abandon();
      navigate("/co-admin", { replace: true });
    } catch (error) {
      toast.error(problemOf(error).message);
    }
  };

  return (
    <Section
      title="Your token"
      description="It is kept on this computer. Whoever has it can change this server's mods, so do not pass it on. If somebody else may have seen it, ask the server's owner to revoke it."
    >
      {host.readableOnTheWay ? <PlainHttpNotice /> : null}
      <div className="flex flex-wrap gap-2">
        <Button variant="outline" className="h-10 text-base" asChild>
          <Link href={`/co-admin/add?host=${encodeURIComponent(host.id)}`}>
            Enter a new token
          </Link>
        </Button>
        <ConfirmButton
          title="Forget this server's token?"
          description="It is deleted from this computer, and uploads that are not through are stopped. To come back you need the token again. Nothing changes on the server."
          confirm="Forget"
          onConfirm={() => void forget()}
          trigger={
            <Button variant="outline" className="h-10 text-base">
              Forget the token
            </Button>
          }
        />
      </div>
    </Section>
  );
}
