import { Routes } from '@angular/router';
import { SessionsPage } from './sessions-page';
import { SessionViewPage } from './session-view-page';
import { ProfilesPage } from './profiles-page';
import { NewSessionPage } from './new-session-page';

export const routes: Routes = [
  { path: '', pathMatch: 'full', component: SessionsPage },
  { path: 'sessions/new', component: NewSessionPage },
  { path: 'sessions/:id', component: SessionViewPage },
  { path: 'profiles', component: ProfilesPage },
  { path: '**', redirectTo: '' },
];
