import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Field, FieldError, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  NativeSelect,
  NativeSelectOption,
} from "@/components/ui/native-select";
import {
  BackLink,
  CO_ADMIN_CARD_CLASS,
  CO_ADMIN_TEXT_CLASS,
  Notice,
} from "@/features/co-admin/components/co-admin-ui";
import { CopyAddressButton } from "@/features/co-admin/components/copy-address";
import { PasswordInput } from "@/features/co-admin/components/password-input";
import {
  AskingTheHost,
  SavedHostPage,
} from "@/features/co-admin/components/saved-host-page";
import { HostProblem } from "@/features/co-admin/components/token-section";
import {
  gameIsDown,
  tellStarted,
  useHostServers,
} from "@/features/co-admin/hooks/use-host-servers";
import { problemOf } from "@/features/co-admin/lib/co-admin-api";
import {
  serverHref,
  serversHref,
} from "@/features/co-admin/lib/co-admin-hrefs";
import type { HostServer, HostServers, SavedHost } from "@/types";
import { Loader2 } from "lucide-react";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { toast } from "sonner";
import { Link } from "wouter";
import { navigate } from "wouter/use-browser-location";

const HELP = "font-serif text-sm text-foreground/60";
const READABLE_FOR_MS = 12_000;

export function NewServerPage() {
  return <SavedHostPage>{(host) => <NewServer host={host} />}</SavedHostPage>;
}

function NewServer({ host }: { host: SavedHost }) {
  const servers = useHostServers(host.id);
  const { list, problem, action } = servers;
  const [made, setMade] = useState<HostServer | null>(null);
  const making = action?.kind === "make" ? action.displayName : null;

  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col gap-5 px-1 pb-10">
      <BackLink href={serversHref(host.id)} label="All servers" />
      <Card className={CO_ADMIN_CARD_CLASS} disableHover disableTap>
        <CardContent className="flex flex-col gap-6 py-6 text-left">
          <h1 className="font-display text-2xl tracking-[0.08em] break-words text-gradient-gold">
            {!made
              ? "New server"
              : gameIsDown(made)
                ? `${made.displayName} is made`
                : `${made.displayName} is ready`}
          </h1>
          {made ? (
            <Ready hostId={host.id} server={made} />
          ) : (
            <>
              {making ? <Making displayName={making} /> : null}
              {list ? (
                // Kept while the server is made, for the case that it fails.
                <div className={making ? "hidden" : undefined}>
                  <NewServerForm
                    host={host}
                    list={list}
                    make={servers.make}
                    refresh={servers.refresh}
                    onMade={setMade}
                  />
                </div>
              ) : problem ? (
                <HostProblem host={host} problem={problem} outdated={false} />
              ) : (
                <AskingTheHost />
              )}
            </>
          )}
        </CardContent>
      </Card>
    </div>
  );
}

function Making({ displayName }: { displayName: string }) {
  return (
    <div className={`flex flex-col gap-3 ${CO_ADMIN_TEXT_CLASS}`}>
      <p className="flex items-center gap-2 text-foreground">
        <Loader2 className="size-4 shrink-0 animate-spin" />
        <span className="min-w-0 break-words">Making “{displayName}”…</span>
      </p>
      <p>
        The host copies TES3MP and the mods, and reads through them. With large
        mods this takes minutes. Meanwhile nobody can change the mods that are
        copied. Players notice nothing.
      </p>
      <p>
        You can leave this page or close Lerevar. The host goes on, and the
        server appears in the list.
      </p>
    </div>
  );
}

function Ready({ hostId, server }: { hostId: string; server: HostServer }) {
  const { address, name, error } = server;
  return (
    <>
      {gameIsDown(server) ? (
        <Notice>
          <p className="break-words">
            Its game did not start{error ? `: ${error}` : "."}
          </p>
          <p>
            Players cannot play on it yet, but they can sync its mods. The host
            keeps trying to start it, and the list of servers shows when it
            runs.
          </p>
        </Notice>
      ) : null}
      <p className={CO_ADMIN_TEXT_CLASS}>
        Give your players this address and the password. They enter both in
        Lerevar.
      </p>
      {address ? (
        <div className="flex flex-wrap items-center gap-3 rounded-lg border border-border/50 bg-background/30 px-3 py-3">
          <p className="min-w-0 flex-1 basis-60 font-mono text-base break-all">
            {address}
          </p>
          <CopyAddressButton address={address} />
        </div>
      ) : null}
      <div className="flex flex-wrap gap-2">
        <Button variant="launch" className="h-10 flex-1 text-base" asChild>
          <Link href={serverHref(hostId, name)}>Change its mods</Link>
        </Button>
        <Button variant="outline" className="h-10 flex-1 text-base" asChild>
          <Link href={serversHref(hostId)}>All servers</Link>
        </Button>
      </div>
    </>
  );
}

/** The form comes back at its top, and what went wrong is at its end. */
const intoView = (element: HTMLElement | null) =>
  element?.scrollIntoView({ block: "center" });

/** What a server called `displayName` could be called in the address. */
const inAddress = (displayName: string) =>
  displayName
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-/, "")
    .slice(0, 32)
    .replace(/-$/, "");

function NewServerForm({
  host,
  list,
  make,
  refresh,
  onMade,
}: {
  host: SavedHost;
  list: HostServers;
  make: ReturnType<typeof useHostServers>["make"];
  refresh: ReturnType<typeof useHostServers>["refresh"];
  onMade: (server: HostServer) => void;
}) {
  const [displayName, setDisplayName] = useState("");
  // Follows the display name until it is written by hand.
  const [ownName, setOwnName] = useState<string | null>(null);
  const [password, setPassword] = useState("");
  const [maxPlayers, setMaxPlayers] = useState("");
  const [copyOf, setCopyOf] = useState("");
  const [withMods, setWithMods] = useState(true);
  const [problem, setProblem] = useState<string | null>(null);
  const name = ownName ?? inAddress(displayName);

  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);

  const sources = list.servers.filter(({ state }) => state === "running");
  const source = sources.find((server) => server.name === copyOf);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setProblem(null);
    const before = list.servers.some((server) => server.name === name);
    try {
      const made = await make(list.address, {
        name,
        displayName: displayName.trim(),
        password,
        maxPlayers: maxPlayers ? Number(maxPlayers) : null,
        copyOf: copyOf || null,
        withMods,
      });
      if (here.current) onMade(made);
      else tellStarted(made, "made");
    } catch (error) {
      const { kind, message } = problemOf(error);
      if (kind !== "noAnswer") {
        if (here.current) setProblem(message);
        else toast.error(message, { duration: READABLE_FOR_MS });
        return;
      }
      // The host goes on without this connection, if it has heard of it at all.
      const now = await refresh();
      // One that was there before has only the same name.
      const heard =
        !before && now.list?.servers.some((server) => server.name === name);
      const readable = { duration: READABLE_FOR_MS };
      if (heard && !now.problem) {
        toast.info(
          `The connection to the host broke, but “${displayName.trim()}” is on its list.`,
          readable,
        );
        if (here.current) navigate(serversHref(host.id), { replace: true });
        return;
      }
      const lost = now.problem
        ? "The connection to the host broke, and it does not answer now. It may be making the server all the same. If you try again and it says that the name is taken, look at the list of servers."
        : "The connection to the host broke. Try it again.";
      if (here.current) setProblem(lost);
      else toast.error(lost, readable);
    }
  };

  if (!list.canMake) {
    return (
      <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>
        {list.cannotMakeBecause ?? "This host cannot have another server."}
      </p>
    );
  }

  return (
    <form
      onSubmit={(event) => void submit(event)}
      className="flex flex-col gap-5"
      autoComplete="off"
    >
      <Field>
        <FieldLabel htmlFor="newServerDisplayName" className="text-base">
          Name of the server
        </FieldLabel>
        <Input
          id="newServerDisplayName"
          autoFocus
          value={displayName}
          onChange={(event) => setDisplayName(event.target.value)}
        />
        <p className={HELP}>What players see. You can change it later.</p>
      </Field>
      <Field>
        <FieldLabel htmlFor="newServerName" className="text-base">
          Name in the address
        </FieldLabel>
        <Input
          id="newServerName"
          spellCheck={false}
          autoCapitalize="none"
          autoCorrect="off"
          className="font-mono"
          value={name}
          onChange={(event) => setOwnName(event.target.value)}
        />
        <p className={HELP}>
          Use a-z, 0-9 and -. It cannot be changed later. Players will enter{" "}
          <span className="inline-block max-w-full font-mono break-all">
            {list.address}/{name || "…"}
          </span>
        </p>
      </Field>
      <Field>
        <FieldLabel htmlFor="newServerPassword" className="text-base">
          Password
        </FieldLabel>
        <PasswordInput
          id="newServerPassword"
          value={password}
          onChange={(event) => setPassword(event.target.value)}
        />
        <p className={HELP}>
          Players need it to join. Note it down: Lerevar does not keep it, and
          nobody can read it here later.
        </p>
      </Field>
      <Field>
        <FieldLabel htmlFor="newServerMaxPlayers" className="text-base">
          Player limit
        </FieldLabel>
        <Input
          id="newServerMaxPlayers"
          type="number"
          min={1}
          value={maxPlayers}
          onChange={(event) => setMaxPlayers(event.target.value)}
        />
        <p className={HELP}>
          Leave it empty for as many as on the server it is made from.
        </p>
      </Field>
      {sources.length > 1 ? (
        <Field>
          <FieldLabel htmlFor="newServerCopyOf" className="text-base">
            Make it from
          </FieldLabel>
          <NativeSelect
            className="w-full"
            id="newServerCopyOf"
            value={copyOf}
            onChange={(event) => setCopyOf(event.target.value)}
          >
            {sources.map(({ name, displayName }) => (
              <NativeSelectOption key={name} value={name}>
                {displayName}
              </NativeSelectOption>
            ))}
          </NativeSelect>
        </Field>
      ) : null}
      <div className="flex items-start gap-3 rounded-lg border border-border/50 bg-background/30 px-3 py-3">
        <Checkbox
          id="newServerWithMods"
          className="mt-1"
          checked={withMods}
          onCheckedChange={(checked) => setWithMods(checked === true)}
        />
        <div className="flex min-w-0 flex-col gap-1">
          <Label htmlFor="newServerWithMods" className="text-base break-words">
            With the mods of{" "}
            {source ? `“${source.displayName}”` : "that server"}
          </Label>
          <p className={HELP}>
            It gets a copy of them. Without them it begins with none, and you
            upload its mods later. Its world is new and empty in either case.
          </p>
        </div>
      </div>

      {problem ? (
        <FieldError ref={intoView} className="break-words">
          {problem}
        </FieldError>
      ) : null}

      <Button
        type="submit"
        variant="launch"
        className="h-10 text-base"
        disabled={!displayName.trim() || !name}
      >
        Make the server
      </Button>
    </form>
  );
}
