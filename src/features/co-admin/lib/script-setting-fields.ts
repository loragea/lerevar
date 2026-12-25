import type { AdminScriptSetting, AdminScriptSettingsKind } from "@/types";

/** What a value can be edited with. `null` if it can only be looked at. */
export type FieldKind = "switch" | "number" | "text" | "list" | null;

const isPlain = (value: unknown) =>
  typeof value === "string" || typeof value === "number";

export function fieldKind({ value }: Pick<AdminScriptSetting, "value">) {
  if (typeof value === "boolean") return "switch";
  if (typeof value === "number") return "number";
  if (typeof value === "string") return "text";
  if (!Array.isArray(value) || !value.every(isPlain)) return null;
  return new Set(value.map((item) => typeof item)).size > 1 ? null : "list";
}

/** A value as somebody types it: a list has one entry in each line. */
export function typedValue(value: unknown): string {
  if (Array.isArray(value) && value.every(isPlain)) return value.join("\n");
  return typeof value === "string" ? value : JSON.stringify(value);
}

/** A value in a sentence. */
export function shownValue(value: unknown): string {
  if (value === true) return "on";
  if (value === false) return "off";
  if (value === "") return "nothing";
  if (Array.isArray(value) && value.every(isPlain)) {
    return value.length > 0 ? value.join(", ") : "an empty list";
  }
  return typeof value === "string" ? value : JSON.stringify(value);
}

function numberIn(text: string): number | null {
  // 1500 to some and one and a half to others.
  if (/^-?[1-9]\d{0,2},\d{3}$/.test(text.trim())) return null;
  const number = text.trim().replace(",", ".");
  return /^-?\d+(\.\d+)?$/.test(number) ? Number(number) : null;
}

/** What was typed, in the type that the setting has. `null` if it cannot have it. */
export function parsedValue(
  setting: Pick<AdminScriptSetting, "value" | "default">,
  typed: string,
): { value: unknown } | null {
  const kind = fieldKind(setting);
  if (kind === "text") return { value: typed };
  if (kind === "number") {
    const value = numberIn(typed);
    return value === null ? null : { value };
  }
  if (kind !== "list") return null;
  const lines = typed.split("\n").filter((line) => line.trim());
  const known = [setting.value, setting.default].flat();
  if (!known.some((item) => typeof item === "number")) return { value: lines };
  const numbers = lines.map(numberIn);
  return numbers.includes(null) ? null : { value: numbers };
}

export const isSame = (a: unknown, b: unknown) =>
  JSON.stringify(a) === JSON.stringify(b);

/** "denyBankerDelete" as "Deny banker delete". */
export function wordsOf(name: string) {
  const words = name
    .replace(/[_-]+/g, " ")
    .replace(/([a-z\d])([A-Z])/g, "$1 $2")
    .trim()
    .split(/\s+/)
    .map((word) => (/^[A-Z\d]+$/.test(word) ? word : word.toLowerCase()));
  const text = words.join(" ");
  return text ? text[0].toUpperCase() + text.slice(1) : name;
}

/** The group of constants whose author has not said what they are for. */
export const UNEXPLAINED = "Without an explanation";

export type SettingField = {
  setting: AdminScriptSetting;
  /** Its own name, without the way to it. */
  name: string;
};

export type SettingGroup = {
  /** Where they are in the file, and empty for those at the top. */
  title: string;
  fields: SettingField[];
};

/**
 * The settings of a file by the tables they are in, those at the top first. Constants have
 * no tables: those that the author explained come first, by the file they are in, and all
 * others are one group.
 */
export function settingGroups(
  kind: AdminScriptSettingsKind,
  entries: AdminScriptSetting[],
): SettingGroup[] {
  const groups = new Map<string, SettingField[]>([["", []]]);
  for (const setting of entries) {
    let title = "";
    let name = setting.key;
    if (kind === "file") {
      const way = setting.key
        .split("/")
        .slice(1)
        .map((part) => part.replace(/~1/g, "/").replace(/~0/g, "~"));
      name = way.pop() ?? setting.key;
      title = way.map(wordsOf).join(" › ");
    } else {
      // A file beside the script's first one is named in front: "menus.lua:color".
      const [, file = "", own] = /^(?:(.*):)?([^:]*)$/.exec(name) ?? [];
      name = own ?? name;
      title = setting.explanation ? file : UNEXPLAINED;
    }
    const fields = groups.get(title) ?? [];
    fields.push({ setting, name });
    groups.set(title, fields);
  }
  const unexplained = groups.get(UNEXPLAINED);
  if (kind !== "file" && unexplained) {
    groups.delete(UNEXPLAINED);
    groups.set(UNEXPLAINED, unexplained);
  }
  return [...groups]
    .map(([title, fields]) => ({ title, fields }))
    .filter(({ fields }) => fields.length > 0);
}
