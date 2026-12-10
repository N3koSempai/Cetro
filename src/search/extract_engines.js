// Reads the results page of the engines other than SearXNG, with the same output as `extract.js`.
// Runs in an isolated world; its output is untrusted. These sites change their markup: when nothing
// matches, the AI search falls back to SearXNG.
(() => {
  const text = e => (e?.textContent ?? '').trim().replace(/\s+/g, ' ');
  const host = location.hostname;
  const item = (link, title, snippet) => ({ title: text(title), url: link?.href ?? '', snippet: text(snippet) });
  const READERS = {
    'duckduckgo.com': () => [...document.querySelectorAll('article[data-testid="result"]')].map(a => {
      const link = a.querySelector('a[data-testid="result-title-a"]');
      return item(link, link, a.querySelector('[data-result="snippet"]'));
    }),
    'ecosia.org': () => [...document.querySelectorAll('article[data-test-id="organic-result"]')].map(a => {
      const link = a.querySelector('.result__title a[data-test-id="result-link"]');
      return item(link, link, a.querySelector('[data-test-id="result-description"], .result__description, .result__columns'));
    }),
    // Its links are redirects of its own; they are resolved outside the page.
    'google.': () => [...document.querySelectorAll('#rso a h3.LC20lb')].map(title => {
      let box = title.closest('a');
      while (box.parentElement && box.parentElement.id !== 'rso'
             && box.parentElement.querySelectorAll('h3.LC20lb').length === 1) box = box.parentElement;
      return item(title.closest('a'), title, box.querySelector('.VwiC3b, [data-sncf]'));
    }),
  };
  const reader = Object.entries(READERS).find(([name]) => host.includes(name))?.[1];
  const items = (reader?.() ?? []).filter(i => i.url).slice(0, 30);
  // Checks that need a person, including a consent wall.
  const CHECK = [
    '.g-recaptcha', 'iframe[src*="recaptcha"]',
    '.h-captcha', 'iframe[src*="hcaptcha.com"]',
    '.cf-turnstile', 'iframe[src*="challenges.cloudflare.com"]',
    'script[src*="challenges.cloudflare.com"]', '#challenge-form',
    '.anomaly-modal__modal', 'form[action*="anomaly"]', 'form[action*="captcha" i]',
  ].join(',');
  const blocked = host.startsWith('consent.') || location.pathname.startsWith('/sorry')
    || !!document.querySelector(CHECK);
  return JSON.stringify({
    count: items.length,
    done: items.length > 0,
    engineErrors: false,
    captcha: items.length === 0 && blocked,
    title: document.title,
    excerpt: (document.body?.innerText ?? '').replace(/\s+/g, ' ').slice(0, 160),
    items,
  });
})()
