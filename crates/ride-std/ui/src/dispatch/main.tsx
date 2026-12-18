import { mountRideModule } from '../shared/bootstrap';
import { MachinesApp } from './MachinesApp';

void mountRideModule((sdk) => <MachinesApp sdk={sdk} />);
