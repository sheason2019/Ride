import { mountRideModule } from '../shared/bootstrap';
import { WorkspaceApp } from './WorkspaceApp';

void mountRideModule((sdk) => <WorkspaceApp sdk={sdk} />);
