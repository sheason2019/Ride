import { mountRideModule } from '../shared/bootstrap';
import { ChatApp } from './ChatApp';

void mountRideModule((sdk) => <ChatApp sdk={sdk} />);
