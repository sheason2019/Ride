import { mountRideModule } from '../shared/bootstrap';
import { AvatarApp } from './AvatarApp';

void mountRideModule((sdk) => <AvatarApp sdk={sdk} />);
