import { renderToString } from 'react-dom/server';
import { LandingShell } from './ui/Landing';

export const html = (): string => renderToString(<LandingShell />);
