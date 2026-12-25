import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { CO_ADMIN_TEXT_CLASS } from "@/features/co-admin/components/co-admin-ui";
import {
  Fold,
  NotRead,
  QUIET_TEXT_CLASS,
  ScriptDialog,
  Waiting,
  WebAddress,
} from "@/features/co-admin/components/script-ui";
import { useAnswer } from "@/features/co-admin/hooks/use-answer";
import {
  coAdminApi,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import {
  fieldKind,
  isSame,
  parsedValue,
  settingGroups,
  shownValue,
  typedValue,
  UNEXPLAINED,
  wordsOf,
  type SettingField,
} from "@/features/co-admin/lib/script-setting-fields";
import { codeAddress, listed } from "@/features/co-admin/lib/script-words";
import type {
  AdminScriptSetting,
  AdminScriptSettings,
  AdminServerScript,
} from "@/types";
import { useCallback, useId, useState } from "react";

/** More than one sees at a glance. */
const MANY_SETTINGS = 15;

const LINK_CLASS = "text-accent underline underline-offset-4";

type Changes = ReadonlyMap<string, unknown>;

/** What is in the fields: a switch, a text as it was typed, or `null` for the default. */
type Edits = ReadonlyMap<string, boolean | string | null>;

const editsOf = (changes: Changes): Edits =>
  new Map(
    [...changes].map(([key, value]) => [
      key,
      value === null || typeof value === "boolean" ? value : typedValue(value),
    ]),
  );

/** The value that an edit comes to, or `null` if the setting cannot have it. */
function valueOf(
  setting: AdminScriptSetting,
  edit: boolean | string | null | undefined,
): { value: unknown } | null {
  if (edit === undefined) return { value: setting.value };
  if (edit === null) return { value: setting.default };
  if (typeof edit === "boolean") return { value: edit };
  return parsedValue(setting, edit);
}

/** What a script lets one change. It is sent with the other changes of the page. */
export function ScriptSettingsDialog({
  place: { hostId, address },
  script,
  changes,
  onChange,
  onClose,
}: {
  place: ServerPlace;
  script: AdminServerScript;
  changes: Changes;
  onChange: (changes: Changes) => void;
  onClose: () => void;
}) {
  const { name, settings: kind } = script;
  const { answer, problem, again } = useAnswer(
    useCallback(
      () => coAdminApi.scriptSettings({ hostId, address }, name),
      [hostId, address, name],
    ),
  );
  const [edits, setEdits] = useState(() => editsOf(changes));
  const entries = answer?.entries ?? [];
  const wrong = entries.some(
    (setting) => !valueOf(setting, edits.get(setting.key)),
  );

  const keep = () => {
    const next = new Map<string, unknown>();
    for (const setting of entries) {
      const edit = edits.get(setting.key);
      const value = valueOf(setting, edit)?.value;
      if (edit === undefined || isSame(value, setting.value)) continue;
      next.set(setting.key, edit === null ? null : value);
    }
    onChange(next);
    onClose();
  };

  const isEditable = kind !== "none";
  return (
    <ScriptDialog
      title={`Settings of ${name}`}
      description={
        isEditable
          ? "They belong to the script, so only its author can say for sure what each one does. A change counts from the next restart."
          : "This script has no settings that can be changed here."
      }
      onClose={onClose}
      foot={
        isEditable ? (
          <>
            {wrong ? (
              <p className="flex-1 font-serif text-sm text-destructive">
                A value does not fit. It is marked above.
              </p>
            ) : null}
            <Button variant="outline" className="h-9" onClick={onClose}>
              Cancel
            </Button>
            <Button className="h-9" disabled={!answer || wrong} onClick={keep}>
              Keep these settings
            </Button>
          </>
        ) : (
          <Button className="h-9 px-5" onClick={onClose}>
            Close
          </Button>
        )
      }
    >
      {!isEditable ? (
        <OnlyInItsCode script={script} />
      ) : problem ? (
        <NotRead message={problem.message} onRetry={again} />
      ) : !answer ? (
        <Waiting>Asking the host for the settings…</Waiting>
      ) : (
        <SettingsForm settings={answer} edits={edits} onEdits={setEdits} />
      )}
    </ScriptDialog>
  );
}

function OnlyInItsCode({ script }: { script: AdminServerScript }) {
  const { source, commit, path } = script;
  return (
    <div className="flex flex-col gap-3">
      <p className={CO_ADMIN_TEXT_CLASS}>
        If there is something to set, it is in the program itself, which nobody
        can change from the app. What the author says about it is here:
      </p>
      <p>
        <WebAddress address={codeAddress(source, commit, path) ?? source} />
      </p>
    </div>
  );
}

function SettingsForm({
  settings: { kind, entries, dropped },
  edits,
  onEdits,
}: {
  settings: AdminScriptSettings;
  edits: Edits;
  onEdits: (edits: Edits) => void;
}) {
  const [sought, setSought] = useState("");
  const words = sought.toLowerCase().split(/\s+/).filter(Boolean);
  const isSought = ({ key, explanation }: AdminScriptSetting) => {
    const text = `${key} ${wordsOf(key)} ${explanation ?? ""}`.toLowerCase();
    return words.every((word) => text.includes(word));
  };
  const groups = settingGroups(kind, entries.filter(isSought));

  const field = ({ setting, name }: SettingField) => (
    <Setting
      key={setting.key}
      setting={setting}
      name={name}
      edit={edits.get(setting.key)}
      onUndo={() => {
        const next = new Map(edits);
        next.delete(setting.key);
        onEdits(next);
      }}
      onEdit={(edit) => {
        const next = new Map(edits);
        const value = valueOf(setting, edit);
        if (value && isSame(value.value, setting.value)) {
          // The text of a field stays as it is typed: "1." is on the way to "1.5".
          if (typeof edit !== "string" || edit === typedValue(setting.value)) {
            next.delete(setting.key);
            onEdits(next);
            return;
          }
        }
        next.set(setting.key, edit);
        onEdits(next);
      }}
    />
  );

  return (
    <>
      {dropped.length > 0 ? (
        <p className={`break-words ${CO_ADMIN_TEXT_CLASS}`}>
          This version of the script no longer has {listed(dropped)}, so what
          was set there does not count any more.
        </p>
      ) : null}
      {entries.length === 0 ? (
        <p className={CO_ADMIN_TEXT_CLASS}>There is nothing to set.</p>
      ) : null}
      {entries.length > MANY_SETTINGS ? (
        <Input
          value={sought}
          aria-label="Search the settings"
          placeholder="Search the settings"
          className="h-10 shrink-0 text-base"
          onChange={(event) => setSought(event.target.value)}
        />
      ) : null}
      {entries.length > 0 && groups.length === 0 ? (
        <p className={CO_ADMIN_TEXT_CLASS}>No setting has these words.</p>
      ) : null}
      {groups.map(({ title, fields }) =>
        title ? (
          <Fold
            // What is sought is to be seen at once.
            key={`${title} ${words.length > 0}`}
            title={`${title} (${fields.length})`}
            defaultOpen={
              words.length > 0 || entries.length <= MANY_SETTINGS / 3
            }
          >
            {kind === "constants" && title === UNEXPLAINED ? (
              <p className={QUIET_TEXT_CLASS}>
                The author has not said what these are for. Some must not be
                changed, such as the numbers of menus, so leave them if you are
                not sure.
              </p>
            ) : null}
            {fields.map(field)}
          </Fold>
        ) : (
          fields.map(field)
        ),
      )}
    </>
  );
}

function Setting({
  setting,
  name,
  edit,
  onEdit,
  onUndo,
}: {
  setting: AdminScriptSetting;
  name: string;
  edit: boolean | string | null | undefined;
  onEdit: (edit: boolean | string | null) => void;
  onUndo: () => void;
}) {
  const id = useId();
  const kind = fieldKind(setting);
  const now = valueOf(setting, edit);
  // One that somebody added to the file can go, but there is nothing to go back to.
  const isExtra = setting.default === null;
  if (isExtra && edit === null) {
    return (
      <p
        className={`flex flex-wrap items-baseline gap-x-2 border-b border-border/30 pb-3 last:border-b-0 ${QUIET_TEXT_CLASS}`}
      >
        <span className="min-w-0 break-words line-through">
          {wordsOf(name)}: {shownValue(setting.value)}
        </span>
        <button type="button" className={LINK_CLASS} onClick={onUndo}>
          Keep it
        </button>
      </p>
    );
  }
  const isDefault = now !== null && isSame(now.value, setting.default);
  const typed =
    typeof edit === "string"
      ? edit
      : typedValue(edit === null ? setting.default : setting.value);
  const field = {
    id,
    value: typed,
    "aria-invalid": now === null,
    spellCheck: false,
    className: "text-base",
  };
  const isLong = kind === "list" || typed.length > 60 || typed.includes("\n");

  return (
    <div className="flex flex-col gap-1.5 border-b border-border/30 pb-3 last:border-b-0">
      <div className="flex items-start gap-3">
        <label htmlFor={id} className="min-w-0 flex-1 font-serif text-base">
          <span className="break-words">{wordsOf(name)}</span>
          {setting.explanation ? (
            <span className={`block break-words ${QUIET_TEXT_CLASS}`}>
              {setting.explanation}
            </span>
          ) : null}
        </label>
        {kind === "switch" ? (
          <Switch
            id={id}
            className="mt-1"
            checked={now?.value === true}
            onCheckedChange={onEdit}
          />
        ) : null}
      </div>
      {kind === null ? (
        <p className={`break-words ${QUIET_TEXT_CLASS}`}>
          {shownValue(setting.value)}
          <span className="block">This one cannot be changed here.</span>
        </p>
      ) : kind === "switch" ? null : isLong ? (
        <Textarea {...field} onChange={(event) => onEdit(event.target.value)} />
      ) : (
        <Input
          {...field}
          inputMode={kind === "number" ? "decimal" : undefined}
          onChange={(event) => onEdit(event.target.value)}
        />
      )}
      {kind === "list" ? (
        <p className={QUIET_TEXT_CLASS}>One in each line.</p>
      ) : null}
      {now === null ? (
        <p className="font-serif text-sm text-destructive">
          {kind === "list"
            ? "Every line has to be a number, such as 1500 or 0.5."
            : "This has to be a number, such as 1500 or 0.5."}
        </p>
      ) : null}
      {isDefault || kind === null ? null : (
        <p
          className={`flex flex-wrap items-baseline gap-x-2 ${QUIET_TEXT_CLASS}`}
        >
          <span className="min-w-0 break-words">
            {isExtra
              ? "Somebody has added this. The script comes without it."
              : `The script comes with: ${shownValue(setting.default)}`}
          </span>
          <button
            type="button"
            className={LINK_CLASS}
            onClick={() => onEdit(null)}
          >
            {isExtra ? "Take it out" : "Go back to that"}
          </button>
        </p>
      )}
    </div>
  );
}
