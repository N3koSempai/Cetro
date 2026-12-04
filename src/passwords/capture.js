// Tells the browser which login was just submitted. Runs in an isolated world: the page can
// neither see this code nor post to its handler.
(() => {
  const handler = window.webkit.messageHandlers.cetroLogin;
  const NAMES = ['text', 'email', 'tel'];
  let last = '';

  function read(scope) {
    const inputs = Array.from(scope.querySelectorAll('input'));
    const filled = inputs.filter(
      (i) => i.type === 'password' && i.value && i.autocomplete !== 'one-time-code');
    if (!filled.length) return;
    // On "change password" forms the new one is what has to be remembered.
    const password = filled.find((i) => i.autocomplete === 'new-password') || filled[filled.length - 1];
    const before = inputs.slice(0, inputs.indexOf(filled[0]));
    const user = inputs.find((i) => i.autocomplete.includes('username') && i.value) ||
      before.reverse().find((i) => NAMES.includes(i.type) && i.value);
    const login = JSON.stringify({
      origin: location.origin,
      username: user ? user.value : '',
      password: password.value,
    });
    if (login === last) return;
    last = login;
    handler.postMessage(login);
  }

  // Only what the person does counts: scripts cannot make the browser offer to save.
  document.addEventListener('submit', (e) => {
    if (e.isTrusted) read(e.target);
  }, true);
  document.addEventListener('keydown', (e) => {
    const field = e.composedPath()[0];
    if (e.isTrusted && e.key === 'Enter' && field && field.type === 'password') {
      read(field.form || document);
    }
  }, true);
  // Pages that log in without a form.
  document.addEventListener('click', (e) => {
    const button = e.target.closest && e.target.closest('button, input[type=submit], [role=button]');
    if (e.isTrusted && button && !button.closest('form')) read(document);
  }, true);
})();
