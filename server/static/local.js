// Upload page of the static site. The analysis runs in this page (WebAssembly
// build of the server code, see wasm/); no data are sent anywhere. The pages of
// the imported data are rendered here as well and shown under import.html#name.
import init, { Site } from './emmy_noether_wasm.js';

const MAX_MB = 100;
const gate = document.querySelector('meta[name="en-gate"]')?.content;
const hasSample = !!document.getElementById('import-sample');
const hasStart = !!document.querySelector('.to-start');
const ready = init().then(() => new Site(gate, hasSample, hasStart));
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
  if (location.hash.slice(1) === name) route();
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
    const link = e.target.closest?.('a[href]');
    const href = link?.getAttribute('href');
    if (link?.hasAttribute('download') && site?.has(href)) {
      e.preventDefault();
      const a = document.createElement('a');
      a.href = URL.createObjectURL(new Blob([site.file(href)], { type: href.endsWith('.csv') ? 'text/csv' : 'application/json' }));
      a.download = link.getAttribute('download');
      a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 10000);
      return;
    }
    if (href && site?.has(href)) { e.preventDefault(); open(href); }
    else if (href === 'import.html' && site) { e.preventDefault(); importPage = site.uploadPage(); open(''); }
  });
}
window.addEventListener('hashchange', route);
if (location.hash) history.replaceState(null, '', location.pathname); // reloaded: the data are gone

// `step` gets the analysis and returns the next page
async function run(button, step) {
  try {
    const s = await ready;
    await new Promise(r => setTimeout(r, 30)); // let the button repaint
    importPage = await step(s);
    site = s;
    open('');
  } catch (e) {
    fail(e instanceof WebAssembly.RuntimeError
      ? 'The analysis stopped unexpectedly. Reload the page; for very large files use the downloadable program.'
      : `Import failed: ${e.message || e}`);
    if (button?.dataset.label) EN.idle(button);
  }
}
document.addEventListener('submit', e => {
  const form = e.target;
  if (form.matches('[data-assign]')) {
    e.preventDefault();
    const fields = new URLSearchParams(new FormData(form, e.submitter)).toString();
    run(e.submitter, s => s.assign(fields));
  } else if (form.id === 'receipt-form' && site) {
    e.preventDefault();
    open(site.receipt(new URLSearchParams(new FormData(form)).toString()));
  } else if (form.id === 'import-form') {
    e.preventDefault();
    const file = form.elements.file.files[0];
    const profile = form.elements.profile.value;
    if (file && file.size > MAX_MB * 1024 * 1024) {
      EN.idle(e.submitter);
      return fail(`The file is larger than ${MAX_MB} MB. Use the downloadable program instead.`);
    }
    run(e.submitter, async s => s.importFile(new Uint8Array(await file.arrayBuffer()), file.name, profile));
  }
});
document.addEventListener('click', e => {
  if (e.target.id !== 'import-sample') return;
  run(null, async s => {
    const r = await fetch('static/sample.csv');
    if (!r.ok) throw new Error('the sample file could not be loaded');
    return s.importFile(new Uint8Array(await r.arrayBuffer()), 'sample.csv', 'auto');
  });
});
