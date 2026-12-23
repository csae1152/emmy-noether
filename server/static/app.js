// Charts for the Emmy Noether web app. Data come from the JSON endpoints in web.rs.
(() => {
  const INK = '#191919', INK2 = '#666666', RULE = '#e6e6e3';
  const SYNC = '#f47230', LOCAL = '#257de0', SEG = '#191919';
  // diverging: blue = better than usual, grey = usual, red = worse
  const DIVERGING = ['#1757ac', '#6aabf1', '#efefef', '#f29a9a', '#b8292a'];
  const base = {
    textStyle: { fontFamily: 'system-ui, -apple-system, Segoe UI, Roboto, sans-serif', color: INK2 },
    animation: false,
  };
  const axis = { axisLine: { lineStyle: { color: RULE } }, axisTick: { show: false }, axisLabel: { color: INK2 }, splitLine: { lineStyle: { color: RULE } } };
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
      get(ev.dataset.src).then(rows => {
        const chart = mount(ev);
        const pt = e => ({ value: [e.time, e.qubit, e.size_sd, e.param, e.n_sync, e.neutral, e.date], symbolRotate: e.size_sd > 0 ? 0 : 180 });
        const mk = (name, color, data) => ({
          name, type: 'scatter', symbol: 'triangle', symbolSize: v => 7 + Math.min(9, Math.abs(v[2]) * 1.5),
          itemStyle: { color, borderColor: '#ffffff', borderWidth: 1 }, data,
        });
        chart.setOption({
          ...base,
          legend: { top: 0, left: 0, textStyle: { color: INK }, itemWidth: 12 },
          grid: { left: 52, right: 24, top: 36, bottom: 36 },
          tooltip: { formatter: p => `${p.value[6].replace('T', ' ')} · Q${p.value[1]} · ${esc(p.value[3])}<br>${p.seriesName}, ${p.value[5] ? (p.value[2] > 0 ? 'higher' : 'lower') : (p.value[2] > 0 ? 'worse' : 'better')} by <b>${Math.abs(p.value[2]).toFixed(1)} sd</b><br>${p.value[4]} qubits shifted at about the same time` },
          xAxis: { type: 'time', ...axis },
          yAxis: { type: 'value', inverse: true, min: 'dataMin', max: 'dataMax', minInterval: 1, ...axis, axisLabel: { color: INK2, formatter: v => 'Q' + v } },
          series: [mk('Device-wide', SYNC, rows.filter(e => e.synchronous).map(pt)), mk('Local', LOCAL, rows.filter(e => !e.synchronous).map(pt))],
        });
        chart.on('click', p => { EN.go(ev.dataset.qubit.replace('{q}', p.value[1])); });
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
            tooltip: { trigger: 'axis', valueFormatter: fmt },
            xAxis: { type: 'time', ...axis },
            yAxis: { type: s.log_axis ? 'log' : 'value', scale: true,
                     max: s.unit_interval ? (v => Math.min(1 / scale, v.max + (v.max - v.min) * 0.05)) : null, name: unit, nameTextStyle: { color: INK2 }, ...axis,
                     axisLabel: { color: INK2, showMaxLabel: !s.unit_interval, formatter: v => (s.log_axis ? v.toExponential(0) : +v.toPrecision(6)) } },
            series: [
              { name: 'calibration value', type: 'line', showSymbol: false, lineStyle: { width: 1.25, color: LOCAL }, itemStyle: { color: LOCAL },
                data: s.dates.map((d, i) => [d, s.values[i] * scale]),
                markLine: { symbol: 'none', silent: true, label: { formatter: 'shift', color: INK2, fontSize: 11 },
                            lineStyle: { color: SYNC, type: 'dashed', width: 1.25 }, data: s.break_dates.map(d => ({ xAxis: d })) } },
              { name: 'segment mean', type: 'line', step: 'end', showSymbol: false, lineStyle: { width: 2, color: SEG }, itemStyle: { color: SEG },
                data: s.dates.map((d, i) => [d, s.seg_means[i] * scale]) },
            ],
          });
        }
      });
    }
  }
  render();
})();
