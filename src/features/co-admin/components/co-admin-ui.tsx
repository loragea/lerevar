import { Button } from "@/components/ui/button";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { ArrowLeft, TriangleAlert } from "lucide-react";
import { useRef, useState, type ReactNode } from "react";
import { Link } from "wouter";

export const CO_ADMIN_CARD_CLASS =
  "gap-0 border-border/80 bg-card/70 py-0 shadow-[0_0_15px_hsl(var(--accent)/0.08)] ring-1 ring-accent/20";

export const CO_ADMIN_TEXT_CLASS =
  "font-serif text-base leading-relaxed text-foreground/75";

export function BackLink({ href, label }: { href: string; label: string }) {
  return (
    <Button
      variant="outline"
      size="sm"
      className="w-fit font-display text-sm tracking-[0.2em] text-foreground/70 uppercase hover:text-accent"
      asChild
    >
      <Link href={href}>
        <ArrowLeft data-icon="inline-start" />
        {label}
      </Link>
    </Button>
  );
}

export function Section({
  title,
  description,
  children,
}: {
  title: string;
  description?: ReactNode;
  children?: ReactNode;
}) {
  return (
    <section className="flex flex-col gap-3 text-left">
      <div>
        <h2 className="font-display text-lg tracking-[0.15em] text-accent uppercase">
          {title}
        </h2>
        {description ? (
          <p className={cn("mt-1", CO_ADMIN_TEXT_CLASS)}>{description}</p>
        ) : null}
      </div>
      {children}
    </section>
  );
}

/** Something the co-admin should know before they go on. */
export function Notice({ children }: { children: ReactNode }) {
  return (
    <div className="flex items-start gap-3 rounded-lg border border-accent/40 bg-accent/5 px-3 py-3 text-left">
      <TriangleAlert className="mt-1 size-4 shrink-0 text-accent" />
      <div className="flex min-w-0 flex-1 flex-col gap-3 font-serif text-base leading-relaxed text-foreground/85">
        {children}
      </div>
    </div>
  );
}

export function PlainHttpNotice() {
  return (
    <Notice>
      <p>
        This address starts with http://, so anybody between you and the host
        can read your token on the way and use it. At home, on your own network,
        that is fine. Over the internet, ask the server&apos;s owner for an
        address that starts with https://.
      </p>
    </Notice>
  );
}

/** A button that says what will happen, and does it once that is confirmed. */
export function ConfirmButton({
  trigger,
  title,
  description,
  confirm,
  typed,
  onAsk,
  onConfirm,
}: {
  trigger: ReactNode;
  title: string;
  description: ReactNode;
  confirm: string;
  /** A word to type first, for what is not to happen by a slip. */
  typed?: string;
  /** The question is on the screen from now on. */
  onAsk?: () => void;
  onConfirm: () => void;
}) {
  return (
    <AlertDialog
      onOpenChange={(open) => {
        if (open) onAsk?.();
      }}
    >
      <AlertDialogTrigger asChild>{trigger}</AlertDialogTrigger>
      <ConfirmContent
        title={title}
        description={description}
        confirm={confirm}
        typed={typed}
        onConfirm={onConfirm}
      />
    </AlertDialog>
  );
}

export function ConfirmContent({
  title,
  description,
  confirm,
  typed,
  onConfirm,
}: {
  title: string;
  description: ReactNode;
  confirm: string;
  typed?: string;
  onConfirm: () => void;
}) {
  const [text, setText] = useState("");
  const field = useRef<HTMLInputElement>(null);
  return (
    <AlertDialogContent
      className="data-[size=default]:max-w-md data-[size=default]:sm:max-w-lg"
      onOpenAutoFocus={(event) => {
        if (!field.current) return;
        // It would go to "Cancel", and what is typed would be lost.
        event.preventDefault();
        field.current.focus();
      }}
    >
      <AlertDialogHeader className="text-left">
        <AlertDialogTitle className="font-display text-xl tracking-[0.06em] break-words">
          {title}
        </AlertDialogTitle>
        <AlertDialogDescription className="text-left text-base leading-relaxed">
          {description}
        </AlertDialogDescription>
      </AlertDialogHeader>
      {typed ? (
        <label className="flex flex-col gap-2 text-left font-serif text-base text-foreground/85">
          <span>
            Type <span className="font-mono break-all">{typed}</span> to go on.
          </span>
          <Input
            ref={field}
            value={text}
            spellCheck={false}
            autoCapitalize="none"
            autoCorrect="off"
            autoComplete="off"
            className="font-mono"
            onChange={(event) => setText(event.target.value)}
          />
        </label>
      ) : null}
      <AlertDialogFooter>
        <AlertDialogCancel>Cancel</AlertDialogCancel>
        <AlertDialogAction
          variant="destructive"
          disabled={typed !== undefined && text.trim() !== typed}
          onClick={onConfirm}
        >
          {confirm}
        </AlertDialogAction>
      </AlertDialogFooter>
    </AlertDialogContent>
  );
}
