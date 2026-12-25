import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Field, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Notice, Section } from "@/features/co-admin/components/co-admin-ui";
import { RestartButton } from "@/features/co-admin/components/game-server-section";
import { PasswordInput } from "@/features/co-admin/components/password-input";
import {
  SERVER_BROWSER_LABEL,
  SERVER_BROWSER_NOTE,
  SERVER_BROWSER_REPORTS,
} from "@/features/instances/lib/server-browser-text";
import type { AdminServerSettings, AdminServerSettingsChange } from "@/types";
import { Loader2, Save } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";

const HELP = "font-serif text-sm text-foreground/60";

const shown = (maxPlayers: number | null) => maxPlayers?.toString() ?? "";

/**
 * What the server is called, for how many players it is, its password, and whether
 * strangers find it in TES3MP's server browser.
 */
export function SettingsSection({
  settings,
  saving,
  restarting,
  disabled,
  onSave,
  onRestart,
}: {
  settings: AdminServerSettings;
  saving: boolean;
  restarting: boolean;
  disabled: boolean;
  /** Resolves to whether it was done. */
  onSave: (change: AdminServerSettingsChange) => Promise<boolean>;
  onRestart: () => void;
}) {
  const fixed = settings.displayNameFixedBecause;
  const [displayName, setDisplayName] = useState(settings.displayName);
  const [maxPlayers, setMaxPlayers] = useState(shown(settings.maxPlayers));
  const [password, setPassword] = useState("");
  // `null` from a host that is older than this setting.
  const [listed, setListed] = useState(settings.listedPublicly);
  useEffect(() => setDisplayName(settings.displayName), [settings.displayName]);
  useEffect(
    () => setMaxPlayers(shown(settings.maxPlayers)),
    [settings.maxPlayers],
  );
  useEffect(
    () => setListed(settings.listedPublicly),
    [settings.listedPublicly],
  );

  // Only what was changed here, so that nothing of another co-admin is undone.
  const change: AdminServerSettingsChange = {};
  if (!fixed && displayName.trim() !== settings.displayName) {
    change.displayName = displayName.trim();
  }
  if (maxPlayers !== shown(settings.maxPlayers)) {
    change.maxPlayers = Number(maxPlayers);
  }
  if (password) change.password = password;
  if (listed !== settings.listedPublicly) change.listedPublicly = listed;
  const complete =
    (fixed || displayName.trim()) && (change.maxPlayers ?? 1) >= 1;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (await onSave(change)) setPassword("");
  };

  return (
    <Section
      title="Settings"
      description="A change counts from the next start of the game server."
    >
      {settings.waitForRestart ? (
        <Notice>
          <p>
            The game server still runs with the settings from before. The new
            ones count when it is restarted.
          </p>
          <RestartButton
            restarting={restarting}
            disabled={disabled}
            onRestart={onRestart}
          />
        </Notice>
      ) : null}
      <form
        onSubmit={(event) => void submit(event)}
        className="flex flex-col gap-4"
        autoComplete="off"
      >
        <Field>
          <FieldLabel htmlFor="serverDisplayName" className="text-base">
            Name of the server
          </FieldLabel>
          <Input
            id="serverDisplayName"
            disabled={disabled || fixed !== null}
            value={displayName}
            onChange={(event) => setDisplayName(event.target.value)}
          />
          {fixed ? <p className={`${HELP} break-words`}>{fixed}</p> : null}
        </Field>
        <Field>
          <FieldLabel htmlFor="serverMaxPlayers" className="text-base">
            Player limit
          </FieldLabel>
          <Input
            id="serverMaxPlayers"
            type="number"
            min={1}
            disabled={disabled}
            value={maxPlayers}
            onChange={(event) => setMaxPlayers(event.target.value)}
          />
        </Field>
        <Field>
          <FieldLabel htmlFor="serverPassword" className="text-base">
            New password
          </FieldLabel>
          <PasswordInput
            id="serverPassword"
            disabled={disabled}
            value={password}
            onChange={(event) => setPassword(event.target.value)}
          />
          <p className={HELP}>
            {settings.hasPassword
              ? "Leave it empty to keep the password there is. A new one has to be entered by every player, so tell them."
              : "The server has no password. If you set one, every player has to enter it, so tell them."}
          </p>
        </Field>
        {listed !== null ? (
          <div className="flex items-start gap-3 rounded-lg border border-border/50 bg-background/30 px-3 py-3">
            <Checkbox
              id="serverListedPublicly"
              className="mt-1"
              disabled={disabled}
              checked={listed}
              onCheckedChange={(checked) => setListed(checked === true)}
            />
            <div className="flex min-w-0 flex-col gap-1">
              <Label htmlFor="serverListedPublicly" className="text-base">
                {SERVER_BROWSER_LABEL}
              </Label>
              <p className={HELP}>
                {SERVER_BROWSER_REPORTS} Strangers see it there.{" "}
                {settings.hasPassword || password
                  ? "They need the password to join."
                  : "Without a password, anyone who finds it can join."}
              </p>
              <p className={HELP}>{SERVER_BROWSER_NOTE}</p>
            </div>
          </div>
        ) : null}
        <Button
          type="submit"
          variant="outline"
          className="h-10 w-fit text-base"
          disabled={disabled || !complete || Object.keys(change).length === 0}
        >
          {saving ? (
            <Loader2 className="animate-spin" data-icon="inline-start" />
          ) : (
            <Save data-icon="inline-start" />
          )}
          Save settings
        </Button>
      </form>
    </Section>
  );
}
