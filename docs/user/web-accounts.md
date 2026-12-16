# Web accounts and signing in again

The web app at the venue's address offers three ways in: a temporary
account, a Google account, or an account token pasted in the login's
**Account token** field.

## Temporary accounts

**Continue with Temporary Account (24h)** creates an account with no
registration. It lasts while you use it: each visit of the web app
moves its end to 24 hours later. It is deleted when you log out, or
after 24 hours without the web app open.

A temporary account has no password. To sign in to it again later, from
another browser or once this one has dropped the session:

1. Open **Acct > Manage account & API keys**, tab **Profile & Funds**.
2. Under **Sign in again later**, press **Create sign-in token**.
3. Copy the token with **Copy token** and keep it somewhere safe; it is
   shown once.
4. Later, paste it in the login page's **Account token** field and
   press **Connect**.

The token is an API key with the `trade` scope, labelled `sign-in`; it
is listed under **API Keys**, where you can revoke it. It expires at
the time shown beside it, even if you trade with it; the account is
never deleted for idleness before then.

**Close the tab instead of logging out.** Logging out deletes the
temporary account with its balances, orders and API keys, the sign-in
token included; the app asks before it does. Closing the tab keeps you
signed in: the session is a cookie of this browser, renewed while the
web app is open, so opening the app again in this browser (in any tab)
within 24 hours goes straight back to the account. A private window
forgets the cookie when its last window closes; use a sign-in token
then.

Signed in with a pasted token, the web app trades on the account; the
account settings (**Manage account & API keys**) need the account's own
session and are not shown. **Remember the pasted token in this tab until
it closes** keeps a pasted token in the tab's session storage only: a
reload of the tab reconnects with it, while a new tab, or the tab once
closed, asks for it again. It has no effect on a temporary or Google
account, whose session is the browser cookie.

## Google accounts

**Continue with Google** keeps the account across sign ins; logging out
ends the session only. The session is a cookie of this browser that
lasts 7 days from signing in, also after the tab closes. API keys for bots are made under **API Keys**
(see [REST order entry with curl](rest-orders.md)).
