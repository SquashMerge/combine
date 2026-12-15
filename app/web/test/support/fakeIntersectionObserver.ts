import { vi } from 'vitest';

export interface IntersectionSample {
  ratio: number;
  isIntersecting?: boolean;
  targetSize?: [number, number];
  intersectionSize?: [number, number];
}

type Bucket = { index: number; intersecting: boolean };

export function installIntersectionObserver() {
  const observers: FakeIntersectionObserver[] = [];
  const geometry = new Map<Element, IntersectionSample>();
  function entry(target: Element): IntersectionObserverEntry {
    const { ratio, isIntersecting = ratio > 0, targetSize = [100, 100], intersectionSize = [100 * ratio, 100] } =
      geometry.get(target) ?? { ratio: 0 };
    return {
      target, time: performance.now(), isIntersecting, intersectionRatio: ratio,
      boundingClientRect: new DOMRectReadOnly(0, 0, ...targetSize),
      intersectionRect: new DOMRectReadOnly(0, 0, ...intersectionSize),
      rootBounds: new DOMRectReadOnly(0, 0, 800, 600),
    };
  }
  class FakeIntersectionObserver {
    readonly root: Element | Document | null;
    readonly thresholds: readonly number[];
    readonly targets = new Map<Element, Bucket | null>();
    readonly observed: Element[] = [];
    private records: IntersectionObserverEntry[] = [];

    constructor(private readonly callback: IntersectionObserverCallback, options: IntersectionObserverInit = {}) {
      this.root = options.root ?? null;
      const threshold = options.threshold ?? 0;
      this.thresholds = typeof threshold === 'number' ? [threshold] : threshold;
      observers.push(this);
    }
    observe(target: Element) {
      if (this.targets.has(target)) return;
      this.targets.set(target, null);
      this.observed.push(target);
    }
    unobserve(target: Element) { this.targets.delete(target); }
    disconnect() { this.targets.clear(); }
    takeRecords() { return this.records.splice(0); }

    queueFrame() {
      for (const [target, last] of this.targets) {
        const sample = entry(target);
        const next = this.thresholds.findIndex((threshold) => threshold > sample.intersectionRatio);
        const index = next < 0 ? this.thresholds.length : next;
        const intersecting = sample.isIntersecting;
        if (last?.index === index && last.intersecting === intersecting) continue;
        this.targets.set(target, { index, intersecting });
        this.records.push(sample);
      }
    }
    deliver(records = this.takeRecords()) {
      if (records.length > 0) this.callback(records, this as unknown as IntersectionObserver);
    }
  }
  vi.stubGlobal('IntersectionObserver', FakeIntersectionObserver);
  return {
    observers,
    sample(target: Element, sample: number | IntersectionSample) {
      geometry.set(target, typeof sample === 'number' ? { ratio: sample } : sample);
    },
    isObserved: (target: Element) => observers.some(({ targets }) => targets.has(target)),
    frame() {
      for (const observer of observers) observer.queueFrame();
      for (const observer of observers) observer.deliver();
    },
  };
}
