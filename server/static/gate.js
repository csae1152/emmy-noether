// Sign-in gate for the STATIC export (GitHub Pages and similar hosts).
// There is no server, so the check runs in the browser: the page carries the
// SHA-256 of "user:password" and the sign-in page compares the input with it.
// This keeps casual visitors out; it is not access control – every file of a
// static site can still be downloaded directly. Use `emmy-noether serve` for
// real sign-in.
(function () {
  var KEY = 'en_gate', TTL = 8 * 24 * 3600 * 1000;
  var meta = document.querySelector('meta[name="en-gate"]');
  if (!meta) return;
  var token = meta.getAttribute('content');
  function load() { try { return JSON.parse(localStorage.getItem(KEY) || 'null'); } catch (e) { return null; } }
  function save(v) { try { v ? localStorage.setItem(KEY, JSON.stringify(v)) : localStorage.removeItem(KEY); } catch (e) {} }
  function signedIn() { var s = load(); return !!s && s.t === token && Date.now() - s.at < TTL; }
  function page() { return location.pathname.split('/').pop() || 'index.html'; }
  var params = new URLSearchParams(location.search);
  var onLogin = page() === 'login.html';

  if (!onLogin) {
    if (!signedIn()) {
      document.documentElement.style.visibility = 'hidden';
      location.replace('login.html?next=' + encodeURIComponent(page() + location.search + location.hash));
    }
    return;
  }

  if (params.has('signout')) save(null);
  function target() {
    var n = params.get('next') || '';
    return /^[\w.-]+\.html([?#][^/\\:]*)?$/.test(n) && n.indexOf('login.html') !== 0 ? n : 'index.html';
  }
  if (signedIn()) { location.replace(target()); return; }

  function hex(buf) { return Array.prototype.map.call(new Uint8Array(buf), function (b) { return ('0' + b.toString(16)).slice(-2); }).join(''); }
  document.addEventListener('DOMContentLoaded', function () {
    var f = document.getElementById('login-form'), err = document.getElementById('login-error');
    var btn = document.getElementById('login-submit');
    f.addEventListener('submit', function (e) {
      e.preventDefault();
      var user = f.username.value.trim(), pw = f.password.value;
      if (!user || !pw) return;
      if (!(window.crypto && crypto.subtle)) {
        err.textContent = 'This browser cannot check the password here (needs HTTPS).';
        err.hidden = false; btn.classList.remove('busy'); return;
      }
      crypto.subtle.digest('SHA-256', new TextEncoder().encode(user + ':' + pw)).then(function (d) {
        if (hex(d) === token) {
          save({ t: token, at: Date.now() });
          location.replace(target());
        } else {
          setTimeout(function () {
            err.textContent = 'Wrong user name or password.';
            err.hidden = false; btn.classList.remove('busy');
            f.password.value = ''; f.password.focus();
          }, 400);
        }
      });
    });
  });
})();
