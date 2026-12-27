const LUT_SIZE = 256;
const LEVEL_LUT = new Float32Array(LUT_SIZE);
const COLOR_LUT = new Array(LUT_SIZE);

for (let i = 0; i < LUT_SIZE; i += 1) {
  const raw = i / (LUT_SIZE - 1);
  const level = Math.min(1, Math.pow(raw, 0.72) * 1.25);
  LEVEL_LUT[i] = level;
  const pinkT = Math.pow(Math.max(0, Math.min(1, (level - 0.22) / 0.78)), 1.15);
  const r = Math.round(0xbd + (0xff - 0xbd) * pinkT);
  const g = Math.round(0x93 + (0x79 - 0x93) * pinkT);
  const b = Math.round(0xf9 + (0xc6 - 0xf9) * pinkT);
  COLOR_LUT[i] = `rgb(${r}, ${g}, ${b})`;
}

export class WaveformCanvas {
  constructor(canvas) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.samples = new Float32Array(180);
    this.displaySamples = new Float32Array(180);
    this.index = 0;
    this.phase = 'idle';
    this.rafId = null;
    this.lastTime = null;
    this.elapsed = 0;
    this.motionQuery = window.matchMedia('(prefers-reduced-motion: reduce)');
    this.observer = new ResizeObserver(() => this.draw());
    this.observer.observe(canvas);
  }

  isListening() {
    return this.phase === 'rec' || this.phase === 'locked';
  }

  setPhase(phase) {
    const wasListening = this.isListening();
    this.phase = phase;
    if (this.isListening() && !wasListening) {
      this.samples.fill(0);
      this.displaySamples.fill(0);
    }
    if (phase === 'idle') {
      this.stopLoop();
      this.draw();
    } else if (phase === 'busy' && this.motionQuery.matches) {
      this.stopLoop();
      this.draw();
    } else {
      this.startLoop();
    }
  }

  pushLevel(level) {
    const clamped = Math.max(0, Math.min(1, Number(level) / 255));
    this.samples[this.index] = clamped;
    this.index = (this.index + 1) % this.samples.length;
    if (this.isListening() && this.rafId === null) {
      this.startLoop();
    }
  }

  startLoop() {
    if (this.rafId !== null) return;
    this.lastTime = performance.now();
    const tick = (now) => {
      const dt = Math.min(0.05, Math.max(0, (now - this.lastTime) / 1000));
      this.lastTime = now;
      this.elapsed += dt;

      if (this.isListening()) {
        const upK = 1 - Math.exp(-55 * dt);
        const downK = 1 - Math.exp(-22 * dt);
        for (let i = 0; i < this.samples.length; i += 1) {
          const target = this.samples[i];
          const current = this.displaySamples[i];
          this.displaySamples[i] = current + (target - current) * (target > current ? upK : downK);
        }
      }

      this.draw();
      if (this.phase === 'idle' || (this.phase === 'busy' && this.motionQuery.matches)) {
        this.rafId = null;
        return;
      }
      this.rafId = requestAnimationFrame(tick);
    };
    this.rafId = requestAnimationFrame(tick);
  }

  stopLoop() {
    if (this.rafId !== null) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    this.lastTime = null;
  }

  draw() {
    const ctx = this.ctx;
    if (!ctx) return;
    const width = this.canvas.clientWidth;
    const height = this.canvas.clientHeight;
    if (!width || !height) return;

    const scale = window.devicePixelRatio || 1;
    const pixelWidth = Math.round(width * scale);
    const pixelHeight = Math.round(height * scale);
    if (this.canvas.width !== pixelWidth || this.canvas.height !== pixelHeight) {
      this.canvas.width = pixelWidth;
      this.canvas.height = pixelHeight;
    }

    ctx.setTransform(scale, 0, 0, scale, 0, 0);
    ctx.clearRect(0, 0, width, height);

    const count = Math.min(this.samples.length, Math.floor((width - 12) / 7));
    const offset = (width - count * 7 + 4) / 2;

    if (this.phase === 'busy') {
      ctx.fillStyle = '#bd93f9';
      for (let i = 0; i < count; i += 1) {
        const wave = this.motionQuery.matches
          ? 0.5
          : 0.5 + 0.5 * Math.sin(this.elapsed * 4.2 - i * 0.28);
        const barHeight = 4 + wave * 12;
        ctx.beginPath();
        ctx.roundRect(offset + i * 7, (height - barHeight) / 2, 4, barHeight, 2);
        ctx.fill();
      }
      return;
    }

    const listening = this.isListening();
    if (!listening) {
      ctx.fillStyle = '#6272a4';
      const y = (height - 3) / 2;
      for (let i = 0; i < count; i += 1) {
        ctx.beginPath();
        ctx.roundRect(offset + i * 7, y, 4, 3, 2);
        ctx.fill();
      }
      return;
    }

    const usableHeight = height - 12;
    const len = this.samples.length;
    for (let i = 0; i < count; i += 1) {
      const idx = (this.index + len - count + i) % len;
      const lutIdx = Math.min(LUT_SIZE - 1, Math.max(0, (this.displaySamples[idx] * (LUT_SIZE - 1) + 0.5) | 0));
      ctx.fillStyle = COLOR_LUT[lutIdx];
      const barHeight = 3 + LEVEL_LUT[lutIdx] * usableHeight;
      ctx.beginPath();
      ctx.roundRect(offset + i * 7, (height - barHeight) / 2, 4, barHeight, 2);
      ctx.fill();
    }
  }
}
