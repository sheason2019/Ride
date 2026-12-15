import { useEffect, useState } from 'react';
import type { RideModuleContext, RideModuleSdk } from '@ride/sdk';
import { ModelsApp } from '../models/ModelsApp';
import { mountRideModule } from '../shared/bootstrap';
import { WorkspaceApp } from './WorkspaceApp';

function WorkspaceRouter({
  sdk,
  initialContext,
}: {
  sdk: RideModuleSdk;
  initialContext: RideModuleContext;
}) {
  const [routePath, setRoutePath] = useState(
    () => initialContext.routePath ?? sdk.navigation.getSubPath(),
  );

  useEffect(
    () =>
      sdk.context.subscribe((next) => {
        setRoutePath(next.routePath ?? sdk.navigation.getSubPath());
      }),
    [sdk],
  );

  if (routePath === '/models' || routePath.startsWith('/models/')) {
    return <ModelsApp sdk={sdk} />;
  }
  return <WorkspaceApp sdk={sdk} />;
}

void mountRideModule((sdk, context) => (
  <WorkspaceRouter sdk={sdk} initialContext={context} />
));
