# The page of a person

`agora-desk` serves a small page to the browser of the same machine. It has the server, the lock and [the screens](screens.md). The program behind the screens is not written yet, so nothing is signed. Agora is experimental: keep synthetic data only.

```rust
let Some(page) = Page::open(dir, browser)? else { return Ok(()) }; // Already served: reopened.
page.serve(&vault, &program, browser)?;
```

`cargo run -p agora-desk --example shell -- DIRECTORY` shows the lock, with a passphrase that its source gives. Behind it, no program gives a state. To look at the screens, see [their page](screens.md).

**The browser runs on the same system and under the same account as `agora desk`.** On Linux, one of another account is refused without a word. That includes a browser of Windows in front of a program in WSL, and one in a container.

## What the caller gives

- **The directory**: made already, 0700, on a local disk. It holds `port`, and one launch at a time. A second launch finds it locked, reads the port, and has `browser` open that page. The port of a run that ended is never used.
- **`browser`** opens an address and comes back at once. The address holds no secret, since other accounts can read the command line of a program.
- **`Vault::opens`** says whether a passphrase opens the vault. It is asked again at each unlocking, also while the vault is open. An error is not a wrong passphrase, and costs no wait.
- **`Program`** answers the requests of the page, from several threads, for as long as a session is open. `act` has no bound of time. `news` is asked twice a second while a page waits, and a session starts at the mark 0: give then all that a screen has to show. **The mark goes forward each time that bytes leave**: news under the mark that the page has, or under an older one, are not given.

**The page sends the passphrase in UTF-8, in the form NFC.** A terminal that asks for it has to give the vault the same form, or an accented passphrase opens in one place and not in the other.

The text of an error goes to the person as it is. It never repeats a passphrase.

## The two routes

Both take a `POST` of `application/octet-stream`, whose bytes the server does not read.

| Route | Headers | Answer |
|---|---|---|
| `/api/do` | `Agora-Do`: the name of the request | The bytes of `Program::act` |
| `/api/news` | `Agora-Mark`: the mark of the last news, 0 at first | What came since, and its mark in `Agora-Mark`. Empty after 25 seconds, with the same mark. With `Agora-Wait: no`, it does not wait |

Two names belong to the lock. `unlock` carries the passphrase and answers the token of a session. `close` ends the session. Everything else takes the token, in `Agora-Session`.

| Status | Meaning |
|---|---|
| 401 | No session is open under this token |
| 403 | Another host, origin or site |
| 408, 411, 413, 431 | Too slow, without a length, too large |
| 422 | A wrong passphrase. With `Retry-After`, the next try has to wait |
| 429 | No passphrase is judged before `Retry-After` seconds |
| 500 | The vault or the program failed, and the text says why |
| 503 | Too many connections |

**The page says "Connected" only when the program answers**: after a 200, or a 401, which shows the lock. It shows the text of a 500, and says after a 503 that it tries again. After 35 seconds without an answer, or in front of another program that answers without a mark, it says that it is cut off.

**A wait for news ends with its session, and with its browser**, within half a second.

**The session is checked once the whole request is there.** A request that comes to its end after its session does nothing. One that the program has started goes to its end, even when the session closes meanwhile.

## The lock

- **A session is a token of 32 random bytes**, compared in constant time. The server keeps it in memory and writes no log. The page keeps it in `sessionStorage`, which a browser may give back to a tab that it opens again.
- **One session at a time.** Opening the page in another tab ends the one before.
- **Closing the tab leaves the session open**, for twelve hours at most. The button closes it: the content hides at once, and the page says that the session is over only once the server has closed it. Until then the button tries again, and loading the page again shows the content. A tab closes its own session, never the one of another tab.
- **Twelve hours without a gesture end it**, on the clock that runs on while the machine sleeps too. Every `/api/do` is a gesture, and waiting for news is not. So a screen must not call `/api/do` by itself: what comes alone comes with the news.
- **After five wrong passphrases, one minute of wait.** It doubles at each wrong one that follows, up to fifteen minutes. Tries are judged one by one. The right passphrase starts the count again. An open session goes on during a wait.

**A wait must not become a way to lock the person out.** Whoever reaches the port could keep it going for ever, with one wrong passphrase at each end of a wait. So on Linux, the server asks the kernel which account opened each connection. One of another account is closed at once: it takes no place, tries no passphrase and starts no wait. So is one that has ended already, or whose account cannot be read. macOS says it only to unsafe code, which this repository refuses. There, the bound of fifteen minutes is all there is, and another account that insists can keep the person out. Closing `agora desk` and starting it again gives a new port and a new count.

## Bounds

A head of 256 KiB in 64 headers, a body of 256 KiB, 32 connections, 5 seconds for a whole request to come and as much for its answer to leave. A connection carries one request. Each has its own thread, so a slow one holds nobody else.

**The head has room for the cookies of other programs.** A browser sends here what every port of `127.0.0.1` left it. Beyond 256 KiB the page does not open, on any port: clear the cookies of `127.0.0.1`.

A failure to welcome a connection, as on a machine without a free descriptor, does not end the page. Fifty in a row, over five seconds, do. The port closes then, and the program ends after the last request that it has started. Until that, a second launch opens nothing, and says why.

## What an approval is worth

**The passphrase is asked once, when the session opens. Each approval is then a click.** This decides what its signature will prove: that it comes from this page, opened with the passphrase. **It does not prove that a person clicked.** While a session is open, whatever drives the browser can approve, an agent included.

So close the session with the button before an agent uses this browser, and whenever you leave. Closing the tab is not enough.

## What it protects against

| Against | How |
|---|---|
| Another account of the machine | The port listens on `127.0.0.1` only. Linux: its connections are closed. macOS: it gets the empty shell, and needs the passphrase for the rest |
| Another site in the browser, or a page on another port | Exact `Host`, `Origin` and `Sec-Fetch-Site`, a type that a form cannot send, no CORS answer, and a token that is not a cookie, since cookies do not tell ports apart |
| A name that points to `127.0.0.1` | Exact `Host` |
| A text that holds HTML | The page uses `textContent` only. Its policy allows no script, image or frame from elsewhere. Browsers that know Trusted Types also refuse to turn a text into HTML |
| A page left open | The twelve hours, and the button that closes the session |

## What it does not protect against

- **A program of the same account.** It can read the passphrase as it is typed, or the memory of the browser. It needs only to read files to get the token of the session: Chrome and Firefox write `sessionStorage` on the disk. With it, it does all that the page does until the session ends. The passphrase is not there.
- **An agent that drives the browser** while a session is open: it does all that the page does, [approvals included](#what-an-approval-is-worth).
- **An extension of the browser** that may read every page.
- **Another account that floods the machine with connections.** Each new one is checked in its turn, in a list of all those of the machine: 0.1 to 3 ms on a quiet one, 30 ms with 20 000 connections open. So a few hundred new ones each second can be enough. A flood makes the page slow for as long as it lasts.
- **An old tab.** Once `agora desk` has ended, another program can take its port and show a page that looks the same. Close the tab, and open the page from the terminal only.
- **What an old page left in the browser.** Another program that had the same port earlier has the same origin, and may have left a service worker that answers in the place of the page. The port is drawn at each launch, so it is rare. A page that still opens while `agora desk` is stopped shows it: clear the data of the site, and start again.
- **An administrator of the machine.**

## Writing a screen

- Put every text in both languages of the table in `texts.js`, and in the document through `textContent`.
- A state shows by a word or a shape, never by its colour alone. The text keeps a contrast of 4.5 to 1, and an edge 3 to 1, in light and in dark.
- `task test:page` runs the scripts against a false browser and a false program. It does not see the layout, the colours or what a screen reader says: look at those.
- **One long request at a time**, besides the wait for news. A browser opens about six connections to one address: more requests that last would hold back the button that closes the session.
- A screen is drawn whole by `draw`, from the state and from what the person does. It keeps the elements that were there, with the focus and what was typed. Give a `key` to what comes in a list, or a button takes the place of another one under the finger. All of it goes when the session ends.
- Everything works with the keyboard. When a view takes the place of another, the focus goes to its title or to its first field.

## Dependencies

| Crate | Licence | Why |
|---|---|---|
| `httparse` | MIT or Apache-2.0 | Reads the head of a request. No dependency, and `ureq` brings it already |
| `aws-lc-rs` | ISC and Apache-2.0 | Random bytes and the comparison in constant time, as in [the transport](transport.md) |
