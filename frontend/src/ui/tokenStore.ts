// When the login token is kept in this tab's sessionStorage (ADR
// 0015 decision 11): only after the gateway welcomed it, only if the user
// ticked "Remember", and never after a final refusal, so a reload never
// resends a rejected token. Nothing here touches localStorage.

export type TokenAction = 'keep' | 'forget' | 'wait';

export function tokenAction(
  refusal: string | null,
  welcomed: boolean,
  remember: boolean,
): TokenAction {
  if (refusal !== null) return 'forget';
  if (!welcomed) return 'wait';
  return remember ? 'keep' : 'forget';
}
