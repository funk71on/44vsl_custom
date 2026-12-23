const dragging = new Set();
const lockUntil = new Map();
const ARC_LEN = 169.646; // 270 deg of r=36 circle (2*PI*36*0.75)

function isLocked(key) {
  if (dragging.has(key)) return true;
  const until = lockUntil.get(key) || 0;
  return Date.now() < until;
}

function touchLock(key, ms = 300) {
  lockUntil.set(key, Date.now() + ms);
}

const IN_LABELS = [
  { name: "IN 1", sub: "Mic/Inst" },
  { name: "IN 2", sub: "Mic/Inst" },
  { name: "IN 3", sub: "Mic/Line" },
  { name: "IN 4", sub: "Mic/Line" },
];

function formatDb(db) {
  if (db <= -143.9) return "-inf dB";
  return `${db >= 0 ? "+" : ""}${db.toFixed(1)} dB`;
}

function phonesLevelToDb(lvl) {
  const norm = Math.max(0, Math.min(1, (lvl - 1.0) / 10.0));
  return -80.0 + norm * 92.0;
}

function phonesDbToLevel(db) {
  const norm = Math.max(0, Math.min(1, (db + 80.0) / 92.0));
  return 1.0 + norm * 10.0;
}

function formatMixerUi(val0to100) {
  const v = Math.round(val0to100);
  if (v === 50) return "50 / 50";
  if (v < 50) return `IN ${(50 - v) * 2}%`;
  return `VSL ${(v - 50) * 2}%`;
}

function debounce(fn, waitMs) {
  let timer = null;
  return (...args) => {
    clearTimeout(timer);
    timer = setTimeout(() => fn(...args), waitMs);
  };
}

class RotaryKnob {
  constructor({ id, cardId, arcId, capId, valId, min, max, defaultVal, step, format, onChange }) {
    this.id = id;
    this.el = document.getElementById(id);
    this.card = document.getElementById(cardId);
    this.arc = document.getElementById(arcId);
    this.cap = document.getElementById(capId);
    this.valEl = document.getElementById(valId);
    this.min = min;
    this.max = max;
    this.defaultVal = defaultVal;
    this.step = step;
    this.format = format;
    this.value = defaultVal;
    this.debouncedSend = debounce(onChange, 20);

    this.render(this.value);
    this.bindEvents();
  }

  setValue(v) {
    const clamped = Math.max(this.min, Math.min(this.max, v));
    const snapped = Math.round(clamped / this.step) * this.step;
    this.value = Number(snapped.toFixed(2));
    this.render(this.value);
  }

  render(v) {
    const norm = Math.max(0, Math.min(1, (v - this.min) / (this.max - this.min)));
    const deg = -135 + norm * 270;
    this.cap.style.transform = `rotate(${deg.toFixed(1)}deg)`;
    this.arc.style.strokeDashoffset = (ARC_LEN * (1 - norm)).toFixed(2);
    this.valEl.textContent = this.format(v);
  }

  bindEvents() {
    let startY = 0;
    let startVal = 0;

    this.el.addEventListener("pointerdown", (e) => {
      e.preventDefault();
      this.el.setPointerCapture(e.pointerId);
      dragging.add(this.id);
      this.card.classList.add("dragging");
      startY = e.clientY;
      startVal = this.value;
    });

    this.el.addEventListener("pointermove", (e) => {
      if (!dragging.has(this.id)) return;
      const dy = startY - e.clientY;
      const sensitivity = e.shiftKey ? 0.002 : 0.007;
      const delta = dy * (this.max - this.min) * sensitivity;
      this.setValue(startVal + delta);
      this.debouncedSend(this.value);
    });

    const endDrag = () => {
      if (!dragging.has(this.id)) return;
      dragging.delete(this.id);
      this.card.classList.remove("dragging");
      touchLock(this.id, 350);
    };
    this.el.addEventListener("pointerup", endDrag);
    this.el.addEventListener("pointercancel", endDrag);

    this.el.addEventListener(
      "wheel",
      (e) => {
        e.preventDefault();
        const dir = e.deltaY < 0 ? 1 : -1;
        const mult = e.shiftKey ? 1 : 2;
        this.setValue(this.value + dir * this.step * mult);
        touchLock(this.id, 350);
        this.debouncedSend(this.value);
      },
      { passive: false }
    );

    this.el.addEventListener("dblclick", () => {
      this.setValue(this.defaultVal);
      touchLock(this.id, 350);
      this.debouncedSend(this.value);
    });
  }
}

function buildInputStrips() {
  const container = document.getElementById("in-strips");
  for (let ch = 0; ch < 4; ch++) {
    const strip = document.createElement("div");
    strip.className = "strip";
    strip.innerHTML = `
      <span class="strip-label">${IN_LABELS[ch].name}</span>
      <span class="strip-sub">${IN_LABELS[ch].sub}</span>
      <div class="fader-wrap">
        <input class="fader" id="in-fader-${ch}" type="range" min="-144.0" max="12.0" step="0.1" value="0.0" />
      </div>
      <div class="db-readout" id="in-db-${ch}">+0.0 dB</div>
      <button class="mute-btn" id="in-mute-${ch}">MUTE</button>
    `;
    container.appendChild(strip);
    wireChannelStrip("in", ch);
  }
}

function buildOutputStrips() {
  const container = document.getElementById("out-strips");

  // 1. MAIN OUT (L/R)
  const mainStrip = document.createElement("div");
  mainStrip.className = "strip strip-master";
  mainStrip.innerHTML = `
    <span class="strip-label">MAIN OUT</span>
    <span class="strip-sub">L / R</span>
    <div class="fader-wrap">
      <input class="fader" id="main-fader" type="range" min="-80.0" max="0.0" step="0.5" value="-12.0" />
    </div>
    <div class="db-readout" id="main-db">-12.0 dB</div>
    <span class="strip-sub">MASTER</span>
  `;
  container.appendChild(mainStrip);

  const mainFader = document.getElementById("main-fader");
  mainFader.addEventListener("pointerdown", () => dragging.add("knob-main"));
  mainFader.addEventListener("pointerup", () => { dragging.delete("knob-main"); touchLock("knob-main"); });
  mainFader.addEventListener("pointercancel", () => { dragging.delete("knob-main"); touchLock("knob-main"); });
  mainFader.addEventListener("input", () => {
    const db = parseFloat(mainFader.value);
    touchLock("knob-main");
    document.getElementById("main-db").textContent = formatDb(db);
    mainKnob.setValue(db);
    sendControl({ main_gain_db: db });
  });

  // 2. LINE OUT 1–4
  for (let ch = 0; ch < 4; ch++) {
    const strip = document.createElement("div");
    strip.className = "strip";
    strip.innerHTML = `
      <span class="strip-label">LINE ${ch + 1}</span>
      <span class="strip-sub">Rear Out</span>
      <div class="fader-wrap">
        <input class="fader" id="out-fader-${ch}" type="range" min="-144.0" max="12.0" step="0.1" value="0.0" />
      </div>
      <div class="db-readout" id="out-db-${ch}">+0.0 dB</div>
      <button class="mute-btn" id="out-mute-${ch}">MUTE</button>
    `;
    container.appendChild(strip);
    wireChannelStrip("out", ch);
  }

  // 3. PHONES
  const phonesStrip = document.createElement("div");
  phonesStrip.className = "strip strip-phones";
  phonesStrip.innerHTML = `
    <span class="strip-label">PHONES</span>
    <span class="strip-sub">Headphone</span>
    <div class="fader-wrap">
      <input class="fader" id="phones-fader" type="range" min="1.0" max="11.0" step="0.1" value="5.0" />
    </div>
    <div class="db-readout" id="phones-db">5.0</div>
    <span class="strip-sub">LEVEL</span>
  `;
  container.appendChild(phonesStrip);

  const phonesFader = document.getElementById("phones-fader");
  phonesFader.addEventListener("pointerdown", () => dragging.add("knob-phones"));
  phonesFader.addEventListener("pointerup", () => { dragging.delete("knob-phones"); touchLock("knob-phones"); });
  phonesFader.addEventListener("pointercancel", () => { dragging.delete("knob-phones"); touchLock("knob-phones"); });
  phonesFader.addEventListener("input", () => {
    const lvl = parseFloat(phonesFader.value);
    touchLock("knob-phones");
    document.getElementById("phones-db").textContent = lvl.toFixed(1);
    phonesKnob.setValue(lvl);
    sendControl({ phones_gain_db: phonesLevelToDb(lvl) });
  });
}

function wireChannelStrip(kind, ch) {
  const key = `${kind}-${ch}`;
  const fader = document.getElementById(`${kind}-fader-${ch}`);
  const readout = document.getElementById(`${kind}-db-${ch}`);
  const muteBtn = document.getElementById(`${kind}-mute-${ch}`);

  fader.addEventListener("pointerdown", () => dragging.add(key));
  fader.addEventListener("pointerup", () => { dragging.delete(key); touchLock(key); });
  fader.addEventListener("pointercancel", () => { dragging.delete(key); touchLock(key); });

  fader.addEventListener("input", () => {
    const db = parseFloat(fader.value);
    touchLock(key);
    readout.textContent = formatDb(db);
    const payload = kind === "in"
      ? { gain_in_db: { channel: ch, db } }
      : { gain_out_db: { channel: ch, db } };
    sendControl(payload);
  });

  muteBtn.addEventListener("click", () => {
    const nextMuted = !muteBtn.classList.contains("muted");
    const payload = kind === "in"
      ? { mute_in: { channel: ch, muted: nextMuted } }
      : { mute_out: { channel: ch, muted: nextMuted } };
    sendControl(payload);
  });
}

async function sendControl(payload) {
  try {
    const res = await fetch("/api/control", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
    if (res.ok) {
      applyState(await res.json());
    }
  } catch (_) {}
}

buildInputStrips();
buildOutputStrips();

const mixerKnob = new RotaryKnob({
  id: "knob-mixer",
  cardId: "card-mixer",
  arcId: "arc-mixer",
  capId: "cap-mixer",
  valId: "val-mixer",
  min: 0,
  max: 100,
  defaultVal: 50,
  step: 1,
  format: formatMixerUi,
  onChange: (val) => sendControl({ mixer_blend: Math.round((val - 50) * 2) }),
});

const mainKnob = new RotaryKnob({
  id: "knob-main",
  cardId: "card-main",
  arcId: "arc-main",
  capId: "cap-main",
  valId: "val-main",
  min: -80.0,
  max: 0.0,
  defaultVal: -12.0,
  step: 0.5,
  format: formatDb,
  onChange: (db) => {
    document.getElementById("main-fader").value = db.toFixed(1);
    document.getElementById("main-db").textContent = formatDb(db);
    sendControl({ main_gain_db: db });
  },
});

const phonesKnob = new RotaryKnob({
  id: "knob-phones",
  cardId: "card-phones",
  arcId: "arc-phones",
  capId: "cap-phones",
  valId: "val-phones",
  min: 1.0,
  max: 11.0,
  defaultVal: 5.0,
  step: 0.1,
  format: (lvl) => lvl.toFixed(1),
  onChange: (lvl) => {
    document.getElementById("phones-fader").value = lvl.toFixed(1);
    document.getElementById("phones-db").textContent = lvl.toFixed(1);
    sendControl({ phones_gain_db: phonesLevelToDb(lvl) });
  },
});

function applyState(s) {
  document.getElementById("pill-daemon").classList.toggle("ok", Boolean(s.shm_attached && s.daemon_ready));
  document.getElementById("pill-stream").classList.toggle("active", Boolean(s.stream_active));
  document.getElementById("btn-48v").classList.toggle("phantom-on", Boolean(s.phantom_48v));

  document.getElementById("hdr-rate").textContent = s.shm_attached
    ? `${(s.sample_rate / 1000).toFixed(1).replace(".0", "")} kHz`
    : "--";
  document.getElementById("hdr-buf").textContent = s.shm_attached ? `${s.buffer_size}` : "--";

  const xruns = (s.xrun_in_count || 0) + (s.xrun_out_count || 0);
  document.getElementById("hdr-xrun").textContent = `${s.xrun_in_count} / ${s.xrun_out_count}`;
  document.getElementById("metric-xrun").classList.toggle("warn", xruns > 0);
  document.getElementById("seq-readout").textContent = `SEQ: ${s.sequence_number}`;

  document.querySelectorAll("#rate-buttons button").forEach((btn) => {
    btn.classList.toggle("selected", Number(btn.dataset.rate) === s.sample_rate);
  });
  document.querySelectorAll("#buffer-buttons button").forEach((btn) => {
    btn.classList.toggle("selected", Number(btn.dataset.buf) === s.buffer_size);
  });

  if (!isLocked("knob-mixer")) {
    mixerKnob.setValue(50 + s.mixer_blend / 2);
  }
  if (!isLocked("knob-main")) {
    mainKnob.setValue(s.main_gain_db);
    document.getElementById("main-fader").value = s.main_gain_db.toFixed(1);
    document.getElementById("main-db").textContent = formatDb(s.main_gain_db);
  }
  if (!isLocked("knob-phones")) {
    const lvl = phonesDbToLevel(s.phones_gain_db);
    phonesKnob.setValue(lvl);
    document.getElementById("phones-fader").value = lvl.toFixed(1);
    document.getElementById("phones-db").textContent = lvl.toFixed(1);
  }

  for (let ch = 0; ch < 4; ch++) {
    if (!isLocked(`in-${ch}`)) {
      const db = s.gain_in_db[ch];
      document.getElementById(`in-fader-${ch}`).value = db.toFixed(1);
      document.getElementById(`in-db-${ch}`).textContent = formatDb(db);
    }
    if (!isLocked(`out-${ch}`)) {
      const db = s.gain_out_db[ch];
      document.getElementById(`out-fader-${ch}`).value = db.toFixed(1);
      document.getElementById(`out-db-${ch}`).textContent = formatDb(db);
    }
    document.getElementById(`in-mute-${ch}`).classList.toggle("muted", Boolean(s.mute_in[ch]));
    document.getElementById(`out-mute-${ch}`).classList.toggle("muted", Boolean(s.mute_out[ch]));
  }
}

async function pollState() {
  try {
    const res = await fetch("/api/state");
    if (res.ok) {
      applyState(await res.json());
    }
  } catch (_) {}
}

document.getElementById("btn-48v").addEventListener("click", () => {
  const next = !document.getElementById("btn-48v").classList.contains("phantom-on");
  sendControl({ phantom_48v: next });
});

document.querySelectorAll("#rate-buttons button").forEach((btn) => {
  btn.addEventListener("click", () => sendControl({ sample_rate: Number(btn.dataset.rate) }));
});

document.querySelectorAll("#buffer-buttons button").forEach((btn) => {
  btn.addEventListener("click", () => sendControl({ buffer_size: Number(btn.dataset.buf) }));
});

pollState();
setInterval(pollState, 150);
