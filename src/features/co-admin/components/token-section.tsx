import { Button } from "@/components/ui/button";
import {
  ConfirmButton,
  Notice,
  PlainHttpNotice,
  Section,
} from "@/features/co-admin/components/co-admin-ui";
import { useAbandonUploads } from "@/features/co-admin/context/upload-context";
import { forgetHostServers } from "@/features/co-admin/hooks/use-host-servers";
import { coAdminApi, problemOf } from "@/features/co-admin/lib/co-admin-api";
import type { AdminProblem, SavedHost } from "@/types";
import { toast } from "sonner";
import { Link } from "wouter";
import { navigate } from "wouter/use-browser-location";

function NewTokenButton({ host }: { host: SavedHost }) {
  return (
    <Button variant="outline" className="h-10 w-fit text-base" asChild>
      <Link href={`/co-admin/add?host=${encodeURIComponent(host.id)}`}>
        Enter a new token
      </Link>
    </Button>
  );
}

/** Why the host could not be read. */
export function HostProblem({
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
      {problem.kind === "tokenRefused" ? <NewTokenButton host={host} /> : null}
    </Notice>
  );
}

/** What is on this computer: the token. */
export function TokenSection({
  host,
  several,
}: {
  host: SavedHost;
  /** Whether it is good for more than one server. */
  several: boolean;
}) {
  const abandon = useAbandonUploads();

  const forget = async () => {
    try {
      await coAdminApi.forgetHost(host.id);
      // No page is left to stop them from.
      abandon(host.id);
      forgetHostServers(host.id);
      navigate("/co-admin", { replace: true });
    } catch (error) {
      toast.error(problemOf(error).message);
    }
  };

  return (
    <Section
      title="Your token"
      description={
        several
          ? "It is kept on this computer, and is good for every server of this host. Whoever has it can change and remove them, so do not pass it on. If somebody else may have seen it, ask the host's owner to revoke it."
          : "It is kept on this computer. Whoever has it can change this server's mods, so do not pass it on. If somebody else may have seen it, ask the server's owner to revoke it."
      }
    >
      {host.readableOnTheWay ? <PlainHttpNotice /> : null}
      <div className="flex flex-wrap gap-2">
        <NewTokenButton host={host} />
        <ConfirmButton
          title={
            several
              ? "Forget this host's token?"
              : "Forget this server's token?"
          }
          description={
            several
              ? "It is deleted from this computer, and uploads that are not through are stopped. To come back you need the token again. Nothing changes on the servers."
              : "It is deleted from this computer, and uploads that are not through are stopped. To come back you need the token again. Nothing changes on the server."
          }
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
