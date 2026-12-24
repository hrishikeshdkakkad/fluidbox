// Plays the rendered frames. The fleet is a spring: `at` chases `to`.
const root = document.documentElement;
const calm = matchMedia("(prefers-reduced-motion: reduce)").matches;
const tall = matchMedia("(max-width: 900px) and (orientation: portrait)").matches;

// What the boxes in the pictures stand for. Blender says where each one is and
// how many of each harness are on screen; the names live here.
// Browsers keep pictures for a week. Raise this, and ?v= in the HTML and CSS,
// whenever they are rendered again, or old boxes show under new labels.
const PICTURES = 3;
const HARNESS = {
  claude: { name: "Claude Agent SDK", color: "#0f1dff", models: ["Claude Sonnet 5.6", "Claude Opus 5.6"] },
  codex: { name: "Codex", color: "#ffffff", models: ["GPT-5.6 Sol", "GPT-5.4"] },
  fx: { name: "fx", color: "#ff3b2f", models: ["Kimi K3.1 Pro", "Claude Haiku 4.5"] },
  pi: { name: "Pi", color: "#00b873", models: ["DeepSeek V4.1 Flash", "GLM 5.3 Flash"] },
  search: { name: "Perplexity", color: "#ff6fc8", models: ["Web search"] },
};
const ORDER = Object.keys(HARNESS);

/** Labels pinned to boxes, and the count of microVMs by harness. */
class Labels {
  constructor(film, name, tally, most, inTheWay = []) {
    Object.assign(this, { film, tally, most, inTheWay, up: new Set(), least: tall ? 22 : 40 });
    this.layer = document.createElement("div");
    this.layer.className = "tags";
    film.stage.append(this.layer);
    tally.querySelector("ul").innerHTML = ORDER.map((h) => `<li><i style="background:${HARNESS[h].color}"></i>${HARNESS[h].name} <b>0</b></li>`).join("");
    this.counts = [...tally.querySelectorAll("li b")];
    this.total = tally.querySelector("p b");
    this.words = tally.querySelector("p span");
    this.ready = fetch(`/labels/${name}.json?v=${PICTURES}`).then((r) => r.json()).then((data) => {
      const used = {};
      this.tags = {};
      for (const [key, h] of Object.entries(data.harness)) {
        const lead = key === data.lead, kind = HARNESS[h];
        const model = lead ? "Claude Opus 5.6" : kind.models[(used[h] = (used[h] ?? -1) + 1) % kind.models.length];
        const el = document.createElement("div");
        el.className = lead ? "tag lead" : "tag";
        el.innerHTML = `<i style="background:${kind.color}"></i><b>${kind.name}</b><span>${lead ? `Lead agent, ${model}` : model}</span>`;
        this.layer.append(el);
        const [i, j] = key.split(",").map(Number);
        this.tags[key] = { el, lead, far: !lead && data.lead === "0,0" && Math.hypot(i, j) > 13 };
      }
      this.data = data;
      this.measure();
      addEventListener("resize", () => { this.measure(); this.place(this.last); });
      this.place(this.last ?? film.shown);
    }).catch(() => {});             // the picture still works without its labels
  }
  measure() {
    const stage = this.film.stage.getBoundingClientRect(), { width: w, height: h } = this.film.canvas;
    const at = getComputedStyle(this.film.canvas).objectPosition.split(" ").map((v) => parseFloat(v) / 100);
    const k = Math.max(stage.width / w, stage.height / h);
    this.view = { k: w * k, kh: h * k, x: (stage.width - w * k) * at[0], y: (stage.height - h * k) * at[1], w: stage.width, h: stage.height };
    for (const t of Object.values(this.tags ?? {})) { t.w = t.el.offsetWidth; t.h = t.el.offsetHeight; }
    this.blocked = this.inTheWay.map((el) => {
      const r = el.getBoundingClientRect();
      return [r.left - stage.left - 8, r.top - stage.top - 8, r.right - stage.left + 8, r.bottom - stage.top + 8];
    });
  }
  place(frame) {
    this.last = frame;
    if (!this.data || frame < 0 || frame === undefined) return;
    const now = this.data.frames[frame], v = this.view, taken = [...this.blocked], up = new Set();
    const wide = now.at.find(([key]) => key !== this.data.lead)?.[3] * v.k < 26;
    // The lead first, then those already showing, so labels do not flicker.
    const order = [...now.at].sort((a, b) => this.rank(a[0]) - this.rank(b[0]));
    for (const [key, x, y, size] of order) {
      const t = this.tags[key];
      if (up.size >= this.most || (!t.lead && (t.far ? !wide : size * v.k < this.least))) continue;
      const cx = v.x + x * v.k, foot = v.y + y * v.kh;
      if (cx < 14 || cx > v.w - 14 || foot > v.h) continue;
      // Slide a label in from the edge, and raise it on a longer stem where it is crowded.
      const left = Math.min(Math.max(cx - t.w / 2, 8), v.w - 8 - t.w);
      for (const stem of [14, 22 + t.h, 30 + 2 * t.h]) {
        const top = foot - stem - t.h, box = [left - 5, top - 4, left + t.w + 5, top + t.h + 6];
        if (top < 8 || taken.some((o) => box[0] < o[2] && box[2] > o[0] && box[1] < o[3] && box[3] > o[1])) continue;
        taken.push(box); up.add(key);
        t.el.style.transform = `translate(${left.toFixed(1)}px,${top.toFixed(1)}px)`;
        t.el.style.setProperty("--stem", `${stem}px`);
        t.el.style.zIndex = 300 - Math.round(stem);      // a long stem passes behind
        t.el.style.setProperty("--at", `${(cx - left).toFixed(1)}px`);
        break;
      }
    }
    for (const [key, t] of Object.entries(this.tags)) t.el.classList.toggle("on", up.has(key));
    this.up = up;
    now.n.forEach((n, i) => { this.counts[i].textContent = n.toLocaleString("en-US"); this.counts[i].parentElement.classList.toggle("off", !n); });
    const all = now.n.reduce((a, b) => a + b, 0);
    this.total.textContent = all.toLocaleString("en-US");
    this.words.textContent = all === 1 ? "microVM in this picture" : "microVMs in this picture";
  }
  rank(key) { return this.tags[key].lead ? 0 : this.up.has(key) ? 1 : 2; }
}

class Film {
  constructor(stage, dir, count, step = 1, first = 0) {
    this.stage = stage; this.dir = dir; this.count = count; this.step = step; this.first = first;
    this.canvas = stage.querySelector("canvas");
    this.pen = this.canvas.getContext("2d", { alpha: false });
    this.frames = [];
    this.shown = -1;
    this.still = null;              // the sharp picture, for when nothing moves
  }
  // Moving frames are light. Where the fleet comes to rest, a full Retina picture
  // of the same moment takes over.
  async rest(i) {
    if (!this.stops?.includes(i)) return;
    const img = new Image();
    img.src = `/${this.dir}/still-${String(i * this.step + this.first).padStart(3, "0")}.avif?v=${PICTURES}`;
    img.alt = ""; img.className = "still";
    try { await img.decode(); } catch { return; }
    if (this.shown !== i || this.still?.classList.contains("on")) return;
    const old = this.still;
    this.canvas.after(img); this.still = img;
    requestAnimationFrame(() => { img.classList.add("on"); setTimeout(() => old?.remove(), 400); });
  }
  get(i) {
    return this.frames[i] ??= new Promise((done) => {
      const img = new Image();
      img.src = `/${this.dir}/${String(i * this.step + this.first).padStart(3, "0")}.avif?v=${PICTURES}`;
      img.decode().then(() => { img.ok = true; done(img); }, () => done(img));
      (this.images ??= [])[i] = img;
    });
  }
  // Every eighth frame first, then the ones between, so it can play early.
  async load(wanted) {
    if (wanted) return this.get(wanted[0]);
    const last = this.count - 1;
    for (const gap of [8, 4, 2, 1]) {
      const batch = [last];
      for (let i = 0; i < this.count; i += gap) batch.push(i);
      for (let i = 0; i < batch.length; i += 8) await Promise.all(batch.slice(i, i + 8).map((n) => this.get(n)));
      this.playable?.();
    }
  }
  draw(where) {
    const want = Math.round(Math.min(1, Math.max(0, where)) * (this.count - 1));
    let best = -1;
    for (let k = 0; k < this.count && best < 0; k++)
      for (const i of [want - k, want + k]) if (this.images?.[i]?.ok) { best = i; break; }
    if (best < 0 || best === this.shown) return;
    const img = this.images[best];
    if (this.shown < 0) {
      this.canvas.width = img.naturalWidth; this.canvas.height = img.naturalHeight;
      this.stage.classList.add("ready");
      this.labels?.measure();
    }
    this.pen.drawImage(img, 0, 0);
    this.shown = best;
    this.still?.classList.remove("on");
    this.labels?.place(best);
  }
}

/* The fleet */
const hero = document.querySelector(".hero");
const pull = document.querySelector("#pull");
const fleet = tall ? new Film(hero.querySelector(".stage"), "hero-m", 48, 2, 1) : new Film(hero.querySelector(".stage"), "hero", 96);
fleet.labels = new Labels(fleet, tall ? "hero-m" : "hero", hero.querySelector(".tally"), tall ? 3 : 5, [hero.querySelector("h1"), hero.querySelector(".hero-row"), hero.querySelector(".stretch")]);
// The fleet comes to rest where every box has finished parting.
fleet.stops = tall ? [0, 8, 15, 20, 25, 30, 47] : [0, 17, 30, 41, 51, 60, 95];
const stopAt = fleet.stops.map((i) => i / (fleet.count - 1));
const nearest = (v) => stopAt.reduce((a, b) => (Math.abs(b - v) < Math.abs(a - v) ? b : a));
let at = 0, speed = 0, to = 0, intro = 0, running = false, last = 0, touched = false;

function show() {
  fleet.draw(at);
  root.style.setProperty("--w", (64 + 80 * Math.min(1, Math.max(0, at))).toFixed(1));
  // Past either end there are no more frames, so the picture itself gives a little.
  const over = Math.max(0, at - 1) + Math.min(0, at);
  fleet.canvas.style.transform = over ? `scale(${1 + over * 0.5})` : "";
  fleet.canvas.style.transformOrigin = "50% 100%";
}
function tick(now) {
  const dt = Math.min(0.25, (now - last) / 1000 || 0.016);
  last = now;
  if (intro) {
    const p = Math.min(1, (now - intro) / 3000);
    to = at = p < 0.5 ? 2 * p * p : 1 - (2 - 2 * p) ** 2 / 2;
    pull.value = at * 100;
    if (p === 1) { intro = 0; speed = 0.35; }
  } else {
    // Small steps, so a slow device sees fewer frames and not slow motion.
    for (let left = dt; left > 0; left -= 0.008) {
      const h = Math.min(left, 0.008);
      speed += ((to - at) * 130 - speed * 13) * h;
      at += speed * h;
    }
  }
  show();
  if (intro || Math.abs(speed) > 0.002 || Math.abs(to - at) > 0.001) requestAnimationFrame(tick);
  else { at = to; running = false; show(); fleet.rest(fleet.shown); }
}

function run() {
  if (running) return;
  running = true; last = performance.now();
  requestAnimationFrame(tick);
}
pull.addEventListener("input", () => {
  intro = 0; touched = true;
  to = pull.value / 100;
  pull.setAttribute("aria-valuetext", to < 0.04 ? "One agent" : to > 0.96 ? "A full fleet" : "Part of a fleet");
  if (calm) { at = to; fleet.get(Math.round(at * (fleet.count - 1))).then(show); } else run();
});
pull.addEventListener("change", () => {
  to = nearest(pull.value / 100);
  pull.value = to * 100;
  if (calm) { at = to; fleet.get(Math.round(at * (fleet.count - 1))).then(() => { show(); fleet.rest(fleet.shown); }); } else run();
});
pull.addEventListener("keydown", (e) => {
  const way = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[e.key];
  if (!way) return;
  e.preventDefault();
  const i = stopAt.indexOf(nearest(to));
  pull.value = stopAt[Math.min(stopAt.length - 1, Math.max(0, i + way))] * 100;
  pull.dispatchEvent(new Event("input")); pull.dispatchEvent(new Event("change"));
});
if (calm) {
  at = to = 1;
  fleet.load([fleet.count - 1]).then(() => { show(); fleet.rest(fleet.shown); });
  show();
} else {
  pull.value = 0;
  fleet.playable = () => { fleet.playable = null; if (touched) return; intro = performance.now(); run(); };
  fleet.load().then(() => { show(); if (!running) fleet.rest(fleet.shown); });          // the exact frame, if a neighbour stood in for it
}

/* Thousands: scrolling grows the swarm, then lets it shrink back to one */
const crowd = document.querySelector(".thousands");
const swarm = new Film(crowd.querySelector(".stage"), "swarm", 48);
let settle;
swarm.stops = [0, 47];
swarm.labels = new Labels(swarm, "swarm", crowd.querySelector(".tally"), tall ? 3 : 6, [crowd.querySelector(".pin-copy"), crowd.querySelector(".tally")]);
if (calm) swarm.get(47).then(() => { swarm.draw(1); swarm.rest(47); });
else {
  const follow = () => {
    const box = crowd.getBoundingClientRect();
    const p = Math.min(1, Math.max(0, -box.top / (box.height - innerHeight)));
    swarm.draw(p < 0.45 ? p / 0.45 : p < 0.66 ? 1 : 1 - (p - 0.66) / 0.32);
    clearTimeout(settle); settle = setTimeout(() => swarm.rest(swarm.shown), 120);
  };
  new IntersectionObserver(([e], seen) => {
    if (!e.isIntersecting) return;
    seen.disconnect();
    swarm.playable = follow;
    swarm.load().then(follow);
    addEventListener("scroll", () => requestAnimationFrame(follow), { passive: true });
  }, { rootMargin: "100% 0px" }).observe(crowd);
}

/* Commands */
const tabs = [...document.querySelectorAll("[role=tab]")];
const screens = tabs.map((t) => document.getElementById(t.getAttribute("aria-controls")));
function pick(i, focus) {
  tabs.forEach((t, n) => { t.setAttribute("aria-selected", n === i); t.tabIndex = n === i ? 0 : -1; screens[n].classList.toggle("on", n === i); });
  if (focus) tabs[i].focus();
}
tabs.forEach((t, i) => {
  t.addEventListener("click", () => pick(i));
  t.addEventListener("keydown", (e) => {
    const go = { ArrowDown: i + 1, ArrowRight: i + 1, ArrowUp: i - 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
    if (go === undefined) return;
    e.preventDefault();
    pick((go + tabs.length) % tabs.length, true);
  });
});
pick(0);
