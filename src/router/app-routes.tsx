import { AppLayout } from "@/app/app-layout";
import { AddCoAdminHostPage } from "@/features/co-admin/pages/add-co-admin-host-page";
import { CoAdminHostPage } from "@/features/co-admin/pages/co-admin-host-page";
import { CoAdminHostsPage } from "@/features/co-admin/pages/co-admin-hosts-page";
import { CoAdminServerPage } from "@/features/co-admin/pages/co-admin-server-page";
import { HostServersPage } from "@/features/co-admin/pages/host-servers-page";
import { NewServerPage } from "@/features/co-admin/pages/new-server-page";
import { InstanceDataManagerPage } from "@/features/instances/pages/instance-data-manager";
import { InstanceServerSettingsRoutePage } from "@/features/instances/pages/instance-server-settings-page";
import { InstanceDetailPage } from "@/features/instances/pages/instance-detail";
import {
  OwnedInstancesOverview,
  SyncedInstancesOverview,
} from "@/features/instances/components/overview";
import { Link, Route, Router, Switch, useLocation } from "wouter";
import { NewInstancePage } from "@/features/instances/pages/new-owned-instance";
import { NewConnectionPage } from "@/features/instances/pages/new-connection";
import { Mo2PluginPage } from "@/features/mo2/pages/mo2-plugin-page";
import { LerevarSettingsPage } from "@/features/settings/pages/lerevar-settings-page";
import { UpdateAvailablePage } from "@/features/updates/pages/update-available-page";
import { Dashboard } from "@/features/dashboard/components/dashboard";
import { useEffect, useState } from "react";

const SUBTITLE_OPTIONS = [
  "What do you want, outlander?",
  "Wealth beyond measure outlander.",
  "You like to dance close to the fire, don't you?",
  "Why walk when you can ride?",

  "I've faught guars more ferocious than you!",
  "The prey approaches...",
  "Tell your friends about this place.",
];

const getRandomSubtitle = (currentSubtitle: string) => {
  const options = SUBTITLE_OPTIONS.filter(
    (subtitle) => subtitle !== currentSubtitle,
  );
  return options[Math.floor(Math.random() * options.length)];
};

function NotFound() {
  return (
    <div className="flex flex-col items-center gap-4 py-16 text-center">
      <p className="font-display text-sm tracking-[0.2em] text-foreground/60 uppercase">
        Page not found
      </p>
      <Link
        href="/"
        className="font-display text-xs tracking-[0.2em] text-accent uppercase hover:underline"
      >
        Return home
      </Link>
    </div>
  );
}

export function AppRoutes() {
  const [subtitle, setSubtitle] = useState(
    getRandomSubtitle(SUBTITLE_OPTIONS[2]),
  );
  const [pathname] = useLocation();

  useEffect(() => {
    setSubtitle(getRandomSubtitle(subtitle));
  }, [pathname]);
  return (
    <Router>
      <AppLayout subtitle={subtitle}>
        <Switch>
          <Route path="/" component={Dashboard} />
          <Route path="/owned-instances" component={OwnedInstancesOverview} />
          <Route path="/synced-instances" component={SyncedInstancesOverview} />
          <Route path="/new-instance" component={NewInstancePage} />
          <Route path="/new-connection" component={NewConnectionPage} />
          <Route path="/mo2" component={Mo2PluginPage} />
          <Route path="/settings" component={LerevarSettingsPage} />
          <Route path="/update-available" component={UpdateAvailablePage} />
          <Route
            path="/instances/:id/data"
            component={InstanceDataManagerPage}
          />
          <Route
            path="/instances/:id/server-settings"
            component={InstanceServerSettingsRoutePage}
          />
          <Route path="/instances/:id" component={InstanceDetailPage} />
          <Route path="/co-admin" component={CoAdminHostsPage} />
          <Route path="/co-admin/add" component={AddCoAdminHostPage} />
          <Route path="/co-admin/hosts/:hostId" component={CoAdminHostPage} />
          <Route
            path="/co-admin/hosts/:hostId/first"
            component={CoAdminServerPage}
          />
          <Route
            path="/co-admin/hosts/:hostId/servers"
            component={HostServersPage}
          />
          <Route
            path="/co-admin/hosts/:hostId/servers/:server"
            component={CoAdminServerPage}
          />
          <Route
            path="/co-admin/hosts/:hostId/new-server"
            component={NewServerPage}
          />
          <Route component={NotFound} />
        </Switch>
      </AppLayout>
    </Router>
  );
}
