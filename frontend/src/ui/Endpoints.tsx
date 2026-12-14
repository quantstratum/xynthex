// The venue's public endpoints and the list that shows them with Copy:
// the landing's "Connect your client" and the Account modal's "Connect
// with your key" are one implementation.

import { useEffect, useState } from 'react';
import type { AuthPublicConfig } from '../client/auth';
import { wsUrl } from '../client/transport';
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

/** The clipboard can be written only in a secure context (HTTPS or localhost). */
const canWriteClipboard = (): boolean =>
  typeof navigator !== 'undefined' &&
  typeof (navigator.clipboard as Clipboard | undefined)?.writeText === 'function';

/** Copy one endpoint's full URL; "Copied" for a moment after. */
function CopyEndpoint({ endpoint }: { endpoint: Endpoint }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => {
      setCopied(false);
    }, 1500);
    return () => {
      clearTimeout(t);
    };
  }, [copied]);
  if (!canWriteClipboard()) return null;
  return (
    <button
      type="button"
      className={styles.copy}
      aria-label={`copy the ${endpoint.protocol} endpoint`}
      onClick={() => {
        void navigator.clipboard.writeText(endpoint.copy).then(() => {
          setCopied(true);
        });
      }}
    >
      {copied ? 'Copied' : 'Copy'}
    </button>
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
}: {
  list: readonly Endpoint[];
  className?: string | undefined;
  title?: string;
  note?: string;
}) {
  return (
    <section className={`${styles.endpoints} ${className ?? ''}`} aria-label={title.toLowerCase()}>
      <span className={styles.endpointsHead}>
        <span className={`${ui.overline} ${ui.muted}`}>{title}</span>
        <span className={`${ui.caption} ${ui.secondary}`}>{note}</span>
      </span>
      <ul>
        {list.map((e) => (
          <li key={e.protocol}>
            <span className={styles.endpointProtocol}>{e.protocol}</span>
            <code title={e.copy}>{e.url}</code>
            <span className={styles.endpointTransport}>{e.transport}</span>
            <CopyEndpoint endpoint={e} />
          </li>
        ))}
      </ul>
    </section>
  );
}
