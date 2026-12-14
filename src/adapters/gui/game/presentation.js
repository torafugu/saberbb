// Installed once in the desktop WebView and the local GUI test page.
(() => {
  let audio;
  document.addEventListener("click", e => {
    if (!e.target.closest("#live-play, #live-step")) return;
    try {
      audio ??= new AudioContext();
      audio.resume().catch(() => {});
    } catch { /* The game remains playable without an audio device. */ }
  }, true);

  function sound(cue, rbi, delay) {
    if (!audio || audio.state !== "running") return;
    const now = audio.currentTime;
    function envelope(source, start, duration, attack, volume) {
      const gain = audio.createGain();
      gain.gain.setValueAtTime(0, start);
      gain.gain.linearRampToValueAtTime(volume, start + attack);
      gain.gain.exponentialRampToValueAtTime(0.0001, start + duration);
      source.connect(gain).connect(audio.destination);
    }
    function tone(hz, time, length, volume, shape = "sine") {
      const osc = audio.createOscillator();
      osc.type = shape;
      osc.frequency.value = hz;
      envelope(osc, time, length, 0.005, volume);
      osc.start(time);
      osc.stop(time + length);
    }
    if (cue === "take") tone(740, now, 0.15, 0.12);
    if (cue === "swing" || cue === "contact") {
      const swing = cue === "swing";
      const duration = swing ? 0.34 : 0.085;
      const buffer = audio.createBuffer(1, Math.ceil(audio.sampleRate * duration), audio.sampleRate);
      const noise = buffer.getChannelData(0);
      for (let i = 0; i < noise.length; i++) noise[i] = 2 * Math.random() - 1;
      const source = audio.createBufferSource();
      source.buffer = buffer;
      const filter = audio.createBiquadFilter();
      filter.type = "bandpass";
      filter.frequency.setValueAtTime(swing ? 450 : 4100, now);
      if (swing) filter.frequency.exponentialRampToValueAtTime(2300, now + 0.12);
      filter.frequency.exponentialRampToValueAtTime(430, now + duration);
      source.connect(filter);
      envelope(filter, now, duration, swing ? 0.11 : 0.002, swing ? 0.55 : 0.85);
      source.start(now);
      if (!swing) {
        tone(370, now, 0.14, 0.24, "triangle");
        tone(1230, now, 0.095, 0.18);
        tone(2060, now, 0.075, 0.11);
      }
    }
    if (rbi) {
      [523, 659, 784, 1047].forEach((hz, i) => {
        const time = now + delay + i * 0.105;
        tone(hz, time, i === 3 ? 0.45 : 0.2, 0.14, "triangle");
        tone(hz / 2, time, 0.26, 0.08);
      });
    }
  }

  function animate(track, samples, duration, result) {
    const svg = track.ownerSVGElement;
    const { x, y, scale } = track.dataset;
    const layer = document.createElementNS(svg.namespaceURI, "g");
    layer.setAttribute("class", "live-flight");
    svg.append(layer);
    function add(tag, attrs) {
      const node = document.createElementNS(svg.namespaceURI, tag);
      for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, value);
      layer.append(node);
      return node;
    }
    const trail = [false, true].map(ground => add("path", {
      fill: "none", stroke: "#ffb661", "stroke-width": 5,
      "stroke-dasharray": ground ? "12 8" : "none", "stroke-linecap": "round"
    }));
    const shadow = add("ellipse", {rx: 10, ry: 5, fill: "#092e27", opacity: 0.65});
    const ball = add("circle", {r: 8, fill: "white", stroke: "#a7351e", "stroke-width": 3});
    const points = samples.map(([t, dx, dy, z, rolling]) => ({
      t, x: +x + dx * scale, y: +y - dy * scale, lift: z * scale * 0.65, rolling
    }));
    const start = performance.now();
    result.style.opacity = "0";
    track.style.visibility = "hidden";
    function draw(now) {
      if (!layer.isConnected) return;
      const progress = Math.max(0, Math.min(1, (now - start) / duration));
      const time = progress * points.at(-1).t;
      const d = ["", ""];
      for (let i = 1; i < points.length; i++) {
        const a = points[i-1], b = points[i];
        const f = Math.min(1, (time - a.t) / (b.t - a.t));
        const px = a.x + f * (b.x - a.x), py = a.y + f * (b.y - a.y);
        const lift = a.lift + f * (b.lift - a.lift);
        if (!d[a.rolling]) d[a.rolling] = `M${a.x} ${a.y-a.lift}`;
        d[a.rolling] += ` L${px} ${py-lift}`;
        if (time <= b.t || i === points.length-1) {
          shadow.setAttribute("cx", px);
          shadow.setAttribute("cy", py);
          ball.setAttribute("cx", px);
          ball.setAttribute("cy", py-lift);
          ball.setAttribute("r", 8 + Math.min(5, lift/25));
          break;
        }
      }
      trail.forEach((path, i) => path.setAttribute("d", d[i]));
      if (progress < 1) requestAnimationFrame(draw);
      else result.style.opacity = "1";
    }
    draw(start);
  }

  let last;
  function update() {
    const root = document.getElementById("live-count");
    if (!root) { last = undefined; return; }
    const result = root.querySelector("[data-play][data-cue]");
    if (!result || !result.dataset.cue || result.dataset.play === last) return;
    last = result.dataset.play;
    const points = JSON.parse(result.dataset.motion || "[]");
    const track = root.querySelector("#batted-ball-path");
    const moving = track && points.length > 1 && !matchMedia("(prefers-reduced-motion: reduce)").matches;
    const ms = moving ? Math.min(1770, Math.max(520, points.at(-1)[0] * 440)) : 0;
    if (moving) animate(track, points, ms, result);
    else result.style.opacity = "1";
    sound(result.dataset.cue, result.dataset.rbi === "yes", (ms || 170) / 1000);
  }
  new MutationObserver(update).observe(document.documentElement, {
    subtree: true, childList: true, attributes: true, attributeFilter: ["data-play", "data-cue"]
  });
})();
