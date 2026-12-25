import { useEffect, useMemo, useState } from "react";
import type { Container } from "@tsparticles/engine";
import Particles, { useParticlesProvider } from "@tsparticles/react";
import { getEmberParticleOptions } from "@/lib/ember-particles-config";
import { useTheme } from "@/hooks/use-theme";
import { cn } from "@/lib/utils";

export function EmberParticles({ className }: { className?: string }) {
  const { loaded } = useParticlesProvider();
  const { resolved } = useTheme();
  const isDark = resolved === "dark";

  const [embers, setEmbers] = useState<Container>();

  // Drawing them takes much of a processor core where there is no graphics card. While
  // somebody plays, the window lies behind the game, which needs that.
  useEffect(() => {
    if (!embers) return;
    const follow = () => (document.hasFocus() ? embers.play() : embers.pause());
    follow();
    window.addEventListener("focus", follow);
    window.addEventListener("blur", follow);
    return () => {
      window.removeEventListener("focus", follow);
      window.removeEventListener("blur", follow);
    };
  }, [embers]);

  const options = useMemo(() => getEmberParticleOptions(isDark), [isDark]);

  if (!loaded) {
    return null;
  }

  return (
    <Particles
      key={resolved}
      id={`lerevar-ember-${resolved}`}
      className={cn("pointer-events-none fixed inset-0 size-full ", className)}
      options={options}
      particlesLoaded={setEmbers}
    />
  );
}
