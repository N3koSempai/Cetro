# Cetro Browser

A lightweight Linux web browser (Rust, GTK4, WebKitGTK) with a search powered by a local AI. **Alpha software.**

A new tab has two inputs: ask the AI, or search and open addresses as usual. The AI runs on your machine through
[Hetairos AI](https://flathub.org/apps/io.github.N3kosempai.hetairos-ai) and cites its sources; without it, Cetro is a regular browser.

It blocks ads and trackers with the EasyList and uBlock Origin lists, downloaded to your machine, and can be paused per site or
tab.

## Install

Download the `.flatpak` bundle from [Releases](https://github.com/N3koSempai/Cetro/releases) and run:

```
flatpak install --user Cetro-<version>-x86_64.flatpak
flatpak run io.github.N3koSempai.Cetro
```

The bundle **does not update itself**. WebKit security updates arrive with the GNOME runtime; Cetro's own fixes need a new download.

## Limitations

No private mode, extensions, sync or video calls. The ad blocker does not support every filter, so some ads get through. The
interface is available in English and Spanish. The search bar uses public SearXNG instances by default, so it can be slow or
fail; DuckDuckGo, Ecosia and Google can be chosen instead. The AI search uses Google by default, with SearXNG as a fallback. History and session files
are not encrypted.

## Build

```
flatpak-builder --user --install --force-clean build-dir packaging/io.github.N3koSempai.Cetro.yml
```

`./dev.sh [address]` runs it inside the GNOME 51 SDK.

## En español

Navegador ligero para Linux con búsqueda mediante IA local (Hetairos AI). Bloquea anuncios y
rastreadores. Es una versión alfa: sin modo privado, extensiones ni sincronización, y no se actualiza sola.

## License

[Strict License with Contribution Exception 1.0.0](LICENSE.md): the code is public but not open source. Readability.js is
Apache-2.0 and IBM Plex is under the SIL Open Font License.
