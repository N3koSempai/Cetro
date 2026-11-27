// Lee los resultados del tema `simple` de SearXNG. Corre en un mundo aislado:
// la página no puede ver ni sustituir este código. Su salida es no confiable.
(() => {
  const text = e => (e?.textContent ?? '').trim().replace(/\s+/g, ' ');
  const absolute = u => { try { return u ? new URL(u, location.href).href : ''; } catch { return ''; } };
  const articles = [...document.querySelectorAll('article.result')];
  // Verificaciones que requieren a una persona. No incluye pruebas de trabajo automáticas (Anubis).
  // Un aviso de CAPTCHA de un motor dentro de una página de resultados no cuenta: no se puede resolver.
  const CAPTCHA = [
    '.g-recaptcha', 'iframe[src*="recaptcha"]',
    '.h-captcha', 'iframe[src*="hcaptcha.com"]',
    '.cf-turnstile', 'iframe[src*="challenges.cloudflare.com"]',
    'script[src*="challenges.cloudflare.com"]', '#challenge-form',
    'altcha-widget', 'input[name*="captcha" i]', 'img[src*="captcha" i]', 'form[action*="captcha" i]',
  ].join(',');
  const results = !!document.querySelector('#results');
  const items = articles.slice(0, 30).map(a => {
    if (a.classList.contains('result-images')) {
      const full = a.querySelector('.detail a.result-images-source img');
      return {
        title: text(a.querySelector('span.title')),
        url: a.querySelector('.detail .result-url a')?.href ?? '',
        thumb: a.querySelector('img.image_thumbnail')?.src ?? '',
        image: absolute(full?.getAttribute('data-src') ?? a.querySelector('.detail a.result-images-source')?.getAttribute('href')),
      };
    }
    const link = a.querySelector('h3 a');
    return { title: text(link), url: link?.href ?? '', snippet: text(a.querySelector('p.content')) };
  });
  return JSON.stringify({
    count: articles.length,
    // Página de resultados de SearXNG ya completa (aunque venga vacía).
    done: document.readyState === 'complete' && results,
    // Algún motor de la instancia falló (suspendido, límite de peticiones, tiempo agotado…).
    engineErrors: !!document.querySelector('#engines_msg .response-error'),
    captcha: !results && articles.length === 0 && !!document.querySelector(CAPTCHA),
    title: document.title,
    excerpt: (document.body?.innerText ?? '').replace(/\s+/g, ' ').slice(0, 160),
    items,
  });
})()
