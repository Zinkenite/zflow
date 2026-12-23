export class WaveformCanvas {
  constructor(canvas) {
    this.canvas = canvas;
    this.samples = new Array(180).fill(0);
    this.displaySamples = new Array(180).fill(0);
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
        for (let i = 0; i < this.samples.length; i += 1) {
          const target = this.samples[i];
          const current = this.displaySamples[i];
          const rate = target > current ? 55 : 22;
          this.displaySamples[i] = current + (target - current) * (1 - Math.exp(-rate * dt));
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

    const ctx = this.canvas.getContext('2d');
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
    for (let i = 0; i < count; i += 1) {
      const idx = (this.index + this.samples.length - count + i) % this.samples.length;
      const raw = listening ? this.displaySamples[idx] : 0;
      const level = listening ? Math.min(1, Math.pow(raw, 0.72) * 1.25) : 0;
      if (listening) {
        const pinkT = Math.pow(Math.max(0, Math.min(1, (level - 0.22) / 0.78)), 1.15);
        const r = Math.round(0xbd + (0xff - 0xbd) * pinkT);
        const g = Math.round(0x93 + (0x79 - 0x93) * pinkT);
        const b = Math.round(0xf9 + (0xc6 - 0xf9) * pinkT);
        ctx.fillStyle = `rgb(${r}, ${g}, ${b})`;
      } else {
        ctx.fillStyle = '#6272a4';
      }
      const barHeight = 3 + level * (height - 12);
      ctx.beginPath();
      ctx.roundRect(offset + i * 7, (height - barHeight) / 2, 4, barHeight, 2);
      ctx.fill();
    }
  }
}
