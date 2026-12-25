import type { ChosenVersion } from "@/features/co-admin/lib/script-draft";

export const APPROVE_SUGGESTED = "lerevar-host scripts approve --suggested";

/** The day of a time that a host sent, or its own words if it is none. */
export function dayOf(time: string) {
  const day = new Date(time);
  return Number.isNaN(day.getTime())
    ? time
    : day.toLocaleDateString(undefined, {
        day: "numeric",
        month: "short",
        year: "numeric",
      });
}

export function timeOf(time: string) {
  const at = new Date(time);
  return Number.isNaN(at.getTime()) ? time : at.toLocaleString();
}

/** Authors rarely give a version a name, but each has a day. */
export const versionName = ({ tag, date }: Omit<ChosenVersion, "commit">) =>
  tag ? `Version ${tag} of ${dayOf(date)}` : `Version of ${dayOf(date)}`;

/** "a", "a and b", "a, b and c" */
export function listed(names: string[]) {
  if (names.length < 2) return names.join("");
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

/**
 * The address of a web page as it is opened, or `null` for anything else that a host may
 * send in its place.
 */
export function webAddress(text: string): string | null {
  let url: URL;
  try {
    url = new URL(text);
  } catch {
    return null;
  }
  const plain = url.protocol === "https:" && !url.username && !url.password;
  return plain ? url.href : null;
}

/** The name of a file, without what would write it in another order than it has. */
export const fileName = (file: string) =>
  file.replace(/[\p{Cc}\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/gu, "");

/** Where a script can be read at one version. */
export function codeAddress(
  source: string,
  commit: string,
  path: string,
): string | null {
  const address = webAddress(source);
  if (!address || !/^[0-9a-f]{40}$/.test(commit)) return address;
  const { hostname } = new URL(address);
  const base = address.replace(/\/$/, "");
  const file = path.split("/").map(encodeURIComponent).join("/");
  const kind = path.endsWith(".lua") ? "blob" : "tree";
  if (hostname === "github.com") return `${base}/${kind}/${commit}/${file}`;
  if (hostname === "gitlab.com") return `${base}/-/${kind}/${commit}/${file}`;
  return address;
}

/**
 * The line with which an owner allows what is at `typed`, or `null` if that is no address
 * of a repository. The owner pastes it into a shell, so it has nothing in it that a shell
 * would read as more than text.
 */
export function approveLine(typed: string): string | null {
  const text = typed.trim();
  const address = webAddress(/^[a-z]+:/i.test(text) ? text : `https://${text}`);
  if (!address) return null;
  const { host, hostname, pathname } = new URL(address);
  let names = pathname.split("/").filter(Boolean);
  // What people copy is the page of a folder or a file in it.
  if (hostname === "github.com") {
    if (names.length < 2) return null;
    names = names.slice(0, 2);
  }
  const path = names.join("/").replace(/\.git$/, "");
  if (!/^[\w.:-]+$/.test(host) || !/^[\w.~-][\w.~/-]*$/.test(path)) return null;
  return `lerevar-host scripts approve https://${host}/${path}`;
}
