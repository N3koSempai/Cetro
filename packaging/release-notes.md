**Alpha release.** Cetro is a lightweight browser built on WebKitGTK with a search powered by a local AI. Expect rough edges.

### New
- **Its own look:** slashed-sceptre icon, dark theme with green accent, IBM Plex.
- **Question box** that wraps and grows as you write (`Enter` sends, `Shift+Enter` new line).
- **Downloads:** progress list, pause and resume, integrity check, confirmation for risky files.
- **History, bookmarks and address bar suggestions.**
- **Saved logins** in the system keyring.
- **Find in page, per-site zoom, session restore** and reopening closed tabs.
- **Permission bar** with per-site answers, own error pages, navigation shortcuts and load progress.
- Single instance: links opened from other apps go to the running window.

### Fixed since 0.1.0
- **Security:** removed the permission that let the sandboxed app run commands on the host. If you installed 0.1.0, update.
- Logins to websites now survive a restart (cookies are saved to disk).
- Common search moves to another instance on anti-bot checks, unrelated results or empty answers.
- The page takes the keyboard after you send an address; `localhost` and `127.0.0.1` open over HTTP.
- Full screen pages hide the browser bars; the app no longer stays running with a print dialog open.

### Known limitations
- No ad or tracker blocking, private mode, extensions or sync.
- No video calls (WebRTC is disabled in this WebKitGTK).
- The interface is in Spanish only.
- Common search relies on public SearXNG instances: it can be slow or fail.
- AI answers need [Hetairos AI](https://flathub.org/apps/io.github.N3kosempai.hetairos-ai) and are based on search snippets only.
- The bundle does **not update itself**: download new versions from this page.

### Install
```
flatpak install --user Cetro-0.2.0-x86_64.flatpak
```
(`aarch64` is built too, but has not been tried.)

---

**Versión alfa.** Estrena identidad propia, descargas, historial, marcadores, contraseñas y restauración de sesión. Corrige un permiso
de la 0.1.0 que permitía ejecutar comandos fuera del sandbox: **si la tienes instalada, actualiza**. La interfaz está en español.
No se actualiza sola.
