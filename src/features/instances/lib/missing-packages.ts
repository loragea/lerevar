import type { MissingLibrary } from "@/types";

const FAMILIES = [
  { key: "debian", name: "Debian, Ubuntu, Mint" },
  { key: "fedora", name: "Fedora" },
  { key: "arch", name: "Arch, Manjaro" },
] as const;

/** What to install on each family of distributions, each package once. */
export function packagesByFamily(missing: MissingLibrary[]) {
  return FAMILIES.map(({ key, name }) => ({
    name,
    packages: [...new Set(missing.flatMap((library) => library[key] ?? []))],
  })).filter(({ packages }) => packages.length > 0);
}

/** The missing libraries that no package is known for. */
export function withoutPackage(missing: MissingLibrary[]) {
  return missing
    .filter((library) => FAMILIES.every(({ key }) => !library[key]))
    .map(({ soname }) => soname);
}
