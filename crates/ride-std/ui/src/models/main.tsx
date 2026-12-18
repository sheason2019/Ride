import { mountRideModule } from '../shared/bootstrap';
import { ModelsApp } from './ModelsApp';

void mountRideModule((sdk) => <ModelsApp sdk={sdk} />);
