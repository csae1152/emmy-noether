// Upload page of the static site. The analysis runs in this page (WebAssembly
// build of the server code, see wasm/); no data are sent anywhere. The pages of
// the imported data are rendered here as well and shown under import.html#name.
import init, { Site } from './emmy_noether_wasm.js';

const MAX_MB = 100;
const gate = document.querySelector('meta[name="en-gate"]')?.content;
const hasSample = !!document.getElementById('import-sample');
const ready = init().then(() => new Site(gate, hasSample));
ready.catch(() => {}); // reported on submit
let site = null;
let importPage = document.documentElement.outerHTML;

function show(html) {
  const doc = new DOMParser().parseFromString(html, 'text/html');
  document.title = doc.title;
  document.body.innerHTML = doc.body.innerHTML;
  window.scrollTo(0, 0);
  EN.render();
}
function route() {
  const name = decodeURIComponent(location.hash.slice(1));
  if (name && site?.has(name)) show(site.file(name));
  else show(importPage);
}
function open(name) {
  if (location.hash === '#' + name) route();
  else location.hash = name;
}
function fail(text) {
  const box = document.getElementById('import-error');
  box.textContent = text;
  box.hidden = false;
}

const fetchJson = EN.fetchJson;
EN.fetchJson = url => (site?.has(url) ? Promise.resolve(JSON.parse(site.file(url))) : fetchJson(url));
EN.go = url => (site?.has(url) ? open(url) : (location.href = url));

// links to pages of the imported data exist only in here, also for ctrl/middle click
for (const type of ['click', 'auxclick']) {
  document.addEventListener(type, e => {
    if (e.button > 1) return;
    const href = e.target.closest?.('a[href]')?.getAttribute('href');
    if (href && site?.has(href)) { e.preventDefault(); open(href); }
    else if (href === 'import.html') { e.preventDefault(); open(''); }
  });
}
window.addEventListener('hashchange', route);
if (location.hash) history.replaceState(null, '', location.pathname); // reloaded: the data are gone

async function run(button, load) {
  const label = button.textContent;
  button.textContent = 'Analysing…';
  button.classList.add('busy');
  try {
    const { name, bytes, profile } = await load();
    const s = await ready;
    await new Promise(r => setTimeout(r, 30)); // let the button repaint
    importPage = s.importCsv(bytes, name, profile);
    site = s;
    route();
  } catch (e) {
    fail(e instanceof WebAssembly.RuntimeError
      ? 'The analysis stopped unexpectedly. Reload the page; for very large files use the downloadable program.'
      : `Import failed: ${e.message || e}`);
    button.textContent = label;
    button.classList.remove('busy');
  }
}
document.addEventListener('submit', e => {
  if (e.target.id !== 'import-form') return;
  e.preventDefault();
  const file = e.target.elements.file.files[0];
  const profile = e.target.elements.profile.value;
  if (!file) return fail('Choose a CSV file.');
  if (file.size > MAX_MB * 1024 * 1024) return fail(`The file is larger than ${MAX_MB} MB. Use the downloadable program instead.`);
  run(document.getElementById('import-submit'), async () => ({ name: file.name, bytes: new Uint8Array(await file.arrayBuffer()), profile }));
});
document.addEventListener('click', e => {
  if (e.target.id !== 'import-sample') return;
  run(e.target, async () => {
    const r = await fetch('static/sample.csv');
    if (!r.ok) throw new Error('the sample file could not be loaded');
    return { name: 'sample.csv', bytes: new Uint8Array(await r.arrayBuffer()), profile: 'auto' };
  });
});
