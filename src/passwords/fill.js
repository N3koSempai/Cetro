// Body of an async function: `origin`, `username` and `password` are its arguments.
if (location.origin !== origin) return false;
const NAMES = ['text', 'email', 'tel'];
// Never into fields the person cannot see.
const usable = (i) => {
  if (i.disabled || i.readOnly || !i.getClientRects().length) return false;
  return i.checkVisibility ? i.checkVisibility({ opacityProperty: true, visibilityProperty: true }) : true;
};
const inputs = Array.from(document.querySelectorAll('input'));
const secret = inputs.find((i) => i.type === 'password' && i.autocomplete !== 'new-password' && usable(i));
const named = inputs.find((i) => i.autocomplete.includes('username') && usable(i));
const before = secret ? inputs.slice(0, inputs.indexOf(secret)).reverse() : inputs;
// Without a password field this is the first step of a two-step login.
const user = named || before.find((i) => NAMES.includes(i.type) && usable(i) &&
  (secret || i.type === 'email'));
const write = (field, value) => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, value);
  field.dispatchEvent(new Event('input', { bubbles: true }));
  field.dispatchEvent(new Event('change', { bubbles: true }));
};
if (user && username) write(user, username);
if (secret) write(secret, password);
return Boolean(secret || user);
