// What a Cancel all did, in words (N270): the counts come from the orders
// still open, not from the cancels sent.
import type { CancelAllProgress } from '../client/orders';

const STOPPED = {
  session: 'Cancel all stopped: the order session closed.',
  run: 'Cancel all stopped: the run ended.',
} as const;

/** The note of a Cancel all. `sessionOpen`: an order session is open now. */
export function cancelAllText(p: CancelAllProgress, sessionOpen: boolean): string {
  const counts = [
    `${String(p.cancelled)} of ${String(p.ids.size)} cancelled`,
    ...(p.filled > 0 ? [`${String(p.filled)} filled`] : []),
    ...(p.unreported > 0 ? [`${String(p.unreported)} no longer open`] : []),
    `${p.open === 0 ? 'none' : String(p.open)} ${p.why === 'run' ? 'were open' : 'still open'}`,
  ].join(', ');
  if (p.phase === 'running' || p.open === 0) return counts;
  const stopped = p.why === null ? '' : `${STOPPED[p.why]} `;
  if (p.why === 'run') return `${stopped}${counts}`;
  const again = sessionOpen
    ? 'Press Cancel all again to cancel the rest.'
    : 'Open the order session and press Cancel all again to cancel the rest.';
  return `${stopped}${counts}. ${again}`;
}
