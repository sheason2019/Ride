import { mountRideModule } from '../shared/bootstrap';
import { NovelApp } from './NovelApp';

void mountRideModule((sdk) => <NovelApp sdk={sdk} />);
