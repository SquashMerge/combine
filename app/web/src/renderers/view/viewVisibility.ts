const SCROLL_QUIET_MS = 100;
// IO can report edge contact and a positive intersection in the same zero bucket.
const POSITIVE_THRESHOLD = 0.000001;

export type VisibilityTransition = 'appear' | 'disappear';
export interface VisibilityTiming {
  threshold: number;
  dwell_ms: number;
}
export type VisibilityRules = Partial<Record<VisibilityTransition, VisibilityTiming>>;

export interface VisibilitySite {
  /** Keep the binding for a visual replacement; a null target pauses it until the next commit. */
  update(
    target: Element | null, rules: VisibilityRules | undefined,
    notify: (transition: VisibilityTransition) => void, binding?: unknown,
  ): void;
  dispose(): void;
}

interface Phase extends VisibilityTiming {
  since: number | undefined;
  fired: boolean;
}

interface Pool {
  observer: IntersectionObserver;
  targets: Map<Element, Set<Site>>;
}

interface Site {
  target: Element;
  paused: boolean;
  binding: unknown;
  phases: Partial<Record<VisibilityTransition, Phase>>;
  notify: (transition: VisibilityTransition) => void;
  ancestors: Element[];
  pool?: Pool;
  observedAt: number;
  sample?: IntersectionObserverEntry;
  seenVisible: boolean;
  quietUntil: number;
  requestedQuiet: number;
}

const transitions = ['appear', 'disappear'] as const;
const ancestorChanges: MutationObserverInit = {
  childList: true, attributes: true, attributeOldValue: true,
  attributeFilter: ['class', 'style', 'hidden', 'inert', 'open'],
};

function sameTiming(a: VisibilityTiming | undefined, b: VisibilityTiming | undefined): boolean {
  return a?.threshold === b?.threshold && a?.dwell_ms === b?.dwell_ms;
}

function positive(rect: DOMRectReadOnly): boolean {
  return rect.width > 0 && rect.height > 0;
}

function deadline(site: Site, phase: Phase | undefined): number {
  return phase === undefined || phase.fired || phase.since === undefined
    ? Infinity : Math.max(site.quietUntil, phase.since + phase.dwell_ms);
}

/** One native sampling/lifecycle domain for the live drawing, including its nested collections. */
export function createViewVisibility(
  document: Document, enabled: () => boolean, elementIsLive: (target: Element) => boolean,
) {
  const window = document.defaultView;
  const now = () => performance.now();
  const sites = new Set<Site>();
  const pools = new Map<string, Pool>();
  const byAncestor = new Map<Element, Set<Site>>();
  let lastScroll = new WeakMap<EventTarget, number>();
  const check = new Set<Site>();
  const fresh = new Set<Site>();
  let queued = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let timerAt = Infinity;
  let resize: ResizeObserver | undefined;
  let mutations: MutationObserver | undefined;
  let rebuildMutations = false;
  let watchingDetached = false;
  let mounted = false;
  let wasEnabled: boolean | undefined;

  function queue() {
    if (queued) return;
    queued = true;
    queueMicrotask(flush);
  }

  function needSample(affected: Iterable<Site>) {
    for (const site of affected) {
      check.add(site);
      fresh.add(site);
    }
  }

  function resample(affected: Iterable<Site>) {
    needSample(affected);
    if (check.size > 0) queue();
  }

  const onResize = () => resample(sites);
  const onVisibility = () => {
    if (document.hidden) for (const site of sites) suspend(site);
    resample(sites);
  };
  const onToggle = (event: Event) => {
    if (event.target instanceof Element && event.target.localName === 'details') {
      resample(byAncestor.get(event.target) ?? []);
    }
  };
  const onScroll = (event: Event) => {
    const source = event.target;
    if (source === null) return;
    const until = now() + SCROLL_QUIET_MS;
    lastScroll.set(source, until);
    const affected = source === document || source === window ? sites
      : source instanceof Element ? byAncestor.get(source) : undefined;
    if (affected === undefined || affected.size === 0) return;
    for (const site of affected) {
      if (source !== site.target) site.quietUntil = until;
    }
    queue();
  };

  function changed(records: readonly MutationRecord[]) {
    for (const { target, type, addedNodes, removedNodes, attributeName, oldValue } of records) {
      const affected = target instanceof Element ? byAncestor.get(target) : undefined;
      if (type === 'attributes') {
        if (affected === undefined) continue;
        // A hide and reveal may reach this callback together.
        if ((attributeName === 'hidden' || attributeName === 'inert') && oldValue !== null) {
          for (const site of affected) suspend(site);
        } else if (attributeName === 'open' && oldValue === null && target instanceof Element
          && target.localName === 'details') {
          const summary = [...target.children].find((child) => child.localName === 'summary');
          for (const site of affected) {
            if (site.target !== target && !summary?.contains(site.target)) suspend(site);
          }
        }
        needSample(affected);
      } else {
        // Detachment/reparenting can leave no attribute or resize notification.
        for (const site of affected ?? []) check.add(site);
        for (const node of [...removedNodes, ...addedNodes]) {
          if (node instanceof Element) for (const site of byAncestor.get(node) ?? []) check.add(site);
        }
      }
    }
  }

  function startTracking() {
    if (typeof ResizeObserver !== 'undefined') {
      resize = new ResizeObserver((entries) => {
        for (const { target } of entries) resample(byAncestor.get(target) ?? []);
      });
    }
    mutations = new MutationObserver((records) => {
      changed(records);
      if (check.size > 0) queue();
    });
    mutations.observe(document, { childList: true });
    window?.addEventListener('resize', onResize);
    document.addEventListener('toggle', onToggle, true);
    document.addEventListener('visibilitychange', onVisibility);
  }

  function stopTracking() {
    for (const pool of pools.values()) pool.observer.disconnect();
    pools.clear();
    resize?.disconnect();
    mutations?.disconnect();
    resize = undefined;
    mutations = undefined;
    rebuildMutations = watchingDetached = false;
    window?.removeEventListener('resize', onResize);
    document.removeEventListener('toggle', onToggle, true);
    document.removeEventListener('visibilitychange', onVisibility);
    arm(Infinity);
  }

  function forgetAncestors(site: Site) {
    for (const element of site.ancestors) {
      const watching = byAncestor.get(element);
      watching?.delete(site);
      if (watching?.size === 0) {
        resize?.unobserve(element);
        byAncestor.delete(element);
        rebuildMutations = true;
      }
    }
    site.ancestors = [];
  }

  function updateAncestors(site: Site) {
    const ancestors: Element[] = [];
    for (let element: Element | null = site.target; element !== null; element = element.parentElement) {
      ancestors.push(element);
    }
    if (ancestors.length === site.ancestors.length
      && ancestors.every((element, i) => element === site.ancestors[i])) return;
    for (const element of ancestors) {
      let watching = byAncestor.get(element);
      if (watching === undefined) {
        watching = new Set();
        byAncestor.set(element, watching);
        resize?.observe(element);
        mutations?.observe(element, ancestorChanges);
      }
      watching.add(site);
    }
    site.ancestors = site.ancestors.filter((element) => !ancestors.includes(element));
    forgetAncestors(site);
    site.ancestors = ancestors;
    site.quietUntil = Math.max(
      site.quietUntil, lastScroll.get(document) ?? 0, window === null ? 0 : lastScroll.get(window) ?? 0,
      ...ancestors.slice(1).map((element) => lastScroll.get(element) ?? 0),
    );
    resetSample(site);
    fresh.add(site);
  }

  function leavePool(site: Site) {
    const pool = site.pool;
    site.pool = undefined;
    if (pool === undefined) return;
    const watching = pool.targets.get(site.target);
    watching?.delete(site);
    if (watching?.size === 0) {
      pool.observer.unobserve(site.target);
      pool.targets.delete(site.target);
    }
  }

  function resetSample(site: Site) {
    site.sample = undefined;
    for (const phase of Object.values(site.phases)) phase.since = undefined;
  }

  function suspend(site: Site) {
    leavePool(site);
    resetSample(site);
    site.seenVisible = false;
    for (const phase of Object.values(site.phases)) phase.fired = false;
  }

  function live(site: Site) {
    // A visual pause may remove the old element; that alone is not a hide of the logical site.
    return !document.hidden && enabled()
      && ((site.paused && !site.target.isConnected) || elementIsLive(site.target));
  }

  function sample(pool: Pool, entries: readonly IntersectionObserverEntry[]) {
    for (const entry of entries) {
      for (const site of pool.targets.get(entry.target) ?? []) {
        if (entry.time < site.observedAt || entry.time < (site.sample?.time ?? -Infinity)) continue;
        if (!live(site)) {
          suspend(site);
          continue;
        }
        const intersects = entry.isIntersecting && positive(entry.boundingClientRect) && positive(entry.intersectionRect);
        const qualifies = (phase: Phase) => intersects && entry.intersectionRatio >= phase.threshold;
        site.sample = entry;
        const appear = site.phases.appear;
        if (appear !== undefined) {
          if (qualifies(appear)) appear.since ??= entry.time;
          else {
            appear.since = undefined;
            appear.fired = false;
          }
        }
        const disappear = site.phases.disappear;
        if (disappear !== undefined) {
          if (qualifies(disappear)) {
            site.seenVisible = true;
            disappear.since = undefined;
            disappear.fired = false;
          } else if (site.seenVisible) {
            disappear.since ??= entry.time;
          }
        }
        if (entry.time >= site.quietUntil) site.requestedQuiet = site.quietUntil;
      }
    }
  }

  function joinPool(site: Site) {
    const thresholds = new Set([0]);
    for (const phase of Object.values(site.phases)) {
      thresholds.add(phase.threshold === 0 ? POSITIVE_THRESHOLD : phase.threshold);
    }
    const threshold = [...thresholds].sort((a, b) => a - b);
    const key = threshold.join(',');
    let pool = pools.get(key);
    if (pool === undefined) {
      const observer = new IntersectionObserver((entries) => {
        if (pools.get(key) !== created) return;
        sample(created, entries);
        queue();
      }, { threshold });
      const created: Pool = { observer, targets: new Map() };
      pools.set(key, created);
      pool = created;
    }
    site.pool = pool;
    let watching = pool.targets.get(site.target);
    if (watching === undefined) {
      watching = new Set();
      pool.targets.set(site.target, watching);
    }
    watching.add(site);
  }

  function arm(at: number) {
    if (timerAt === at) return;
    if (timer !== undefined) clearTimeout(timer);
    timerAt = at;
    timer = at === Infinity ? undefined : setTimeout(() => {
      timer = undefined;
      timerAt = Infinity;
      const time = now();
      for (const site of sites) {
        if (site.pool === undefined) continue;
        if ((site.quietUntil > site.requestedQuiet && site.quietUntil <= time)
          || (site.sample !== undefined && transitions.some((kind) => deadline(site, site.phases[kind]) <= time))) {
          fresh.add(site);
          check.add(site);
        }
      }
      queue();
    }, Math.max(0, Math.ceil(at - now())));
  }

  function flush() {
    queued = false;
    if (!mounted || sites.size === 0) return;
    if (mutations === undefined) startTracking();
    const isEnabled = enabled();
    if (isEnabled !== wasEnabled) {
      for (const site of sites) check.add(site);
      wasEnabled = isEnabled;
    }
    changed(mutations?.takeRecords() ?? []);
    for (const pool of pools.values()) sample(pool, pool.observer.takeRecords());
    for (const site of check) {
      updateAncestors(site);
      if (!live(site)) suspend(site);
      else if (!site.paused && site.pool === undefined) {
        joinPool(site);
        fresh.add(site);
      }
    }
    check.clear();
    const detached = [...sites].some(({ paused, target }) => !paused && !target.isConnected);
    if (mutations !== undefined && (rebuildMutations || detached !== watchingDetached)) {
      // MutationObserver cannot unobserve individual ancestors. Rebuild once after the batch.
      mutations.disconnect();
      mutations.observe(document, { childList: true, subtree: detached });
      for (const element of byAncestor.keys()) mutations.observe(element, ancestorChanges);
      rebuildMutations = false;
      watchingDetached = detached;
    }
    const requested = new Map<Pool, Set<Element>>();
    for (const site of fresh) {
      const pool = site.pool;
      if (pool === undefined) continue;
      if (!requested.has(pool)) requested.set(pool, new Set());
      requested.get(pool)?.add(site.target);
    }
    fresh.clear();
    const time = now();
    for (const [pool, targets] of requested) {
      for (const target of targets) {
        pool.observer.unobserve(target);
        for (const site of pool.targets.get(target) ?? []) {
          site.observedAt = time;
          site.sample = undefined;
          if (site.quietUntil <= time) site.requestedQuiet = site.quietUntil;
        }
        pool.observer.observe(target);
      }
    }
    let next = Infinity;
    for (const site of sites) {
      if (site.pool === undefined) continue;
      if (site.quietUntil > site.requestedQuiet) next = Math.min(next, site.quietUntil);
      const sample = site.sample;
      if (sample === undefined) continue;
      for (const kind of transitions) {
        // An earlier action can retire this sample or move its owner before the next ancestry check.
        if (!sites.has(site) || site.sample !== sample || check.has(site) || fresh.has(site)) break;
        const phase = site.phases[kind];
        if (phase === undefined) continue;
        const due = deadline(site, phase);
        if (sample.time < due) {
          next = Math.min(next, due);
        } else if (live(site)) {
          phase.fired = true;
          site.notify(kind);
          changed(mutations?.takeRecords() ?? []);
          if (check.size > 0) queue();
        } else {
          suspend(site);
        }
      }
    }
    for (const [key, pool] of pools) {
      if (pool.targets.size === 0) {
        pool.observer.disconnect();
        pools.delete(key);
      }
    }
    arm(sites.size === 0 ? Infinity : next);
  }

  function mount() {
    if (typeof IntersectionObserver === 'undefined') return;
    mounted = true;
    // A scroll can mount a virtual site where there was none at the time of the event.
    window?.addEventListener('scroll', onScroll, { capture: true, passive: true });
    if (sites.size > 0) queue();
    return () => {
      mounted = false;
      window?.removeEventListener('scroll', onScroll, true);
      lastScroll = new WeakMap();
      wasEnabled = undefined;
      for (const site of sites) {
        suspend(site);
        forgetAncestors(site);
      }
      sites.clear();
      check.clear();
      fresh.clear();
      stopTracking();
    };
  }

  function site(): VisibilitySite {
    let current: Site | undefined;
    function detach(site: Site) {
      if (!sites.delete(site)) return;
      leavePool(site);
      forgetAncestors(site);
      check.delete(site);
      fresh.delete(site);
      if (sites.size === 0) stopTracking();
      else queue();
    }
    function dispose() {
      if (current !== undefined) detach(current);
      current = undefined;
    }
    return {
      update(target, rules, notify, binding) {
        if ((rules?.appear === undefined && rules?.disappear === undefined) || typeof IntersectionObserver === 'undefined') {
          dispose();
          return;
        }
        if (current !== undefined && (!Object.is(current.binding, binding)
          || transitions.some((kind) => !sameTiming(current?.phases[kind], rules[kind])))) dispose();
        if (target === null) {
          if (current !== undefined && !current.paused) {
            // Retain lifecycle tracking while a visual replacement is pending, but do not sample it.
            current.paused = true;
            leavePool(current);
            resetSample(current);
            check.add(current);
            queue();
          }
          return;
        }
        if (current === undefined) {
          const phases: Site['phases'] = {};
          for (const kind of transitions) {
            const timing = rules[kind];
            if (timing !== undefined) {
              phases[kind] = { threshold: timing.threshold, dwell_ms: timing.dwell_ms, since: undefined, fired: false };
            }
          }
          current = {
            target, paused: false, binding, phases, notify, ancestors: [], observedAt: Infinity, seenVisible: false,
            quietUntil: 0, requestedQuiet: 0,
          };
        } else if (current.target !== target) {
          leavePool(current);
          forgetAncestors(current);
          resetSample(current);
          current.target = target;
        }
        current.paused = false;
        sites.add(current);
        current.notify = notify;
        check.add(current);
        queue();
      },
      dispose,
    };
  }
  return {
    mount, site,
    // Check after the host commits its latest session, even if no table rows repainted.
    recheck() { if (sites.size > 0) queue(); },
  };
}

export type ViewVisibility = ReturnType<typeof createViewVisibility>;
