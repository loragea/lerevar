import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Field, FieldError, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import {
  BackLink,
  CO_ADMIN_CARD_CLASS,
  CO_ADMIN_TEXT_CLASS,
  PlainHttpNotice,
} from "@/features/co-admin/components/co-admin-ui";
import { useSavedHosts } from "@/features/co-admin/hooks/use-saved-hosts";
import { coAdminApi, problemOf } from "@/features/co-admin/lib/co-admin-api";
import { hostHref, joinedHref } from "@/features/co-admin/lib/co-admin-hrefs";
import { useConfig } from "@/features/config/context/config-context-provider";
import {
  HOST_ADDRESS_HELP,
  hostAddressError,
} from "@/features/instances/schemas/host-address-schema";
import type { FoundAddress } from "@/types";
import { Loader2 } from "lucide-react";
import { useCallback, useEffect, useState, type FormEvent } from "react";
import { useSearchParams } from "wouter";
import { navigate } from "wouter/use-browser-location";

const DEFAULT_PORT = "25567";

/**
 * Asks for the address first and for the token second, so that the co-admin
 * sees the whole address before they enter what is sent there.
 *
 * `?instance=` fills in the address of a joined server and `?host=` that of a
 * saved host, whose token is then replaced.
 */
export function AddCoAdminHostPage() {
  const config = useConfig();
  const { hosts } = useSavedHosts();
  const [search] = useSearchParams();
  const instanceId = search.get("instance");
  const hostId = search.get("host");

  if (!config || !hosts) return null;
  const instance = config.syncedInstances?.find(({ id }) => id === instanceId);
  const saved = hosts.find(({ id }) => id === hostId);

  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col gap-5 px-1 pb-10">
      <BackLink
        href={
          saved
            ? hostHref(saved.id)
            : instance
              ? `/instances/${encodeURIComponent(instance.id)}`
              : "/co-admin"
        }
        label={saved || instance ? "Server" : "Co-admin"}
      />
      <Card className={CO_ADMIN_CARD_CLASS} disableHover disableTap>
        <CardContent className="flex flex-col gap-6 py-6 text-left">
          <div>
            <h1 className="font-display text-2xl tracking-[0.08em] text-gradient-gold">
              {saved ? "Enter a new token" : "Become co-admin"}
            </h1>
            <p className={`mt-2 ${CO_ADMIN_TEXT_CLASS}`}>
              A co-admin changes the mods of a server that somebody else runs.
              The server&apos;s owner makes a token for you. Lerevar keeps it on
              this computer and sends it only to this host.
            </p>
          </div>
          <AddHostForm
            address={saved?.address ?? instance?.remoteHost ?? ""}
            port={String(instance?.remoteSyncPort ?? DEFAULT_PORT)}
            hrefOf={(id) =>
              instance ? joinedHref(id, instance.id) : hostHref(id)
            }
          />
        </CardContent>
      </Card>
    </div>
  );
}

function AddHostForm({
  hrefOf,
  ...filledIn
}: {
  address: string;
  port: string;
  /** Where the host with this id opens. */
  hrefOf: (hostId: string) => string;
}) {
  const [host, setHost] = useState(filledIn.address);
  const [port, setPort] = useState(filledIn.port);
  const [found, setFound] = useState<FoundAddress | null>(null);
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);

  const find = useCallback(async (address: string, syncPort: string) => {
    const wrong = hostAddressError(address);
    const portNumber = Number(syncPort);
    if (wrong || !(portNumber >= 1 && portNumber <= 65535)) {
      setProblem(wrong ?? "The port is a number from 1 to 65535.");
      return;
    }
    setBusy(true);
    setProblem(null);
    try {
      setFound(await coAdminApi.findHost(address, portNumber));
    } catch (error) {
      setProblem(problemOf(error).message);
    } finally {
      setBusy(false);
    }
  }, []);

  // An address that was not typed here needs no button press either.
  useEffect(() => {
    if (filledIn.address) void find(filledIn.address, filledIn.port);
  }, [filledIn.address, filledIn.port, find]);

  const save = async (address: FoundAddress) => {
    setBusy(true);
    setProblem(null);
    try {
      const id = await coAdminApi.addHost(address, token);
      navigate(hrefOf(id), { replace: true });
    } catch (error) {
      setProblem(problemOf(error).message);
      setBusy(false);
    }
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    void (found ? save(found) : find(host, port));
  };

  return (
    <form onSubmit={submit} className="flex flex-col gap-5" autoComplete="off">
      {found ? (
        <>
          <div className="flex flex-wrap items-center gap-3 rounded-lg border border-border/50 bg-background/30 px-3 py-3">
            <div className="min-w-0 flex-1">
              <p className="font-serif text-sm text-foreground/65">
                Your token will be sent to
              </p>
              <p className="font-mono text-base break-all">{found.address}</p>
            </div>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={busy}
              onClick={() => {
                setFound(null);
                setProblem(null);
              }}
            >
              Change address
            </Button>
          </div>
          {found.readableOnTheWay ? <PlainHttpNotice /> : null}
          <Field>
            <FieldLabel htmlFor="coAdminToken" className="text-base">
              Token
            </FieldLabel>
            <Input
              id="coAdminToken"
              type="password"
              autoComplete="off"
              autoFocus
              disabled={busy}
              value={token}
              onChange={(event) => setToken(event.target.value)}
              className="font-mono"
            />
          </Field>
        </>
      ) : (
        <div className="grid gap-4 sm:grid-cols-[1fr_8rem]">
          <Field>
            <FieldLabel htmlFor="coAdminAddress" className="text-base">
              Address of the host
            </FieldLabel>
            <Input
              id="coAdminAddress"
              spellCheck={false}
              autoCapitalize="none"
              autoCorrect="off"
              disabled={busy}
              value={host}
              onChange={(event) => setHost(event.target.value)}
            />
          </Field>
          <Field>
            <FieldLabel htmlFor="coAdminPort" className="text-base">
              Sync port
            </FieldLabel>
            <Input
              id="coAdminPort"
              type="number"
              min={1}
              max={65535}
              disabled={busy}
              value={port}
              onChange={(event) => setPort(event.target.value)}
            />
          </Field>
          <p className="font-serif text-sm text-foreground/60 sm:col-span-2">
            {HOST_ADDRESS_HELP}
          </p>
        </div>
      )}

      {problem ? <FieldError>{problem}</FieldError> : null}

      <Button
        type="submit"
        variant="launch"
        className="h-10 text-base"
        disabled={busy || (found ? !token.trim() : !host.trim())}
      >
        {busy ? (
          <Loader2 className="animate-spin" data-icon="inline-start" />
        ) : null}
        {found ? "Save and open" : busy ? "Looking for the host…" : "Continue"}
      </Button>
    </form>
  );
}
