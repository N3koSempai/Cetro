// Modo lectura: se concatena tras Readability.js y corre en un mundo JavaScript aislado, de modo que
// la página no puede ver ni sustituir este código. El DOM de la página sí es suyo: todo lo que sale
// de aquí es no confiable, por eso se reconstruye desde una lista blanca (nunca se «limpia» a medias).
(() => {
  const MAX_NODOS = 20000;

  // Se conservan solo estas etiquetas; el resto se desenvuelve (queda su texto) o se descarta entera.
  const PERMITIDAS = new Set([
    'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'p', 'blockquote', 'pre', 'code', 'ul', 'ol', 'li', 'dl', 'dt', 'dd',
    'table', 'caption', 'thead', 'tbody', 'tfoot', 'tr', 'th', 'td', 'figcaption',
    'em', 'strong', 'b', 'i', 's', 'del', 'ins', 'sub', 'sup', 'br', 'hr', 'a', 'abbr', 'cite', 'q', 'mark',
    'small', 'kbd', 'time',
  ]);
  // Su contenido tampoco es texto legible: se descarta con todo lo de dentro. Es modo solo texto,
  // así que también caen las imágenes y los medios.
  const DESCARTADAS = new Set([
    'script', 'style', 'noscript', 'template', 'svg', 'math', 'canvas', 'img', 'picture', 'source', 'video',
    'audio', 'track', 'iframe', 'frame', 'object', 'embed', 'form', 'input', 'button', 'select', 'textarea',
    'link', 'meta', 'head', 'title', 'base', 'dialog', 'map', 'area',
  ]);

  const base = document.baseURI;
  const aqui = (() => { try { const u = new URL(location.href); u.hash = ''; return u.href; } catch { return ''; } })();

  // Solo http(s) y que lleve a otra página: un ancla interna sacaría al usuario del modo lectura.
  const enlace = href => {
    try {
      const u = new URL(href, base);
      if (u.protocol !== 'http:' && u.protocol !== 'https:') return null;
      const sinAncla = new URL(u.href);
      sinAncla.hash = '';
      return sinAncla.href === aqui && u.hash ? null : u.href;
    } catch { return null; }
  };

  const limpiar = (origen, destino, estado) => {
    for (const nodo of origen.childNodes) {
      if (++estado.nodos > MAX_NODOS) return;
      if (nodo.nodeType === Node.TEXT_NODE) {
        destino.appendChild(document.createTextNode(nodo.nodeValue));
        continue;
      }
      if (nodo.nodeType !== Node.ELEMENT_NODE) continue;
      const etiqueta = nodo.localName;
      if (DESCARTADAS.has(etiqueta)) continue;
      if (!PERMITIDAS.has(etiqueta)) {
        limpiar(nodo, destino, estado);
        continue;
      }
      let copia;
      if (etiqueta === 'a') {
        const href = enlace(nodo.getAttribute('href') ?? '');
        if (!href) {
          limpiar(nodo, destino, estado);
          continue;
        }
        copia = document.createElement('a');
        copia.setAttribute('href', href);
        copia.setAttribute('rel', 'noopener noreferrer');
      } else {
        copia = document.createElement(etiqueta);
        if (etiqueta === 'td' || etiqueta === 'th') {
          for (const a of ['colspan', 'rowspan']) {
            const n = parseInt(nodo.getAttribute(a) ?? '', 10);
            if (n > 1 && n <= 100) copia.setAttribute(a, String(n));
          }
        }
      }
      limpiar(nodo, copia, estado);
      destino.appendChild(copia);
    }
  };

  const texto = s => (s ?? '').toString().replace(/\s+/g, ' ').trim().slice(0, 300);

  // Readability modifica el documento que recibe: se le da una copia.
  const articulo = new Readability(document.cloneNode(true), { keepClasses: false }).parse();
  if (!articulo || !articulo.content) return JSON.stringify({ ok: false });

  const entrada = new DOMParser().parseFromString(articulo.content, 'text/html');
  const contenedor = document.createElement('div');
  limpiar(entrada.body, contenedor, { nodos: 0 });
  const plano = (contenedor.textContent ?? '').replace(/\s+/g, ' ').trim();
  if (plano.length < 50) return JSON.stringify({ ok: false });

  return JSON.stringify({
    ok: true,
    url: location.href,
    title: texto(articulo.title),
    byline: texto(articulo.byline),
    site: texto(articulo.siteName),
    lang: /^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*$/.test(articulo.lang ?? '') ? articulo.lang : '',
    dir: articulo.dir === 'rtl' ? 'rtl' : 'ltr',
    words: plano.split(' ').length,
    content: contenedor.innerHTML,
  });
})()
