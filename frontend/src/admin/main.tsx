// The admin panel (ADR 0033): a page of its own at /admin, apart from the
// trading app. It talks only to /auth/admin/.
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { applyTheme, followThemeAcrossTabs, readTheme, themeStorage } from '../ui/theme';
import { Admin } from './Admin';
import '../ui/tokens.css';

applyTheme(readTheme(themeStorage()), document.documentElement, themeStorage());
followThemeAcrossTabs(window, document.documentElement);

const root = document.getElementById('root');
if (root !== null) {
  createRoot(root).render(
    <StrictMode>
      <Admin />
    </StrictMode>,
  );
}
