// Tell a store's listeners that it changed. A listener that throws never
// stops the report being applied: in a burst (a Cancel all of hundreds of
// orders) WebKit can keep an update of React waiting, and after 50 renders
// over it React throws "Maximum update depth exceeded" into whoever
// notified. Half of the report was then lost, and an order already cancelled
// stayed in the open orders (N270).

export type Listener = () => void;

/** Call every listener; one that throws is called again in a moment, and reported if it throws again. */
export function tell(listeners: Iterable<Listener>): void {
  for (const l of listeners) {
    try {
      l();
    } catch {
      setTimeout(l, 0);
    }
  }
}
