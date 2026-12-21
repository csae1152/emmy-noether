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
  const get = url => fetch(url).then(r => { if (!r.ok) throw new Error(r.statusText); return r.json(); });
  const mount = el => { const c = echarts.init(el, null, { renderer: 'canvas' }); window.addEventListener('resize', () => c.resize()); return c; };

  // ---- fleet heatmap -------------------------------------------------------
  const hm = document.getElementById('heatmap');
  if (hm) {
    const { backend, param } = hm.dataset;
    hm.style.height = '520px';
    get(`/api/heatmap?backend=${encodeURIComponent(backend)}&param=${encodeURIComponent(param)}`).then(d => {
      const rows = d.qubits.length;
      const rowPx = rows <= 40 ? 14 : rows <= 120 ? 6 : 4;
      hm.style.height = Math.max(260, 90 + rows * rowPx) + 'px';
      const chart = mount(hm);
      chart.setOption({
        ...base,
        grid: { left: 52, right: 24, top: 10, bottom: 78 },
        tooltip: {
          formatter: p => `${d.dates[p.value[0]]} · Q${d.qubits[p.value[1]]}<br>${p.value[2] > 0 ? 'worse' : 'better'} than usual by <b>${Math.abs(p.value[2]).toFixed(1)} sd</b>`,
        },
        xAxis: { type: 'category', data: d.dates, ...axis, splitLine: { show: false }, axisLabel: { color: INK2, interval: Math.max(0, Math.floor(d.dates.length / 8) - 1) } },
        yAxis: { type: 'category', data: d.qubits.map(q => 'Q' + q), inverse: true, ...axis, splitLine: { show: false },
                 axisLabel: { color: INK2, interval: rows > 40 ? Math.ceil(rows / 25) - 1 : 0, fontSize: 11 } },
        visualMap: { type: 'continuous', min: -4, max: 4, calculable: false, orient: 'horizontal', left: 'center', bottom: 6,
                     itemWidth: 12, itemHeight: 240, text: ['worse', 'better'], textStyle: { color: INK2 },
                     inRange: { color: DIVERGING } },
        series: [{ type: 'heatmap', data: d.cells, progressive: 20000, emphasis: { itemStyle: { borderColor: INK, borderWidth: 1 } } }],
      });
      chart.on('click', p => { location.href = `/qubit/${encodeURIComponent(backend)}/${d.qubits[p.value[1]]}`; });
    });
  }

  // ---- level-shift timeline ------------------------------------------------
  const ev = document.getElementById('events');
  if (ev) {
    const { backend } = ev.dataset;
    get(`/api/events?backend=${encodeURIComponent(backend)}`).then(rows => {
      const chart = mount(ev);
      const pt = e => ({ value: [e.date, e.qubit, e.size_sd, e.param, e.n_sync], symbolRotate: e.size_sd > 0 ? 0 : 180 });
      const mk = (name, color, data) => ({
        name, type: 'scatter', symbol: 'triangle', symbolSize: v => 7 + Math.min(9, Math.abs(v[2]) * 1.5),
        itemStyle: { color, borderColor: '#ffffff', borderWidth: 1 }, data,
      });
      chart.setOption({
        ...base,
        legend: { top: 0, left: 0, textStyle: { color: INK }, itemWidth: 12 },
        grid: { left: 52, right: 24, top: 36, bottom: 36 },
        tooltip: { formatter: p => `${p.value[0]} · Q${p.value[1]} · ${p.value[3]}<br>${p.seriesName}, ${p.value[2] > 0 ? 'worse' : 'better'} by <b>${Math.abs(p.value[2]).toFixed(1)} sd</b><br>${p.value[4]} qubits within ±3 days` },
        xAxis: { type: 'time', ...axis },
        yAxis: { type: 'value', inverse: true, min: 'dataMin', max: 'dataMax', minInterval: 1, ...axis, axisLabel: { color: INK2, formatter: v => 'Q' + v } },
        series: [mk('Device-wide', SYNC, rows.filter(e => e.synchronous).map(pt)), mk('Local', LOCAL, rows.filter(e => !e.synchronous).map(pt))],
      });
      chart.on('click', p => { location.href = `/qubit/${encodeURIComponent(backend)}/${p.value[1]}`; });
    });
  }

  // ---- qubit detail --------------------------------------------------------
  const cards = document.querySelector('.cards');
  if (cards) {
    const { backend, qubit } = cards.dataset;
    get(`/api/qubit/${encodeURIComponent(backend)}/${qubit}`).then(list => {
      for (const s of list) {
        const el = document.getElementById('series-' + s.param);
        if (!el) continue;
        const us = s.param === 't1' || s.param === 't2';
        const scale = us ? 1e6 : 1;
        const unit = us ? 'µs' : '';
        const chart = mount(el);
        chart.setOption({
          ...base,
          legend: { top: 0, right: 0, textStyle: { color: INK }, itemWidth: 14, data: ['daily value', 'segment mean'] },
          grid: { left: 64, right: 24, top: 30, bottom: 30 },
          tooltip: { trigger: 'axis', valueFormatter: v => (v == null ? '–' : (us ? v.toFixed(1) + ' µs' : v.toExponential(2))) },
          xAxis: { type: 'time', ...axis },
          yAxis: { type: us ? 'value' : 'log', scale: true, name: unit, nameTextStyle: { color: INK2 }, ...axis,
                   axisLabel: { color: INK2, formatter: v => (us ? v : v.toExponential(0)) } },
          series: [
            { name: 'daily value', type: 'line', showSymbol: false, lineStyle: { width: 1.25, color: LOCAL }, itemStyle: { color: LOCAL },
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
})();
