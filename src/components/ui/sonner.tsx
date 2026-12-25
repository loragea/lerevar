import { useTheme } from "next-themes";
import { Toaster as Sonner, type ToasterProps } from "sonner";
import {
  CircleCheckIcon,
  InfoIcon,
  TriangleAlertIcon,
  OctagonXIcon,
  Loader2Icon,
} from "lucide-react";

/** The colours of the theme, in place of the ones that come with sonner. */
function toastColours(kind: string, ink: string) {
  return {
    [`--${kind}-bg`]: "hsl(var(--popover))",
    [`--${kind}-text`]: `hsl(var(${ink}))`,
    [`--${kind}-border`]: `hsl(var(${ink}) / 0.4)`,
  };
}

const Toaster = ({ ...props }: ToasterProps) => {
  const { theme = "system" } = useTheme();

  return (
    <Sonner
      theme={theme as ToasterProps["theme"]}
      className="toaster group mt-16"
      icons={{
        success: <CircleCheckIcon className="size-4" />,
        info: <InfoIcon className="size-4" />,
        warning: <TriangleAlertIcon className="size-4" />,
        error: <OctagonXIcon className="size-4" />,
        loading: <Loader2Icon className="size-4 animate-spin" />,
      }}
      style={
        {
          ...toastColours("normal", "--popover-foreground"),
          ...toastColours("success", "--success"),
          ...toastColours("info", "--popover-foreground"),
          ...toastColours("warning", "--warning"),
          ...toastColours("error", "--destructive-text"),
          "--border-radius": "var(--radius)",
          fontFamily: "var(--app-font-sans)",
        } as React.CSSProperties
      }
      toastOptions={{
        classNames: {
          toast: "cn-toast",
        },
      }}
      {...props}
    />
  );
};

export { Toaster };
