import { Routes } from '@angular/router';
import { SessionsPage } from './sessions-page';
import { SessionViewPage } from './session-view-page';
import { ProfilesPage } from './profiles-page';
import { NewSessionPage } from './new-session-page';
import { TokensPage } from './tokens-page';
import { PeoplePage } from './people-page';
import { DevicesPage } from './devices-page';

export const routes: Routes = [
  { path: '', pathMatch: 'full', component: SessionsPage, title: 'Sessions - Periscope' },
  { path: 'sessions/new', component: NewSessionPage, title: 'New session - Periscope' },
  { path: 'sessions/:id', component: SessionViewPage, title: 'Session - Periscope' },
  { path: 'profiles', component: ProfilesPage, title: 'Profiles - Periscope' },
  { path: 'tokens', component: TokensPage, title: 'Agent tokens - Periscope' },
  { path: 'devices', component: DevicesPage, title: 'Devices - Periscope' },
  { path: 'people', component: PeoplePage, title: 'People - Periscope' },
  { path: '**', redirectTo: '' },
];
