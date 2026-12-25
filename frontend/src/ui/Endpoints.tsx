// The venue's public endpoints and the list that shows them with Copy:
// the landing's "Connect your client" and the Account modal's "Connect
// with your key" are one implementation.

import { useRef, useState } from 'react';
import type { AuthPublicConfig } from '../client/auth';
import { wsUrl } from '../client/transport';
import { CopyButton, type CopyState } from './CopyButton';
import styles from './Endpoints.module.css';
import ui from './ui.module.css';

/** One public endpoint of the venue. */
export interface Endpoint {
  readonly protocol: string;
  /** As shown: without the scheme. */
  readonly url: string;
  readonly transport: string;
  /** What Copy puts on the clipboard: the full URL, with its scheme. */
  readonly copy: string;
}

const withoutScheme = (u: string): string => u.replace(/^[a-z]+:\/\//, '');

/**
 * The venue's endpoints for the landing: FIX and SBE from the auth
 * service's public config when it names them, then WebSocket and REST
 * from the API origin (this page's origin when none is configured).
 */
export function venueEndpoints(
  loc: Pick<Location, 'protocol' | 'host' | 'origin'>,
  cfg: AuthPublicConfig | null,
): Endpoint[] {
  const out: Endpoint[] = [];
  const tls = (protocol: string, at: string) => {
    if (at !== '') out.push({ protocol, url: at, transport: 'TLS', copy: at });
  };
  tls('FIX 4.4', cfg?.fixEndpoint ?? '');
  tls('SBE Order Entry', cfg?.sbeOeEndpoint ?? '');
  tls('SBE Market Data', cfg?.sbeMdEndpoint ?? '');
  const apiOrigin = cfg?.apiOrigin ?? '';
  const ws = wsUrl(loc, apiOrigin);
  const rest = `${apiOrigin === '' ? loc.origin : apiOrigin.replace(/\/+$/, '')}/api/v1`;
  out.push({
    protocol: 'WebSocket',
    url: withoutScheme(ws),
    transport: ws.startsWith('wss:') ? 'WSS' : 'WS',
    copy: ws,
  });
  out.push({
    protocol: 'REST',
    url: withoutScheme(rest),
    transport: rest.startsWith('https:') ? 'HTTPS' : 'HTTP',
    copy: rest,
  });
  return out;
}

/**
 * One endpoint's row: Copy puts its full URL on the clipboard ("Copied ✓"),
 * or, where the clipboard refuses, shows the full URL (with its scheme)
 * selected, for the copy keys.
 */
function EndpointRow({ endpoint: e }: { endpoint: Endpoint }) {
  const url = useRef<HTMLElement>(null);
  const [state, setState] = useState<CopyState>('idle');
  return (
    <li>
      <span className={styles.endpointProtocol}>{e.protocol}</span>
      <code ref={url} title={e.copy}>
        {state === 'select' ? e.copy : e.url}
      </code>
      <span className={styles.endpointTransport}>{e.transport}</span>
      <CopyButton
        text={e.copy}
        target={url}
        what={`the ${e.protocol} endpoint`}
        className={styles.copy}
        ariaLabel={`copy the ${e.protocol} endpoint`}
        onState={setState}
      />
    </li>
  );
}

/**
 * Every protocol's endpoint, one token for all, under a heading ("Connect
 * your client" on the landing). The landing draws it twice (beside the
 * card, and under it on a phone); CSS shows one, so only one is ever in the
 * accessibility tree.
 */
export function Endpoints({
  list,
  className,
  title = 'Connect your client',
  note = 'One account token for every protocol',
  docs,
}: {
  list: readonly Endpoint[];
  className?: string | undefined;
  title?: string;
  note?: string;
  /** The documentation site, linked at the head's right (the landing). */
  docs?: string;
}) {
  return (
    <section className={`${styles.endpoints} ${className ?? ''}`} aria-label={title.toLowerCase()}>
      <span className={styles.endpointsHead}>
        <span className={`${ui.label} ${ui.secondary}`}>{title}</span>
        <span className={`${ui.caption} ${ui.secondary}`}>{note}</span>
        {docs !== undefined && (
          <a className={styles.docs} href={docs} target="_blank" rel="noopener noreferrer">
            Read the documentation ↗
          </a>
        )}
      </span>
      <ul>
        {list.map((e) => (
          <EndpointRow key={e.protocol} endpoint={e} />
        ))}
      </ul>
    </section>
  );
}
