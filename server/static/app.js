// Charts for the Emmy Noether web app. Data come from the JSON endpoints in web.rs.
(() => {
  const FONT = 'system-ui, -apple-system, Segoe UI, Roboto, sans-serif';
  // diverging: blue = better than usual, middle = usual, red = worse
  const LIGHT = { INK: '#191919', INK2: '#666666', RULE: '#e6e6e3', SURFACE: '#ffffff', POINTER: '#b5b5b0', SYNC: '#f47230', LOCAL: '#257de0',
                  DIVERGING: ['#1757ac', '#6aabf1', '#efefef', '#f29a9a', '#b8292a'] };
  const DARK = { INK: '#e9eef6', INK2: '#94a3b8', RULE: '#243752', SURFACE: '#15243b', POINTER: '#4a6286', SYNC: '#f7874f', LOCAL: '#6fb0ff',
                 DIVERGING: ['#7db8ff', '#3a72b8', '#22344f', '#b04a50', '#ff8a8b'] };
  // names from an imported file end up in tooltips, which are HTML
  const esc = t => String(t).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
  // `local.js` replaces fetchJson and go to serve pages analysed in the browser
  const EN = window.EN = {
    fetchJson: url => fetch(url).then(r => { if (!r.ok) throw new Error(r.statusText); return r.json(); }),
    go: url => { location.href = url; },
    render,
    idle: b => { b.textContent = b.dataset.label; b.classList.remove('busy'); },
  };
  const get = url => EN.fetchJson(url);
  let charts = [];
  window.addEventListener('resize', () => charts.forEach(c => c.resize()));
  document.addEventListener('change', e => {
    if (e.target.matches('select[data-nav]')) EN.go(e.target.value);
    // another structure changes which quantities there are
    if (e.target.matches('select[data-refresh]')) e.target.form.requestSubmit(e.target.form.querySelector('[value="refresh"]'));
  });
  document.addEventListener('click', e => { if (e.target.closest?.('[data-print]')) window.print(); });
  // navigation and theme; on the document because local.js replaces the page content
  const narrow = window.matchMedia('(max-width: 800px)');
  const navState = () => {
    const shell = document.getElementById('shell');
    if (!shell) return;
    const open = narrow.matches ? shell.classList.contains('nav-open') : !shell.classList.contains('nav-hidden');
    shell.querySelector('[data-toggle-nav]').setAttribute('aria-expanded', open);
  };
  narrow.addEventListener('change', () => { document.getElementById('shell')?.classList.remove('nav-open', 'nav-hidden'); navState(); });
  document.addEventListener('click', e => {
    const shell = document.getElementById('shell');
    if (!shell) return;
    if (e.target.closest?.('[data-toggle-nav]')) shell.classList.toggle(narrow.matches ? 'nav-open' : 'nav-hidden');
    else if (!e.target.closest?.('.sidebar')) shell.classList.remove('nav-open');
    navState();
    charts.forEach(c => c.resize());
    if (e.target.closest?.('[data-toggle-theme]')) {
      const theme = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
      document.documentElement.dataset.theme = theme;
      try { localStorage.setItem('en-theme', theme); } catch { /* not remembered */ }
      render();
    }
  });
  document.addEventListener('submit', e => {
    const b = e.submitter;
    if (!b?.dataset.busy) return;
    b.dataset.label = b.textContent;
    b.textContent = b.dataset.busy;
    b.classList.add('busy');
  });
  // back button: the browser may show the page as it was left
  window.addEventListener('pageshow', e => { if (e.persisted) document.querySelectorAll('.busy').forEach(EN.idle); });
  const mount = el => { const c = echarts.init(el, null, { renderer: 'canvas' }); charts.push(c); return c; };

  // draws the charts of the page currently in the document
  function render() {
    charts.forEach(c => c.dispose());
    charts = [];
    const { INK, INK2, RULE, SURFACE, POINTER, SYNC, LOCAL, DIVERGING } = document.documentElement.dataset.theme === 'dark' ? DARK : LIGHT;
    const base = { textStyle: { fontFamily: FONT, color: INK2 }, animation: false };
    const tip = { backgroundColor: SURFACE, borderColor: RULE, textStyle: { color: INK } };
    const axis = { axisLine: { lineStyle: { color: RULE } }, axisTick: { show: false }, axisLabel: { color: INK2 }, splitLine: { lineStyle: { color: RULE } } };

    // ---- fleet heatmap -------------------------------------------------------
    const hm = document.getElementById('heatmap');
    if (hm) {
      hm.style.height = '520px';
      get(hm.dataset.src).then(d => {
        const rows = d.qubits.length;
        const rowPx = rows <= 40 ? 14 : rows <= 120 ? 6 : 4;
        hm.style.height = Math.max(260, 90 + rows * rowPx) + 'px';
        const chart = mount(hm);
        chart.setOption({
          ...base,
          grid: { left: 52, right: 24, top: 10, bottom: 78 },
          tooltip: {
            ...tip,
            formatter: p => `${d.dates[p.value[0]].replace('T', ' ')} · Q${d.qubits[p.value[1]]}<br>${p.value[2] > 0 ? d.ends[0] : d.ends[1]} than usual by <b>${Math.abs(p.value[2]).toFixed(1)} sd</b>`,
          },
          xAxis: { type: 'category', data: d.dates, ...axis, splitLine: { show: false }, axisLabel: { color: INK2, interval: Math.max(0, Math.floor(d.dates.length / 8) - 1), formatter: v => v.replace('T', ' ') } },
          yAxis: { type: 'category', data: d.qubits.map(q => 'Q' + q), inverse: true, ...axis, splitLine: { show: false },
                   axisLabel: { color: INK2, interval: rows > 40 ? Math.ceil(rows / 25) - 1 : 0, fontSize: 11 } },
          visualMap: { type: 'continuous', min: -4, max: 4, calculable: false, orient: 'horizontal', left: 'center', bottom: 6,
                       itemWidth: 12, itemHeight: 240, text: d.ends, textStyle: { color: INK2 },
                       inRange: { color: DIVERGING } },
          series: [{ type: 'heatmap', data: d.cells, progressive: 20000, emphasis: { itemStyle: { borderColor: INK, borderWidth: 1 } } }],
        });
        chart.on('click', p => { EN.go(hm.dataset.qubit.replace('{q}', d.qubits[p.value[1]])); });
      });
    }

    // ---- level-shift timeline ------------------------------------------------
    const ev = document.getElementById('events');
    if (ev) {
      get(ev.dataset.src).then(d => {
        const lanes = d.channels.slice(0, 12);
        const log = d.notes.length > 0;
        // one panel per channel below the shifts, all with the same time axis
        const TOP = 36, MAIN = lanes.length || log ? 340 : 448, GAP = 30, LANE = 62, LOG = 22;
        const grids = [{ left: 64, right: 24, top: TOP, height: MAIN }];
        let y = TOP + MAIN + GAP + 12;
        if (log) { grids.push({ left: 64, right: 24, top: y, height: LOG }); y += LOG + GAP; }
        for (const _ of lanes) { grids.push({ left: 64, right: 24, top: y, height: LANE, tooltip: { trigger: 'axis' } }); y += LANE + GAP; }
        ev.style.height = y + 10 + 'px';
        const chart = mount(ev);
        const pt = e => ({ value: [e.time, e.qubit, e.size_sd, e.param, e.n_sync, e.neutral, e.date], symbolRotate: e.size_sd > 0 ? 0 : 180 });
        const mk = (name, color, data) => ({
          name, type: 'scatter', symbol: 'triangle', symbolSize: v => 7 + Math.min(9, Math.abs(v[2]) * 1.5),
          itemStyle: { color, borderColor: SURFACE, borderWidth: 1 }, data, z: 3,
          tooltip: { formatter: p => `${p.value[6].replace('T', ' ')} · Q${p.value[1]} · ${esc(p.value[3])}<br>${p.seriesName}, ${p.value[5] ? (p.value[2] > 0 ? 'higher' : 'lower') : (p.value[2] > 0 ? 'worse' : 'better')} by <b>${Math.abs(p.value[2]).toFixed(1)} sd</b><br>${p.value[4]} qubits shifted at about the same time` },
        });
        // device-wide events run through all panels
        const marks = { symbol: 'none', silent: true, animation: false, label: { show: false },
                        lineStyle: { color: SYNC, type: 'dashed', width: 1.25, opacity: 0.8 }, data: d.incidents.map(t => ({ xAxis: t })) };
        const title = (i, text) => ({ text, left: 64, top: grids[i].top - 19, textStyle: { fontSize: 11.5, fontWeight: 600, color: INK } });
        const first = log ? 2 : 1;
        const num = v => { const a = Math.abs(v); return a !== 0 && (a < 1e-2 || a >= 1e5) ? v.toExponential(2) : +v.toPrecision(4) + ''; };
        // the chart library cannot scale axes of values like 1e-11
        const factor = lanes.map(c => { const m = Math.max(...c.values.map(v => Math.abs(v ?? 0))); return m > 0 && m < 1e-4 ? 10 ** -Math.floor(Math.log10(m)) : 1; });
        const logScale = c => { const v = c.values.filter(x => x != null); const lo = Math.min(...v); return lo > 0 && Math.max(...v) / lo > 30; };
        chart.setOption({
          ...base,
          legend: { top: 0, left: 0, textStyle: { color: INK }, itemWidth: 12, data: ['Device-wide', 'Local'] },
          title: [...(log ? [title(1, 'Log')] : []), ...lanes.map((c, i) => title(first + i, c.unit ? `${c.name} (${c.unit})` : c.name))],
          grid: grids,
          axisPointer: { link: [{ xAxisIndex: 'all' }], lineStyle: { color: POINTER } },
          tooltip: { ...tip, confine: true },
          xAxis: grids.map((_, i) => ({ type: 'time', gridIndex: i, min: d.period[0], max: d.period[1], ...axis,
            axisLabel: { ...axis.axisLabel, show: i === 0 || i === grids.length - 1 }, splitLine: { show: i === 0, lineStyle: { color: RULE } } })),
          yAxis: grids.map((_, i) => i === 0
            ? { type: 'value', inverse: true, min: 'dataMin', max: 'dataMax', minInterval: 1, ...axis, axisLabel: { color: INK2, formatter: v => 'Q' + v } }
            : log && i === 1 ? { type: 'value', gridIndex: 1, min: 0, max: 1, show: false }
            : { type: logScale(lanes[i - first]) ? 'log' : 'value', gridIndex: i, scale: true, splitNumber: 2, ...axis, axisLabel: { color: INK2, fontSize: 10.5, formatter: v => num(v / factor[i - first]) } }),
          series: [
            { ...mk('Device-wide', SYNC, d.shifts.filter(e => e.synchronous).map(pt)), markLine: marks },
            mk('Local', LOCAL, d.shifts.filter(e => !e.synchronous).map(pt)),
            ...(log ? [{ name: 'Log', type: 'scatter', xAxisIndex: 1, yAxisIndex: 1, symbol: 'diamond', symbolSize: 12, cursor: 'default',
              itemStyle: { color: INK, borderColor: SURFACE, borderWidth: 1 }, data: d.notes.map(n => [n[0], 0.5, n[1]]), markLine: marks, z: 3,
              tooltip: { formatter: p => `${p.value[0].slice(0, 16).replace('T', ' ')}<br><b>${esc(p.value[2])}</b>` } }] : []),
            ...lanes.map((c, i) => ({
              name: esc(c.name), type: 'line', xAxisIndex: first + i, yAxisIndex: first + i, showSymbol: false, cursor: 'default',
              lineStyle: { width: 1.25, color: LOCAL }, itemStyle: { color: LOCAL }, markLine: marks,
              data: c.values.map((v, k) => [c.start + k * c.step, v == null ? null : v * factor[i]]),
              tooltip: { valueFormatter: v => v == null ? '–' : num(v / factor[i]) + (c.unit ? ' ' + c.unit : '') },
            })),
          ],
        });
        chart.on('click', p => { if (p.seriesIndex < 2) EN.go(ev.dataset.qubit.replace('{q}', p.value[1])); });
      });
    }

    // ---- qubit detail --------------------------------------------------------
    const cards = document.querySelector('.cards');
    if (cards) {
      get(cards.dataset.src).then(list => {
        for (const s of list) {
          const el = document.getElementById('series-' + s.param);
          if (!el) continue;
          const scale = s.scale || 1;
          const unit = s.unit || '';
          const fmt = v => {
            if (v == null) return '–';
            const a = Math.abs(v);
            const num = a !== 0 && (a < 1e-2 || a >= 1e5) ? v.toExponential(2) : a >= 100 ? v.toFixed(1) : v.toFixed(4);
            return unit ? `${num} ${unit}` : num;
          };
          const chart = mount(el);
          chart.setOption({
            ...base,
            legend: { top: 0, right: 0, textStyle: { color: INK }, itemWidth: 14, data: ['calibration value', 'segment mean'] },
            grid: { left: 64, right: 24, top: 30, bottom: 30 },
            tooltip: { ...tip, trigger: 'axis', valueFormatter: fmt },
            xAxis: { type: 'time', ...axis },
            yAxis: { type: s.log_axis ? 'log' : 'value', scale: true,
                     max: s.unit_interval ? (v => Math.min(1 / scale, v.max + (v.max - v.min) * 0.05)) : null, name: unit, nameTextStyle: { color: INK2 }, ...axis,
                     axisLabel: { color: INK2, showMaxLabel: !s.unit_interval, formatter: v => (s.log_axis ? v.toExponential(0) : +v.toPrecision(6)) } },
            series: [
              { name: 'calibration value', type: 'line', showSymbol: false, lineStyle: { width: 1.25, color: LOCAL }, itemStyle: { color: LOCAL },
                data: s.dates.map((d, i) => [d, s.values[i] * scale]),
                markLine: { symbol: 'none', silent: true, label: { formatter: 'shift', color: INK2, fontSize: 11 },
                            lineStyle: { color: SYNC, type: 'dashed', width: 1.25 }, data: s.break_dates.map(d => ({ xAxis: d })) } },
              { name: 'segment mean', type: 'line', step: 'end', showSymbol: false, lineStyle: { width: 2, color: INK }, itemStyle: { color: INK },
                data: s.dates.map((d, i) => [d, s.seg_means[i] * scale]) },
            ],
          });
        }
      });
    }
  }
  render();
  navState();
})();
