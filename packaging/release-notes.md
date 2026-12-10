**Alpha release.** You can now choose your search engine, for the search bar and for the AI. Expect some rough edges.

### What's new
- **Choose your search engine.** SearXNG, DuckDuckGo, Ecosia or Google for the search bar. SearXNG is still the default. Pick it on first start or in Settings.
- **A separate engine for the AI search.** Set it in Settings. If it fails, or you close its verification window, Cetro searches with SearXNG and the answer says so.
- **Verifications are shown to you.** If an engine asks for a CAPTCHA or for consent, Cetro opens that page so you can answer it.

### Changed: the AI search now uses Google by default
The searches the AI writes from your question now go to Google instead of public SearXNG instances, because it answers far more reliably. This also applies if you are updating. To keep the previous behaviour, choose SearXNG in **Settings → Browser → Search engine for Hetairos AI**.

Google's terms do not allow automated queries, so it may ask for a verification or stop answering. The AI model itself still runs on your computer, and the search bar is not affected by this change.

### Install or update
Download the file for your computer below and run the matching command:
```
flatpak install --user Cetro-0.6.0-x86_64.flatpak    # Intel / AMD
flatpak install --user Cetro-0.6.0-aarch64.flatpak   # ARM 64-bit
```
