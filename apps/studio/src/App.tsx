import { useEffect } from "react";

import { EditorApp } from "./EditorApp";
import { useBackend } from "./features/applications/backend";
import { useRoute } from "./features/router";
import { AppShell } from "./components/applications/AppShell";
import { ApplicationsPage } from "./components/applications/ApplicationsPage";
import { ConnectDialog } from "./components/applications/ConnectDialog";
import { ApplicationRoute } from "./components/applications/ApplicationRoute";

/** `/` is the Assembly Library; `/studio/applications…` is Application Management. */
export function App() {
  const route = useRoute();
  // Back from the identity provider: finish signing in whichever page the provider returned to.
  useEffect(() => { if (new URL(window.location.href).searchParams.has("state")) void useBackend.getState().detect(); }, []);
  const ended = useBackend((s) => s.ended);
  return (
    <>
      {route.name === "library" ? <EditorApp />
        : route.name === "application" ? <ApplicationRoute key={route.app} app={route.app} tab={route.tab} />
          : <AppShell route={route}><ApplicationsPage /></AppShell>}
      {ended && <ConnectDialog onClose={() => undefined} />}
    </>
  );
}
