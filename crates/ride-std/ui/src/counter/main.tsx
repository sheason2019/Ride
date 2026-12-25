import { mountRideModule } from '../shared/bootstrap';
import { CounterApp } from './CounterApp';

void mountRideModule((sdk) => <CounterApp sdk={sdk} />);
