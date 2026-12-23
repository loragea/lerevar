import { LerevarHeader } from "@/components/custom/lerevar-header";

export function AppLayout({
  children,
  subtitle,
}: {
  children: React.ReactNode;
  subtitle: string;
}) {
  return (
    <div className="relative flex min-h-full flex-col px-4 py-6 md:px-6 mt-8">
      <LerevarHeader title="LEREVAR" subtitle={subtitle} />
      <main className="mx-auto w-full max-w-5xl flex-1">{children}</main>
    </div>
  );
}
